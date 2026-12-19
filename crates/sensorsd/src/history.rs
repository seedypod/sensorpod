//! The box's own record of what it read (ADR 0005): readings in SQLite, the
//! position of each publisher in them, and when each probe was calibrated.
//!
//! **Two orders.** Rows get an `AUTOINCREMENT` id in arrival order, and that
//! id is never reused, not after pruning and not after the table has been
//! emptied. Publishers follow ids ([`History::after`], [`History::cursor`]).
//! Charts follow timestamps ([`History::range`], [`History::buckets`]), stored
//! as integer milliseconds UTC so comparisons are exact and served by the
//! `(sensor, ts_ms)` index. The two orders usually agree, but the Pi has no
//! RTC and the clock steps when NTP syncs after boot, so nothing here assumes
//! readings arrive in time order. Timestamps are truncated to the millisecond,
//! and a query's bounds are rounded up to it, so `from <= ts < to` selects
//! exactly the stored timestamps inside the interval that was asked for.
//!
//! **Cursors.** A publisher's cursor is the id of the last row it delivered,
//! 0 before its first. Ids are written without gaps, so a gap in the ids a
//! publisher walks means rows were pruned before it delivered them:
//! [`skipped`] counts them. A cursor that has fallen behind the oldest row
//! needs no repair; `after` simply continues from what remains. Delivery is
//! at-least-once: after a power cut the last commits can be missing (see
//! below), a cursor among them, and the publisher sends that batch again.
//!
//! **Retention.** [`History::prune`] deletes readings older than the retention
//! (365 days by default, from the config). At one reading a minute a sensor
//! writes 1,440 rows a day, 525,600 a year: about 1.05 M rows for pH and EC,
//! 1.58 M with the RTD, at roughly 50 bytes a row with its index entry, so
//! 50 to 80 MB on a card of many GB. That is small enough that readings are
//! kept at full resolution and not downsampled at rest; [`History::buckets`]
//! downsamples at query time instead. Pruned pages are reused, so the file
//! stops growing after the first year without a `VACUUM`. Calibration records
//! are never pruned.
//!
//! **The SD card and power cuts.** The file has to survive power being cut at
//! any moment, without wearing the card:
//! - `journal_mode=WAL`: a commit appends to the log instead of rewriting
//!   pages in place, and a torn write is discarded by checksum at the next
//!   open, so the database is never left half-written.
//! - `synchronous=NORMAL`: fsync at checkpoints, not at every commit. A power
//!   cut can lose the last few commits (seconds of readings), always as a
//!   suffix, never a hole or a corrupt file. `FULL` would fsync every minute
//!   for readings the box takes again a minute later. A calibration record
//!   is the exception ([`History::record_calibration`]): it is committed with
//!   `FULL`, one fsync for something a person does a few times a year,
//!   because the calibration API relies on a record still being there after
//!   a power cut (the `reset` it writes before it changes a circuit).
//! - `busy_timeout`: a second process on the file (`sqlite3`, a backup) makes
//!   a write wait instead of failing.
//! - One transaction per `insert` batch, and pruning in chunks of
//!   [`PRUNE_CHUNK`] rows with the lock released between them, so a write
//!   never waits long.
//!
//! **Calling it.** `History` is a cheap clone of a handle on two connections,
//! each behind a mutex: one writes and serves the small reads, the other is
//! read-only and serves `range`, `buckets` and `stats`, so a chart query over
//! a year never holds up a store (WAL lets a reader run beside the writer).
//! In memory there is only the one connection. `insert`, `latest`, `after`, `cursor`, `set_cursor`,
//! `record_calibration`, `last_calibrated` and `calibrations` touch a handful
//! of rows and are fine to call from async code. `range` and `buckets` over
//! months, `stats` (it counts rows) and `prune` after a long gap read or write
//! many: wrap those in `spawn_blocking`.
//!
//! A file that can't be opened, isn't a database, or was written by a newer
//! schema is an error from [`History::open`]. Nothing is deleted or recreated
//! here; what to do with a broken history is the caller's decision.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;

use crate::reading::{Flag, Quality, Reading, ReadingSink, SensorKind};
use crate::water::{Levels, TopOff};

/// Rows deleted per transaction while pruning.
pub const PRUNE_CHUNK: usize = 5_000;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const KINDS: [SensorKind; 3] = [SensorKind::Ph, SensorKind::Ec, SensorKind::WaterTemp];

/// One entry per schema version, applied in order; `user_version` is the
/// number applied so far. Never edit an entry that has shipped: append.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE readings (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        sensor  TEXT    NOT NULL,
        ts_ms   INTEGER NOT NULL,
        value   REAL    NOT NULL,
        quality TEXT    NOT NULL
    );
    CREATE INDEX readings_sensor_ts ON readings (sensor, ts_ms);
    CREATE TABLE cursors (
        publisher TEXT PRIMARY KEY,
        last_id   INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE calibrations (
        id     INTEGER PRIMARY KEY AUTOINCREMENT,
        sensor TEXT    NOT NULL,
        point  TEXT    NOT NULL,
        ts_ms  INTEGER NOT NULL
    );
",
    "
    ALTER TABLE readings ADD COLUMN flag TEXT;
    CREATE TABLE intervals (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        ts_ms      INTEGER NOT NULL,
        interval_s INTEGER NOT NULL
    );
",
    "
    ALTER TABLE calibrations ADD COLUMN reference REAL;
    ALTER TABLE calibrations ADD COLUMN reading REAL;
",
    "
    CREATE TABLE calibration_snapshots (
        id       INTEGER PRIMARY KEY AUTOINCREMENT,
        sensor   TEXT    NOT NULL,
        ts_ms    INTEGER NOT NULL,
        why      TEXT    NOT NULL,
        points   INTEGER NOT NULL,
        circuit  TEXT    NOT NULL,
        firmware TEXT    NOT NULL,
        strings  TEXT    NOT NULL,
        record   TEXT    NOT NULL
    );
    CREATE INDEX calibration_snapshots_sensor ON calibration_snapshots (sensor, id);
",
    "
    CREATE TABLE top_offs (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        ts_ms      INTEGER NOT NULL,
        settled_ms INTEGER,
        ec_before  REAL    NOT NULL,
        ph_before  REAL,
        ec_after   REAL,
        ph_after   REAL
    );
",
];

/// Snapshots kept per sensor; the oldest go as new ones are taken. A full
/// calibration takes three or four, so this is about a dozen calibrations.
pub const SNAPSHOTS_KEPT: usize = 50;

/// A circuit's whole calibration as it exported it at one moment, kept so a
/// calibration that is cleared or overwritten can be put back.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// The row's id; 0 on one that hasn't been stored.
    pub id: i64,
    pub sensor: SensorKind,
    pub at: DateTime<Utc>,
    /// What was about to happen or had just happened: `after:mid`,
    /// `before:clear`, `before:restore`, `restored`.
    pub why: String,
    /// Points the circuit held (`Cal,?`).
    pub points: u8,
    /// How the circuit named itself (`pH`, `EC`) and its firmware.
    pub circuit: String,
    pub firmware: String,
    /// The export, in the order an import takes it.
    pub strings: Vec<String>,
    /// The box's record of the points in force then, as the API's JSON;
    /// opaque here.
    pub record: String,
}

/// The sensors that have rows, found by hopping along the `(sensor, ts_ms)`
/// index instead of scanning it. Includes a final NULL row to filter out.
const PRESENT: &str = "
    WITH RECURSIVE present(sensor) AS (
        SELECT min(sensor) FROM readings
        UNION ALL
        SELECT (SELECT min(sensor) FROM readings WHERE sensor > present.sensor)
        FROM present WHERE present.sensor IS NOT NULL
    )";

/// A slice of a sensor's history reduced to one point, for trend charts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    /// The start of the bucket's time span.
    pub start: DateTime<Utc>,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    /// Readings in the bucket, suspect ones included.
    pub count: u32,
    /// How many of them were [`Quality::Suspect`].
    pub suspect: u32,
    /// How many of the suspect ones were taken during a calibration.
    pub calibration: u32,
    /// The same three over the `good` readings alone; `None` when the bucket has none.
    pub good_mean: Option<f64>,
    pub good_min: Option<f64>,
    pub good_max: Option<f64>,
}

/// The interval the box read at from `from` on, until the next entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntervalChange {
    pub from: DateTime<Utc>,
    pub interval_s: u64,
}

/// One calibration event as it was recorded.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Calibration {
    pub sensor: SensorKind,
    /// `mid`, `low`, `high`, `dry`, `clear`, or `reset` (written before a
    /// `dry` or `clear` is sent, so a lost record can't leave old points standing).
    pub point: String,
    pub at: DateTime<Utc>,
    /// The solution's value the point was stored against, in the sensor's
    /// unit; `None` for a point that takes none and for older records.
    pub reference: Option<f64>,
    /// What the probe read just before the point was stored.
    pub reading: Option<f64>,
}

/// What the health endpoint reports about the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub rows: u64,
    /// By timestamp; `None` when there are no readings.
    pub oldest: Option<DateTime<Utc>>,
    pub newest: Option<DateTime<Utc>>,
    /// The highest id ever given to a reading, pruned or not; 0 before the
    /// first. A publisher whose cursor equals it has caught up.
    pub last_id: i64,
    /// The main database file (the WAL beside it is a few MB at most).
    pub size_bytes: u64,
}

/// How many readings a publisher lost to pruning before it delivered them:
/// the ids missing between its cursor and the end of the page `after` gave it.
/// A publisher that starts on an old history sees the already-pruned rows
/// counted here once, on its first page.
pub fn skipped(cursor: i64, page: &[(i64, Reading)]) -> u64 {
    match page.last() {
        Some((last, _)) => (last - cursor) as u64 - page.len() as u64,
        None => 0,
    }
}

#[derive(Clone)]
pub struct History {
    conn: Arc<Mutex<Connection>>,
    /// For the reads that can be long. The same connection as `conn` in memory.
    reader: Arc<Mutex<Connection>>,
    retention: Duration,
    /// Why the reading loop's last round couldn't be stored, until one is.
    store_error: Arc<Mutex<Option<String>>>,
}

impl History {
    /// Opens the history file, creating it (but not its directory) when it
    /// doesn't exist, and brings its schema up to date.
    pub fn open(path: &Path, retention: Duration) -> Result<Self> {
        Self::open_file(path, retention).with_context(|| format!("opening the history at {}", path.display()))
    }

    fn open_file(path: &Path, retention: Duration) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        if mode != "wal" {
            bail!("the file can't use a write-ahead log (journal mode is {mode})");
        }
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let mut history = Self::with_connection(conn, retention)?;
        let reader = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        reader.busy_timeout(BUSY_TIMEOUT)?;
        history.reader = Arc::new(Mutex::new(reader));
        Ok(history)
    }

    /// A history that lives and dies with the process, for tests and `--fake-bus`.
    pub fn open_in_memory(retention: Duration) -> Result<Self> {
        Self::with_connection(Connection::open_in_memory()?, retention)
    }

    fn with_connection(mut conn: Connection, retention: Duration) -> Result<Self> {
        migrate(&mut conn)?;
        let conn = Arc::new(Mutex::new(conn));
        Ok(Self {
            reader: conn.clone(),
            conn,
            retention,
            store_error: Arc::default(),
        })
    }

    /// A panic while the lock was held rolled its transaction back when the
    /// transaction dropped, so the connection behind a poisoned lock is sound.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores a batch in one transaction: all of it or, on error, none of it.
    /// A NaN value is refused (SQLite has no NaN).
    pub fn insert(&self, readings: &[Reading]) -> Result<()> {
        if readings.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO readings (sensor, ts_ms, value, quality, flag) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for reading in readings {
                stmt.execute(params![
                    reading.sensor.as_str(),
                    reading.ts.timestamp_millis(),
                    reading.value,
                    quality_str(reading.quality),
                    reading.flag.map(Flag::as_str)
                ])
                .with_context(|| format!("storing a {} reading", reading.sensor.as_str()))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The reading with the newest timestamp for each sensor that has any.
    /// The live value is the sampler's `Latest`; this is what the box shows
    /// before the first read after a start.
    pub fn latest(&self) -> Result<Vec<Reading>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT sensor, value, ts_ms, quality, flag FROM readings WHERE sensor = ?1
             ORDER BY ts_ms DESC, id DESC LIMIT 1",
        )?;
        let mut latest = Vec::new();
        for kind in KINDS {
            if let Some(reading) = stmt.query_row([kind.as_str()], reading_columns).optional()? {
                latest.push(reading?);
            }
        }
        Ok(latest)
    }

    /// A sensor's readings with `from <= ts < to`, oldest first, at most
    /// `limit` of them (the oldest ones). For a chart over more than a few
    /// hours use [`History::buckets`].
    pub fn range(
        &self,
        sensor: SensorKind,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<Reading>> {
        let conn = self.reader();
        let mut stmt = conn.prepare_cached(
            "SELECT sensor, value, ts_ms, quality, flag FROM readings
             WHERE sensor = ?1 AND ts_ms >= ?2 AND ts_ms < ?3
             ORDER BY ts_ms, id LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![sensor.as_str(), ceil_ms(from), ceil_ms(to), sql_limit(limit)],
            reading_columns,
        )?;
        rows.map(|row| row?).collect()
    }

    /// A sensor's readings with `from <= ts < to` reduced to at most
    /// `max_buckets` points, oldest first. The span is cut into equal buckets
    /// of `ceil((to - from) / max_buckets)` milliseconds starting at `from`,
    /// both bounds first rounded up to the millisecond; buckets with no
    /// readings are left out, so a gap in the data is a gap in the result.
    pub fn buckets(
        &self,
        sensor: SensorKind,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        max_buckets: usize,
    ) -> Result<Vec<Bucket>> {
        let (from_ms, to_ms) = (ceil_ms(from), ceil_ms(to));
        if to_ms <= from_ms {
            return Ok(Vec::new());
        }
        let (span, count) = (to_ms - from_ms, sql_limit(max_buckets).max(1));
        let width = span / count + i64::from(span % count != 0);
        let conn = self.reader();
        let mut stmt = conn.prepare_cached(
            "SELECT (ts_ms - ?2) / ?4, avg(value), min(value), max(value), count(*),
                    sum(quality = 'suspect'), total(flag = 'calibration'),
                    avg(CASE WHEN quality = 'good' THEN value END),
                    min(CASE WHEN quality = 'good' THEN value END),
                    max(CASE WHEN quality = 'good' THEN value END)
             FROM readings WHERE sensor = ?1 AND ts_ms >= ?2 AND ts_ms < ?3
             GROUP BY 1 ORDER BY 1",
        )?;
        let rows = stmt.query_map(params![sensor.as_str(), from_ms, to_ms, width], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                Bucket {
                    start: DateTime::UNIX_EPOCH,
                    mean: row.get(1)?,
                    min: row.get(2)?,
                    max: row.get(3)?,
                    count: row.get(4)?,
                    suspect: row.get(5)?,
                    calibration: row.get::<_, f64>(6)? as u32,
                    good_mean: row.get(7)?,
                    good_min: row.get(8)?,
                    good_max: row.get(9)?,
                },
            ))
        })?;
        rows.map(|row| {
            let (index, bucket) = row?;
            Ok(Bucket {
                start: from_ms_utc(from_ms + index * width)?,
                ..bucket
            })
        })
        .collect()
    }

    /// Readings with `id > cursor` in arrival order, at most `limit`, each
    /// with its id: a publisher's next batch. Empty when it has caught up.
    pub fn after(&self, cursor: i64, limit: usize) -> Result<Vec<(i64, Reading)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT sensor, value, ts_ms, quality, flag, id FROM readings WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![cursor, sql_limit(limit)], |row| {
            Ok((row.get::<_, i64>(5)?, reading_columns(row)?))
        })?;
        rows.map(|row| {
            let (id, reading) = row?;
            Ok((id, reading?))
        })
        .collect()
    }

    /// The id of the last reading `publisher` delivered; 0 when it has none.
    pub fn cursor(&self, publisher: &str) -> Result<i64> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT last_id FROM cursors WHERE publisher = ?1")?;
        Ok(stmt
            .query_row([publisher], |row| row.get(0))
            .optional()?
            .unwrap_or(0))
    }

    pub fn set_cursor(&self, publisher: &str, id: i64) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "INSERT INTO cursors (publisher, last_id) VALUES (?1, ?2)
             ON CONFLICT (publisher) DO UPDATE SET last_id = excluded.last_id",
        )?;
        stmt.execute(params![publisher, id])?;
        Ok(())
    }

    /// The highest id ever given to a reading, pruned or not; 0 before the
    /// first. A publisher whose cursor equals it has caught up. One row of
    /// SQLite's own bookkeeping, where [`History::stats`] counts every reading.
    pub fn last_id(&self) -> Result<i64> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT seq FROM sqlite_sequence WHERE name = 'readings'")?;
        Ok(stmt.query_row([], |row| row.get(0)).optional()?.unwrap_or(0))
    }

    /// Deletes readings whose timestamp is more than the retention before
    /// `now` and returns how many went. Cursors and calibration records stay.
    /// A clock that is behind (no RTC, before NTP) only makes this prune less.
    pub fn prune(&self, now: DateTime<Utc>) -> Result<usize> {
        let retention_ms = i64::try_from(self.retention.as_millis()).unwrap_or(i64::MAX);
        let cutoff = now.timestamp_millis().saturating_sub(retention_ms);
        let sensors: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(&format!(
                "{PRESENT} SELECT sensor FROM present WHERE sensor IS NOT NULL"
            ))?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut pruned = 0;
        for sensor in &sensors {
            loop {
                // One implicit transaction per chunk; the lock is free between chunks.
                let deleted = self
                    .conn()
                    .prepare_cached(
                        "DELETE FROM readings WHERE id IN
                         (SELECT id FROM readings WHERE sensor = ?1 AND ts_ms < ?2 LIMIT ?3)",
                    )?
                    .execute(params![sensor, cutoff, PRUNE_CHUNK as i64])?;
                pruned += deleted;
                if deleted < PRUNE_CHUNK {
                    break;
                }
            }
        }
        Ok(pruned)
    }

    /// Deletes every reading of one sensor, or of all of them, and returns how
    /// many went. Cursors, the calibration log and the interval record stay, and
    /// ids are never used again, so a publisher carries on from where it was:
    /// what it hadn't delivered yet is gone with the rest. The top-offs go
    /// with the conductivity readings they were read from.
    pub fn clear(&self, sensor: Option<SensorKind>) -> Result<usize> {
        if sensor.is_none_or(|sensor| sensor == SensorKind::Ec) {
            self.conn().execute("DELETE FROM top_offs", [])?;
        }
        let mut cleared = 0;
        loop {
            // One implicit transaction per chunk, as in `prune`.
            let deleted = match sensor {
                Some(sensor) => self
                    .conn()
                    .prepare_cached(
                        "DELETE FROM readings WHERE id IN
                         (SELECT id FROM readings WHERE sensor = ?1 LIMIT ?2)",
                    )?
                    .execute(params![sensor.as_str(), PRUNE_CHUNK as i64])?,
                None => self
                    .conn()
                    .prepare_cached("DELETE FROM readings WHERE id IN (SELECT id FROM readings LIMIT ?1)")?
                    .execute(params![PRUNE_CHUNK as i64])?,
            };
            cleared += deleted;
            if deleted < PRUNE_CHUNK {
                return Ok(cleared);
            }
        }
    }

    /// Keeps a top-off the box has just noticed (ADR 0015) and returns its id.
    pub fn record_top_off(&self, top_off: &TopOff) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO top_offs (ts_ms, settled_ms, ec_before, ph_before, ec_after, ph_after)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                top_off.at.timestamp_millis(),
                top_off.settled_at.map(|at| at.timestamp_millis()),
                top_off.before.ec,
                top_off.before.ph,
                top_off.after.map(|after| after.ec),
                top_off.after.and_then(|after| after.ph),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Notes when a kept top-off settled, and where.
    pub fn settle_top_off(&self, id: i64, top_off: &TopOff) -> Result<()> {
        self.conn().execute(
            "UPDATE top_offs SET settled_ms = ?2, ec_after = ?3, ph_after = ?4 WHERE id = ?1",
            params![
                id,
                top_off.settled_at.map(|at| at.timestamp_millis()),
                top_off.after.map(|after| after.ec),
                top_off.after.and_then(|after| after.ph),
            ],
        )?;
        Ok(())
    }

    /// The top-offs noticed with `from <= at < to`, oldest first.
    pub fn top_offs(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<TopOff>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT ts_ms, settled_ms, ec_before, ph_before, ec_after, ph_after
             FROM top_offs WHERE ts_ms >= ?1 AND ts_ms < ?2 ORDER BY ts_ms, id",
        )?;
        let rows = stmt.query_map(params![ceil_ms(from), ceil_ms(to)], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                Levels {
                    ec: row.get(2)?,
                    ph: row.get(3)?,
                },
                row.get::<_, Option<f64>>(4)?,
                row.get::<_, Option<f64>>(5)?,
            ))
        })?;
        rows.map(|row| {
            let (at, settled, before, ec_after, ph_after) = row?;
            Ok(TopOff {
                at: from_ms_utc(at)?,
                settled_at: settled.map(from_ms_utc).transpose()?,
                before,
                after: ec_after.map(|ec| Levels { ec, ph: ph_after }),
            })
        })
        .collect()
    }

    /// The top-off noticed last, with its id.
    pub fn newest_top_off(&self) -> Result<Option<(i64, TopOff)>> {
        let conn = self.conn();
        let row = conn
            .query_row(
                "SELECT id, ts_ms, settled_ms, ec_before, ph_before, ec_after, ph_after
                 FROM top_offs ORDER BY id DESC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        Levels {
                            ec: row.get(3)?,
                            ph: row.get(4)?,
                        },
                        row.get::<_, Option<f64>>(5)?,
                        row.get::<_, Option<f64>>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, at, settled, before, ec_after, ph_after)) = row else {
            return Ok(None);
        };
        Ok(Some((
            id,
            TopOff {
                at: from_ms_utc(at)?,
                settled_at: settled.map(from_ms_utc).transpose()?,
                before,
                after: ec_after.map(|ec| Levels { ec, ph: ph_after }),
            },
        )))
    }

    /// Records one calibration event. `point` is the EZO point's name (`mid`,
    /// `low`, `high`, `dry`), `clear` or `reset`. Unlike a reading, the record
    /// is on the card when this returns (`synchronous=FULL` for this commit).
    pub fn record_calibration(&self, sensor: SensorKind, point: &str, at: DateTime<Utc>) -> Result<()> {
        self.record_calibration_point(sensor, point, at, None, None)
    }

    /// As [`History::record_calibration`], with the solution's value and what
    /// the probe read in it just before, for the record a person looks back at.
    pub fn record_calibration_point(
        &self,
        sensor: SensorKind,
        point: &str,
        at: DateTime<Utc>,
        reference: Option<f64>,
        reading: Option<f64>,
    ) -> Result<()> {
        let conn = self.conn();
        conn.pragma_update(None, "synchronous", "FULL")?;
        let recorded = conn.execute(
            "INSERT INTO calibrations (sensor, point, ts_ms, reference, reading) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![sensor.as_str(), point, at.timestamp_millis(), reference, reading],
        );
        // Back to NORMAL whether or not the insert went through; its error comes first.
        let restored = conn.pragma_update(None, "synchronous", "NORMAL");
        recorded?;
        restored?;
        Ok(())
    }

    /// When each sensor was last calibrated: the time of its most recently
    /// recorded point. A sensor is absent when it has never been calibrated
    /// or when its most recent event is a `clear` or a `reset`, so "absent" always reads
    /// as "needs calibrating". Recency is the order the events were recorded
    /// in, not their timestamps, so a clear wins even if the clock stepped
    /// back before it.
    pub fn last_calibrated(&self) -> Result<HashMap<SensorKind, DateTime<Utc>>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT sensor, point, ts_ms, reference, reading FROM calibrations
             WHERE id IN (SELECT max(id) FROM calibrations GROUP BY sensor) AND point NOT IN ('clear', 'reset')",
        )?;
        let rows = stmt.query_map([], calibration_columns)?;
        rows.map(|row| {
            let calibration = row??;
            Ok((calibration.sensor, calibration.at))
        })
        .collect()
    }

    /// Notes the interval the box reads at, when it isn't the one last noted:
    /// at start and whenever it is changed. Charts need it to tell a gap
    /// from readings that were simply further apart then. Never pruned; it
    /// is a row per change.
    pub fn record_interval(&self, at: DateTime<Utc>, interval_s: u64) -> Result<()> {
        let conn = self.conn();
        let last: Option<i64> = conn
            .query_row(
                "SELECT interval_s FROM intervals ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if last != Some(sql_limit(interval_s as usize)) {
            conn.execute(
                "INSERT INTO intervals (ts_ms, interval_s) VALUES (?1, ?2)",
                params![at.timestamp_millis(), sql_limit(interval_s as usize)],
            )?;
        }
        Ok(())
    }

    /// The intervals in force over `from <= t < to`, oldest first: the one
    /// noted last before `from`, if any, then each change inside the span.
    /// In the order they were noted, as the clock may have stepped between.
    pub fn intervals(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<IntervalChange>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT ts_ms, interval_s FROM intervals
             WHERE id >= coalesce((SELECT max(id) FROM intervals WHERE ts_ms <= ?1), 0) AND ts_ms < ?2
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![ceil_ms(from), ceil_ms(to)], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.map(|row| {
            let (ts_ms, interval_s) = row?;
            Ok(IntervalChange {
                from: from_ms_utc(ts_ms)?,
                interval_s: interval_s.max(0) as u64,
            })
        })
        .collect()
    }

    /// The calibration log, most recently recorded first, `clear`s included.
    pub fn calibrations(&self, limit: usize) -> Result<Vec<Calibration>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT sensor, point, ts_ms, reference, reading FROM calibrations ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([sql_limit(limit)], calibration_columns)?;
        rows.map(|row| row?).collect()
    }

    /// Keeps a circuit's exported calibration and returns its id, or `None`
    /// when the sensor's newest snapshot already holds the very same export.
    /// On the card when this returns, as a calibration event is. Only the
    /// newest [`SNAPSHOTS_KEPT`] of a sensor are kept.
    pub fn record_snapshot(&self, snapshot: &Snapshot) -> Result<Option<i64>> {
        let strings = serde_json::to_string(&snapshot.strings)?;
        let sensor = snapshot.sensor.as_str();
        let conn = self.conn();
        let newest: Option<String> = conn
            .query_row(
                "SELECT strings FROM calibration_snapshots WHERE sensor = ?1 ORDER BY id DESC LIMIT 1",
                [sensor],
                |row| row.get(0),
            )
            .optional()?;
        if newest.as_deref() == Some(strings.as_str()) {
            return Ok(None);
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
        let recorded = (|| {
            conn.execute(
                "INSERT INTO calibration_snapshots (sensor, ts_ms, why, points, circuit, firmware, strings, record)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    sensor,
                    snapshot.at.timestamp_millis(),
                    snapshot.why,
                    snapshot.points,
                    snapshot.circuit,
                    snapshot.firmware,
                    strings,
                    snapshot.record
                ],
            )?;
            let id = conn.last_insert_rowid();
            conn.execute(
                "DELETE FROM calibration_snapshots WHERE sensor = ?1 AND id NOT IN
                 (SELECT id FROM calibration_snapshots WHERE sensor = ?1 ORDER BY id DESC LIMIT ?2)",
                params![sensor, sql_limit(SNAPSHOTS_KEPT)],
            )?;
            Ok(id)
        })();
        // Back to NORMAL whether or not the insert went through; its error comes first.
        let restored = conn.pragma_update(None, "synchronous", "NORMAL");
        let id: rusqlite::Result<i64> = recorded;
        let id = id?;
        restored?;
        Ok(Some(id))
    }

    /// A sensor's snapshots, most recently taken first.
    pub fn snapshots(&self, sensor: SensorKind) -> Result<Vec<Snapshot>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&format!(
            "{SNAPSHOT_COLUMNS} WHERE sensor = ?1 ORDER BY id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(
            params![sensor.as_str(), sql_limit(SNAPSHOTS_KEPT)],
            snapshot_columns,
        )?;
        rows.map(|row| row?).collect()
    }

    /// One snapshot by its id, whichever sensor's it is.
    pub fn snapshot(&self, id: i64) -> Result<Option<Snapshot>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&format!("{SNAPSHOT_COLUMNS} WHERE id = ?1"))?;
        stmt.query_row([id], snapshot_columns).optional()?.transpose()
    }

    /// Counts for the health endpoint, all from one snapshot, so a prune
    /// running beside it can't leave a count without its bounds. Counting
    /// rows walks the whole index.
    pub fn stats(&self) -> Result<Stats> {
        let mut reader = self.reader();
        let conn = reader.transaction()?;
        let rows: i64 = conn.query_row("SELECT count(*) FROM readings", [], |row| row.get(0))?;
        let (oldest, newest): (Option<i64>, Option<i64>) = conn.query_row(
            &format!(
                "{PRESENT} SELECT min((SELECT min(ts_ms) FROM readings r WHERE r.sensor = present.sensor)),
                                  max((SELECT max(ts_ms) FROM readings r WHERE r.sensor = present.sensor))
                 FROM present WHERE sensor IS NOT NULL"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let last_id = conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'readings'",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let size: i64 = conn.query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| row.get(0),
        )?;
        Ok(Stats {
            rows: rows as u64,
            oldest: oldest.map(from_ms_utc).transpose()?,
            newest: newest.map(from_ms_utc).transpose()?,
            last_id,
            size_bytes: size as u64,
        })
    }
}

impl History {
    /// Why the reading loop's last round couldn't be stored: `None` once a
    /// round has been, and before the first. While it's set the box is
    /// reading but keeping no history, which reading the history can't show.
    pub fn store_error(&self) -> Option<String> {
        self.store_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ReadingSink for History {
    fn store(&self, readings: &[Reading]) -> Result<()> {
        let stored = self.insert(readings);
        *self.store_error.lock().unwrap_or_else(PoisonError::into_inner) =
            stored.as_ref().err().map(|e| format!("{e:#}"));
        stored
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let known = MIGRATIONS.len() as i64;
    if !(0..=known).contains(&version) {
        bail!("its schema is version {version}; this sensorsd knows up to version {known}");
    }
    for (applied, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", applied as i64 + 1)?;
        tx.commit()
            .with_context(|| format!("migrating to schema version {}", applied + 1))?;
    }
    Ok(())
}

fn sql_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// The first whole millisecond at or after `t`: the bound that keeps
/// `from <= ts` and `ts < to` true for timestamps stored in milliseconds.
fn ceil_ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis() + i64::from(!t.timestamp_subsec_nanos().is_multiple_of(1_000_000))
}

fn from_ms_utc(ms: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms).ok_or_else(|| anyhow!("timestamp {ms} ms is out of range"))
}

fn quality_str(quality: Quality) -> &'static str {
    match quality {
        Quality::Good => "good",
        Quality::Suspect => "suspect",
    }
}

fn sensor_from(name: &str) -> Result<SensorKind> {
    KINDS
        .into_iter()
        .find(|kind| kind.as_str() == name)
        .ok_or_else(|| anyhow!("unknown sensor {name:?} in the history"))
}

/// Reads `sensor, value, ts_ms, quality, flag` from the first five columns. The
/// inner result is the row's own content failing to decode.
fn reading_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Reading>> {
    let sensor: String = row.get(0)?;
    let value: f64 = row.get(1)?;
    let ts_ms: i64 = row.get(2)?;
    let quality: String = row.get(3)?;
    let flag: Option<String> = row.get(4)?;
    Ok((|| {
        Ok(Reading {
            sensor: sensor_from(&sensor)?,
            value,
            ts: from_ms_utc(ts_ms)?,
            quality: match quality.as_str() {
                "good" => Quality::Good,
                "suspect" => Quality::Suspect,
                other => bail!("unknown quality {other:?} in the history"),
            },
            // A flag a later version wrote is still a suspect reading; it just can't say why.
            flag: flag.and_then(|name| Flag::ALL.into_iter().find(|f| f.as_str() == name)),
        })
    })())
}

const SNAPSHOT_COLUMNS: &str =
    "SELECT id, sensor, ts_ms, why, points, circuit, firmware, strings, record FROM calibration_snapshots";

fn snapshot_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Snapshot>> {
    let id = row.get(0)?;
    let sensor: String = row.get(1)?;
    let ts_ms: i64 = row.get(2)?;
    let (why, points) = (row.get(3)?, row.get(4)?);
    let (circuit, firmware) = (row.get(5)?, row.get(6)?);
    let strings: String = row.get(7)?;
    let record = row.get(8)?;
    Ok((|| {
        Ok(Snapshot {
            id,
            sensor: sensor_from(&sensor)?,
            at: from_ms_utc(ts_ms)?,
            why,
            points,
            circuit,
            firmware,
            strings: serde_json::from_str(&strings).context("a snapshot's strings in the history")?,
            record,
        })
    })())
}

fn calibration_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Calibration>> {
    let sensor: String = row.get(0)?;
    let point: String = row.get(1)?;
    let ts_ms: i64 = row.get(2)?;
    let (reference, reading) = (row.get(3)?, row.get(4)?);
    Ok((|| {
        Ok(Calibration {
            sensor: sensor_from(&sensor)?,
            point,
            at: from_ms_utc(ts_ms)?,
            reference,
            reading,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use SensorKind::{Ec, Ph, WaterTemp};

    const DAY: Duration = Duration::from_secs(86_400);
    const YEAR: Duration = Duration::from_secs(365 * 86_400);

    /// A fixed minute zero; `at(n)` is n minutes after it.
    fn at(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 8, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
    }

    fn reading(sensor: SensorKind, value: f64, minutes: i64) -> Reading {
        Reading {
            sensor,
            value,
            ts: at(minutes),
            quality: Quality::Good,
            flag: None,
        }
    }

    fn memory() -> History {
        History::open_in_memory(YEAR).unwrap()
    }

    fn ids(page: &[(i64, Reading)]) -> Vec<i64> {
        page.iter().map(|(id, _)| *id).collect()
    }

    fn values(readings: &[Reading]) -> Vec<f64> {
        readings.iter().map(|r| r.value).collect()
    }

    #[test]
    fn latest_is_the_newest_reading_of_each_sensor() {
        let history = memory();
        assert!(history.latest().unwrap().is_empty());
        history
            .insert(&[
                reading(Ph, 6.0, 0),
                reading(Ec, 1.4, 0),
                reading(Ph, 6.1, 1),
                reading(Ec, 1.5, 1),
            ])
            .unwrap();
        assert_eq!(
            history.latest().unwrap(),
            vec![reading(Ph, 6.1, 1), reading(Ec, 1.5, 1)]
        );
    }

    #[test]
    fn latest_follows_timestamps_when_readings_arrive_out_of_order() {
        let history = memory();
        history.insert(&[reading(Ph, 6.2, 10)]).unwrap();
        history.insert(&[reading(Ph, 6.0, 3)]).unwrap();
        assert_eq!(history.latest().unwrap(), vec![reading(Ph, 6.2, 10)]);
    }

    #[test]
    fn a_range_includes_its_start_and_excludes_its_end() {
        let history = memory();
        history
            .insert(&(0..5).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        history.insert(&[reading(Ec, 9.0, 2)]).unwrap();
        assert_eq!(values(&history.range(Ph, at(1), at(3), 100).unwrap()), [1.0, 2.0]);
        assert!(history.range(Ph, at(5), at(9), 100).unwrap().is_empty());
        assert!(history.range(WaterTemp, at(0), at(9), 100).unwrap().is_empty());
    }

    #[test]
    fn a_range_is_exact_to_the_millisecond() {
        let history = memory();
        let just_before = at(1) - chrono::Duration::milliseconds(1);
        history
            .insert(&[Reading {
                ts: just_before,
                ..reading(Ph, 6.0, 0)
            }])
            .unwrap();
        assert_eq!(history.range(Ph, at(0), at(1), 10).unwrap().len(), 1);
        assert!(history.range(Ph, at(1), at(2), 10).unwrap().is_empty());
        assert_eq!(history.latest().unwrap()[0].ts, just_before);
    }

    #[test]
    fn a_range_limit_keeps_the_oldest_readings() {
        let history = memory();
        history
            .insert(&(0..10).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(
            values(&history.range(Ph, at(0), at(10), 3).unwrap()),
            [0.0, 1.0, 2.0]
        );
    }

    #[test]
    fn a_range_is_in_time_order_even_when_readings_arrived_out_of_order() {
        let history = memory();
        for minutes in [5, 1, 3] {
            history.insert(&[reading(Ph, minutes as f64, minutes)]).unwrap();
        }
        assert_eq!(
            values(&history.range(Ph, at(0), at(10), 10).unwrap()),
            [1.0, 3.0, 5.0]
        );
        let arrival: Vec<f64> = history
            .after(0, 10)
            .unwrap()
            .iter()
            .map(|(_, r)| r.value)
            .collect();
        assert_eq!(arrival, [5.0, 1.0, 3.0]);
    }

    #[test]
    fn buckets_reduce_a_range_to_means_with_their_extremes() {
        let history = memory();
        history
            .insert(&(0..60).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        history.insert(&[reading(Ec, 100.0, 5)]).unwrap();
        let buckets = history.buckets(Ph, at(0), at(60), 6).unwrap();
        assert_eq!(buckets.len(), 6);
        assert_eq!(
            buckets[0],
            Bucket {
                start: at(0),
                mean: 4.5,
                min: 0.0,
                max: 9.0,
                count: 10,
                suspect: 0,
                calibration: 0,
                good_mean: Some(4.5),
                good_min: Some(0.0),
                good_max: Some(9.0),
            }
        );
        assert_eq!(
            buckets[5],
            Bucket {
                start: at(50),
                mean: 54.5,
                min: 50.0,
                max: 59.0,
                count: 10,
                suspect: 0,
                calibration: 0,
                good_mean: Some(54.5),
                good_min: Some(50.0),
                good_max: Some(59.0),
            }
        );
    }

    #[test]
    fn buckets_leave_gaps_empty_and_count_suspect_readings() {
        let history = memory();
        history
            .insert(&[
                reading(Ph, 6.0, 0),
                Reading {
                    quality: Quality::Suspect,
                    flag: Some(Flag::Calibration),
                    ..reading(Ph, 2.0, 1)
                },
                reading(Ph, 7.0, 45),
            ])
            .unwrap();
        let buckets = history.buckets(Ph, at(0), at(60), 4).unwrap();
        assert_eq!(
            buckets,
            vec![
                Bucket {
                    start: at(0),
                    mean: 4.0,
                    min: 2.0,
                    max: 6.0,
                    count: 2,
                    suspect: 1,
                    calibration: 1,
                    good_mean: Some(6.0),
                    good_min: Some(6.0),
                    good_max: Some(6.0),
                },
                Bucket {
                    start: at(45),
                    mean: 7.0,
                    min: 7.0,
                    max: 7.0,
                    count: 1,
                    suspect: 0,
                    calibration: 0,
                    good_mean: Some(7.0),
                    good_min: Some(7.0),
                    good_max: Some(7.0),
                },
            ]
        );
    }

    #[test]
    fn a_flag_is_kept_with_its_reading_and_an_unknown_one_reads_as_none() {
        let history = memory();
        let flagged = Reading {
            quality: Quality::Suspect,
            flag: Some(Flag::OutOfRange),
            ..reading(Ph, 15.0, 0)
        };
        history.insert(&[flagged.clone(), reading(Ph, 6.0, 1)]).unwrap();
        let back = history.range(Ph, at(0), at(5), 10).unwrap();
        assert_eq!(back[0], flagged);
        assert_eq!(back[1].flag, None);
        assert_eq!(history.after(0, 10).unwrap()[0].1, flagged);
        history
            .conn()
            .execute(
                "UPDATE readings SET flag = 'from_the_future' WHERE value = 15.0",
                [],
            )
            .unwrap();
        let back = history.range(Ph, at(0), at(5), 10).unwrap();
        assert_eq!((back[0].quality, back[0].flag), (Quality::Suspect, None));
    }

    #[test]
    fn the_interval_is_noted_when_it_changes_and_found_for_a_span() {
        let history = memory();
        assert!(history.intervals(at(0), at(60)).unwrap().is_empty());
        history.record_interval(at(0), 60).unwrap();
        history.record_interval(at(10), 60).unwrap();
        history.record_interval(at(20), 900).unwrap();
        history.record_interval(at(40), 30).unwrap();
        let change = |minute, interval_s| IntervalChange {
            from: at(minute),
            interval_s,
        };
        assert_eq!(
            history.intervals(at(0), at(60)).unwrap(),
            [change(0, 60), change(20, 900), change(40, 30)]
        );
        // The one in force when the span starts comes first; later ones are left out.
        assert_eq!(history.intervals(at(25), at(30)).unwrap(), [change(20, 900)]);
        assert_eq!(
            history.intervals(at(25), at(45)).unwrap(),
            [change(20, 900), change(40, 30)]
        );
    }

    #[test]
    fn buckets_never_return_more_points_than_asked_for() {
        let history = memory();
        history
            .insert(&(0..100).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        // 100 minutes into 7 buckets doesn't divide evenly.
        let buckets = history.buckets(Ph, at(0), at(100), 7).unwrap();
        assert_eq!(buckets.len(), 7);
        assert_eq!(buckets.iter().map(|b| b.count).sum::<u32>(), 100);
        assert_eq!(history.buckets(Ph, at(0), at(100), 0).unwrap().len(), 1);
        assert!(history.buckets(Ph, at(100), at(0), 7).unwrap().is_empty());
    }

    #[test]
    fn after_pages_through_readings_in_arrival_order() {
        let history = memory();
        history
            .insert(&(0..5).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        let first = history.after(0, 2).unwrap();
        assert_eq!(ids(&first), [1, 2]);
        assert_eq!(first[0].1, reading(Ph, 0.0, 0));
        let second = history.after(2, 2).unwrap();
        assert_eq!(ids(&second), [3, 4]);
        assert_eq!(ids(&history.after(4, 2).unwrap()), [5]);
        assert!(history.after(5, 2).unwrap().is_empty());
        assert_eq!(skipped(0, &first) + skipped(2, &second), 0);
    }

    #[test]
    fn each_publisher_keeps_its_own_cursor() {
        let history = memory();
        assert_eq!(history.cursor("seedypod").unwrap(), 0);
        history.set_cursor("seedypod", 7).unwrap();
        history.set_cursor("mqtt", 3).unwrap();
        history.set_cursor("seedypod", 9).unwrap();
        assert_eq!(history.cursor("seedypod").unwrap(), 9);
        assert_eq!(history.cursor("mqtt").unwrap(), 3);
        assert_eq!(history.cursor("other").unwrap(), 0);
    }

    #[test]
    fn a_cursor_behind_pruned_rows_continues_from_the_oldest_left() {
        let history = History::open_in_memory(DAY).unwrap();
        history
            .insert(&(0..10).map(|m| reading(Ph, m as f64, m)).collect::<Vec<_>>())
            .unwrap();
        history.set_cursor("seedypod", 2).unwrap();
        // Readings at minutes 0..6 fall out of a one-day retention.
        assert_eq!(history.prune(at(6) + chrono::Duration::days(1)).unwrap(), 6);

        let cursor = history.cursor("seedypod").unwrap();
        let page = history.after(cursor, 100).unwrap();
        assert_eq!(ids(&page), [7, 8, 9, 10]);
        // Ids 3..=6 were pruned before this publisher delivered them.
        assert_eq!(skipped(cursor, &page), 4);
        assert_eq!(skipped(10, &history.after(10, 100).unwrap()), 0);
    }

    #[test]
    fn prune_keeps_a_reading_exactly_at_the_retention_boundary() {
        let history = History::open_in_memory(DAY).unwrap();
        history
            .insert(&[reading(Ph, 1.0, -1), reading(Ph, 2.0, 0), reading(Ec, 3.0, -1)])
            .unwrap();
        assert_eq!(history.prune(at(0) + chrono::Duration::days(1)).unwrap(), 2);
        assert_eq!(history.latest().unwrap(), vec![reading(Ph, 2.0, 0)]);
        assert_eq!(history.prune(at(0) + chrono::Duration::days(1)).unwrap(), 0);
    }

    #[test]
    fn prune_works_through_more_rows_than_one_chunk() {
        let history = History::open_in_memory(DAY).unwrap();
        let old = PRUNE_CHUNK as i64 * 2 + 10;
        history
            .insert(&(0..old + 5).map(|m| reading(Ph, 6.0, m)).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(
            history.prune(at(old) + chrono::Duration::days(1)).unwrap(),
            old as usize
        );
        assert_eq!(history.stats().unwrap().rows, 5);
    }

    #[test]
    fn clearing_one_sensor_leaves_the_others_and_the_calibration_log() {
        let history = History::open_in_memory(DAY).unwrap();
        let many = PRUNE_CHUNK as i64 + 10;
        history
            .insert(&(0..many).map(|m| reading(Ph, 6.0, m)).collect::<Vec<_>>())
            .unwrap();
        history.insert(&[reading(Ec, 1.5, 0)]).unwrap();
        history.record_calibration(Ph, "mid", at(0)).unwrap();
        assert_eq!(history.clear(Some(Ph)).unwrap(), many as usize);
        assert_eq!(history.latest().unwrap(), vec![reading(Ec, 1.5, 0)]);
        assert_eq!(history.calibrations(10).unwrap().len(), 1);
        // A new reading takes an id after the cleared ones, so no publisher sees it as sent.
        let last = history.last_id().unwrap();
        history.insert(&[reading(Ph, 6.1, 1)]).unwrap();
        assert!(history.last_id().unwrap() > last);
        assert_eq!(history.clear(None).unwrap(), 2);
        assert_eq!(history.stats().unwrap().rows, 0);
    }

    #[test]
    fn prune_goes_by_timestamp_not_arrival() {
        let history = History::open_in_memory(DAY).unwrap();
        // The clock stepped back for the second reading.
        history.insert(&[reading(Ph, 1.0, 10)]).unwrap();
        history.insert(&[reading(Ph, 2.0, 0)]).unwrap();
        history.insert(&[reading(Ph, 3.0, 11)]).unwrap();
        assert_eq!(history.prune(at(5) + chrono::Duration::days(1)).unwrap(), 1);
        let page = history.after(0, 10).unwrap();
        assert_eq!(ids(&page), [1, 3]);
        assert_eq!(skipped(0, &page), 1);
    }

    #[test]
    fn prune_leaves_cursors_and_calibrations_alone() {
        let history = History::open_in_memory(DAY).unwrap();
        history.insert(&[reading(Ph, 6.0, 0)]).unwrap();
        history.set_cursor("seedypod", 1).unwrap();
        history.record_calibration(Ph, "mid", at(0)).unwrap();
        assert_eq!(history.prune(at(0) + chrono::Duration::days(30)).unwrap(), 1);
        assert_eq!(history.cursor("seedypod").unwrap(), 1);
        assert_eq!(history.last_calibrated().unwrap(), HashMap::from([(Ph, at(0))]));
    }

    #[test]
    fn last_calibrated_is_the_most_recent_point_of_each_sensor() {
        let history = memory();
        assert!(history.last_calibrated().unwrap().is_empty());
        history.record_calibration(Ph, "mid", at(0)).unwrap();
        history.record_calibration(Ph, "low", at(5)).unwrap();
        history.record_calibration(Ec, "dry", at(7)).unwrap();
        assert_eq!(
            history.last_calibrated().unwrap(),
            HashMap::from([(Ph, at(5)), (Ec, at(7))])
        );
    }

    #[test]
    fn a_cleared_sensor_is_not_calibrated_until_its_next_point() {
        let history = memory();
        history.record_calibration(Ph, "mid", at(0)).unwrap();
        history.record_calibration(Ec, "dry", at(1)).unwrap();
        // Recorded later, though the clock had stepped back.
        history.record_calibration(Ph, "clear", at(-30)).unwrap();
        assert_eq!(history.last_calibrated().unwrap(), HashMap::from([(Ec, at(1))]));
        history.record_calibration(Ph, "mid", at(9)).unwrap();
        assert_eq!(history.last_calibrated().unwrap()[&Ph], at(9));

        let log = history.calibrations(3).unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(
            log[0],
            Calibration {
                sensor: Ph,
                point: "mid".into(),
                at: at(9),
                reference: None,
                reading: None,
            }
        );
        assert_eq!(log[1].point, "clear");
        // A point recorded with its solution and what the probe read in it.
        history
            .record_calibration_point(Ph, "low", at(10), Some(4.0), Some(4.31))
            .unwrap();
        let low = &history.calibrations(1).unwrap()[0];
        assert_eq!((low.reference, low.reading), (Some(4.0), Some(4.31)));
    }

    #[test]
    fn a_reset_that_was_never_followed_up_reads_as_not_calibrated() {
        let history = memory();
        history.record_calibration(Ec, "dry", at(0)).unwrap();
        history.record_calibration(Ec, "reset", at(5)).unwrap();
        assert_eq!(history.last_calibrated().unwrap(), HashMap::new());
        history.record_calibration(Ec, "dry", at(6)).unwrap();
        assert_eq!(history.last_calibrated().unwrap()[&Ec], at(6));
    }

    #[test]
    fn quality_round_trips() {
        let history = memory();
        let suspect = Reading {
            quality: Quality::Suspect,
            flag: None,
            ..reading(Ph, 14.2, 0)
        };
        history.insert(&[suspect.clone(), reading(Ec, 1.4, 0)]).unwrap();
        assert_eq!(history.range(Ph, at(0), at(1), 1).unwrap(), vec![suspect]);
        assert_eq!(
            history.range(Ec, at(0), at(1), 1).unwrap()[0].quality,
            Quality::Good
        );
    }

    #[test]
    fn a_batch_that_fails_stores_nothing() {
        let history = memory();
        let batch = [reading(Ph, 6.0, 0), reading(Ec, f64::NAN, 0), reading(Ph, 6.1, 1)];
        assert!(history.insert(&batch).is_err());
        assert_eq!(history.stats().unwrap().rows, 0);
        // The failed batch didn't use up ids either.
        history.insert(&[reading(Ph, 6.0, 0)]).unwrap();
        assert_eq!(ids(&history.after(0, 10).unwrap()), [1]);
    }

    #[test]
    fn stats_describe_the_history() {
        let history = History::open_in_memory(DAY).unwrap();
        let empty = history.stats().unwrap();
        assert_eq!(
            (empty.rows, empty.oldest, empty.newest, empty.last_id),
            (0, None, None, 0)
        );

        history
            .insert(&[reading(Ph, 6.0, 5), reading(Ec, 1.4, 2), reading(Ph, 6.0, 9)])
            .unwrap();
        let stats = history.stats().unwrap();
        assert_eq!(
            (stats.rows, stats.oldest, stats.newest),
            (3, Some(at(2)), Some(at(9)))
        );
        assert_eq!(stats.last_id, 3);
        assert!(stats.size_bytes > 0);

        history.prune(at(60) + chrono::Duration::days(1)).unwrap();
        let pruned = history.stats().unwrap();
        assert_eq!((pruned.rows, pruned.oldest, pruned.last_id), (0, None, 3));
    }

    #[test]
    fn it_stores_through_the_reading_sink() {
        let history = memory();
        let sink: &dyn ReadingSink = &history;
        sink.store(&[reading(Ph, 6.0, 0)]).unwrap();
        assert_eq!(history.clone().latest().unwrap(), vec![reading(Ph, 6.0, 0)]);
    }

    #[test]
    fn a_round_that_could_not_be_stored_is_remembered_until_one_is() {
        let history = memory();
        let sink: &dyn ReadingSink = &history;
        assert_eq!(history.store_error(), None);

        assert!(sink.store(&[reading(Ph, f64::NAN, 0)]).is_err());
        let error = history.clone().store_error().unwrap();
        assert!(error.contains("storing a ph reading"), "{error}");
        // Reading the history still works, which is why this is kept apart.
        assert!(history.stats().is_ok());

        sink.store(&[reading(Ph, 6.0, 1)]).unwrap();
        assert_eq!(history.store_error(), None);
    }

    #[test]
    fn bounds_finer_than_a_millisecond_keep_the_interval_they_describe() {
        let history = memory();
        let ms = |n: i64| at(0) + chrono::Duration::milliseconds(n);
        let us = |n: i64| at(0) + chrono::Duration::microseconds(n);
        let stored = |value: f64, n: i64| Reading {
            ts: ms(n),
            ..reading(Ph, value, 0)
        };
        history
            .insert(&[stored(0.0, 0), stored(1.0, 1), stored(2.0, 2)])
            .unwrap();

        // 0.9 ms to 1.1 ms holds the reading at 1 ms and not the one at 0.
        assert_eq!(values(&history.range(Ph, us(900), us(1100), 10).unwrap()), [1.0]);
        assert_eq!(values(&history.range(Ph, us(1), us(2000), 10).unwrap()), [1.0]);
        assert_eq!(
            values(&history.range(Ph, ms(0), us(2001), 10).unwrap()),
            [0.0, 1.0, 2.0]
        );

        let buckets = history.buckets(Ph, us(900), us(2100), 1).unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!((buckets[0].start, buckets[0].count), (ms(1), 2));
        assert!(history.buckets(Ph, us(100), us(900), 4).unwrap().is_empty());
    }

    #[test]
    fn a_reopened_file_keeps_readings_cursors_and_calibrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            let history = History::open(&path, YEAR).unwrap();
            history
                .insert(&[reading(Ph, 6.0, 0), reading(Ec, 1.4, 0)])
                .unwrap();
            history.set_cursor("seedypod", 1).unwrap();
            history.record_calibration(Ph, "mid", at(0)).unwrap();
        }
        let history = History::open(&path, YEAR).unwrap();
        assert_eq!(
            history.latest().unwrap(),
            vec![reading(Ph, 6.0, 0), reading(Ec, 1.4, 0)]
        );
        assert_eq!(history.cursor("seedypod").unwrap(), 1);
        assert_eq!(ids(&history.after(1, 10).unwrap()), [2]);
        assert_eq!(history.last_calibrated().unwrap(), HashMap::from([(Ph, at(0))]));
    }

    #[test]
    fn ids_keep_increasing_after_everything_was_pruned_and_the_file_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            let history = History::open(&path, DAY).unwrap();
            history
                .insert(&[reading(Ph, 6.0, 0), reading(Ph, 6.1, 1), reading(Ph, 6.2, 2)])
                .unwrap();
            assert_eq!(history.prune(at(0) + chrono::Duration::days(30)).unwrap(), 3);
        }
        let history = History::open(&path, DAY).unwrap();
        history.insert(&[reading(Ph, 6.3, 3)]).unwrap();
        let page = history.after(0, 10).unwrap();
        assert_eq!(ids(&page), [4]);
        assert_eq!(skipped(0, &page), 3);
    }

    #[test]
    fn a_file_history_runs_in_wal_mode_at_schema_version_one() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::open(&dir.path().join("history.db"), YEAR).unwrap();
        let conn = history.conn();
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = conn
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(
            (mode.as_str(), synchronous, version),
            ("wal", 1, MIGRATIONS.len() as i64)
        );
    }

    fn synchronous(history: &History) -> i64 {
        history
            .conn()
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap()
    }

    // That the record survives a power cut can't be shown here; this shows
    // the FULL commit is for the calibration alone.
    #[test]
    fn a_calibration_record_leaves_the_history_back_at_synchronous_normal() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::open(&dir.path().join("history.db"), YEAR).unwrap();

        history.record_calibration(Ec, "reset", at(1)).unwrap();
        assert_eq!(synchronous(&history), 1, "NORMAL again for readings");
        assert_eq!(history.calibrations(10).unwrap()[0].point, "reset");

        history.conn().execute_batch("DROP TABLE calibrations").unwrap();
        assert!(history.record_calibration(Ec, "dry", at(2)).is_err());
        assert_eq!(synchronous(&history), 1, "and after a record that failed");
    }

    fn snapshot(sensor: SensorKind, why: &str, strings: &[&str], second: i64) -> Snapshot {
        Snapshot {
            id: 0,
            sensor,
            at: at(second),
            why: why.to_owned(),
            points: 3,
            circuit: "pH".to_owned(),
            firmware: "2.14".to_owned(),
            strings: strings.iter().map(|s| (*s).to_owned()).collect(),
            record: "[]".to_owned(),
        }
    }

    #[test]
    fn snapshots_come_back_newest_first_and_one_the_same_as_the_newest_is_not_kept_twice() {
        let history = History::open_in_memory(YEAR).unwrap();
        let first = history
            .record_snapshot(&snapshot(Ph, "after:mid", &["AAAA", "BB"], 1))
            .unwrap()
            .expect("stored");
        assert_eq!(
            history
                .record_snapshot(&snapshot(Ph, "before:clear", &["AAAA", "BB"], 2))
                .unwrap(),
            None,
            "the same export as the newest"
        );
        // Another sensor's newest doesn't count, and an older state can come back.
        history
            .record_snapshot(&snapshot(Ec, "after:high", &["AAAA", "BB"], 3))
            .unwrap()
            .expect("stored");
        history
            .record_snapshot(&snapshot(Ph, "after:low", &["CCCC"], 4))
            .unwrap();
        let again = history
            .record_snapshot(&snapshot(Ph, "restored", &["AAAA", "BB"], 5))
            .unwrap()
            .expect("stored");

        let ph = history.snapshots(Ph).unwrap();
        assert_eq!(
            ph.iter().map(|s| s.why.as_str()).collect::<Vec<_>>(),
            ["restored", "after:low", "after:mid"]
        );
        assert_eq!(ph[0].id, again);
        assert_eq!(
            ph[2],
            Snapshot {
                id: first,
                ..snapshot(Ph, "after:mid", &["AAAA", "BB"], 1)
            }
        );
        assert_eq!(history.snapshot(first).unwrap().unwrap().why, "after:mid");
        assert_eq!(history.snapshot(9999).unwrap(), None);
        assert_eq!(history.snapshots(Ec).unwrap().len(), 1);
    }

    #[test]
    fn only_the_newest_snapshots_of_a_sensor_are_kept() {
        let history = History::open_in_memory(YEAR).unwrap();
        history
            .record_snapshot(&snapshot(Ec, "after:high", &["EC"], 0))
            .unwrap();
        for n in 0..SNAPSHOTS_KEPT as i64 + 5 {
            history
                .record_snapshot(&snapshot(Ph, "after:mid", &[&format!("S{n}")], n))
                .unwrap();
        }
        let ph = history.snapshots(Ph).unwrap();
        assert_eq!(ph.len(), SNAPSHOTS_KEPT);
        assert_eq!(ph.last().unwrap().strings, ["S5"], "the oldest five went");
        assert_eq!(
            history.snapshots(Ec).unwrap().len(),
            1,
            "another sensor's are left alone"
        );
        assert_eq!(synchronous(&history), 1, "NORMAL again for readings");
    }

    #[test]
    fn a_store_does_not_wait_for_a_chart_query_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::open(&dir.path().join("history.db"), YEAR).unwrap();
        history.insert(&[reading(Ph, 6.0, 0)]).unwrap();
        {
            // A long read: the read connection locked, mid-transaction.
            let reader = history.reader();
            let tx = reader.unchecked_transaction().unwrap();
            let seen: i64 = tx
                .query_row("SELECT count(*) FROM readings", [], |row| row.get(0))
                .unwrap();
            assert_eq!(seen, 1);

            history.insert(&[reading(Ph, 6.1, 1)]).unwrap();
            assert_eq!(history.latest().unwrap(), vec![reading(Ph, 6.1, 1)]);
            assert_eq!(ids(&history.after(1, 10).unwrap()), [2]);
        }
        assert_eq!(history.range(Ph, at(0), at(5), 10).unwrap().len(), 2);
        assert_eq!(history.buckets(Ph, at(0), at(5), 1).unwrap()[0].count, 2);
        assert_eq!(history.stats().unwrap().rows, 2);
    }

    #[test]
    fn the_read_connection_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::open(&dir.path().join("history.db"), YEAR).unwrap();
        assert!(history.reader().execute("DELETE FROM readings", []).is_err());
    }

    #[test]
    fn a_file_that_is_not_a_database_is_an_error_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let garbage = b"this is not an sqlite file, and it is long enough to have a header".repeat(64);
        std::fs::write(&path, &garbage).unwrap();
        let error = History::open(&path, YEAR).err().expect("garbage must not open");
        assert!(
            format!("{error:#}").contains(&path.display().to_string()),
            "{error:#}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), garbage);
    }

    #[test]
    fn a_history_from_a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        drop(History::open(&path, YEAR).unwrap());
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        let error = History::open(&path, YEAR)
            .err()
            .expect("a newer schema must not open");
        assert!(format!("{error:#}").contains("version 99"), "{error:#}");
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(History::open(&dir.path().join("absent/history.db"), YEAR).is_err());
    }
}
