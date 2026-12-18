//! What the box measures and how a measurement is described. These names are
//! the wire format too: the local API, the history and the publishers all
//! spell sensors, units and quality this way.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    Ph,
    Ec,
    WaterTemp,
}

impl SensorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SensorKind::Ph => "ph",
            SensorKind::Ec => "ec",
            SensorKind::WaterTemp => "water_temp",
        }
    }

    /// The canonical unit of [`Reading::value`].
    pub fn unit(self) -> &'static str {
        match self {
            SensorKind::Ph => "pH",
            SensorKind::Ec => "mS/cm",
            SensorKind::WaterTemp => "°C",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Good,
    Suspect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub sensor: SensorKind,
    /// In the sensor's canonical unit: pH, mS/cm, °C.
    pub value: f64,
    /// When the probe was read, not when the reading was stored or sent.
    pub ts: DateTime<Utc>,
    pub quality: Quality,
}

/// Where the reading loop puts what it read. History implements it; the loop
/// logs a failed store and keeps reading.
pub trait ReadingSink: Send + Sync {
    fn store(&self, readings: &[Reading]) -> anyhow::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    const KINDS: [SensorKind; 3] = [SensorKind::Ph, SensorKind::Ec, SensorKind::WaterTemp];

    #[test]
    fn sensors_serialise_as_their_wire_names() {
        for kind in KINDS {
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(kind.as_str()));
            assert_eq!(
                serde_json::from_value::<SensorKind>(json!(kind.as_str())).unwrap(),
                kind
            );
        }
        assert_eq!(KINDS.map(SensorKind::as_str), ["ph", "ec", "water_temp"]);
        assert!(serde_json::from_value::<SensorKind>(json!("pH")).is_err());
    }

    #[test]
    fn units_are_the_canonical_ones() {
        assert_eq!(KINDS.map(SensorKind::unit), ["pH", "mS/cm", "°C"]);
    }

    #[test]
    fn quality_serialises_in_snake_case() {
        assert_eq!(serde_json::to_value(Quality::Good).unwrap(), json!("good"));
        assert_eq!(serde_json::to_value(Quality::Suspect).unwrap(), json!("suspect"));
        assert!(serde_json::from_value::<Quality>(json!("bad")).is_err());
    }

    #[test]
    fn a_reading_round_trips_with_its_own_timestamp() {
        let reading = Reading {
            sensor: SensorKind::Ec,
            value: 1.413,
            ts: Utc.with_ymd_and_hms(2026, 12, 17, 8, 30, 0).unwrap(),
            quality: Quality::Good,
        };
        let wire = serde_json::to_value(&reading).unwrap();
        assert_eq!(
            wire,
            json!({"sensor": "ec", "value": 1.413, "ts": "2026-12-17T08:30:00Z", "quality": "good"})
        );
        assert_eq!(serde_json::from_value::<Reading>(wire).unwrap(), reading);
    }
}
