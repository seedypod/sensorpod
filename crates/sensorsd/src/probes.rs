//! The probes, behind one handle. A single OS thread owns the I²C bus and
//! runs every command start to finish; async callers queue a command and
//! await its reply. So the second-long waits of a read never sit on a tokio
//! worker, and a calibration from the local page can't land between another
//! command's write and its read.
//!
//! A round of readings takes the water temperature first, when an EZO-RTD is
//! configured, and sends it to the pH and EC circuits (`T,<°C>`) before
//! reading them (ADR 0005). Each reading is stamped when its circuit
//! answers. A read that fails is an error for that sensor, never a reading;
//! the driver has already waited once more on a circuit that was still
//! processing, and nothing here retries beyond that: the next round is the
//! retry.
//!
//! A reading is `suspect`, rather than `good`, when any of these holds:
//!
//! - its value is outside what the probe can measure: pH outside 0–14, EC
//!   below 0 or above 200 mS/cm (the K 1.0 probe's range), temperature
//!   outside −126 to 1254 °C (the EZO-RTD's; it answers −1023 with no probe);
//! - an RTD is configured but this pH or EC read went uncompensated: the
//!   temperature read failed or was out of range, or the circuit refused it;
//! - the system clock isn't synchronised yet, so the timestamp can't be
//!   trusted (the Pi has no RTC and the daemon doesn't wait for the network).

use std::path::PathBuf;
use std::sync::mpsc;

use chrono::{DateTime, Utc};
use ezo::{CalPoint, Delay, Ezo, EzoError, I2cBus};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::config::ProbeConfig;
use crate::reading::{Quality, Reading, SensorKind};

/// The K 1.0 conductivity probe's upper limit, in mS/cm.
const EC_MAX: f64 = 200.0;
/// The EZO-RTD's range, in °C.
const RTD_RANGE: std::ops::RangeInclusive<f64> = -126.0..=1254.0;

/// Where timestamps come from; tests pass a closure.
pub trait Clock: Send {
    fn now(&self) -> DateTime<Utc>;
}

impl<F: Fn() -> DateTime<Utc> + Send> Clock for F {
    fn now(&self) -> DateTime<Utc> {
        self()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Whether the system clock has been set from the network since boot.
pub trait TimeSync: Send {
    fn synchronized(&self) -> bool;
}

impl<F: Fn() -> bool + Send> TimeSync for F {
    fn synchronized(&self) -> bool {
        self()
    }
}

/// systemd-timesyncd's answer: it creates `synchronized` in its runtime
/// directory at the first sync after boot. Where that directory doesn't
/// exist (no systemd, another NTP client, a laptop) there's nothing to go
/// on, and the clock is taken as fine.
#[derive(Debug, Clone)]
pub struct Timesyncd {
    dir: PathBuf,
}

impl Timesyncd {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
}

impl Default for Timesyncd {
    fn default() -> Self {
        Self::at("/run/systemd/timesync")
    }
}

impl TimeSync for Timesyncd {
    fn synchronized(&self) -> bool {
        !self.dir.is_dir() || self.dir.join("synchronized").exists()
    }
}

/// Why a probe command failed. Every variant names its sensor, and the
/// message leaves it out so callers can key by [`ProbeError::sensor`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ProbeError {
    #[error("no {} probe is configured", .0.as_str())]
    NotConfigured(SensorKind),
    /// The circuit or the bus; a refused calibration point is
    /// [`EzoError::Calibration`] in here.
    #[error("{source}")]
    Ezo {
        sensor: SensorKind,
        #[source]
        source: EzoError,
    },
    /// The bus thread is gone; nothing will be read until a restart.
    #[error("the probe thread has stopped")]
    Stopped(SensorKind),
}

impl ProbeError {
    pub fn sensor(&self) -> SensorKind {
        match self {
            ProbeError::NotConfigured(sensor) | ProbeError::Stopped(sensor) => *sensor,
            ProbeError::Ezo { sensor, .. } => *sensor,
        }
    }
}

/// The pH probe's response against an ideal one (`Slope,?`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PhSlope {
    pub acid_pct: f64,
    pub base_pct: f64,
    /// Offset at the zero point, in mV; older firmware leaves it out.
    pub zero_mv: Option<f64>,
}

/// What a circuit holds of its calibration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CalStatus {
    pub sensor: SensorKind,
    /// Calibration points stored on the circuit (`Cal,?`).
    pub points: u8,
    /// pH only, and `None` from firmware without `Slope,?`.
    pub slope: Option<PhSlope>,
}

type Reply<T> = oneshot::Sender<T>;

enum Command {
    ReadAll(Reply<Vec<Result<Reading, ProbeError>>>),
    ReadOne(SensorKind, Reply<Result<Reading, ProbeError>>),
    Calibrate(SensorKind, CalPoint, Reply<Result<CalStatus, ProbeError>>),
    CalStatus(SensorKind, Reply<Result<CalStatus, ProbeError>>),
    Check(Reply<Vec<(SensorKind, Result<String, ProbeError>)>>),
}

/// The way to the probes. Clones share the one bus thread, which ends when
/// the last of them is dropped.
#[derive(Clone)]
pub struct ProbeHandle {
    tx: mpsc::Sender<Command>,
    sensors: std::sync::Arc<[SensorKind]>,
}

impl ProbeHandle {
    /// Start the bus thread with the system clock and timesyncd's marker.
    pub fn spawn<B, D>(bus: B, delay: D, probes: &[ProbeConfig]) -> Self
    where
        B: I2cBus + 'static,
        D: Delay + 'static,
    {
        Self::spawn_with(bus, delay, probes, SystemClock, Timesyncd::default())
    }

    pub fn spawn_with<B, D>(
        bus: B,
        delay: D,
        probes: &[ProbeConfig],
        clock: impl Clock + 'static,
        time_sync: impl TimeSync + 'static,
    ) -> Self
    where
        B: I2cBus + 'static,
        D: Delay + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let mut worker = Worker {
            bus,
            delay,
            probes: probes.to_vec(),
            clock,
            time_sync,
        };
        std::thread::Builder::new()
            .name("probes".into())
            .spawn(move || {
                while let Ok(command) = rx.recv() {
                    worker.run(command);
                }
            })
            .expect("spawn the probe thread");
        Self {
            tx,
            sensors: probes.iter().map(|p| p.sensor).collect(),
        }
    }

    /// The configured sensors, in the config's order.
    pub fn sensors(&self) -> &[SensorKind] {
        &self.sensors
    }

    async fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(command(tx)).ok()?;
        rx.await.ok()
    }

    /// One round: a reading or an error per configured probe, in the
    /// config's order. See the module doc for order on the bus and quality.
    pub async fn read_all(&self) -> Vec<Result<Reading, ProbeError>> {
        match self.request(Command::ReadAll).await {
            Some(results) => results,
            None => self
                .sensors
                .iter()
                .map(|&s| Err(ProbeError::Stopped(s)))
                .collect(),
        }
    }

    /// One reading from one probe, now: what a person watches settle while
    /// calibrating. Only that circuit is touched; no temperature is sent, so
    /// the circuit compensates with whatever the last round left it.
    pub async fn read_one(&self, sensor: SensorKind) -> Result<Reading, ProbeError> {
        self.request(|reply| Command::ReadOne(sensor, reply))
            .await
            .unwrap_or(Err(ProbeError::Stopped(sensor)))
    }

    /// Store a calibration point on the sensor's circuit and return what the
    /// circuit then holds. A point the circuit doesn't have, or an
    /// implausible reference, is refused before anything is sent.
    pub async fn calibrate(&self, sensor: SensorKind, point: CalPoint) -> Result<CalStatus, ProbeError> {
        self.request(|reply| Command::Calibrate(sensor, point, reply))
            .await
            .unwrap_or(Err(ProbeError::Stopped(sensor)))
    }

    pub async fn cal_status(&self, sensor: SensorKind) -> Result<CalStatus, ProbeError> {
        self.request(|reply| Command::CalStatus(sensor, reply))
            .await
            .unwrap_or(Err(ProbeError::Stopped(sensor)))
    }

    /// Ask each circuit what it is (`i`), without taking a reading: its
    /// reply, e.g. `?i,pH,2.14`, or why it isn't the circuit the config says.
    pub async fn check(&self) -> Vec<(SensorKind, Result<String, ProbeError>)> {
        match self.request(Command::Check).await {
            Some(results) => results,
            None => self
                .sensors
                .iter()
                .map(|&s| (s, Err(ProbeError::Stopped(s))))
                .collect(),
        }
    }
}

struct Worker<B, D, C, T> {
    bus: B,
    delay: D,
    probes: Vec<ProbeConfig>,
    clock: C,
    time_sync: T,
}

impl<B: I2cBus, D: Delay, C: Clock, T: TimeSync> Worker<B, D, C, T> {
    /// A dropped caller has stopped waiting; its reply has nowhere to go.
    fn run(&mut self, command: Command) {
        match command {
            Command::ReadAll(reply) => drop(reply.send(self.read_all())),
            Command::ReadOne(sensor, reply) => drop(reply.send(self.read_one(sensor))),
            Command::Calibrate(sensor, point, reply) => drop(reply.send(self.calibrate(sensor, point))),
            Command::CalStatus(sensor, reply) => drop(reply.send(self.cal_status(sensor))),
            Command::Check(reply) => drop(reply.send(self.check())),
        }
    }

    fn ezo(&mut self, probe: ProbeConfig) -> Ezo<&mut B, &mut D> {
        Ezo::new(
            &mut self.bus,
            &mut self.delay,
            ProbeConfig::circuit(probe.sensor),
            probe.address,
        )
    }

    fn configured(&self, sensor: SensorKind) -> Result<ProbeConfig, ProbeError> {
        self.probes
            .iter()
            .copied()
            .find(|p| p.sensor == sensor)
            .ok_or(ProbeError::NotConfigured(sensor))
    }

    fn read_all(&mut self) -> Vec<Result<Reading, ProbeError>> {
        let clock_synced = self.time_sync.synchronized();
        let probes = self.probes.clone();
        let rtd = probes.iter().position(|p| p.sensor == SensorKind::WaterTemp);
        let mut results: Vec<Option<Result<Reading, ProbeError>>> = vec![None; probes.len()];

        let mut temperature = None;
        if let Some(i) = rtd {
            let read = self.read(probes[i], true, clock_synced);
            temperature = read
                .as_ref()
                .ok()
                .map(|r| r.value)
                .filter(|t| RTD_RANGE.contains(t));
            results[i] = Some(read);
        }

        for (i, &probe) in probes.iter().enumerate() {
            if Some(i) == rtd {
                continue;
            }
            let compensated = match (rtd, temperature) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(_), Some(celsius)) => match self.ezo(probe).set_temperature_compensation(celsius) {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::debug!(sensor = probe.sensor.as_str(), error = %e, "temperature compensation refused");
                        false
                    }
                },
            };
            results[i] = Some(self.read(probe, compensated, clock_synced));
        }
        results.into_iter().flatten().collect()
    }

    fn read_one(&mut self, sensor: SensorKind) -> Result<Reading, ProbeError> {
        let probe = self.configured(sensor)?;
        let clock_synced = self.time_sync.synchronized();
        self.read(probe, true, clock_synced)
    }

    fn read(
        &mut self,
        probe: ProbeConfig,
        compensated: bool,
        clock_synced: bool,
    ) -> Result<Reading, ProbeError> {
        let sensor = probe.sensor;
        let value = self
            .ezo(probe)
            .read()
            .map_err(|source| ProbeError::Ezo { sensor, source })?;
        Ok(Reading {
            sensor,
            value,
            ts: self.clock.now(),
            quality: quality(sensor, value, compensated, clock_synced),
        })
    }

    fn calibrate(&mut self, sensor: SensorKind, point: CalPoint) -> Result<CalStatus, ProbeError> {
        let probe = self.configured(sensor)?;
        self.ezo(probe)
            .calibrate(point)
            .map_err(|source| ProbeError::Ezo { sensor, source })?;
        self.cal_status(sensor)
    }

    fn cal_status(&mut self, sensor: SensorKind) -> Result<CalStatus, ProbeError> {
        let probe = self.configured(sensor)?;
        let failed = |source| ProbeError::Ezo { sensor, source };
        let mut ezo = self.ezo(probe);
        let points = ezo.calibration_points().map_err(failed)?;
        let slope = match sensor {
            SensorKind::Ph => match ezo.slope() {
                Ok(s) => Some(PhSlope {
                    acid_pct: s.acid_pct,
                    base_pct: s.base_pct,
                    zero_mv: s.zero_mv,
                }),
                Err(EzoError::Syntax) => None,
                Err(e) => return Err(failed(e)),
            },
            _ => None,
        };
        Ok(CalStatus {
            sensor,
            points,
            slope,
        })
    }

    fn check(&mut self) -> Vec<(SensorKind, Result<String, ProbeError>)> {
        let probes = self.probes.clone();
        probes
            .into_iter()
            .map(|probe| {
                let sensor = probe.sensor;
                let info = self
                    .ezo(probe)
                    .probe()
                    .map_err(|source| ProbeError::Ezo { sensor, source });
                (sensor, info)
            })
            .collect()
    }
}

/// The rules in the module doc.
fn quality(sensor: SensorKind, value: f64, compensated: bool, clock_synced: bool) -> Quality {
    let in_range = match sensor {
        SensorKind::Ph => (0.0..=14.0).contains(&value),
        SensorKind::Ec => (0.0..=EC_MAX).contains(&value),
        SensorKind::WaterTemp => RTD_RANGE.contains(&value),
    };
    if in_range && compensated && clock_synced {
        Quality::Good
    } else {
        Quality::Suspect
    }
}

/// What this module's tests and the reading loop's share.
#[cfg(test)]
pub(crate) mod testing {
    use std::time::Duration;

    use chrono::TimeZone;
    use ezo::fake::{FakeBus, Timing};
    use ezo::EzoKind;

    use super::*;

    pub const PH: u16 = 0x63;
    pub const EC: u16 = 0x64;
    pub const RTD: u16 = 0x66;

    pub fn start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 8, 0, 0).unwrap()
    }

    pub fn probe_configs(sensors: &[SensorKind]) -> Vec<ProbeConfig> {
        sensors
            .iter()
            .map(|&sensor| ProbeConfig {
                sensor,
                address: ProbeConfig::circuit(sensor).default_addr(),
            })
            .collect()
    }

    /// A bus with a circuit per sensor, on a clock only the driver's waits move.
    pub fn fake_bus(sensors: &[SensorKind]) -> FakeBus {
        sensors.iter().map(|&s| ProbeConfig::circuit(s)).fold(
            FakeBus::new().with_timing(Timing::Manual),
            |bus, kind: EzoKind| bus.with_circuit(kind, kind.default_addr()),
        )
    }

    /// Wall time as the bus has lived it: `start()` plus every wait the driver asked for.
    pub fn bus_clock(bus: &FakeBus) -> impl Clock + 'static {
        let bus = bus.clone();
        move || start() + bus.sleeps().into_iter().sum::<Duration>()
    }

    pub fn handle(bus: &FakeBus, sensors: &[SensorKind]) -> ProbeHandle {
        ProbeHandle::spawn_with(
            bus.clone(),
            bus.delay(),
            &probe_configs(sensors),
            bus_clock(bus),
            || true,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use ezo::fake::{FakeBus, Fault};
    use serde_json::json;

    use super::testing::*;
    use super::*;
    use SensorKind::{Ec, Ph, WaterTemp};

    const BOX: [SensorKind; 2] = [Ph, Ec];
    const WITH_RTD: [SensorKind; 3] = [Ph, Ec, WaterTemp];

    fn commands(bus: &FakeBus) -> Vec<(u16, String)> {
        bus.commands()
    }

    fn sent(addr: u16, cmd: &str) -> (u16, String) {
        (addr, cmd.to_owned())
    }

    fn qualities(results: &[Result<Reading, ProbeError>]) -> Vec<Option<Quality>> {
        results
            .iter()
            .map(|r| r.as_ref().ok().map(|r| r.quality))
            .collect()
    }

    #[tokio::test]
    async fn a_round_reads_each_probe_in_canonical_units_stamped_as_it_answers() {
        let bus = fake_bus(&BOX);
        bus.set_value(PH, 6.2);
        bus.set_value(EC, 1413.0);
        let probes = handle(&bus, &BOX);

        let round = probes.read_all().await;
        assert_eq!(
            round,
            [
                Ok(Reading {
                    sensor: Ph,
                    value: 6.2,
                    ts: start() + Duration::from_millis(900),
                    quality: Quality::Good
                }),
                Ok(Reading {
                    sensor: Ec,
                    value: 1.413,
                    ts: start() + Duration::from_millis(1800),
                    quality: Quality::Good
                }),
            ]
        );
        assert_eq!(commands(&bus), [sent(PH, "R"), sent(EC, "R")]);
        assert_eq!(probes.sensors(), BOX);
    }

    #[tokio::test]
    async fn the_water_temperature_is_read_first_and_sent_to_ph_and_ec() {
        let bus = fake_bus(&WITH_RTD);
        bus.set_value(RTD, 21.37);
        let probes = handle(&bus, &WITH_RTD);

        let round = probes.read_all().await;
        assert_eq!(
            commands(&bus),
            [
                sent(RTD, "R"),
                sent(PH, "T,21.4"),
                sent(PH, "R"),
                sent(EC, "T,21.4"),
                sent(EC, "R"),
            ]
        );
        assert_eq!(bus.temperature(PH), 21.4);
        assert_eq!(bus.temperature(EC), 21.4);
        // Results stay in the config's order whatever the order on the bus.
        let sensors: Vec<_> = round.iter().map(|r| r.as_ref().unwrap().sensor).collect();
        assert_eq!(sensors, WITH_RTD);
        assert_eq!(qualities(&round), [Some(Quality::Good); 3]);
        let temp = round[2].as_ref().unwrap();
        assert_eq!(temp.value, 21.37);
        assert!(temp.ts < round[0].as_ref().unwrap().ts);
    }

    #[tokio::test]
    async fn without_a_temperature_ph_and_ec_are_still_read_but_suspect() {
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);

        bus.set_offline(RTD, true);
        let round = probes.read_all().await;
        assert_eq!(
            qualities(&round),
            [Some(Quality::Suspect), Some(Quality::Suspect), None]
        );
        let failed = round[2].as_ref().unwrap_err();
        assert_eq!(failed.sensor(), WaterTemp);
        assert!(matches!(
            failed,
            ProbeError::Ezo {
                source: EzoError::Bus(_),
                ..
            }
        ));
        assert_eq!(commands(&bus), [sent(PH, "R"), sent(EC, "R")]);

        bus.set_offline(RTD, false);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 3]);
    }

    #[tokio::test]
    async fn an_impossible_temperature_is_not_sent_on() {
        let bus = fake_bus(&WITH_RTD);
        // What the EZO-RTD answers with no probe attached.
        bus.set_value(RTD, -1023.0);
        let probes = handle(&bus, &WITH_RTD);

        let round = probes.read_all().await;
        assert_eq!(qualities(&round), [Some(Quality::Suspect); 3]);
        assert_eq!(commands(&bus), [sent(RTD, "R"), sent(PH, "R"), sent(EC, "R")]);
        assert_eq!(bus.temperature(PH), 25.0);
    }

    #[tokio::test]
    async fn a_circuit_that_refuses_the_temperature_reads_suspect_on_its_own() {
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);

        // Used up by the reply to pH's `T,21.0`.
        bus.fail_next(PH, Fault::Syntax);
        let round = probes.read_all().await;
        assert_eq!(
            qualities(&round),
            [Some(Quality::Suspect), Some(Quality::Good), Some(Quality::Good)]
        );
    }

    #[tokio::test]
    async fn values_a_probe_cannot_measure_are_suspect() {
        for (sensor, addr, raw, good) in [
            (Ph, PH, 0.0, true),
            (Ph, PH, 14.0, true),
            (Ph, PH, 14.2, false),
            (Ph, PH, -0.5, false),
            (Ec, EC, 0.0, true),
            (Ec, EC, 200_000.0, true),
            (Ec, EC, 200_500.0, false),
            (Ec, EC, -3.0, false),
            (WaterTemp, RTD, -126.0, true),
            (WaterTemp, RTD, 1254.0, true),
            (WaterTemp, RTD, 1300.0, false),
            (WaterTemp, RTD, -1023.0, false),
        ] {
            let bus = fake_bus(&[sensor]);
            bus.set_value(addr, raw);
            let round = handle(&bus, &[sensor]).read_all().await;
            let want = if good { Quality::Good } else { Quality::Suspect };
            assert_eq!(round[0].as_ref().unwrap().quality, want, "{sensor:?} {raw}");
        }
    }

    #[tokio::test]
    async fn readings_are_suspect_until_the_clock_is_synchronised() {
        let bus = fake_bus(&BOX);
        let synced = Arc::new(AtomicBool::new(false));
        let flag = synced.clone();
        let probes = ProbeHandle::spawn_with(
            bus.clone(),
            bus.delay(),
            &probe_configs(&BOX),
            bus_clock(&bus),
            move || flag.load(Ordering::SeqCst),
        );

        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Suspect); 2]);
        synced.store(true, Ordering::SeqCst);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 2]);
    }

    #[test]
    fn timesyncd_is_believed_only_where_it_runs() {
        let dir = std::env::temp_dir().join(format!("sensorsd-timesync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let timesyncd = Timesyncd::at(&dir);

        assert!(timesyncd.synchronized(), "no timesyncd: nothing to go on");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(
            !timesyncd.synchronized(),
            "timesyncd running, not yet synchronised"
        );
        std::fs::write(dir.join("synchronized"), "").unwrap();
        assert!(timesyncd.synchronized());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_failed_read_is_an_error_for_that_sensor_and_the_others_still_read() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        // Still processing after the driver's one extra wait.
        bus.fail_next(PH, Fault::Busy);
        bus.fail_next(PH, Fault::Busy);
        let round = probes.read_all().await;
        assert_eq!(
            round[0],
            Err(ProbeError::Ezo {
                sensor: Ph,
                source: EzoError::StillProcessing
            })
        );
        assert_eq!(
            round[0].as_ref().unwrap_err().to_string(),
            "EZO: still processing"
        );
        assert_eq!(round[1].as_ref().unwrap().sensor, Ec);

        // Busy once is the driver's to absorb.
        bus.fail_next(PH, Fault::Busy);
        assert!(probes.read_all().await.iter().all(Result::is_ok));

        bus.fail_next(EC, Fault::Text("nonsense".into()));
        let round = probes.read_all().await;
        assert!(round[0].is_ok());
        assert!(matches!(
            round[1],
            Err(ProbeError::Ezo {
                sensor: Ec,
                source: EzoError::Malformed(_)
            })
        ));
    }

    #[tokio::test]
    async fn reading_one_probe_touches_only_its_circuit() {
        let bus = fake_bus(&WITH_RTD);
        bus.set_value(EC, 12_880.0);
        let probes = handle(&bus, &WITH_RTD);

        let reading = probes.read_one(Ec).await.unwrap();
        assert_eq!(
            reading,
            Reading {
                sensor: Ec,
                value: 12.88,
                ts: start() + Duration::from_millis(900),
                quality: Quality::Good
            }
        );
        // No temperature goes out: calibration wants the circuit left alone.
        assert_eq!(commands(&bus), [sent(EC, "R")]);

        bus.set_offline(EC, true);
        assert!(matches!(
            probes.read_one(Ec).await,
            Err(ProbeError::Ezo {
                sensor: Ec,
                source: EzoError::Bus(_)
            })
        ));
        let none = handle(&bus, &BOX).read_one(WaterTemp).await;
        assert_eq!(none, Err(ProbeError::NotConfigured(WaterTemp)));
    }

    #[tokio::test]
    async fn calibrating_through_the_handle_changes_what_the_circuit_holds() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        let fresh = probes.cal_status(Ph).await.unwrap();
        assert_eq!(fresh.points, 0);
        assert_eq!(
            fresh.slope,
            Some(PhSlope {
                acid_pct: 100.0,
                base_pct: 100.0,
                zero_mv: Some(0.0)
            })
        );

        assert_eq!(
            probes.calibrate(Ph, CalPoint::PhMid(7.0)).await.unwrap().points,
            1
        );
        assert_eq!(
            probes.calibrate(Ph, CalPoint::PhLow(4.0)).await.unwrap().points,
            2
        );
        assert_eq!(
            probes.calibrate(Ph, CalPoint::PhHigh(10.0)).await.unwrap().points,
            3
        );
        assert_eq!(probes.cal_status(Ph).await.unwrap().points, 3);
        assert_eq!(bus.calibration_points(PH), 3);
        assert!(commands(&bus).contains(&sent(PH, "Cal,mid,7.00")));

        assert_eq!(probes.calibrate(Ec, CalPoint::EcDry).await.unwrap().points, 0);
        assert_eq!(
            probes.calibrate(Ec, CalPoint::EcLow(12.88)).await.unwrap().points,
            0
        );
        let ec = probes.calibrate(Ec, CalPoint::EcHigh(80.0)).await.unwrap();
        assert_eq!(
            ec,
            CalStatus {
                sensor: Ec,
                points: 2,
                slope: None
            }
        );
        assert!(commands(&bus).contains(&sent(EC, "Cal,low,12880")));

        assert_eq!(probes.calibrate(Ph, CalPoint::Clear).await.unwrap().points, 0);
        assert_eq!(probes.cal_status(Ec).await.unwrap().points, 2);
    }

    #[tokio::test]
    async fn a_point_the_circuit_does_not_have_is_refused_before_the_bus() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        for (sensor, point) in [
            (Ph, CalPoint::EcDry),
            (Ec, CalPoint::PhMid(7.0)),
            (Ph, CalPoint::PhMid(15.0)),
            (Ec, CalPoint::EcLow(0.0)),
        ] {
            let refused = probes.calibrate(sensor, point).await.unwrap_err();
            assert!(
                matches!(
                    refused,
                    ProbeError::Ezo {
                        source: EzoError::Calibration(_),
                        ..
                    }
                ),
                "{refused:?}"
            );
            assert_eq!(refused.sensor(), sensor);
        }
        assert!(commands(&bus).is_empty());
    }

    #[tokio::test]
    async fn a_sensor_without_a_probe_says_so() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        let missing = probes.cal_status(WaterTemp).await.unwrap_err();
        assert_eq!(missing, ProbeError::NotConfigured(WaterTemp));
        assert_eq!(missing.to_string(), "no water_temp probe is configured");
        assert_eq!(
            probes.calibrate(WaterTemp, CalPoint::Clear).await,
            Err(ProbeError::NotConfigured(WaterTemp))
        );
        assert!(commands(&bus).is_empty());
    }

    #[tokio::test]
    async fn a_failed_calibration_reports_the_circuit_error() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        bus.set_offline(PH, true);
        assert!(matches!(
            probes.calibrate(Ph, CalPoint::PhMid(7.0)).await,
            Err(ProbeError::Ezo {
                sensor: Ph,
                source: EzoError::Bus(_)
            })
        ));
        bus.set_offline(PH, false);
        assert_eq!(bus.calibration_points(PH), 0);
    }

    #[tokio::test]
    async fn firmware_without_slope_still_reports_its_points() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        // `Cal,?` answers, then `Slope,?` is a syntax error.
        bus.fail_next(PH, Fault::Text("?Cal,2".into()));
        bus.fail_next(PH, Fault::Syntax);
        assert_eq!(
            probes.cal_status(Ph).await,
            Ok(CalStatus {
                sensor: Ph,
                points: 2,
                slope: None
            })
        );
    }

    #[tokio::test]
    async fn check_names_each_circuit_or_what_is_wrong_with_it() {
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);
        assert_eq!(
            probes.check().await,
            [
                (Ph, Ok("?i,pH,2.14".to_owned())),
                (Ec, Ok("?i,EC, 2.16".to_owned())),
                (WaterTemp, Ok("?i,RTD,2.11".to_owned())),
            ]
        );
        assert!(
            commands(&bus).iter().all(|(_, c)| c == "i"),
            "a check takes no readings"
        );

        bus.set_offline(EC, true);
        let checked = probes.check().await;
        assert!(checked[0].1.is_ok());
        assert!(matches!(
            checked[1],
            (
                Ec,
                Err(ProbeError::Ezo {
                    source: EzoError::Bus(_),
                    ..
                })
            )
        ));

        // The pH probe configured at the address the RTD circuit answers on.
        let swapped = ProbeHandle::spawn_with(
            bus.clone(),
            bus.delay(),
            &[ProbeConfig {
                sensor: Ph,
                address: RTD,
            }],
            bus_clock(&bus),
            || true,
        );
        let checked = swapped.check().await;
        assert!(matches!(
            checked[0],
            (
                Ph,
                Err(ProbeError::Ezo {
                    source: EzoError::WrongCircuit { .. },
                    ..
                })
            )
        ));
    }

    #[tokio::test]
    async fn commands_from_different_callers_never_interleave_on_the_bus() {
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);

        let (round, calibrated, status) = tokio::join!(
            probes.read_all(),
            probes.calibrate(Ph, CalPoint::PhMid(7.0)),
            probes.cal_status(Ph),
        );
        assert!(round.iter().all(Result::is_ok));
        assert_eq!(calibrated.unwrap().points, 1);
        assert_eq!(status.unwrap().points, 1);
        let log: Vec<String> = commands(&bus).into_iter().map(|(_, c)| c).collect();
        assert_eq!(
            log,
            [
                "R",
                "T,21.0",
                "R",
                "T,21.0",
                "R",
                "Cal,mid,7.00",
                "Cal,?",
                "Slope,?",
                "Cal,?",
                "Slope,?"
            ]
        );
    }

    #[test]
    fn calibration_status_serialises_for_the_api() {
        let status = CalStatus {
            sensor: Ph,
            points: 3,
            slope: Some(PhSlope {
                acid_pct: 99.7,
                base_pct: 100.3,
                zero_mv: None,
            }),
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({"sensor": "ph", "points": 3, "slope": {"acid_pct": 99.7, "base_pct": 100.3, "zero_mv": null}})
        );
    }
}
