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
//! **First contact.** A round doesn't read a circuit it hasn't made sure of:
//! it asks what the circuit is (`i`), then sets what a reading depends on and
//! the circuit keeps across power cuts, °C on the RTD (`S,c`) and the
//! conductivity output on the EC circuit (`O,EC,1`), and reads back the EC
//! probe's cell constant (`K,?`), which is only logged when it isn't 1.0. A
//! circuit that turns out to be another kind, or refuses its setting, is an
//! error for that sensor every round until it passes, and until then a live
//! read or a calibration of it is refused too. A read error puts a circuit
//! back to unknown, since what was unplugged may have been swapped, and the
//! next round makes sure of it again. The extra commands are 300 ms each and
//! happen only then, so a first round is up to 1.8 s longer than the rest.
//!
//! A reading is `suspect`, rather than `good`, when any of these holds:
//!
//! - its value is outside what the probe can measure: pH outside 0–14, EC
//!   below 0 or above 200 mS/cm (the K 1.0 probe's range), temperature
//!   outside −126 to 1254 °C (the EZO-RTD's; it answers −1023 with no probe);
//! - an RTD is configured but this pH or EC read went uncompensated: the
//!   temperature read failed or was out of range, or the circuit refused it;
//! - the system clock isn't synchronised yet, so the timestamp can't be
//!   trusted (the Pi has no RTC and the daemon doesn't wait for the network);
//! - a person is reading or calibrating that probe on its own: it is likely
//!   sitting in a buffer or drying on the bench, not in the reservoir. That
//!   lasts until they say they are done ([`ProbeHandle::release`]) or, if
//!   they never do, [`HANDLED_FOR`] after the last such read. Such readings
//!   stay in the box's history and are kept from consumers that act on
//!   them. A temperature probe being handled isn't used for compensation
//!   either.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use ezo::{CalPoint, Delay, Ezo, EzoError, I2cBus};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::config::ProbeConfig;
use crate::reading::{Flag, Quality, Reading, SensorKind};

/// The K 1.0 conductivity probe's upper limit, in mS/cm.
const EC_MAX: f64 = 200.0;
/// The EZO-RTD's range, in °C.
const RTD_RANGE: std::ops::RangeInclusive<f64> = -126.0..=1254.0;
/// How long after the last live read or calibration step a probe's readings
/// stay `suspect` when nobody says the session is over: a wizard whose page
/// was closed, or whose phone fell asleep, ends by itself this long after
/// its last look at the probe.
pub const HANDLED_FOR: Duration = Duration::from_secs(120);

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

/// The kernel's answer on Linux: its clock discipline keeps `STA_UNSYNC` set
/// from boot until an NTP client (timesyncd, chrony, ntpd) has set the time,
/// which is what `timedatectl` shows as "System clock synchronized". Reading
/// it needs no privilege, but a sandbox can refuse the call (`adjtimex`, which
/// libc makes as `clock_adjtime`): systemd's `ProtectClock=` does, and a
/// `SystemCallFilter=` without those two kills the process outright, so
/// `packaging/sensorsd.service` allows them. If the kernel can't be asked,
/// that is logged once and the clock is taken as not synchronised: a
/// timestamp nobody can vouch for mustn't go out as good, and readings that
/// are all `suspect` are noticed where wrong dates in a consumer are not.
/// Other systems have no such flag and the clock is taken as fine.
#[derive(Debug, Default, Clone, Copy)]
pub struct KernelTimeSync;

impl TimeSync for KernelTimeSync {
    #[cfg(target_os = "linux")]
    fn synchronized(&self) -> bool {
        // SAFETY: `timex` is plain integers, so all zeroes is a valid value,
        // and with `modes` 0 the call only fills the struct in.
        let status = unsafe {
            let mut timex: libc::timex = std::mem::zeroed();
            if libc::adjtimex(&mut timex) < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(timex.status)
            }
        };
        synchronized_by(status.map(|status| status & libc::STA_UNSYNC == 0))
    }

    #[cfg(not(target_os = "linux"))]
    fn synchronized(&self) -> bool {
        true
    }
}

/// The kernel's answer, or "no" (said once in the log) when it wouldn't give one.
#[cfg(any(target_os = "linux", test))]
fn synchronized_by(answer: std::io::Result<bool>) -> bool {
    answer.unwrap_or_else(|error| {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            tracing::warn!(
                %error,
                "can't ask the kernel whether the clock is synchronised (adjtimex), so readings stay suspect; \
                 a sandbox may be refusing the call: systemd's ProtectClock=, or a SystemCallFilter= \
                 without adjtimex and clock_adjtime"
            );
        });
        false
    })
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

/// A circuit's calibration as it gives it for safekeeping.
#[derive(Debug, Clone, PartialEq)]
pub struct Exported {
    pub sensor: SensorKind,
    /// How the circuit names itself: `pH`, `EC`.
    pub circuit: String,
    /// Its firmware version, as it gives it.
    pub firmware: String,
    /// Calibration points stored on the circuit (`Cal,?`).
    pub points: u8,
    /// The export, in the order an import takes it.
    pub strings: Vec<String>,
}

type Reply<T> = oneshot::Sender<T>;

enum Command {
    ReadAll(Reply<Vec<Result<Reading, ProbeError>>>),
    ReadOne(SensorKind, Reply<Result<Reading, ProbeError>>),
    Calibrate(SensorKind, CalPoint, Reply<Result<CalStatus, ProbeError>>),
    CalStatus(SensorKind, Reply<Result<CalStatus, ProbeError>>),
    Export(SensorKind, Reply<Result<Exported, ProbeError>>),
    Import(SensorKind, Vec<String>, Reply<Result<CalStatus, ProbeError>>),
    Check(Reply<Vec<(SensorKind, Result<String, ProbeError>)>>),
    Release(SensorKind, Reply<Result<(), ProbeError>>),
}

/// The way to the probes. Clones share the one bus thread, which ends when
/// the last of them is dropped.
#[derive(Clone)]
pub struct ProbeHandle {
    tx: mpsc::Sender<Command>,
    sensors: std::sync::Arc<[SensorKind]>,
}

impl ProbeHandle {
    /// Start the bus thread with the system clock and the kernel's word on it.
    pub fn spawn<B, D>(bus: B, delay: D, probes: &[ProbeConfig]) -> Self
    where
        B: I2cBus + 'static,
        D: Delay + 'static,
    {
        Self::spawn_with(bus, delay, probes, SystemClock, KernelTimeSync)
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
            circuits: HashMap::new(),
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
    /// the circuit compensates with whatever the last round left it, and the
    /// reading's quality says whether that round's compensation went through.
    pub async fn read_one(&self, sensor: SensorKind) -> Result<Reading, ProbeError> {
        self.request(|reply| Command::ReadOne(sensor, reply))
            .await
            .unwrap_or(Err(ProbeError::Stopped(sensor)))
    }

    /// The person is done with `sensor`'s probe and it is back in the water:
    /// its readings are no longer doubted for having been handled. Nothing
    /// goes to the bus.
    pub async fn release(&self, sensor: SensorKind) -> Result<(), ProbeError> {
        self.request(|reply| Command::Release(sensor, reply))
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

    /// Read the calibration off the sensor's circuit as its export strings,
    /// with what the circuit says it is. A dozen short commands, run back to
    /// back: a round of readings queued behind them waits a few seconds.
    pub async fn export(&self, sensor: SensorKind) -> Result<Exported, ProbeError> {
        self.request(|reply| Command::Export(sensor, reply))
            .await
            .unwrap_or(Err(ProbeError::Stopped(sensor)))
    }

    /// Put an export back on the sensor's circuit, replacing its calibration,
    /// and return what the circuit holds once it has restarted. Strings that
    /// can't be an export are refused before anything is sent.
    pub async fn import(&self, sensor: SensorKind, strings: Vec<String>) -> Result<CalStatus, ProbeError> {
        self.request(|reply| Command::Import(sensor, strings, reply))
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

/// Whether a circuit is what the config says and set up to be read.
#[derive(Debug, Default)]
enum Trust {
    /// Not asked yet, or not since its last read error.
    #[default]
    Unknown,
    Verified,
    /// It answered as another kind of circuit, or refused its setting.
    Refused(EzoError),
}

/// What the worker remembers about one circuit between commands.
#[derive(Debug, Default)]
struct Circuit {
    trust: Trust,
    /// When a person last read or calibrated it on its own.
    handled: Option<DateTime<Utc>>,
    /// Whether the last round got the water temperature to it; `None`
    /// before the first round.
    compensated: Option<bool>,
}

struct Worker<B, D, C, T> {
    bus: B,
    delay: D,
    probes: Vec<ProbeConfig>,
    clock: C,
    time_sync: T,
    circuits: HashMap<SensorKind, Circuit>,
}

impl<B: I2cBus, D: Delay, C: Clock, T: TimeSync> Worker<B, D, C, T> {
    /// A caller that has stopped waiting has dropped its end of the reply.
    /// Its command is skipped, so requests abandoned while the bus was busy
    /// don't hold up the round queued behind them. A calibration or an import
    /// is the exception: it changes the circuit, its caller is told to expect
    /// it, and it runs whoever is still listening.
    fn run(&mut self, command: Command) {
        match command {
            Command::Calibrate(sensor, point, reply) => drop(reply.send(self.calibrate(sensor, point))),
            Command::Import(sensor, strings, reply) => drop(reply.send(self.import(sensor, &strings))),
            Command::Release(sensor, reply) => drop(reply.send(self.release(sensor))),
            Command::Export(sensor, reply) if !reply.is_closed() => drop(reply.send(self.export(sensor))),
            Command::ReadAll(reply) if !reply.is_closed() => drop(reply.send(self.read_all())),
            Command::ReadOne(sensor, reply) if !reply.is_closed() => drop(reply.send(self.read_one(sensor))),
            Command::CalStatus(sensor, reply) if !reply.is_closed() => {
                drop(reply.send(self.cal_status(sensor)))
            }
            Command::Check(reply) if !reply.is_closed() => drop(reply.send(self.check())),
            Command::ReadAll(_)
            | Command::ReadOne(..)
            | Command::CalStatus(..)
            | Command::Export(..)
            | Command::Check(_) => {}
        }
    }

    fn circuit(&mut self, sensor: SensorKind) -> &mut Circuit {
        self.circuits.entry(sensor).or_default()
    }

    /// First contact, in the module doc. Nothing is sent to a verified circuit.
    fn make_sure_of(&mut self, probe: ProbeConfig) -> Result<(), ProbeError> {
        let sensor = probe.sensor;
        if matches!(self.circuit(sensor).trust, Trust::Verified) {
            return Ok(());
        }
        let mut ezo = self.ezo(probe);
        let contact = ezo.probe().and_then(|_| ezo.configure());
        if contact.is_ok() && sensor == SensorKind::Ec {
            match ezo.cell_constant() {
                Ok(k) if (k - 1.0).abs() > 1e-6 => tracing::warn!(
                    k,
                    "the EC circuit is set for a K {k} probe, not the K 1.0 this box expects: \
                     its readings will be off until that is changed (K,1.0) and it is calibrated again"
                ),
                Ok(_) => {}
                Err(e) => tracing::debug!(error = %e, "couldn't read the EC probe's cell constant"),
            }
        }
        self.circuit(sensor).trust = match &contact {
            Ok(()) => Trust::Verified,
            Err(e @ (EzoError::WrongCircuit { .. } | EzoError::Setup { .. })) => Trust::Refused(e.clone()),
            Err(_) => Trust::Unknown,
        };
        contact.map_err(|source| ProbeError::Ezo { sensor, source })
    }

    /// The error a live read or a calibration gets from a circuit the last
    /// round found to be the wrong one.
    fn refused(&mut self, sensor: SensorKind) -> Result<(), ProbeError> {
        match &self.circuit(sensor).trust {
            Trust::Refused(source) => Err(ProbeError::Ezo {
                sensor,
                source: source.clone(),
            }),
            _ => Ok(()),
        }
    }

    /// Whether a person had `sensor`'s probe out of the water a moment ago.
    /// Either way round, so a clock that steps back doesn't leave a probe
    /// suspect for as long as the step.
    fn handled(&mut self, sensor: SensorKind) -> bool {
        let now = self.clock.now();
        let window = TimeDelta::from_std(HANDLED_FOR).unwrap_or(TimeDelta::MAX);
        self.circuit(sensor)
            .handled
            .is_some_and(|at| (now - at).abs() < window)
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
            let in_water = !self.handled(SensorKind::WaterTemp);
            let read = self
                .make_sure_of(probes[i])
                .and_then(|()| self.read(probes[i], doubt(!in_water, true, clock_synced)));
            temperature = read
                .as_ref()
                .ok()
                .map(|r| r.value)
                .filter(|t| in_water && RTD_RANGE.contains(t));
            results[i] = Some(read);
        }

        for (i, &probe) in probes.iter().enumerate() {
            if Some(i) == rtd {
                continue;
            }
            if let Err(e) = self.make_sure_of(probe) {
                results[i] = Some(Err(e));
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
            self.circuit(probe.sensor).compensated = Some(compensated);
            let in_water = !self.handled(probe.sensor);
            results[i] = Some(self.read(probe, doubt(!in_water, compensated, clock_synced)));
        }
        results.into_iter().flatten().collect()
    }

    fn read_one(&mut self, sensor: SensorKind) -> Result<Reading, ProbeError> {
        let probe = self.configured(sensor)?;
        self.refused(sensor)?;
        let clock_synced = self.time_sync.synchronized();
        let uncompensated = self.probes.iter().any(|p| p.sensor == SensorKind::WaterTemp)
            && sensor != SensorKind::WaterTemp
            && self.circuit(sensor).compensated != Some(true);
        self.circuit(sensor).handled = Some(self.clock.now());
        self.read(probe, doubt(false, !uncompensated, clock_synced))
    }

    fn release(&mut self, sensor: SensorKind) -> Result<(), ProbeError> {
        self.configured(sensor)?;
        self.circuit(sensor).handled = None;
        Ok(())
    }

    /// One `R`. `doubt` is what, other than the value, keeps a reading from being good.
    fn read(&mut self, probe: ProbeConfig, doubt: Option<Flag>) -> Result<Reading, ProbeError> {
        let sensor = probe.sensor;
        let value = match self.ezo(probe).read() {
            Ok(value) => value,
            Err(source) => {
                self.circuit(sensor).trust = Trust::Unknown;
                return Err(ProbeError::Ezo { sensor, source });
            }
        };
        let (quality, flag) = quality(sensor, value, doubt);
        Ok(Reading {
            sensor,
            value,
            ts: self.clock.now(),
            quality,
            flag,
        })
    }

    fn calibrate(&mut self, sensor: SensorKind, point: CalPoint) -> Result<CalStatus, ProbeError> {
        let probe = self.configured(sensor)?;
        self.refused(sensor)?;
        self.circuit(sensor).handled = Some(self.clock.now());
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

    fn export(&mut self, sensor: SensorKind) -> Result<Exported, ProbeError> {
        let probe = self.configured(sensor)?;
        self.refused(sensor)?;
        let failed = |source| ProbeError::Ezo { sensor, source };
        let mut ezo = self.ezo(probe);
        // `?i,pH,2.14`; the EC circuit puts a space before its version.
        let info = ezo.probe().map_err(failed)?;
        let mut fields = info.split(',').skip(1).map(|f| f.trim().to_owned());
        let circuit = fields.next().unwrap_or_default();
        let firmware = fields.next().unwrap_or_default();
        let points = ezo.calibration_points().map_err(failed)?;
        let strings = ezo.export().map_err(failed)?;
        Ok(Exported {
            sensor,
            circuit,
            firmware,
            points,
            strings,
        })
    }

    /// The circuit restarts on what it was given, so it is met again from
    /// first contact before it is asked what it now holds.
    fn import(&mut self, sensor: SensorKind, strings: &[String]) -> Result<CalStatus, ProbeError> {
        let probe = self.configured(sensor)?;
        self.refused(sensor)?;
        self.circuit(sensor).handled = Some(self.clock.now());
        let imported = self.ezo(probe).import(strings);
        if !matches!(imported, Err(EzoError::Import(_))) {
            self.circuit(sensor).trust = Trust::Unknown;
        }
        imported.map_err(|source| ProbeError::Ezo { sensor, source })?;
        self.make_sure_of(probe)?;
        self.cal_status(sensor)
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

/// What a round knows against a reading before it has the value, in the
/// order [`Flag`] gives.
fn doubt(handled: bool, compensated: bool, clock_synced: bool) -> Option<Flag> {
    if handled {
        Some(Flag::Calibration)
    } else if !compensated {
        Some(Flag::Uncompensated)
    } else if !clock_synced {
        Some(Flag::ClockUnset)
    } else {
        None
    }
}

/// The rules in the module doc, and which of them made a reading suspect.
fn quality(sensor: SensorKind, value: f64, doubt: Option<Flag>) -> (Quality, Option<Flag>) {
    let in_range = match sensor {
        SensorKind::Ph => (0.0..=14.0).contains(&value),
        SensorKind::Ec => (0.0..=EC_MAX).contains(&value),
        SensorKind::WaterTemp => RTD_RANGE.contains(&value),
    };
    let flag = match doubt {
        Some(Flag::Calibration) => doubt,
        _ if !in_range => Some(Flag::OutOfRange),
        other => other,
    };
    match flag {
        None => (Quality::Good, None),
        Some(_) => (Quality::Suspect, flag),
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

    /// What the bus saw apart from first contact, which only the tests about it spell out.
    fn commands(bus: &FakeBus) -> Vec<(u16, String)> {
        let contact = ["i", "S,c", "O,EC,1", "K,?"];
        let mut all = bus.commands();
        all.retain(|(_, c)| !contact.contains(&c.as_str()));
        all
    }

    /// A handle whose circuits have been through a first round.
    async fn settled(bus: &FakeBus, sensors: &[SensorKind]) -> ProbeHandle {
        let probes = handle(bus, sensors);
        assert!(probes.read_all().await.iter().all(Result::is_ok));
        probes
    }

    /// Start `command` on its way to the bus thread, then stop waiting for it.
    async fn abandon<T>(command: impl std::future::Future<Output = T>) {
        tokio::select! {
            biased;
            _ = command => panic!("the bus thread should have been busy"),
            _ = std::future::ready(()) => {}
        }
    }

    fn sent(addr: u16, cmd: &str) -> (u16, String) {
        (addr, cmd.to_owned())
    }

    #[test]
    fn a_suspect_reading_names_the_first_thing_against_it() {
        assert_eq!(quality(Ph, 6.0, None), (Quality::Good, None));
        assert_eq!(
            quality(Ph, 15.0, None),
            (Quality::Suspect, Some(Flag::OutOfRange))
        );
        assert_eq!(
            quality(Ph, 15.0, doubt(false, false, false)),
            (Quality::Suspect, Some(Flag::OutOfRange))
        );
        assert_eq!(
            quality(Ph, 15.0, doubt(true, false, false)),
            (Quality::Suspect, Some(Flag::Calibration))
        );
        assert_eq!(doubt(false, false, false), Some(Flag::Uncompensated));
        assert_eq!(doubt(false, true, false), Some(Flag::ClockUnset));
        assert_eq!(doubt(false, true, true), None);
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
                    // 300 ms asking pH what it is, then its 900 ms read.
                    ts: start() + Duration::from_millis(1200),
                    quality: Quality::Good,
                    flag: None,
                }),
                Ok(Reading {
                    sensor: Ec,
                    value: 1.413,
                    // Three 300 ms commands on first contact with EC, then its read.
                    ts: start() + Duration::from_millis(3000),
                    quality: Quality::Good,
                    flag: None,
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
        let probes = settled(&bus, &WITH_RTD).await;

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
    fn the_kernel_is_asked_whether_the_clock_is_synchronised() {
        let synchronized = KernelTimeSync.synchronized();
        println!("KernelTimeSync.synchronized() = {synchronized}");
        // Only Linux has the flag; everywhere else there's nothing to go on.
        #[cfg(not(target_os = "linux"))]
        assert!(synchronized);
        assert_eq!(
            KernelTimeSync.synchronized(),
            synchronized,
            "asking changes nothing"
        );
    }

    #[test]
    fn a_kernel_that_cant_be_asked_counts_as_not_synchronised() {
        let refused = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(!synchronized_by(Err(refused())));
        assert!(
            !synchronized_by(Err(refused())),
            "and again once it has been logged"
        );
        assert!(synchronized_by(Ok(true)));
        assert!(!synchronized_by(Ok(false)));
    }

    #[tokio::test]
    async fn first_contact_checks_each_circuit_and_sets_what_readings_depend_on() {
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);

        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 3]);
        assert_eq!(
            bus.commands(),
            [
                sent(RTD, "i"),
                sent(RTD, "S,c"),
                sent(RTD, "R"),
                sent(PH, "i"),
                sent(PH, "T,21.0"),
                sent(PH, "R"),
                sent(EC, "i"),
                sent(EC, "O,EC,1"),
                sent(EC, "K,?"),
                sent(EC, "T,21.0"),
                sent(EC, "R"),
            ]
        );

        // Once sure of a circuit, a round is only the reads.
        let before = bus.commands().len();
        probes.read_all().await;
        assert_eq!(bus.commands()[before..], commands(&bus)[5..]);
        assert_eq!(commands(&bus).len(), 10);
    }

    #[tokio::test]
    async fn another_kind_of_circuit_at_the_address_is_an_error_until_it_is_put_right() {
        // The pH probe configured at the address the RTD circuit answers on.
        let bus = fake_bus(&[Ec, WaterTemp]);
        let swapped = [
            ProbeConfig {
                sensor: Ph,
                address: RTD,
            },
            ProbeConfig {
                sensor: Ec,
                address: EC,
            },
        ];
        let probes = ProbeHandle::spawn_with(bus.clone(), bus.delay(), &swapped, bus_clock(&bus), || true);

        let wrong = |result: &Result<Reading, ProbeError>| {
            matches!(
                result,
                Err(ProbeError::Ezo {
                    sensor: Ph,
                    source: EzoError::WrongCircuit { .. }
                })
            )
        };
        for _ in 0..2 {
            let round = probes.read_all().await;
            assert!(wrong(&round[0]), "{round:?}");
            assert_eq!(round[1].as_ref().unwrap().quality, Quality::Good);
        }
        // Nothing but the question was ever sent to it, and a person can't
        // read or calibrate it from the page either.
        assert!(wrong(&probes.read_one(Ph).await));
        assert!(matches!(
            probes.calibrate(Ph, CalPoint::Clear).await,
            Err(ProbeError::Ezo {
                source: EzoError::WrongCircuit { .. },
                ..
            })
        ));
        assert!(bus.commands().iter().all(|(addr, c)| *addr != RTD || c == "i"));

        // The right circuit goes in at that address.
        let _ = bus.clone().with_circuit(ezo::EzoKind::Ph, RTD);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 2]);
        assert!(probes.read_one(Ph).await.is_ok());
    }

    #[tokio::test]
    async fn a_circuit_that_stopped_answering_is_checked_again_before_it_is_read() {
        let bus = fake_bus(&BOX);
        let probes = settled(&bus, &BOX).await;
        let questions = |bus: &FakeBus| bus.commands().iter().filter(|c| **c == sent(PH, "i")).count();
        assert_eq!(questions(&bus), 1);

        bus.set_offline(PH, true);
        let round = probes.read_all().await;
        assert!(matches!(
            round[0],
            Err(ProbeError::Ezo {
                source: EzoError::Bus(_),
                ..
            })
        ));
        // While it was out, someone put an EC circuit in its place.
        let _ = bus.clone().with_circuit(ezo::EzoKind::Ec, PH);
        let round = probes.read_all().await;
        assert!(
            matches!(
                round[0],
                Err(ProbeError::Ezo {
                    source: EzoError::WrongCircuit { .. },
                    ..
                })
            ),
            "{round:?}"
        );
        assert!(round[1].is_ok());
    }

    #[tokio::test]
    async fn an_rtd_that_will_not_report_celsius_is_not_read() {
        let bus = fake_bus(&WITH_RTD);
        // Left in Fahrenheit by whoever had the circuit before.
        bus.clone().write(RTD, b"S,f").unwrap();
        bus.set_value(RTD, 25.0);
        let probes = handle(&bus, &WITH_RTD);

        // It says what it is, then refuses `S,c`.
        bus.fail_next(RTD, Fault::Text("?i,RTD,2.11".into()));
        bus.fail_next(RTD, Fault::Syntax);
        let round = probes.read_all().await;
        let refused = round[2].as_ref().unwrap_err();
        assert!(
            matches!(
                refused,
                ProbeError::Ezo {
                    sensor: WaterTemp,
                    source: EzoError::Setup { command: "S,c", .. }
                }
            ),
            "{refused:?}"
        );
        assert!(refused.to_string().contains("can't be trusted"), "{refused}");
        // No 77 "°C" went to the other circuits.
        assert_eq!(qualities(&round[..2]), [Some(Quality::Suspect); 2]);
        assert_eq!(bus.temperature(PH), 25.0);
        assert!(!commands(&bus).contains(&sent(RTD, "R")));

        // The next round sets it, and from then on it reads in °C.
        let round = probes.read_all().await;
        assert_eq!(qualities(&round), [Some(Quality::Good); 3]);
        assert_eq!(round[2].as_ref().unwrap().value, 25.0);
    }

    #[tokio::test]
    async fn an_ec_circuit_that_will_not_output_conductivity_is_not_read() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);

        bus.fail_next(EC, Fault::Text("?i,EC,2.16".into()));
        bus.fail_next(EC, Fault::Syntax);
        let round = probes.read_all().await;
        assert!(round[0].is_ok());
        assert!(matches!(
            round[1],
            Err(ProbeError::Ezo {
                sensor: Ec,
                source: EzoError::Setup {
                    command: "O,EC,1",
                    ..
                }
            })
        ));
        assert!(probes.read_all().await.iter().all(Result::is_ok));
    }

    #[tokio::test]
    async fn an_unexpected_cell_constant_is_only_a_warning() {
        let bus = fake_bus(&BOX);
        bus.clone().write(EC, b"K,10").unwrap();
        let probes = handle(&bus, &BOX);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 2]);
        assert!(bus.commands().contains(&sent(EC, "K,?")));

        // Nor does a circuit that won't say hold up its readings.
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);
        bus.fail_next(EC, Fault::Text("?i,EC,2.16".into()));
        bus.fail_next(EC, Fault::Text(String::new()));
        bus.fail_next(EC, Fault::Syntax);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 2]);
    }

    #[tokio::test]
    async fn a_probe_someone_is_handling_reads_suspect_for_a_while_after() {
        let bus = fake_bus(&BOX);
        let probes = settled(&bus, &BOX).await;

        // The live read a person watches while calibrating is judged on its own.
        assert_eq!(probes.read_one(Ph).await.unwrap().quality, Quality::Good);
        assert_eq!(
            qualities(&probes.read_all().await),
            [Some(Quality::Suspect), Some(Quality::Good)]
        );

        probes.calibrate(Ec, CalPoint::EcDry).await.unwrap();
        let round = probes.read_all().await;
        assert_eq!(qualities(&round), [Some(Quality::Suspect); 2]);
        // And each says why, ahead of anything else that might be wrong with it.
        let flags: Vec<_> = round.iter().map(|r| r.as_ref().unwrap().flag).collect();
        assert_eq!(flags, [Some(Flag::Calibration); 2]);

        // The bus clock, moved to just short of the window and then past it.
        let margin = Duration::from_secs(10);
        bus.delay().sleep(HANDLED_FOR - margin);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Suspect); 2]);
        bus.delay().sleep(margin);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 2]);
    }

    #[tokio::test]
    async fn a_released_probe_is_trusted_again_at_once() {
        let bus = fake_bus(&BOX);
        let probes = settled(&bus, &BOX).await;
        probes.read_one(Ph).await.unwrap();
        probes.calibrate(Ec, CalPoint::EcDry).await.unwrap();
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Suspect); 2]);

        // The person says they are done with one of them; the other is still out of the water.
        probes.release(Ph).await.unwrap();
        assert_eq!(
            qualities(&probes.read_all().await),
            [Some(Quality::Good), Some(Quality::Suspect)]
        );
        // A probe the box doesn't have can't be released.
        assert!(matches!(
            probes.release(WaterTemp).await,
            Err(ProbeError::NotConfigured(WaterTemp))
        ));
    }

    #[tokio::test]
    async fn a_temperature_probe_being_handled_is_not_used_for_compensation() {
        let bus = fake_bus(&WITH_RTD);
        let probes = settled(&bus, &WITH_RTD).await;
        assert_eq!(bus.temperature(PH), 21.0);

        // Held in a cup of hot water to check it.
        bus.set_value(RTD, 60.0);
        probes.read_one(WaterTemp).await.unwrap();
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Suspect); 3]);
        assert_eq!(bus.temperature(PH), 21.0);

        bus.set_value(RTD, 21.5);
        bus.delay().sleep(HANDLED_FOR);
        assert_eq!(qualities(&probes.read_all().await), [Some(Quality::Good); 3]);
        assert_eq!(bus.temperature(PH), 21.5);
    }

    #[tokio::test]
    async fn a_live_read_is_as_good_as_the_last_rounds_compensation() {
        // No round yet: the circuit still holds its power-on 25 °C.
        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);
        assert_eq!(probes.read_one(Ph).await.unwrap().quality, Quality::Suspect);
        assert_eq!(probes.read_one(WaterTemp).await.unwrap().quality, Quality::Good);

        let bus = fake_bus(&WITH_RTD);
        let probes = handle(&bus, &WITH_RTD);
        probes.read_all().await;
        assert_eq!(probes.read_one(Ph).await.unwrap().quality, Quality::Good);

        bus.set_offline(RTD, true);
        probes.read_all().await;
        assert_eq!(probes.read_one(Ph).await.unwrap().quality, Quality::Suspect);
        assert_eq!(probes.read_one(Ec).await.unwrap().quality, Quality::Suspect);

        // Without an RTD there is nothing to have missed.
        let bus = fake_bus(&BOX);
        assert_eq!(
            handle(&bus, &BOX).read_one(Ph).await.unwrap().quality,
            Quality::Good
        );
    }

    #[tokio::test]
    async fn commands_nobody_waits_for_any_more_are_skipped_except_calibrations() {
        // A clock the test can hold, to keep the bus thread inside a round.
        let held = Arc::new((std::sync::Mutex::new(true), std::sync::Condvar::new()));
        let waiting = Arc::new(AtomicBool::new(false));
        let bus = fake_bus(&BOX);
        let (gate, flag) = (held.clone(), waiting.clone());
        let clock = move || {
            flag.store(true, Ordering::SeqCst);
            let (lock, opened) = &*gate;
            drop(opened.wait_while(lock.lock().unwrap(), |held| *held).unwrap());
            start()
        };
        let probes = ProbeHandle::spawn_with(bus.clone(), bus.delay(), &probe_configs(&BOX), clock, || true);

        let round = tokio::spawn({
            let probes = probes.clone();
            async move { probes.read_all().await }
        });
        while !waiting.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        // Requests pile up behind the round and their callers give up.
        for _ in 0..5 {
            abandon(probes.read_one(Ph)).await;
            abandon(probes.cal_status(Ph)).await;
            abandon(probes.check()).await;
            abandon(probes.read_all()).await;
        }
        abandon(probes.calibrate(Ph, CalPoint::PhMid(7.0))).await;
        *held.0.lock().unwrap() = false;
        held.1.notify_all();

        assert!(round.await.unwrap().iter().all(Result::is_ok));
        // Answered after everything queued before it.
        assert_eq!(probes.cal_status(Ec).await.unwrap().points, 0);
        let log: Vec<String> = commands(&bus).into_iter().map(|(_, c)| c).collect();
        assert_eq!(log, ["R", "R", "Cal,mid,7.00", "Cal,?", "Slope,?", "Cal,?"]);
        assert_eq!(bus.calibration_points(PH), 1);
    }

    #[tokio::test]
    async fn a_failed_read_is_an_error_for_that_sensor_and_the_others_still_read() {
        let bus = fake_bus(&BOX);
        let probes = settled(&bus, &BOX).await;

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
                // No round has sent it the water temperature yet.
                quality: Quality::Suspect,
                flag: Some(Flag::Uncompensated),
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
    async fn a_calibration_is_exported_and_put_back_through_the_handle() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);
        probes.calibrate(Ec, CalPoint::EcDry).await.unwrap();
        probes.calibrate(Ec, CalPoint::EcLow(12.88)).await.unwrap();
        probes.calibrate(Ec, CalPoint::EcHigh(80.0)).await.unwrap();

        let exported = probes.export(Ec).await.unwrap();
        assert_eq!(
            (
                exported.circuit.as_str(),
                exported.firmware.as_str(),
                exported.points
            ),
            ("EC", "2.16", 2)
        );
        probes.calibrate(Ec, CalPoint::Clear).await.unwrap();
        bus.advance(HANDLED_FOR);

        let before = bus.commands().len();
        let after = probes.import(Ec, exported.strings.clone()).await.unwrap();
        assert_eq!(after.points, 2);
        // The circuit restarted, so it is asked what it is and set up again before anything else.
        let sent: Vec<_> = bus.commands()[before..].iter().map(|(_, c)| c.clone()).collect();
        let n = exported.strings.len();
        assert!(sent[..n].iter().all(|c| c.starts_with("Import,")), "{sent:?}");
        assert_eq!(sent[n..], ["i", "O,EC,1", "K,?", "Cal,?"]);
        // A probe whose calibration was just replaced is doubted like one just calibrated.
        let read = probes.read_all().await;
        assert_eq!(read[1].as_ref().unwrap().flag, Some(Flag::Calibration));

        // Strings that can't be an export never reach the bus, and the pH circuit refuses the EC one's.
        let before = bus.commands().len();
        let refused = probes.import(Ec, vec!["Cal,clear".into()]).await.unwrap_err();
        assert!(matches!(
            refused,
            ProbeError::Ezo {
                source: EzoError::Import(_),
                ..
            }
        ));
        assert_eq!(bus.commands().len(), before);
        let foreign = probes.import(Ph, exported.strings).await.unwrap_err();
        assert!(matches!(
            foreign,
            ProbeError::Ezo {
                source: EzoError::Syntax,
                ..
            }
        ));
        assert_eq!(
            probes.export(WaterTemp).await,
            Err(ProbeError::NotConfigured(WaterTemp))
        );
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
            bus.commands().iter().all(|(_, c)| c == "i"),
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
