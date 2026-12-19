//! Atlas Scientific EZO circuits in I²C mode: pH (0x63), EC (0x64), RTD
//! (0x66). Protocol: write an ASCII command, wait (≈900 ms for `R`, 300 ms
//! for most others), read up to 32 bytes: `[code, ascii…, 0x00]` where code
//! 1 = ok, 2 = syntax error, 254 = still processing, 255 = no data.
//!
//! Ported from seedypod/core, `hal/crates/hal-drivers/src/ezo.rs` at revision
//! 02b3906b938f798436fde5888f71496a42f40430 (AGPL-3.0-only, as is this
//! repository), onto this crate's own types in place of core's `hal-core`
//! contract (ADR 0004). A protocol fix in either repository has to be carried
//! to the other by hand. Protocol facts come from Atlas Scientific's
//! datasheets; none of their sample code is used (ADR 0002).
//!
//! Units: EC is read from the circuit in µS/cm and returned in mS/cm, and EC
//! calibration references go the other way. Every other value is passed
//! through in the circuit's unit.

use std::time::Duration;

use crate::bus::{BusError, Delay, I2cBus};

pub const READ_WAIT: Duration = Duration::from_millis(900);
pub const SHORT_WAIT: Duration = Duration::from_millis(300);
pub const RESPONSE_LEN: usize = 32;
/// After the last string of an import the circuit restarts; nothing is asked of it for this long.
pub const REBOOT_WAIT: Duration = Duration::from_secs(2);
/// The longest string an export gives and an import takes.
pub const EXPORT_STRING_LEN: usize = 12;
/// More strings than any circuit exports (the pH and EC circuits give about ten).
pub const MAX_EXPORT_STRINGS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EzoKind {
    Ph,
    Ec,
    Rtd,
}

impl EzoKind {
    pub fn default_addr(self) -> u16 {
        match self {
            EzoKind::Ph => 0x63,
            EzoKind::Ec => 0x64,
            EzoKind::Rtd => 0x66,
        }
    }
    /// The unit [`Ezo::read`] returns.
    pub fn unit(self) -> &'static str {
        match self {
            EzoKind::Ph => "pH",
            EzoKind::Ec => "mS/cm",
            EzoKind::Rtd => "°C",
        }
    }
    /// How the circuit names itself in its `i` reply.
    pub fn circuit_name(self) -> &'static str {
        match self {
            EzoKind::Ph => "pH",
            EzoKind::Ec => "EC",
            EzoKind::Rtd => "RTD",
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EzoError {
    #[error("I²C bus: {0}")]
    Bus(#[from] BusError),
    /// Code 254, still there after one more wait.
    #[error("EZO: still processing")]
    StillProcessing,
    /// Code 2: the circuit didn't understand the command.
    #[error("EZO: syntax error")]
    Syntax,
    /// Code 255: nothing to send.
    #[error("EZO: no data")]
    NoData,
    #[error("EZO: malformed reply: {0}")]
    Malformed(String),
    #[error("EZO at 0x{addr:02X} answered {reply:?}, expected {expected}")]
    WrongCircuit {
        addr: u16,
        expected: &'static str,
        reply: String,
    },
    /// A calibration point refused before anything was sent.
    #[error("{0}")]
    Calibration(String),
    /// Calibration strings that can't be an export, refused before anything was sent.
    #[error("{0}")]
    Import(String),
    /// The circuit wouldn't take a setting its readings depend on.
    #[error("EZO: `{command}` wasn't accepted ({reason}), so its readings can't be trusted")]
    Setup { command: &'static str, reason: String },
}

/// A calibration step. pH references are in pH; EC references are in mS/cm
/// (the unit readings are returned in) and are sent as µS/cm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CalPoint {
    PhMid(f64),
    PhLow(f64),
    PhHigh(f64),
    EcDry,
    EcLow(f64),
    EcHigh(f64),
    Clear,
}

/// The pH probe's response against an ideal one, from `Slope,?`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slope {
    pub acid_pct: f64,
    pub base_pct: f64,
    /// Offset at the zero point, in mV; older firmware leaves it out.
    pub zero_mv: Option<f64>,
}

/// Split a raw response into its text, or the error its code stands for.
pub fn parse_response(buf: &[u8]) -> Result<String, EzoError> {
    let Some((&code, rest)) = buf.split_first() else {
        return Err(EzoError::Malformed("empty response".into()));
    };
    match code {
        1 => {
            let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
        }
        2 => Err(EzoError::Syntax),
        254 => Err(EzoError::StillProcessing),
        255 => Err(EzoError::NoData),
        other => Err(EzoError::Malformed(format!("unknown response code {other}"))),
    }
}

/// Turn the ASCII payload of an `R` into the value for this kind.
/// EC may answer `EC,TDS,SAL,SG` depending on output settings; the first
/// field is conductivity in µS/cm, returned as mS/cm.
pub fn parse_value(kind: EzoKind, text: &str) -> Result<f64, EzoError> {
    let first = text.split(',').next().unwrap_or("").trim();
    let v = first
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| EzoError::Malformed(format!("unparsable reading {text:?}")))?;
    Ok(match kind {
        EzoKind::Ec => v / 1000.0,
        _ => v,
    })
}

/// `?Slope,99.7,100.3,-0.89` → acid %, base %, zero-point offset in mV.
pub fn parse_slope(text: &str) -> Result<Slope, EzoError> {
    let bad = || EzoError::Malformed(format!("unexpected Slope,? reply {text:?}"));
    let mut fields = text.split(',').map(str::trim);
    if !fields.next().is_some_and(|f| f.eq_ignore_ascii_case("?Slope")) {
        return Err(bad());
    }
    let mut number = || {
        fields
            .next()
            .map(|f| f.parse::<f64>().ok().filter(|v| v.is_finite()))
    };
    let acid_pct = number().flatten().ok_or_else(bad)?;
    let base_pct = number().flatten().ok_or_else(bad)?;
    let zero_mv = match number() {
        Some(v) => Some(v.ok_or_else(bad)?),
        None => None,
    };
    Ok(Slope {
        acid_pct,
        base_pct,
        zero_mv,
    })
}

/// `?K,1.0` → the EC probe's cell constant. The datasheet's I²C example
/// prints the reply without the `?K,` prefix, so a bare number is taken too.
pub fn parse_cell_constant(text: &str) -> Result<f64, EzoError> {
    let text = text.trim();
    let number = match text.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("?K,") => &text[3..],
        _ => text,
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|k| k.is_finite())
        .ok_or_else(|| EzoError::Malformed(format!("unexpected K,? reply {text:?}")))
}

/// `?EXPORT,10,120` → how many strings the export is, and how many characters in all.
pub fn parse_export_info(text: &str) -> Result<(usize, usize), EzoError> {
    let bad = || EzoError::Malformed(format!("unexpected Export,? reply {text:?}"));
    let mut fields = text.split(',').map(str::trim);
    if !fields.next().is_some_and(|f| f.eq_ignore_ascii_case("?Export")) {
        return Err(bad());
    }
    let mut number = || fields.next().and_then(|f| f.parse::<usize>().ok());
    let strings = number()
        .filter(|n| (1..=MAX_EXPORT_STRINGS).contains(n))
        .ok_or_else(bad)?;
    let chars = number().ok_or_else(bad)?;
    Ok((strings, chars))
}

/// Whether `strings` could be a circuit's export: some, not too many, each
/// one to twelve letters and digits. What they mean is the circuit's own.
pub fn check_export(strings: &[String]) -> Result<(), EzoError> {
    let bad = |why: String| Err(EzoError::Import(why));
    if strings.is_empty() || strings.len() > MAX_EXPORT_STRINGS {
        return bad(format!(
            "an export is 1 to {MAX_EXPORT_STRINGS} strings, not {}",
            strings.len()
        ));
    }
    match strings.iter().find(|s| {
        s.is_empty() || s.len() > EXPORT_STRING_LEN || !s.bytes().all(|b| b.is_ascii_alphanumeric())
    }) {
        Some(odd) => bad(format!(
            "{odd:?} isn't an export string: each is 1 to {EXPORT_STRING_LEN} letters and digits"
        )),
        None => Ok(()),
    }
}

/// Turn a calibration point into the EZO `Cal,…` arguments, refusing points
/// the circuit doesn't have and implausible reference values.
pub fn calibration_args(kind: EzoKind, point: CalPoint) -> Result<String, EzoError> {
    use CalPoint::*;
    let bad = |why: String| Err(EzoError::Calibration(why));
    match (kind, point) {
        (_, Clear) => Ok("clear".into()),
        (EzoKind::Ph, PhMid(v) | PhLow(v) | PhHigh(v)) if (0.0..=14.0).contains(&v) => {
            let p = match point {
                PhMid(_) => "mid",
                PhLow(_) => "low",
                _ => "high",
            };
            Ok(format!("{p},{v:.2}"))
        }
        (EzoKind::Ph, PhMid(v) | PhLow(v) | PhHigh(v)) => bad(format!("pH reference {v} is outside 0–14")),
        (EzoKind::Ec, EcDry) => Ok("dry".into()),
        (EzoKind::Ec, EcLow(v) | EcHigh(v)) if v > 0.0 && v <= 500.0 => {
            let us = (v * 1000.0).round() as u64;
            if us == 0 {
                return bad(format!(
                    "EC reference {v} mS/cm is less than the 1 µS/cm the circuit can be given"
                ));
            }
            Ok(match point {
                EcLow(_) => format!("low,{us}"),
                _ => format!("high,{us}"),
            })
        }
        (EzoKind::Ec, EcLow(v) | EcHigh(v)) => bad(format!("EC reference {v} mS/cm is outside (0, 500]")),
        (k, p) => bad(format!("EZO {k:?} has no {p:?} calibration point")),
    }
}

pub struct Ezo<B: I2cBus, D: Delay> {
    bus: B,
    delay: D,
    kind: EzoKind,
    addr: u16,
}

impl<B: I2cBus, D: Delay> Ezo<B, D> {
    pub fn new(bus: B, delay: D, kind: EzoKind, addr: u16) -> Self {
        Self {
            bus,
            delay,
            kind,
            addr,
        }
    }

    pub fn kind(&self) -> EzoKind {
        self.kind
    }

    pub fn addr(&self) -> u16 {
        self.addr
    }

    /// Send a command, wait, and return the text reply.
    pub fn command(&mut self, cmd: &str, wait: Duration) -> Result<String, EzoError> {
        self.bus.write(self.addr, cmd.as_bytes())?;
        self.delay.sleep(wait);
        let mut buf = [0u8; RESPONSE_LEN];
        self.bus.read(self.addr, &mut buf)?;
        match parse_response(&buf) {
            // Still processing: give it one more wait.
            Err(EzoError::StillProcessing) => {
                self.delay.sleep(wait);
                self.bus.read(self.addr, &mut buf)?;
                parse_response(&buf)
            }
            other => other,
        }
    }

    /// `i` → `?i,pH,2.14`: confirms the circuit type without taking a reading.
    /// Returns the reply, which carries the firmware version.
    pub fn probe(&mut self) -> Result<String, EzoError> {
        let info = self.command("i", SHORT_WAIT)?;
        let want = self.kind.circuit_name();
        if info
            .split(',')
            .nth(1)
            .is_some_and(|t| t.trim().eq_ignore_ascii_case(want))
        {
            Ok(info)
        } else {
            Err(EzoError::WrongCircuit {
                addr: self.addr,
                expected: want,
                reply: info,
            })
        }
    }

    /// Put the settings [`Ezo::read`] depends on, which the circuit keeps
    /// across power cuts, the way it expects them: the RTD reporting °C
    /// (`S,c`) and the EC circuit with conductivity as an output (`O,EC,1`),
    /// so the first field of its reading is µS/cm. Sending either again
    /// changes nothing. A circuit that answers but won't take the setting is
    /// [`EzoError::Setup`]; one that doesn't answer is the bus error.
    pub fn configure(&mut self) -> Result<(), EzoError> {
        let command = match self.kind {
            EzoKind::Ph => return Ok(()),
            EzoKind::Ec => "O,EC,1",
            EzoKind::Rtd => "S,c",
        };
        match self.command(command, SHORT_WAIT) {
            Ok(_) => Ok(()),
            Err(bus @ EzoError::Bus(_)) => Err(bus),
            Err(e) => Err(EzoError::Setup {
                command,
                reason: e.to_string(),
            }),
        }
    }

    /// `K,?` → the cell constant the EC circuit is set for (1.0 for the K 1.0 probe).
    pub fn cell_constant(&mut self) -> Result<f64, EzoError> {
        parse_cell_constant(&self.command("K,?", SHORT_WAIT)?)
    }

    /// `R` → one reading, in [`EzoKind::unit`].
    pub fn read(&mut self) -> Result<f64, EzoError> {
        let text = self.command("R", READ_WAIT)?;
        parse_value(self.kind, &text)
    }

    /// Store a calibration point on the circuit. Refused without touching
    /// the bus if this circuit has no such point or the reference is implausible.
    pub fn calibrate(&mut self, point: CalPoint) -> Result<(), EzoError> {
        let args = calibration_args(self.kind, point)?;
        self.command(&format!("Cal,{args}"), READ_WAIT).map(|_| ())
    }

    /// `Cal,?` → number of calibration points stored.
    pub fn calibration_points(&mut self) -> Result<u8, EzoError> {
        let r = self.command("Cal,?", SHORT_WAIT)?;
        r.rsplit(',')
            .next()
            .and_then(|n| n.trim().parse().ok())
            .ok_or_else(|| EzoError::Malformed(format!("unexpected Cal,? reply {r:?}")))
    }

    /// `Slope,?` → how the pH probe compares with an ideal one. Only the pH
    /// circuit has it; the others answer with a syntax error.
    pub fn slope(&mut self) -> Result<Slope, EzoError> {
        parse_slope(&self.command("Slope,?", SHORT_WAIT)?)
    }

    /// The circuit's calibration as it gives it for safekeeping: `Export,?`
    /// says how many strings and characters, then each `Export` gives the
    /// next string until `*DONE`. An export someone else left half read
    /// starts in the middle, so one that doesn't add up is read once more,
    /// from the start the `*DONE` put it back to. The real circuits count the
    /// closing `*DONE` among the strings (a pH circuit said 6 and gave 5, an
    /// EC 11 and gave 10), which the datasheet's example doesn't; either
    /// count is taken, and the characters have to match exactly.
    pub fn export(&mut self) -> Result<Vec<String>, EzoError> {
        let mut last = None;
        for _ in 0..2 {
            let (count, chars) = parse_export_info(&self.command("Export,?", SHORT_WAIT)?)?;
            let mut strings = Vec::with_capacity(count);
            let mut done = false;
            while !done && strings.len() <= MAX_EXPORT_STRINGS {
                let next = self.command("Export", SHORT_WAIT)?;
                done = next.trim().eq_ignore_ascii_case("*DONE");
                if !done {
                    strings.push(next.trim().to_owned());
                }
            }
            let read: usize = strings.iter().map(String::len).sum();
            if done && (strings.len() == count || strings.len() + 1 == count) && read == chars {
                check_export(&strings).map_err(|e| EzoError::Malformed(e.to_string()))?;
                return Ok(strings);
            }
            last = Some((count, chars, strings.len(), read));
        }
        Err(EzoError::Malformed(format!(
            "the export didn't add up: (strings, characters, strings read, characters read) = {last:?}"
        )))
    }

    /// Put an export back, string by string in its order (`Import,<string>`).
    /// With the last one in, the circuit restarts on the calibration they
    /// carry, and may do so before it answers; the wait after it is for that.
    /// Strings that can't be an export are refused before anything is sent.
    /// A failure part-way leaves the circuit waiting for the rest: what it
    /// then holds isn't known until it is asked.
    pub fn import(&mut self, strings: &[String]) -> Result<(), EzoError> {
        check_export(strings)?;
        for (i, string) in strings.iter().enumerate() {
            match self.command(&format!("Import,{string}"), SHORT_WAIT) {
                Ok(_) => {}
                Err(EzoError::Bus(_) | EzoError::NoData) if i + 1 == strings.len() => {}
                Err(e) => return Err(e),
            }
        }
        self.delay.sleep(REBOOT_WAIT);
        Ok(())
    }

    /// Temperature compensation (`T,<°C>`) for pH and EC.
    pub fn set_temperature_compensation(&mut self, celsius: f64) -> Result<(), EzoError> {
        self.command(&format!("T,{celsius:.1}"), SHORT_WAIT).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeBus, FakeDelay, Fault, Timing};

    fn reply(code: u8, text: &str) -> Vec<u8> {
        let mut v = vec![code];
        v.extend_from_slice(text.as_bytes());
        v.resize(RESPONSE_LEN, 0);
        v
    }

    /// A circuit of `kind` at its default address, on a clock only the driver's waits move.
    fn circuit(kind: EzoKind) -> (FakeBus, Ezo<FakeBus, FakeDelay>) {
        let bus = FakeBus::new()
            .with_timing(Timing::Manual)
            .with_circuit(kind, kind.default_addr());
        let ezo = Ezo::new(bus.clone(), bus.delay(), kind, kind.default_addr());
        (bus, ezo)
    }

    fn commands(bus: &FakeBus) -> Vec<String> {
        bus.commands().into_iter().map(|(_, c)| c).collect()
    }

    #[test]
    fn response_codes_are_mapped() {
        assert_eq!(parse_response(&reply(1, "6.12")).unwrap(), "6.12");
        assert_eq!(parse_response(&reply(2, "")), Err(EzoError::Syntax));
        assert_eq!(parse_response(&reply(254, "")), Err(EzoError::StillProcessing));
        assert_eq!(parse_response(&reply(255, "")), Err(EzoError::NoData));
        assert!(matches!(
            parse_response(&reply(9, "")),
            Err(EzoError::Malformed(_))
        ));
        assert!(matches!(parse_response(&[]), Err(EzoError::Malformed(_))));
    }

    #[test]
    fn values_parse_per_kind() {
        assert_eq!(parse_value(EzoKind::Ph, "6.12").unwrap(), 6.12);
        assert_eq!(parse_value(EzoKind::Ec, "1413,706,0.70,1.00").unwrap(), 1.413);
        assert_eq!(parse_value(EzoKind::Rtd, "21.50").unwrap(), 21.5);
        assert!(matches!(
            parse_value(EzoKind::Ph, ""),
            Err(EzoError::Malformed(_))
        ));
        assert!(matches!(
            parse_value(EzoKind::Ph, "NaN"),
            Err(EzoError::Malformed(_))
        ));
        assert_eq!(EzoKind::Ec.default_addr(), 0x64);
        assert_eq!(EzoKind::Ph.unit(), "pH");
        assert_eq!(EzoKind::Ec.unit(), "mS/cm");
    }

    #[test]
    fn read_sends_r_waits_and_parses() {
        let (bus, mut s) = circuit(EzoKind::Ph);
        bus.set_value(0x63, 6.12);
        assert_eq!(s.kind(), EzoKind::Ph);
        assert_eq!(s.addr(), 0x63);
        assert_eq!(s.read().unwrap(), 6.12);
        assert_eq!(bus.commands(), vec![(0x63, "R".to_owned())]);
        assert_eq!(bus.sleeps(), vec![READ_WAIT]);
    }

    #[test]
    fn ec_is_read_in_microsiemens_and_returned_in_millisiemens() {
        let (bus, mut s) = circuit(EzoKind::Ec);
        bus.set_value(0x64, 1413.0);
        assert_eq!(s.read().unwrap(), 1.413);
    }

    #[test]
    fn still_processing_is_retried_once() {
        let (bus, mut s) = circuit(EzoKind::Rtd);
        bus.set_value(0x66, 22.0);
        bus.fail_next(0x66, Fault::Busy);
        assert_eq!(s.read().unwrap(), 22.0);
        assert_eq!(bus.sleeps().len(), 2);
        bus.fail_next(0x66, Fault::Busy);
        bus.fail_next(0x66, Fault::Busy);
        assert_eq!(s.read(), Err(EzoError::StillProcessing));
    }

    #[test]
    fn a_circuit_slower_than_the_wait_gets_one_more_wait() {
        let (bus, mut s) = circuit(EzoKind::Ph);
        bus.set_processing_time(0x63, Some(READ_WAIT + Duration::from_millis(500)));
        assert!(s.read().is_ok());
        assert_eq!(bus.sleeps(), vec![READ_WAIT, READ_WAIT]);
        bus.set_processing_time(0x63, Some(READ_WAIT * 3));
        assert_eq!(s.read(), Err(EzoError::StillProcessing));
    }

    #[test]
    fn circuit_errors_come_back_typed() {
        let (bus, mut s) = circuit(EzoKind::Ph);
        bus.fail_next(0x63, Fault::Syntax);
        assert_eq!(s.read(), Err(EzoError::Syntax));
        bus.fail_next(0x63, Fault::NoData);
        assert_eq!(s.read(), Err(EzoError::NoData));
        bus.fail_next(0x63, Fault::Text("*ER".into()));
        assert!(matches!(s.read(), Err(EzoError::Malformed(_))));
        bus.fail_next(0x63, Fault::Bus);
        assert!(matches!(s.read(), Err(EzoError::Bus(_))));
        assert_eq!(s.command("Bogus", SHORT_WAIT), Err(EzoError::Syntax));
        assert!(s.read().is_ok());
    }

    #[test]
    fn probe_checks_the_circuit_type() {
        let (_, mut s) = circuit(EzoKind::Ph);
        assert_eq!(s.probe().unwrap(), "?i,pH,2.14");
        // An EC circuit sitting at the address the pH one is expected on.
        let bus = FakeBus::new().with_circuit(EzoKind::Ec, 0x63);
        let mut s = Ezo::new(bus.clone(), bus.delay(), EzoKind::Ph, 0x63);
        assert!(matches!(
            s.probe(),
            Err(EzoError::WrongCircuit {
                addr: 0x63,
                expected: "pH",
                ..
            })
        ));
        let mut s = Ezo::new(bus.clone(), bus.delay(), EzoKind::Ph, 0x50);
        assert!(matches!(s.probe(), Err(EzoError::Bus(_))));
    }

    #[test]
    fn calibration_helpers_spell_the_commands() {
        let (bus, mut s) = circuit(EzoKind::Ph);
        s.calibrate(CalPoint::PhMid(7.0)).unwrap();
        s.calibrate(CalPoint::PhLow(4.0)).unwrap();
        assert_eq!(s.calibration_points().unwrap(), 2);
        s.set_temperature_compensation(21.26).unwrap();
        s.calibrate(CalPoint::Clear).unwrap();
        assert_eq!(s.calibration_points().unwrap(), 0);
        assert_eq!(
            commands(&bus),
            vec![
                "Cal,mid,7.00",
                "Cal,low,4.00",
                "Cal,?",
                "T,21.3",
                "Cal,clear",
                "Cal,?"
            ]
        );
        assert_eq!(bus.temperature(0x63), 21.3);
        bus.fail_next(0x63, Fault::Text("garbage".into()));
        assert!(matches!(s.calibration_points(), Err(EzoError::Malformed(_))));
    }

    #[test]
    fn ec_calibrates_dry_then_low_and_high() {
        let (bus, mut s) = circuit(EzoKind::Ec);
        s.calibrate(CalPoint::EcDry).unwrap();
        s.calibrate(CalPoint::EcLow(12.88)).unwrap();
        s.calibrate(CalPoint::EcHigh(80.0)).unwrap();
        assert_eq!(s.calibration_points().unwrap(), 2);
        assert_eq!(
            commands(&bus),
            vec!["Cal,dry", "Cal,low,12880", "Cal,high,80000", "Cal,?"]
        );
    }

    #[test]
    fn calibration_points_map_to_ezo_arguments() {
        use CalPoint::*;
        assert_eq!(calibration_args(EzoKind::Ph, PhMid(7.0)).unwrap(), "mid,7.00");
        assert_eq!(calibration_args(EzoKind::Ph, PhLow(4.0)).unwrap(), "low,4.00");
        assert_eq!(calibration_args(EzoKind::Ph, PhHigh(10.0)).unwrap(), "high,10.00");
        assert_eq!(calibration_args(EzoKind::Ph, Clear).unwrap(), "clear");
        assert_eq!(calibration_args(EzoKind::Ec, EcDry).unwrap(), "dry");
        assert_eq!(calibration_args(EzoKind::Ec, EcLow(1.413)).unwrap(), "low,1413");
        assert_eq!(calibration_args(EzoKind::Ec, EcHigh(80.0)).unwrap(), "high,80000");
        assert_eq!(calibration_args(EzoKind::Rtd, Clear).unwrap(), "clear");
        assert_eq!(calibration_args(EzoKind::Ec, EcLow(0.0005)).unwrap(), "low,1");
    }

    #[test]
    fn implausible_calibrations_are_refused_before_touching_the_bus() {
        use CalPoint::*;
        for (k, p) in [
            (EzoKind::Ph, PhMid(15.0)),
            (EzoKind::Ph, PhMid(-0.1)),
            (EzoKind::Ph, PhMid(f64::NAN)),
            (EzoKind::Ph, EcDry),
            (EzoKind::Ph, EcLow(1.413)),
            (EzoKind::Ec, EcLow(0.0)),
            // 0.1 µS/cm would go out as `Cal,low,0`.
            (EzoKind::Ec, EcLow(0.0001)),
            (EzoKind::Ec, EcHigh(0.0004)),
            (EzoKind::Ec, EcHigh(501.0)),
            (EzoKind::Ec, EcHigh(f64::INFINITY)),
            (EzoKind::Ec, PhMid(7.0)),
            (EzoKind::Rtd, PhLow(4.0)),
            (EzoKind::Rtd, EcDry),
        ] {
            assert!(
                matches!(calibration_args(k, p), Err(EzoError::Calibration(_))),
                "{k:?} {p:?}"
            );
        }
        let (bus, mut s) = circuit(EzoKind::Ph);
        assert!(s.calibrate(PhMid(99.0)).is_err());
        assert!(bus.commands().is_empty());
    }

    #[test]
    fn slope_is_parsed_and_only_ph_has_it() {
        assert_eq!(
            parse_slope("?Slope,99.7,100.3,-0.89").unwrap(),
            Slope {
                acid_pct: 99.7,
                base_pct: 100.3,
                zero_mv: Some(-0.89)
            }
        );
        assert_eq!(parse_slope("?SLOPE,98.0,97.5").unwrap().zero_mv, None);
        for bad in [
            "",
            "?Slope",
            "?Slope,99.7",
            "?Slope,a,b",
            "?Slope,99.7,100.3,x",
            "?Cal,2",
        ] {
            assert!(matches!(parse_slope(bad), Err(EzoError::Malformed(_))), "{bad:?}");
        }
        let (bus, mut s) = circuit(EzoKind::Ph);
        assert_eq!(s.slope().unwrap().acid_pct, 100.0);
        s.calibrate(CalPoint::PhMid(7.0)).unwrap();
        assert_eq!(s.slope().unwrap().acid_pct, 99.7);
        assert_eq!(commands(&bus), vec!["Slope,?", "Cal,mid,7.00", "Slope,?"]);
        let (_, mut s) = circuit(EzoKind::Ec);
        assert_eq!(s.slope(), Err(EzoError::Syntax));
    }

    #[test]
    fn configuring_sets_what_a_reading_depends_on() {
        let (bus, mut rtd) = circuit(EzoKind::Rtd);
        bus.clone().write(0x66, b"S,f").unwrap();
        rtd.configure().unwrap();
        bus.set_value(0x66, 25.0);
        assert_eq!(rtd.read().unwrap(), 25.0, "back in °C");
        assert_eq!(commands(&bus), vec!["S,f", "S,c", "R"]);

        let (bus, mut ec) = circuit(EzoKind::Ec);
        ec.configure().unwrap();
        assert_eq!(commands(&bus), vec!["O,EC,1"]);

        let (bus, mut ph) = circuit(EzoKind::Ph);
        ph.configure().unwrap();
        assert!(bus.commands().is_empty(), "the pH circuit has nothing to set");
    }

    #[test]
    fn a_setting_the_circuit_refuses_is_told_apart_from_a_silent_circuit() {
        let (bus, mut rtd) = circuit(EzoKind::Rtd);
        bus.fail_next(0x66, Fault::Syntax);
        let refused = rtd.configure().unwrap_err();
        assert_eq!(
            refused,
            EzoError::Setup {
                command: "S,c",
                reason: "EZO: syntax error".into()
            }
        );
        assert!(refused.to_string().contains("`S,c` wasn't accepted"), "{refused}");

        bus.set_offline(0x66, true);
        assert!(matches!(rtd.configure(), Err(EzoError::Bus(_))));
    }

    #[test]
    fn the_cell_constant_is_read_back() {
        assert_eq!(parse_cell_constant("?K,1.0").unwrap(), 1.0);
        assert_eq!(parse_cell_constant("?k,0.1").unwrap(), 0.1);
        assert_eq!(parse_cell_constant("10.0").unwrap(), 10.0);
        for bad in ["", "?K,", "?K,one", "?Cal,2"] {
            assert!(
                matches!(parse_cell_constant(bad), Err(EzoError::Malformed(_))),
                "{bad:?}"
            );
        }
        let (bus, mut ec) = circuit(EzoKind::Ec);
        assert_eq!(ec.cell_constant().unwrap(), 1.0);
        bus.clone().write(0x64, b"K,10").unwrap();
        assert_eq!(ec.cell_constant().unwrap(), 10.0);
        let (_, mut ph) = circuit(EzoKind::Ph);
        assert_eq!(ph.cell_constant(), Err(EzoError::Syntax));
    }

    #[test]
    fn the_export_reply_and_its_strings_are_checked() {
        assert_eq!(parse_export_info("?EXPORT,10,120").unwrap(), (10, 120));
        assert_eq!(parse_export_info("?Export, 2, 16").unwrap(), (2, 16));
        for bad in [
            "",
            "?EXPORT",
            "?EXPORT,10",
            "?EXPORT,0,0",
            "?EXPORT,99,1188",
            "?EXPORT,a,b",
            "?Cal,2",
        ] {
            assert!(
                matches!(parse_export_info(bad), Err(EzoError::Malformed(_))),
                "{bad:?}"
            );
        }
        let strings = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(check_export(&strings(&["59 6F75206172"[..2].trim(), "0A"])).is_ok());
        for bad in [
            strings(&[]),
            strings(&[""]),
            strings(&["0123456789ABC"]),
            strings(&["59,6F"]),
            strings(&["59 6F"]),
            strings(&["R\r"]),
            vec!["00".to_owned(); MAX_EXPORT_STRINGS + 1],
        ] {
            assert!(matches!(check_export(&bad), Err(EzoError::Import(_))), "{bad:?}");
        }
    }

    #[test]
    fn a_calibration_is_exported_and_imported_whole() {
        let (bus, mut ph) = circuit(EzoKind::Ph);
        ph.calibrate(CalPoint::PhMid(7.0)).unwrap();
        ph.calibrate(CalPoint::PhHigh(10.0)).unwrap();
        let exported = ph.export().unwrap();
        assert_eq!(exported.len(), 2);
        assert!(exported.iter().all(|s| s.len() <= EXPORT_STRING_LEN));
        assert_eq!(
            commands(&bus)[2..],
            ["Export,?", "Export", "Export", "Export"],
            "asked how much, then read to *DONE"
        );

        ph.calibrate(CalPoint::Clear).unwrap();
        let before = bus.sleeps().len();
        ph.import(&exported).unwrap();
        assert_eq!(ph.calibration_points().unwrap(), 2);
        assert_eq!(
            bus.sleeps()[before..],
            [SHORT_WAIT, SHORT_WAIT, REBOOT_WAIT, SHORT_WAIT],
            "the circuit is left alone while it restarts"
        );
    }

    #[test]
    fn an_export_left_half_read_is_read_again_from_the_start() {
        let (bus, mut ph) = circuit(EzoKind::Ph);
        let whole = ph.export().unwrap();
        // Someone read one string and went away; the next read starts in the middle.
        ph.command("Export", SHORT_WAIT).unwrap();
        let before = bus.commands().len();
        assert_eq!(ph.export().unwrap(), whole);
        assert_eq!(
            commands(&bus)[before..],
            ["Export,?", "Export", "Export", "Export,?", "Export", "Export", "Export"]
        );

        bus.fail_next(0x63, Fault::Text("garbage".into()));
        assert!(matches!(ph.export(), Err(EzoError::Malformed(_))));
    }

    #[test]
    fn an_import_is_refused_before_the_bus_or_stops_at_the_first_refusal() {
        let (bus, mut ec) = circuit(EzoKind::Ec);
        assert!(matches!(ec.import(&[]), Err(EzoError::Import(_))));
        assert!(matches!(ec.import(&["R,1".to_owned()]), Err(EzoError::Import(_))));
        assert!(bus.commands().is_empty());

        // The pH circuit's export isn't the EC circuit's.
        let (_, mut ph) = circuit(EzoKind::Ph);
        let foreign = ph.export().unwrap();
        assert_eq!(ec.import(&foreign), Err(EzoError::Syntax));

        // The circuit restarting before it answers the last string isn't a failure.
        let own = ec.export().unwrap();
        bus.fail_next(0x64, Fault::Busy);
        assert_eq!(
            ec.import(&own[..1]),
            Ok(()),
            "a string alone is taken, pending the rest"
        );
        let (bus, mut ec) = circuit(EzoKind::Ec);
        let own = ec.export().unwrap();
        ec.command(&format!("Import,{}", own[0]), SHORT_WAIT).unwrap();
        bus.fail_next(0x64, Fault::NoData);
        assert_eq!(ec.import(&own[1..]), Ok(()));
    }

    #[test]
    fn one_bus_serves_several_circuits_by_reference() {
        let mut bus = FakeBus::ph_and_ec();
        let mut delay = bus.delay();
        assert!(Ezo::new(&mut bus, &mut delay, EzoKind::Ph, 0x63).probe().is_ok());
        assert!(Ezo::new(&mut bus, &mut delay, EzoKind::Ec, 0x64).probe().is_ok());
    }
}
