//! A simulated I²C bus with EZO circuits on it, for tests and for running the
//! daemon off the Pi (ADR 0004). Each circuit holds a settable value and
//! answers the commands the driver sends the way the datasheets describe; a
//! test can script the awkward cases on top: still processing (254), error
//! codes, bus errors and slow reads.
//!
//! [`FakeBus`] is a handle: clones share the circuits, so a test can change
//! what a circuit does while another thread reads it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::bus::{BusError, Delay, I2cBus};
use crate::protocol::EzoKind;

/// When a circuit's reply becomes ready after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Timing {
    /// At once: nothing has to wait or advance a clock.
    #[default]
    Instant,
    /// After the circuit's processing time on a clock that only
    /// [`FakeBus::advance`] and [`FakeDelay`] move, so tests don't sleep.
    Manual,
    /// After the circuit's processing time on the wall clock; pair with
    /// [`crate::StdDelay`] for a daemon that behaves like the box.
    WallClock,
}

/// One scripted misbehaviour, used up by the next transfer with the circuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The next read answers 254 (still processing); the reply stays pending.
    Busy,
    /// The next read answers 2 (syntax error) instead of the reply.
    Syntax,
    /// The next read answers 255 (no data) instead of the reply.
    NoData,
    /// The next read answers this response code instead of the reply.
    Code(u8),
    /// The next read answers code 1 with this text instead of the reply.
    Text(String),
    /// The next write or read fails on the bus.
    Bus,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Calibration {
    mid: bool,
    low: bool,
    high: bool,
    single: bool,
}

struct Pending {
    code: u8,
    text: String,
    ready_at: Duration,
}

struct Circuit {
    kind: EzoKind,
    value: f64,
    temperature: f64,
    /// The RTD's scale: `c`, `k` or `f`.
    scale: char,
    /// The EC probe's cell constant.
    k: f64,
    calibration: Calibration,
    processing: Option<Duration>,
    offline: bool,
    faults: VecDeque<Fault>,
    pending: Option<Pending>,
    /// How far an export has been read.
    exported: usize,
    /// The strings of an import so far.
    importing: String,
}

const SHORT: Duration = Duration::from_millis(300);

/// How many commands the bus remembers for [`FakeBus::commands`]: far more
/// than a test sends, and a ceiling for a daemon that runs on the fake for days.
pub const COMMAND_LOG: usize = 1024;

impl Circuit {
    fn new(kind: EzoKind) -> Self {
        Self {
            kind,
            value: match kind {
                EzoKind::Ph => 6.0,
                EzoKind::Ec => 1500.0,
                EzoKind::Rtd => 21.0,
            },
            temperature: 25.0,
            scale: 'c',
            k: 1.0,
            calibration: Calibration::default(),
            processing: None,
            offline: false,
            faults: VecDeque::new(),
            pending: None,
            exported: 0,
            importing: String::new(),
        }
    }

    /// The calibration as an export: made up, but shaped like the real thing,
    /// capital hex digits in strings of twelve. It names the circuit, so
    /// another kind's export can be told apart.
    fn export(&self) -> Vec<String> {
        let c = &self.calibration;
        let plain = format!(
            "{}:{}{}{}{};",
            self.kind.circuit_name(),
            c.mid as u8,
            c.low as u8,
            c.high as u8,
            c.single as u8
        );
        let hex: String = plain.bytes().map(|b| format!("{b:02X}")).collect();
        hex.as_bytes()
            .chunks(12)
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect()
    }

    /// Take the next string of an import. `Ok(true)` once the whole
    /// calibration is in; an error when the strings aren't this circuit's.
    fn import(&mut self, string: &str) -> Result<bool, ()> {
        if string.is_empty() || string.len() > 12 || !string.len().is_multiple_of(2) {
            return Err(());
        }
        self.importing.push_str(string);
        let bytes: Option<Vec<u8>> = (0..self.importing.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&self.importing[i..i + 2], 16).ok())
            .collect();
        let plain = bytes.and_then(|b| String::from_utf8(b).ok());
        let Some(plain) = plain else {
            self.importing.clear();
            return Err(());
        };
        let Some(whole) = plain.strip_suffix(';') else {
            return Ok(false);
        };
        self.importing.clear();
        let flags = whole
            .strip_prefix(self.kind.circuit_name())
            .and_then(|rest| rest.strip_prefix(':'))
            .filter(|flags| flags.len() == 4 && flags.bytes().all(|b| b == b'0' || b == b'1'))
            .ok_or(())?;
        let on = |i: usize| flags.as_bytes()[i] == b'1';
        self.calibration = Calibration {
            mid: on(0),
            low: on(1),
            high: on(2),
            single: on(3),
        };
        Ok(true)
    }

    /// Datasheet processing time for a reading or a calibration.
    fn long(&self) -> Duration {
        match self.kind {
            EzoKind::Ph => Duration::from_millis(900),
            EzoKind::Ec | EzoKind::Rtd => Duration::from_millis(600),
        }
    }

    fn firmware(&self) -> &'static str {
        match self.kind {
            EzoKind::Ph => "2.14",
            EzoKind::Ec => "2.16",
            EzoKind::Rtd => "2.11",
        }
    }

    fn calibration_points(&self) -> u8 {
        let c = &self.calibration;
        match self.kind {
            EzoKind::Ph => c.mid as u8 + c.low as u8 + c.high as u8,
            EzoKind::Ec if c.low && c.high => 2,
            _ => c.single as u8,
        }
    }

    /// Run one command: response code, text, and how long the circuit takes over it.
    fn execute(&mut self, cmd: &str) -> (u8, String, Duration) {
        let lower = cmd.trim_end_matches(['\0', '\r']).to_ascii_lowercase();
        let parts: Vec<&str> = lower.split(',').map(str::trim).collect();
        let number = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
        let ok = |text: String, took: Duration| (1, text, took);
        let syntax = (2, String::new(), SHORT);
        let long = self.long();
        match (self.kind, parts.as_slice()) {
            (EzoKind::Ph, ["r"]) => ok(format!("{:.3}", self.value), long),
            (EzoKind::Rtd, ["r"]) => {
                let reported = match self.scale {
                    'k' => self.value + 273.15,
                    'f' => self.value * 1.8 + 32.0,
                    _ => self.value,
                };
                ok(format!("{reported:.3}"), long)
            }
            (EzoKind::Rtd, ["s", "?"]) => ok(format!("?S,{}", self.scale), SHORT),
            (EzoKind::Rtd, ["s", scale @ ("c" | "k" | "f")]) => {
                self.scale = scale.chars().next().unwrap_or('c');
                ok(String::new(), SHORT)
            }
            // Only conductivity is simulated; it stays on whatever is asked of the other outputs.
            (EzoKind::Ec, ["o", "?"]) => ok("?,O,EC".into(), SHORT),
            (EzoKind::Ec, ["o", "ec", "1"] | ["o", "tds" | "s" | "sg", "0" | "1"]) => {
                ok(String::new(), SHORT)
            }
            (EzoKind::Ec, ["k", "?"]) => ok(format!("?K,{:?}", self.k), SHORT),
            (EzoKind::Ec, ["k", n]) => match number(n) {
                Some(k) => {
                    self.k = k;
                    ok(String::new(), SHORT)
                }
                None => syntax,
            },
            (EzoKind::Ec, ["r"]) => ok(format!("{:.2}", self.value), long),
            // The EC circuit's datasheet shows a space before the version and `?CAL` in capitals.
            (EzoKind::Ec, ["i"]) => ok(format!("?i,EC, {}", self.firmware()), SHORT),
            (kind, ["i"]) => ok(format!("?i,{},{}", kind.circuit_name(), self.firmware()), SHORT),
            (EzoKind::Ec, ["cal", "?"]) => ok(format!("?CAL,{}", self.calibration_points()), SHORT),
            (_, ["cal", "?"]) => ok(format!("?Cal,{}", self.calibration_points()), SHORT),
            (_, ["cal", "clear"]) => {
                self.calibration = Calibration::default();
                ok(String::new(), SHORT)
            }
            (EzoKind::Ph, ["cal", point @ ("mid" | "low" | "high"), n]) if number(n).is_some() => {
                match *point {
                    // A new midpoint starts the calibration over.
                    "mid" => {
                        self.calibration = Calibration {
                            mid: true,
                            ..Default::default()
                        }
                    }
                    "low" => self.calibration.low = true,
                    _ => self.calibration.high = true,
                }
                ok(String::new(), long)
            }
            (EzoKind::Ec, ["cal", "dry"]) => ok(String::new(), long),
            (EzoKind::Ec, ["cal", point @ ("low" | "high"), n]) if number(n).is_some() => {
                self.calibration.single = false;
                match *point {
                    "low" => self.calibration.low = true,
                    _ => self.calibration.high = true,
                }
                ok(String::new(), long)
            }
            (EzoKind::Ec | EzoKind::Rtd, ["cal", n]) if number(n).is_some() => {
                self.calibration = Calibration {
                    single: true,
                    ..Default::default()
                };
                ok(String::new(), long)
            }
            (EzoKind::Ph, ["slope", "?"]) if self.calibration_points() == 0 => {
                ok("?Slope,100,100,0".into(), SHORT)
            }
            (EzoKind::Ph, ["slope", "?"]) => ok("?Slope,99.7,100.3,-0.89".into(), SHORT),
            // Asking how long the export is doesn't rewind one that is half read.
            (_, ["export", "?"]) => {
                let strings = self.export();
                let chars: usize = strings.iter().map(String::len).sum();
                // As the real circuits answer: the `*DONE` that ends the export is counted.
                ok(format!("?EXPORT,{},{chars}", strings.len() + 1), SHORT)
            }
            (_, ["export"]) => match self.export().into_iter().nth(self.exported) {
                Some(string) => {
                    self.exported += 1;
                    ok(string, SHORT)
                }
                None => {
                    self.exported = 0;
                    ok("*DONE".into(), SHORT)
                }
            },
            (_, ["import", string]) => match self.import(string) {
                Ok(_) => ok(String::new(), SHORT),
                Err(()) => syntax,
            },
            (EzoKind::Ph | EzoKind::Ec, ["t", "?"]) => ok(format!("?T,{:.2}", self.temperature), SHORT),
            (EzoKind::Ph | EzoKind::Ec, ["t", n]) => match number(n) {
                Some(t) => {
                    self.temperature = t;
                    ok(String::new(), SHORT)
                }
                None => syntax,
            },
            _ => syntax,
        }
    }
}

#[derive(Default)]
struct State {
    circuits: BTreeMap<u16, Circuit>,
    timing: Timing,
    /// The manual clock.
    now: Duration,
    /// Where the wall clock counts from.
    epoch: Option<Instant>,
    read_latency: Duration,
    commands: VecDeque<(u16, String)>,
    sleeps: Vec<Duration>,
}

impl State {
    fn now(&mut self) -> Duration {
        match self.timing {
            Timing::Instant => Duration::ZERO,
            Timing::Manual => self.now,
            Timing::WallClock => self.epoch.get_or_insert_with(Instant::now).elapsed(),
        }
    }

    /// The circuit answering at `addr`, or the NACK a master gets from an empty address.
    fn circuit(&mut self, addr: u16) -> Result<&mut Circuit, BusError> {
        match self.circuits.get_mut(&addr) {
            Some(c) if !c.offline => Ok(c),
            _ => Err(BusError(format!("no ACK from 0x{addr:02X}"))),
        }
    }
}

/// A simulated bus. `Clone` gives another handle on the same circuits.
#[derive(Clone, Default)]
pub struct FakeBus(Arc<Mutex<State>>);

impl FakeBus {
    /// An empty bus: every address NACKs until a circuit is added.
    pub fn new() -> Self {
        Self::default()
    }

    /// The box as built: an EZO-pH at 0x63 and an EZO-EC at 0x64.
    pub fn ph_and_ec() -> Self {
        Self::new()
            .with_circuit(EzoKind::Ph, EzoKind::Ph.default_addr())
            .with_circuit(EzoKind::Ec, EzoKind::Ec.default_addr())
    }

    pub fn with_circuit(self, kind: EzoKind, addr: u16) -> Self {
        self.state().circuits.insert(addr, Circuit::new(kind));
        self
    }

    pub fn with_timing(self, timing: Timing) -> Self {
        self.state().timing = timing;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Scripting names an address the test itself set up, so a wrong one is a bug in the test.
    fn with<T>(&self, addr: u16, f: impl FnOnce(&mut Circuit) -> T) -> T {
        let mut state = self.state();
        let circuit = state
            .circuits
            .get_mut(&addr)
            .unwrap_or_else(|| panic!("no fake circuit at 0x{addr:02X}"));
        f(circuit)
    }

    /// What the circuit measures, in its own unit: pH, µS/cm (EC) or °C (RTD).
    pub fn set_value(&self, addr: u16, value: f64) {
        self.with(addr, |c| c.value = value);
    }

    /// Queue a fault for the circuit; each is used up by one transfer, in order.
    pub fn fail_next(&self, addr: u16, fault: Fault) {
        self.with(addr, |c| c.faults.push_back(fault));
    }

    /// Unplugged: every transfer with the circuit fails until it's back.
    pub fn set_offline(&self, addr: u16, offline: bool) {
        self.with(addr, |c| c.offline = offline);
    }

    /// Make the circuit take this long over every command (`None`: the
    /// datasheet's times). A read that comes sooner answers 254. Has no
    /// effect with [`Timing::Instant`].
    pub fn set_processing_time(&self, addr: u16, time: Option<Duration>) {
        self.with(addr, |c| c.processing = time);
    }

    /// Block the calling thread this long in every read, as a struggling bus would.
    pub fn set_read_latency(&self, latency: Duration) {
        self.state().read_latency = latency;
    }

    /// Move the [`Timing::Manual`] clock.
    pub fn advance(&self, d: Duration) {
        self.state().now += d;
    }

    /// A [`Delay`] that doesn't sleep: it records the wait and moves the
    /// [`Timing::Manual`] clock by it.
    pub fn delay(&self) -> FakeDelay {
        FakeDelay(self.clone())
    }

    /// The commands the circuits received, in order, with their addresses:
    /// all of them up to [`COMMAND_LOG`], then the most recent.
    pub fn commands(&self) -> Vec<(u16, String)> {
        self.state().commands.iter().cloned().collect()
    }

    /// Every wait asked of [`FakeBus::delay`], in order.
    pub fn sleeps(&self) -> Vec<Duration> {
        self.state().sleeps.clone()
    }

    /// The compensation temperature the circuit holds (25 °C until `T,<n>`).
    pub fn temperature(&self, addr: u16) -> f64 {
        self.with(addr, |c| c.temperature)
    }

    /// What the circuit would answer to `Cal,?`.
    pub fn calibration_points(&self, addr: u16) -> u8 {
        self.with(addr, |c| c.calibration_points())
    }
}

impl I2cBus for FakeBus {
    fn write(&mut self, addr: u16, bytes: &[u8]) -> Result<(), BusError> {
        let mut state = self.state();
        let now = state.now();
        let circuit = state.circuit(addr)?;
        if circuit.faults.front() == Some(&Fault::Bus) {
            circuit.faults.pop_front();
            return Err(BusError(format!("scripted bus error writing to 0x{addr:02X}")));
        }
        let cmd = String::from_utf8_lossy(bytes).into_owned();
        let (code, text, took) = circuit.execute(&cmd);
        circuit.pending = Some(Pending {
            code,
            text,
            ready_at: now + circuit.processing.unwrap_or(took),
        });
        if state.commands.len() == COMMAND_LOG {
            state.commands.pop_front();
        }
        state.commands.push_back((addr, cmd));
        Ok(())
    }

    fn read(&mut self, addr: u16, buf: &mut [u8]) -> Result<(), BusError> {
        let latency = self.state().read_latency;
        if !latency.is_zero() {
            std::thread::sleep(latency);
        }
        let mut state = self.state();
        let now = state.now();
        let instant = state.timing == Timing::Instant;
        let circuit = state.circuit(addr)?;
        let (code, text) = match circuit.faults.pop_front() {
            Some(Fault::Bus) => {
                return Err(BusError(format!("scripted bus error reading from 0x{addr:02X}")))
            }
            Some(Fault::Busy) => (254, String::new()),
            Some(fault) => {
                circuit.pending = None;
                match fault {
                    Fault::Syntax => (2, String::new()),
                    Fault::NoData => (255, String::new()),
                    Fault::Text(text) => (1, text),
                    Fault::Code(code) => (code, String::new()),
                    Fault::Busy | Fault::Bus => unreachable!(),
                }
            }
            None => match circuit.pending.take() {
                Some(p) if !instant && now < p.ready_at => {
                    circuit.pending = Some(p);
                    (254, String::new())
                }
                Some(p) => (p.code, p.text),
                None => (255, String::new()),
            },
        };
        buf.fill(0);
        if let Some((first, rest)) = buf.split_first_mut() {
            *first = code;
            let n = text.len().min(rest.len());
            rest[..n].copy_from_slice(&text.as_bytes()[..n]);
        }
        Ok(())
    }
}

/// The [`Delay`] that goes with a [`FakeBus`]; see [`FakeBus::delay`].
#[derive(Clone)]
pub struct FakeDelay(FakeBus);

impl Delay for FakeDelay {
    fn sleep(&mut self, d: Duration) {
        let mut state = self.0.state();
        state.sleeps.push(d);
        state.now += d;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RESPONSE_LEN;

    fn transfer(bus: &mut FakeBus, addr: u16, cmd: &str) -> (u8, String) {
        bus.write(addr, cmd.as_bytes()).unwrap();
        read(bus, addr)
    }

    fn read(bus: &mut FakeBus, addr: u16) -> (u8, String) {
        let mut buf = [0xAAu8; RESPONSE_LEN];
        bus.read(addr, &mut buf).unwrap();
        let end = buf[1..].iter().position(|&b| b == 0).unwrap();
        (buf[0], String::from_utf8(buf[1..1 + end].to_vec()).unwrap())
    }

    #[test]
    fn circuits_hold_a_value_and_name_themselves() {
        let mut bus = FakeBus::ph_and_ec().with_circuit(EzoKind::Rtd, 0x66);
        bus.set_value(0x63, 6.25);
        bus.set_value(0x64, 1413.0);
        assert_eq!(transfer(&mut bus, 0x63, "R"), (1, "6.250".into()));
        assert_eq!(transfer(&mut bus, 0x64, "r"), (1, "1413.00".into()));
        assert_eq!(transfer(&mut bus, 0x66, "R"), (1, "21.000".into()));
        assert_eq!(transfer(&mut bus, 0x63, "i"), (1, "?i,pH,2.14".into()));
        assert_eq!(transfer(&mut bus, 0x64, "I"), (1, "?i,EC, 2.16".into()));
        assert_eq!(transfer(&mut bus, 0x66, "i"), (1, "?i,RTD,2.11".into()));
    }

    #[test]
    fn calibration_points_are_tracked_per_circuit() {
        let mut bus = FakeBus::ph_and_ec();
        assert_eq!(transfer(&mut bus, 0x63, "Cal,?"), (1, "?Cal,0".into()));
        for (cmd, points) in [
            ("Cal,mid,7.00", 1),
            ("Cal,low,4.00", 2),
            ("Cal,high,10.00", 3),
            ("Cal,mid,7.00", 1),
            ("Cal,clear", 0),
        ] {
            assert_eq!(transfer(&mut bus, 0x63, cmd), (1, String::new()), "{cmd}");
            assert_eq!(transfer(&mut bus, 0x63, "Cal,?"), (1, format!("?Cal,{points}")));
        }
        for (cmd, points) in [
            ("Cal,dry", 0),
            ("Cal,1413", 1),
            ("Cal,low,12880", 0),
            ("Cal,high,80000", 2),
            ("Cal,clear", 0),
        ] {
            assert_eq!(transfer(&mut bus, 0x64, cmd), (1, String::new()), "{cmd}");
            assert_eq!(
                transfer(&mut bus, 0x64, "Cal,?"),
                (1, format!("?CAL,{points}")),
                "{cmd}"
            );
        }
        assert_eq!(bus.calibration_points(0x63), 0);
    }

    #[test]
    fn temperature_compensation_and_slope_answer_like_the_circuit() {
        let mut bus = FakeBus::ph_and_ec();
        assert_eq!(bus.temperature(0x64), 25.0);
        assert_eq!(transfer(&mut bus, 0x64, "T,19.5"), (1, String::new()));
        assert_eq!(bus.temperature(0x64), 19.5);
        assert_eq!(transfer(&mut bus, 0x64, "T,?"), (1, "?T,19.50".into()));
        assert_eq!(
            transfer(&mut bus, 0x63, "Slope,?"),
            (1, "?Slope,100,100,0".into())
        );
        bus.write(0x63, b"Cal,mid,7.00").unwrap();
        assert_eq!(
            transfer(&mut bus, 0x63, "Slope,?"),
            (1, "?Slope,99.7,100.3,-0.89".into())
        );
        assert_eq!(transfer(&mut bus, 0x64, "Slope,?").0, 2);
    }

    #[test]
    fn what_a_circuit_does_not_understand_is_a_syntax_error() {
        let mut bus = FakeBus::ph_and_ec();
        for cmd in [
            "",
            "X",
            "Cal",
            "Cal,mid",
            "Cal,mid,abc",
            "Cal,dry",
            "T,warm",
            "R,1",
        ] {
            assert_eq!(transfer(&mut bus, 0x63, cmd).0, 2, "{cmd:?}");
        }
        assert_eq!(transfer(&mut bus, 0x64, "Cal,mid,7.00").0, 2);
    }

    #[test]
    fn a_read_with_nothing_pending_is_no_data() {
        let mut bus = FakeBus::ph_and_ec();
        assert_eq!(read(&mut bus, 0x63).0, 255);
        assert_eq!(transfer(&mut bus, 0x63, "R").0, 1);
        assert_eq!(read(&mut bus, 0x63).0, 255);
    }

    #[test]
    fn a_read_before_the_processing_time_is_still_processing() {
        let mut bus = FakeBus::ph_and_ec().with_timing(Timing::Manual);
        bus.write(0x63, b"R").unwrap();
        bus.advance(Duration::from_millis(899));
        assert_eq!(read(&mut bus, 0x63).0, 254);
        bus.advance(Duration::from_millis(1));
        assert_eq!(read(&mut bus, 0x63), (1, "6.000".into()));

        bus.write(0x64, b"i").unwrap();
        let mut delay = bus.delay();
        delay.sleep(Duration::from_millis(300));
        assert_eq!(read(&mut bus, 0x64).0, 1);
        assert_eq!(bus.sleeps(), vec![Duration::from_millis(300)]);

        bus.set_processing_time(0x64, Some(Duration::from_secs(5)));
        bus.write(0x64, b"R").unwrap();
        bus.advance(Duration::from_secs(4));
        assert_eq!(read(&mut bus, 0x64).0, 254);
        bus.advance(Duration::from_secs(1));
        assert_eq!(read(&mut bus, 0x64).0, 1);
    }

    #[test]
    fn the_wall_clock_makes_an_early_read_wait() {
        let mut bus = FakeBus::ph_and_ec().with_timing(Timing::WallClock);
        // Long enough that no stall of this thread gets the read in late.
        bus.set_processing_time(0x63, Some(Duration::from_secs(3600)));
        bus.write(0x63, b"R").unwrap();
        assert_eq!(read(&mut bus, 0x63).0, 254);

        bus.set_processing_time(0x63, Some(Duration::from_millis(40)));
        bus.write(0x63, b"R").unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(read(&mut bus, 0x63).0, 1);
    }

    #[test]
    fn the_rtd_reports_in_the_scale_it_is_set_to() {
        let mut bus = FakeBus::new().with_circuit(EzoKind::Rtd, 0x66);
        bus.set_value(0x66, 25.0);
        assert_eq!(transfer(&mut bus, 0x66, "S,?"), (1, "?S,c".into()));
        assert_eq!(transfer(&mut bus, 0x66, "S,f"), (1, String::new()));
        assert_eq!(transfer(&mut bus, 0x66, "R"), (1, "77.000".into()));
        assert_eq!(transfer(&mut bus, 0x66, "S,k"), (1, String::new()));
        assert_eq!(transfer(&mut bus, 0x66, "R"), (1, "298.150".into()));
        assert_eq!(transfer(&mut bus, 0x66, "S,c"), (1, String::new()));
        assert_eq!(transfer(&mut bus, 0x66, "R"), (1, "25.000".into()));
        assert_eq!(transfer(&mut bus, 0x66, "S,x").0, 2);
    }

    #[test]
    fn the_ec_circuit_answers_for_its_outputs_and_cell_constant() {
        let mut bus = FakeBus::ph_and_ec();
        assert_eq!(transfer(&mut bus, 0x64, "O,EC,1"), (1, String::new()));
        assert_eq!(transfer(&mut bus, 0x64, "O,?"), (1, "?,O,EC".into()));
        assert_eq!(transfer(&mut bus, 0x64, "K,?"), (1, "?K,1.0".into()));
        assert_eq!(transfer(&mut bus, 0x64, "K,0.1"), (1, String::new()));
        assert_eq!(transfer(&mut bus, 0x64, "K,?"), (1, "?K,0.1".into()));
        for cmd in ["O,EC,0", "O,PH,1", "K,big"] {
            assert_eq!(transfer(&mut bus, 0x64, cmd).0, 2, "{cmd}");
        }
        // Neither belongs to the pH circuit.
        assert_eq!(transfer(&mut bus, 0x63, "K,?").0, 2);
        assert_eq!(transfer(&mut bus, 0x63, "S,c").0, 2);
    }

    #[test]
    fn an_export_is_read_string_by_string_and_an_import_puts_it_back() {
        let mut bus = FakeBus::ph_and_ec();
        bus.write(0x63, b"Cal,mid,7.00").unwrap();
        bus.write(0x63, b"Cal,low,4.00").unwrap();
        assert_eq!(transfer(&mut bus, 0x63, "Export,?"), (1, "?EXPORT,3,16".into()));
        let first = transfer(&mut bus, 0x63, "Export");
        let second = transfer(&mut bus, 0x63, "Export");
        assert_eq!((first.1.len(), second.1.len()), (12, 4));
        assert_eq!(transfer(&mut bus, 0x63, "Export"), (1, "*DONE".into()));
        // After `*DONE` it starts over.
        assert_eq!(transfer(&mut bus, 0x63, "Export"), first);

        bus.write(0x63, b"Cal,clear").unwrap();
        assert_eq!(transfer(&mut bus, 0x63, &format!("Import,{}", first.1)).0, 1);
        assert_eq!(
            bus.calibration_points(0x63),
            0,
            "nothing changes until the last string"
        );
        assert_eq!(transfer(&mut bus, 0x63, &format!("Import,{}", second.1)).0, 1);
        assert_eq!(bus.calibration_points(0x63), 2);

        // Another kind's export, and what isn't one at all.
        assert_eq!(transfer(&mut bus, 0x64, &format!("Import,{}", first.1)).0, 1);
        assert_eq!(transfer(&mut bus, 0x64, &format!("Import,{}", second.1)).0, 2);
        for cmd in ["Import", "Import,", "Import,XYZ", "Import,0123456789ABCDEF"] {
            assert_eq!(transfer(&mut bus, 0x64, cmd).0, 2, "{cmd}");
        }
        assert_eq!(bus.calibration_points(0x64), 0);
    }

    #[test]
    fn the_command_log_keeps_only_the_most_recent() {
        let mut bus = FakeBus::ph_and_ec();
        bus.write(0x63, b"i").unwrap();
        for _ in 0..COMMAND_LOG {
            bus.write(0x64, b"R").unwrap();
        }
        let log = bus.commands();
        assert_eq!(log.len(), COMMAND_LOG);
        assert!(log.iter().all(|(addr, c)| *addr == 0x64 && c == "R"));
    }

    #[test]
    fn faults_are_used_up_in_order() {
        let mut bus = FakeBus::ph_and_ec();
        for fault in [Fault::Busy, Fault::Code(9), Fault::Bus] {
            bus.fail_next(0x63, fault);
        }
        bus.write(0x63, b"R").unwrap();
        assert_eq!(read(&mut bus, 0x63).0, 254);
        assert_eq!(read(&mut bus, 0x63).0, 9);
        assert!(bus.read(0x63, &mut [0u8; RESPONSE_LEN]).is_err());
        assert_eq!(transfer(&mut bus, 0x63, "R").0, 1);
        // The EC circuit beside it never noticed.
        assert_eq!(transfer(&mut bus, 0x64, "R").0, 1);
    }

    #[test]
    fn an_empty_address_or_an_unplugged_circuit_does_not_ack() {
        let mut bus = FakeBus::ph_and_ec();
        assert!(bus.write(0x66, b"R").is_err());
        assert!(bus.read(0x66, &mut [0u8; RESPONSE_LEN]).is_err());
        bus.set_offline(0x63, true);
        assert!(bus.write(0x63, b"R").is_err());
        bus.set_offline(0x63, false);
        assert_eq!(transfer(&mut bus, 0x63, "R").0, 1);
        assert_eq!(bus.commands(), vec![(0x63, "R".to_owned())]);
    }

    #[test]
    fn a_clone_scripts_the_bus_another_thread_is_using() {
        let bus = FakeBus::ph_and_ec();
        bus.set_read_latency(Duration::from_millis(5));
        let mut theirs = bus.clone();
        let reader = std::thread::spawn(move || {
            (0..20)
                .map(|_| transfer(&mut theirs, 0x63, "R").1)
                .collect::<Vec<_>>()
        });
        bus.set_value(0x63, 7.5);
        let seen = reader.join().unwrap();
        assert_eq!(seen.last().unwrap(), "7.500");
    }
}
