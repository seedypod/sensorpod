//! What the screens show, as plain data. Building a [`View`] is the only
//! place that looks at the clock, the history or the network; drawing one
//! is a pure function of it, which is what lets the screens be tested and
//! rendered to images off the Pi.

use std::net::IpAddr;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::reading::{Quality, SensorKind};
use crate::sampler::Latest;

/// How far back the trend line goes.
pub const TREND_SPAN: Duration = Duration::from_secs(24 * 3600);
/// Points in a trend line: one per 24 minutes of [`TREND_SPAN`].
pub const TREND_POINTS: usize = 60;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    /// In the order they're configured.
    pub probes: Vec<ProbeView>,
    pub network: NetworkView,
    pub publishers: Vec<PublisherView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeView {
    pub sensor: SensorKind,
    /// The last value read, however old; `None` before the first.
    pub value: Option<f64>,
    pub status: Status,
    /// [`TREND_POINTS`] means across [`TREND_SPAN`], oldest first; `None`
    /// where there were no readings.
    pub trend: Vec<Option<f64>>,
    /// How long ago the probe was last calibrated; `None` when it never was
    /// or its calibration was cleared.
    pub calibrated: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Good,
    /// Read, but the value isn't plausible.
    Suspect,
    /// No fresh reading for longer than a few intervals; the value is this old.
    Stale(Duration),
    /// The last round failed for this probe. Carries the age of the value
    /// still shown, if there is one.
    Error(Option<Duration>),
    /// Nothing read since the daemon started.
    Waiting,
}

impl Status {
    /// Whether the value on screen can be taken as the tank's now.
    pub fn is_current(self) -> bool {
        matches!(self, Status::Good | Status::Suspect)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkView {
    pub hostname: Option<String>,
    /// The address other machines on the LAN reach the box at.
    pub address: Option<IpAddr>,
    /// The local page's port.
    pub port: u16,
}

impl NetworkView {
    /// The local page by mDNS name, e.g. `http://sensors.local`.
    pub fn name_url(&self) -> Option<String> {
        let host = self.hostname.as_deref()?;
        Some(format!("http://{host}.local{}", self.port_suffix()))
    }

    /// The local page by address, e.g. `http://192.168.1.50`.
    pub fn address_url(&self) -> Option<String> {
        Some(match self.address? {
            IpAddr::V4(v4) => format!("http://{v4}{}", self.port_suffix()),
            IpAddr::V6(v6) => format!("http://[{v6}]{}", self.port_suffix()),
        })
    }

    fn port_suffix(&self) -> String {
        match self.port {
            80 => String::new(),
            port => format!(":{port}"),
        }
    }
}

/// One publisher as the network screen shows it. Plain data so the daemon
/// can fill it from whatever the publishers report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublisherView {
    pub name: String,
    pub state: PublisherState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublisherState {
    /// Configured, but nothing has been reported about it yet.
    Unknown,
    /// Everything in the history has been delivered.
    UpToDate,
    /// Delivering, with this many readings still to send.
    Behind(u64),
    /// The last attempt failed; a few words on why.
    Failing(String),
}

/// A reading older than this many intervals is stale: one late round is
/// normal while a calibration holds the bus, three aren't.
const STALE_AFTER_INTERVALS: u32 = 3;

impl ProbeView {
    /// Where `sensor` stands at `now`, from the loop's latest round.
    pub fn build(
        sensor: SensorKind,
        latest: &Latest,
        now: DateTime<Utc>,
        interval: Duration,
        trend: Vec<Option<f64>>,
        calibrated_at: Option<DateTime<Utc>>,
    ) -> Self {
        let reading = latest.readings.get(&sensor);
        let age = reading.map(|r| since(r.ts, now));
        let status = match (reading, age) {
            _ if latest.errors.contains_key(&sensor) => Status::Error(age),
            (Some(_), Some(age)) if age > interval * STALE_AFTER_INTERVALS => Status::Stale(age),
            (Some(reading), _) if reading.quality == Quality::Suspect => Status::Suspect,
            (Some(_), _) => Status::Good,
            (None, _) => Status::Waiting,
        };
        Self {
            sensor,
            value: reading.map(|r| r.value),
            status,
            trend,
            calibrated: calibrated_at.map(|at| since(at, now)),
        }
    }
}

/// Spreads history buckets (`start`, `mean`) over the trend's slots.
/// `width` is the span of one bucket, as `History::buckets` cut them.
pub fn trend_slots(
    buckets: impl IntoIterator<Item = (DateTime<Utc>, f64)>,
    from: DateTime<Utc>,
    width: Duration,
) -> Vec<Option<f64>> {
    let mut slots = vec![None; TREND_POINTS];
    let width_ms = width.as_millis().max(1) as i64;
    for (start, mean) in buckets {
        // In whole milliseconds, as the history cut them.
        let index = (start.timestamp_millis() - from.timestamp_millis()).div_euclid(width_ms);
        if let Some(slot) = usize::try_from(index).ok().and_then(|i| slots.get_mut(i)) {
            *slot = Some(mean);
        }
    }
    slots
}

/// Time from `then` to `now`, zero if the clock stepped back in between
/// (the Pi has no RTC, so it does at the first time sync).
fn since(then: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    (now - then).to_std().unwrap_or_default()
}

/// The value as the readings screen shows it.
pub fn format_value(sensor: SensorKind, value: f64) -> String {
    if !value.is_finite() {
        return "--".to_owned();
    }
    let decimals = match sensor {
        SensorKind::WaterTemp => 1,
        _ if value.abs() >= 100.0 => 1,
        _ => 2,
    };
    format!("{value:.decimals$}")
}

/// A duration in the largest unit that keeps it to a short number:
/// `45 s`, `5 min`, `3 h`, `12 d`.
pub fn format_age(age: Duration) -> String {
    match age.as_secs() {
        s if s < 90 => format!("{s} s"),
        s if s < 90 * 60 => format!("{} min", s / 60),
        s if s < 48 * 3600 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

/// The short name a probe goes by on screen.
pub fn label(sensor: SensorKind) -> &'static str {
    match sensor {
        SensorKind::Ph => "pH",
        SensorKind::Ec => "EC",
        SensorKind::WaterTemp => "Temp",
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::reading::Reading;
    use SensorKind::{Ec, Ph};

    const MINUTE: Duration = Duration::from_secs(60);

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap()
    }

    fn latest(sensor: SensorKind, age: Duration, quality: Quality) -> Latest {
        let mut latest = Latest::default();
        let reading = Reading {
            sensor,
            value: 6.42,
            ts: now() - age,
            quality,
            flag: None,
        };
        latest.readings.insert(sensor, reading);
        latest
    }

    fn status(latest: &Latest, sensor: SensorKind) -> Status {
        ProbeView::build(sensor, latest, now(), MINUTE, Vec::new(), None).status
    }

    #[test]
    fn a_fresh_reading_is_good_or_suspect_by_its_quality() {
        assert_eq!(status(&latest(Ph, MINUTE / 2, Quality::Good), Ph), Status::Good);
        assert_eq!(
            status(&latest(Ph, MINUTE / 2, Quality::Suspect), Ph),
            Status::Suspect
        );
    }

    #[test]
    fn a_reading_goes_stale_after_three_missed_intervals() {
        assert_eq!(status(&latest(Ph, 3 * MINUTE, Quality::Good), Ph), Status::Good);
        let old = 3 * MINUTE + Duration::from_secs(1);
        assert_eq!(status(&latest(Ph, old, Quality::Good), Ph), Status::Stale(old));
        // Stale wins over suspect: the value isn't the tank's now either way.
        assert_eq!(status(&latest(Ph, old, Quality::Suspect), Ph), Status::Stale(old));
    }

    #[test]
    fn a_failing_probe_is_an_error_and_keeps_the_age_of_its_last_value() {
        let mut failing = latest(Ph, 5 * MINUTE, Quality::Good);
        failing.errors.insert(Ph, "no ACK".to_owned());
        assert_eq!(status(&failing, Ph), Status::Error(Some(5 * MINUTE)));

        let mut never_read = Latest::default();
        never_read.errors.insert(Ec, "no ACK".to_owned());
        assert_eq!(status(&never_read, Ec), Status::Error(None));
    }

    #[test]
    fn a_probe_with_no_reading_yet_is_waiting() {
        let view = ProbeView::build(
            Ec,
            &latest(Ph, MINUTE, Quality::Good),
            now(),
            MINUTE,
            Vec::new(),
            None,
        );
        assert_eq!(view.status, Status::Waiting);
        assert_eq!(view.value, None);
    }

    #[test]
    fn a_reading_from_the_future_counts_as_just_read() {
        // The clock stepped back after the reading was taken.
        let mut ahead = latest(Ph, Duration::ZERO, Quality::Good);
        ahead.readings.get_mut(&Ph).unwrap().ts = now() + chrono::Duration::hours(2);
        assert_eq!(status(&ahead, Ph), Status::Good);
    }

    #[test]
    fn calibration_age_is_measured_from_now() {
        let at = now() - chrono::Duration::days(12);
        let view = ProbeView::build(Ph, &Latest::default(), now(), MINUTE, Vec::new(), Some(at));
        assert_eq!(view.calibrated, Some(Duration::from_secs(12 * 86_400)));
    }

    #[test]
    fn buckets_fall_into_their_slots_and_gaps_stay_empty() {
        let width = TREND_SPAN / TREND_POINTS as u32;
        let from = now() - TREND_SPAN;
        let slots = trend_slots(
            [
                (from, 6.0),
                (from + width * 2, 6.2),
                (from + width * 59, 6.5),
                (from + width * 60, 9.9),
                (from - width, 9.9),
            ],
            from,
            width,
        );
        assert_eq!(slots.len(), TREND_POINTS);
        assert_eq!(slots[0], Some(6.0));
        assert_eq!(slots[1], None);
        assert_eq!(slots[2], Some(6.2));
        assert_eq!(slots[59], Some(6.5));
        assert_eq!(slots.iter().flatten().count(), 3);
    }

    #[test]
    fn values_keep_two_decimals_until_they_get_long() {
        assert_eq!(format_value(Ph, 6.4249), "6.42");
        assert_eq!(format_value(Ec, 1.413), "1.41");
        assert_eq!(format_value(Ec, 12.88), "12.88");
        assert_eq!(format_value(Ec, 123.456), "123.5");
        assert_eq!(format_value(SensorKind::WaterTemp, 21.86), "21.9");
        assert_eq!(format_value(Ph, f64::NAN), "--");
    }

    #[test]
    fn ages_read_in_the_largest_sensible_unit() {
        let age = |s| format_age(Duration::from_secs(s));
        assert_eq!(age(0), "0 s");
        assert_eq!(age(89), "89 s");
        assert_eq!(age(90), "1 min");
        assert_eq!(age(5 * 60 + 59), "5 min");
        assert_eq!(age(90 * 60), "1 h");
        assert_eq!(age(47 * 3600), "47 h");
        assert_eq!(age(48 * 3600), "2 d");
        assert_eq!(age(400 * 86_400), "400 d");
    }

    #[test]
    fn the_page_url_uses_the_mdns_name_and_drops_port_80() {
        let network = NetworkView {
            hostname: Some("sensors".to_owned()),
            address: Some("192.168.1.50".parse().unwrap()),
            port: 8080,
        };
        assert_eq!(network.name_url().unwrap(), "http://sensors.local:8080");
        assert_eq!(network.address_url().unwrap(), "http://192.168.1.50:8080");
        let on_80 = NetworkView { port: 80, ..network };
        assert_eq!(on_80.name_url().unwrap(), "http://sensors.local");
        let v6 = NetworkView {
            address: Some("fe80::1".parse().unwrap()),
            ..NetworkView::default()
        };
        assert_eq!(v6.address_url().unwrap(), "http://[fe80::1]:0");
        assert_eq!(v6.name_url(), None);
    }
}
