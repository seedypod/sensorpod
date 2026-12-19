//! What to do about the water, in a hydroponic tank (ADR 0016). The page
//! says where a reading sits against its target; this says what a person
//! does next, in the order to do it. The same lines go to the page and to
//! Slack, so they are worded here, once.
//!
//! The order is the point. Conductivity is put right before pH, because
//! the water or nutrients that move conductivity move pH too. Water that
//! has just gone in is left to mix before anything is said about either.
//! Nothing is said about a reading the box doesn't stand by.

use serde::Serialize;

use crate::config::{Target, Targets, Usage};
use crate::reading::SensorKind;

/// One thing to do. `about` is the sensor it is about, or `top_off`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Advice {
    pub about: &'static str,
    pub text: String,
}

/// Where the water stands, as far as the box stands by it: a value is
/// `None` when its probe is missing, uncalibrated, stale or doubted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Water {
    pub ph: Option<f64>,
    pub ec: Option<f64>,
    /// A top-off is still mixing.
    pub settling: bool,
}

fn span(target: Target, unit: &str) -> String {
    let unit = if unit == "pH" {
        String::new()
    } else {
        format!(" {unit}")
    };
    format!("{} to {}{unit}", target.low, target.high)
}

/// What to do, in order; nothing when the water is fine or `usage` isn't hydroponics.
pub fn advice(usage: Usage, water: Water, targets: &Targets) -> Vec<Advice> {
    if usage != Usage::Hydroponics {
        return Vec::new();
    }
    if water.settling {
        return vec![Advice {
            about: "top_off",
            text: "Wait for the top-off to settle before adjusting anything: let the pump mix the tank, \
                   about 20 to 30 minutes."
                .to_owned(),
        }];
    }
    let mut said = Vec::new();
    let ec_target = span(targets.ec, SensorKind::Ec.unit());
    let ec_off = match water.ec {
        Some(ec) if ec > targets.ec.high => {
            said.push(Advice {
                about: "ec",
                text: format!(
                    "EC is above target: add plain water, no nutrients, until it is within {ec_target}. \
                     If the tank is full, take some out first."
                ),
            });
            true
        }
        Some(ec) if ec < targets.ec.low => {
            said.push(Advice {
                about: "ec",
                text: format!(
                    "EC is below target: add nutrients a little at a time, and let each addition mix \
                     before reading again, until it is within {ec_target}."
                ),
            });
            true
        }
        _ => false,
    };
    let ph_way = match water.ph {
        Some(ph) if ph > targets.ph.high => Some(("above", "pH Down")),
        Some(ph) if ph < targets.ph.low => Some(("below", "pH Up")),
        _ => None,
    };
    if let Some((side, bottle)) = ph_way {
        let lead = if ec_off {
            "once EC is in range (changing it shifts pH too), add"
        } else {
            "add"
        };
        said.push(Advice {
            about: "ph",
            text: format!(
                "pH is {side} target: {lead} {bottle} a few drops at a time. Wait 15 to 20 minutes and \
                 read again before adding more, until it is within {}.",
                span(targets.ph, "pH"),
            ),
        });
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(ph: Option<f64>, ec: Option<f64>) -> Vec<(&'static str, String)> {
        let water = Water {
            ph,
            ec,
            settling: false,
        };
        advice(Usage::Hydroponics, water, &Targets::default())
            .into_iter()
            .map(|a| (a.about, a.text))
            .collect()
    }

    #[test]
    fn water_inside_its_targets_needs_nothing() {
        assert_eq!(said(Some(6.0), Some(1.5)), []);
        assert_eq!(
            said(Some(5.5), Some(2.0)),
            [],
            "the ends of a target are inside it"
        );
        assert_eq!(said(None, None), []);
    }

    #[test]
    fn conductivity_is_put_right_before_ph() {
        // The first box after its top-off: pH 7.2, EC 2.5, targets 5.5 to 6.5 and 1 to 2.
        assert_eq!(
            said(Some(7.2), Some(2.5)),
            [
                (
                    "ec",
                    "EC is above target: add plain water, no nutrients, until it is within 1 to 2 mS/cm. \
                     If the tank is full, take some out first."
                        .to_owned()
                ),
                (
                    "ph",
                    "pH is above target: once EC is in range (changing it shifts pH too), add pH Down a \
                     few drops at a time. Wait 15 to 20 minutes and read again before adding more, until \
                     it is within 5.5 to 6.5."
                        .to_owned()
                ),
            ]
        );
    }

    #[test]
    fn each_way_off_has_its_own_remedy() {
        assert_eq!(
            said(Some(6.0), Some(0.6)),
            [(
                "ec",
                "EC is below target: add nutrients a little at a time, and let each addition mix before \
                 reading again, until it is within 1 to 2 mS/cm."
                    .to_owned()
            )]
        );
        assert_eq!(
            said(Some(5.0), Some(1.5)),
            [(
                "ph",
                "pH is below target: add pH Up a few drops at a time. Wait 15 to 20 minutes and read \
                 again before adding more, until it is within 5.5 to 6.5."
                    .to_owned()
            )]
        );
        // A reading the box doesn't stand by is left out, and the other is still spoken to.
        assert_eq!(said(Some(7.0), None).len(), 1);
        assert!(said(Some(7.0), None)[0]
            .1
            .starts_with("pH is above target: add pH Down"));
    }

    #[test]
    fn a_settling_top_off_is_the_only_thing_said() {
        let water = Water {
            ph: Some(7.2),
            ec: Some(2.5),
            settling: true,
        };
        let all = advice(Usage::Hydroponics, water, &Targets::default());
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].about, "top_off");
        assert!(all[0].text.starts_with("Wait for the top-off to settle"));
    }

    #[test]
    fn nothing_is_advised_outside_hydroponics() {
        let water = Water {
            ph: Some(9.0),
            ec: Some(5.0),
            settling: false,
        };
        assert_eq!(advice(Usage::Other, water, &Targets::default()), []);
    }
}
