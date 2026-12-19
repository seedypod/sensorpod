//! Is the box well: what it is, how long it has run, whether each probe
//! read last round, and how much history it holds. Always 200 while the
//! daemon answers; `status` is `degraded` when something in it needs a look:
//! a probe that didn't read, a history that can't be read or isn't being
//! written, or a publisher that won't recover without a person (its token
//! refused, its readings rejected, or it never started). A publisher that is
//! backing off is retrying on its own and doesn't count.

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::ApiState;
use crate::history::Stats;
use crate::reading::SensorKind;

#[derive(Serialize)]
struct Probe {
    sensor: SensorKind,
    /// The circuit's I²C address.
    address: u16,
    /// Whether the last round got a reading from it.
    ok: bool,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum HistoryHealth {
    Ok {
        #[serde(flatten)]
        stats: Stats,
        /// Why the last round of readings couldn't be stored, while that lasts.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Failed {
        error: String,
    },
}

/// The publisher states that stay as they are until someone steps in.
const NEEDS_A_PERSON: [&str; 3] = ["unauthorized", "rejected", "failed"];

fn needs_a_person(publishers: &serde_json::Value) -> bool {
    publishers.as_array().is_some_and(|all| {
        all.iter()
            .filter_map(|p| p["state"].as_str())
            .any(|state| NEEDS_A_PERSON.contains(&state))
    })
}

#[derive(Serialize)]
pub(super) struct Health {
    pub status: &'static str,
    pub version: &'static str,
    /// What the owner calls the box, if they have said.
    pub name: Option<String>,
    now: DateTime<Utc>,
    pub uptime_s: u64,
    /// False until the clock has been set from the network since boot (the
    /// Pi has no clock of its own); readings taken before are `suspect`.
    pub clock_synchronized: bool,
    interval_s: u64,
    /// Whether the box is reading faster than that for a while, and why.
    boost: crate::boost::View,
    probes: Vec<Probe>,
    history: HistoryHealth,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publishers: Option<serde_json::Value>,
    /// How each event source is doing. It never changes `status`: the box
    /// reads the same with or without them.
    events: Vec<crate::events::SourceStatus>,
    /// How Slack is doing, on a box set up to send there. It never changes `status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    slack: Option<crate::notify::Status>,
}

pub(super) async fn health(State(state): State<ApiState>) -> Json<Health> {
    let latest = state.latest.borrow().clone();
    let probes: Vec<Probe> = state
        .configured
        .iter()
        .map(|p| {
            let error = latest.errors.get(&p.sensor).cloned();
            Probe {
                sensor: p.sensor,
                address: p.address,
                ok: error.is_none(),
                error,
            }
        })
        .collect();
    let stats = state.history.clone();
    let history = match super::blocking(move || stats.stats()).await {
        Ok(stats) => HistoryHealth::Ok {
            stats,
            error: state
                .history
                .store_error()
                .map(|e| format!("the last readings couldn't be stored: {e}")),
        },
        Err(e) => HistoryHealth::Failed { error: e.message },
    };
    let publishers = state.publishers.as_ref().map(|status| status());
    let well = probes.iter().all(|p| p.ok)
        && matches!(history, HistoryHealth::Ok { error: None, .. })
        && !publishers.as_ref().is_some_and(needs_a_person);
    Json(Health {
        status: if well { "ok" } else { "degraded" },
        version: env!("CARGO_PKG_VERSION"),
        name: state.settings.name(),
        now: state.now(),
        uptime_s: state.started.elapsed().as_secs(),
        clock_synchronized: state.clock_synchronized(),
        interval_s: state.settings.interval().get(),
        boost: state.boost.view(),
        probes,
        history,
        publishers,
        events: state.events.status(),
        slack: state.reporter.as_ref().map(|reporter| reporter.notifier.status()),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::{json, Value};
    use tokio::sync::watch;

    use super::*;
    use crate::config::Config;
    use crate::history::History;
    use crate::probes::testing::{fake_bus, handle, start};
    use crate::reading::{Quality, Reading, ReadingSink};
    use crate::sampler::Latest;
    use SensorKind::{Ec, Ph};

    fn the_box() -> (ApiState, History) {
        let history = History::open_in_memory(Duration::from_secs(86_400)).unwrap();
        let (_, latest) = watch::channel(Latest::default());
        let config: Config = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n"
            .parse()
            .unwrap();
        let bus = fake_bus(&[Ph, Ec]);
        let state = ApiState::new(&config, history.clone(), latest, handle(&bus, &[Ph, Ec]));
        (state, history)
    }

    async fn report(state: &ApiState) -> Value {
        serde_json::to_value(health(State(state.clone())).await.0).unwrap()
    }

    fn reading(value: f64) -> Reading {
        Reading {
            sensor: Ph,
            value,
            ts: start(),
            quality: Quality::Good,
            flag: None,
        }
    }

    #[tokio::test]
    async fn a_history_that_is_not_being_written_is_degraded_until_a_round_is_stored() {
        let (state, history) = the_box();
        let sink: &dyn ReadingSink = &history;
        sink.store(&[reading(6.0)]).unwrap();
        let well = report(&state).await;
        assert_eq!(well["status"], "ok");
        assert!(well["history"].get("error").is_none(), "{well}");

        // SQLite has no NaN, so this round can't be stored; reading the history still can.
        assert!(sink.store(&[reading(f64::NAN)]).is_err());
        let failing = report(&state).await;
        assert_eq!(failing["status"], "degraded");
        assert_eq!(failing["history"]["rows"], 1);
        let error = failing["history"]["error"].as_str().unwrap();
        assert!(
            error.starts_with("the last readings couldn't be stored: "),
            "{error}"
        );

        sink.store(&[reading(6.1)]).unwrap();
        assert_eq!(report(&state).await["status"], "ok");
    }

    #[tokio::test]
    async fn a_publisher_that_needs_a_person_is_degraded_and_one_backing_off_is_not() {
        for (publisher_state, status) in [
            ("ok", "ok"),
            ("backing_off", "ok"),
            ("unauthorized", "degraded"),
            ("rejected", "degraded"),
            ("failed", "degraded"),
        ] {
            let (state, _) = the_box();
            let publishers = json!([
                {"name": "a", "state": "ok"},
                {"name": "b", "state": publisher_state},
            ]);
            let shown = publishers.clone();
            let state = state.with_publishers(Arc::new(move || shown.clone()));
            let body = report(&state).await;
            assert_eq!(body["status"], status, "{publisher_state}");
            assert_eq!(body["publishers"], publishers);
        }
    }

    #[test]
    fn the_states_match_what_the_publishers_report() {
        use crate::publish::State;
        let name = |state: State| serde_json::to_value(state).unwrap();
        assert_eq!(
            json!(NEEDS_A_PERSON),
            json!([
                name(State::Unauthorized),
                name(State::Rejected),
                name(State::Failed)
            ])
        );
    }
}
