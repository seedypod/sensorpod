//! The daemon's side of self-update (ADR 0007). It has no privileges and gains none: to ask
//! for a check or an update it leaves an empty-handed request, a file whose name is the whole
//! message, in its own state directory. A root helper (`packaging/sensorsd-update`), started
//! by a systemd path unit, does the work and writes what happened where this module reads it.
//!
//! Nothing here reaches the network, picks what is installed, or names where it comes from.
//! The helper reads the channel from the config file itself and downloads only that channel's
//! official build, so the most a request can do, whoever sends it, is install that build.
//!
//! Nothing here is on the reading loop's path either: the API's handlers and [`Updater::run`]
//! read a few small files and write one.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use crate::config::{Channel, UpdateConfig};
use crate::version;

/// How often [`Updater::run`] looks at whether a check or an automatic update is due.
const TEND_EVERY: Duration = Duration::from_secs(60);
/// A request the helper hasn't taken after this long isn't going to be taken.
const REQUEST_PATIENCE: TimeDelta = TimeDelta::seconds(120);
/// A run whose status hasn't moved for this long was cut off (a power cut, a kill). The
/// helper's longest silent step is a download it gives up on after ten minutes.
const RUN_PATIENCE: TimeDelta = TimeDelta::minutes(15);
/// A check that failed is tried again this soon, when the configured interval is longer.
const RETRY_FAILED_CHECK: TimeDelta = TimeDelta::hours(1);

/// The steps the helper reports while it works, in order.
const RUNNING: [&str; 6] = [
    "downloading",
    "verifying",
    "swapping",
    "starting",
    "health",
    "rolling-back",
];
/// How a run ends. `refused` changed nothing on the box.
const FINISHED: [&str; 4] = ["done", "refused", "rolled-back", "rollback-failed"];

/// Where the helper and the files shared with it are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The helper; updates are offered only where it is installed.
    pub helper: PathBuf,
    /// The daemon's own directory, where it leaves requests.
    pub requests: PathBuf,
    /// The helper's directory, which the daemon only reads.
    pub state: PathBuf,
}

impl Paths {
    /// Where `scripts/install` puts them. The helper and its path unit know the same places.
    pub fn installed() -> Self {
        Self {
            helper: "/usr/local/sbin/sensorsd-update".into(),
            requests: "/var/lib/sensorsd".into(),
            state: "/var/lib/sensorsd-update".into(),
        }
    }

    fn check_request(&self) -> PathBuf {
        self.requests.join("update-request-check")
    }

    fn start_request(&self) -> PathBuf {
        self.requests.join("update-request-start")
    }
}

/// A build: what runs now, or what a channel offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Build {
    pub version: String,
    /// The commit it was built from; `null` for a build that doesn't know.
    pub commit: Option<String>,
    /// Version and short commit, as `sensorsd --version` prints it.
    pub build: String,
}

/// The channel's newest build, as of the last check that reached GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Latest {
    #[serde(flatten)]
    pub build: Build,
    /// When CI built it.
    pub built: Option<String>,
    /// When the box last saw it.
    pub checked: DateTime<Utc>,
}

/// The last attempt to check, whether or not it reached GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// A check has been asked for and hasn't finished.
    pub running: bool,
    pub at: Option<DateTime<Utc>>,
    /// Why the last attempt found nothing out, when it didn't.
    pub error: Option<String>,
}

/// One end of an update, as the helper wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusBuild {
    pub version: Option<String>,
    pub commit: Option<String>,
}

/// The helper's account of its current or last run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// A step from `downloading` to `rolling-back`, or how it ended: `done`, `refused`
    /// (nothing changed), `rolled-back`, `rollback-failed`, or `interrupted` for a run that
    /// stopped reporting.
    pub state: String,
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub from: Option<StatusBuild>,
    #[serde(default)]
    pub to: Option<StatusBuild>,
    /// Why, for programs: `up_to_date`, `offline`, `no_release`, `checksum`, `unhealthy`, …
    #[serde(default)]
    pub code: Option<String>,
    /// Why, for a person.
    #[serde(default)]
    pub message: Option<String>,
}

/// Everything `GET /api/update` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Info {
    /// Whether this box can update itself: the helper is installed.
    pub available: bool,
    pub current: Build,
    pub channel: Channel,
    pub auto: bool,
    pub check_interval_h: u32,
    pub latest: Option<Latest>,
    /// The channel's newest build isn't the one running.
    pub update_available: bool,
    pub check: Check,
    /// `idle`, `queued` (asked for, not yet begun), or the step the helper is on.
    pub state: String,
    pub running: bool,
    /// The run in progress, or the last one: its result is how the last update went.
    pub last: Option<Status>,
    /// Something about the update machinery itself that needs a person.
    pub problem: Option<String>,
}

/// Why a request wasn't left for the helper.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error(
        "this box can't update itself: the update helper isn't installed. Run scripts/install on it once"
    )]
    Unavailable,
    #[error("an update is already running")]
    Busy,
    #[error("couldn't leave the request for the update helper: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Deserialize)]
struct CheckFile {
    at: DateTime<Utc>,
    channel: String,
    latest: LatestFile,
}

#[derive(Deserialize)]
struct LatestFile {
    version: String,
    commit: String,
    #[serde(default)]
    built: Option<String>,
}

#[derive(Deserialize)]
struct CheckFailedFile {
    at: DateTime<Utc>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone)]
pub struct Updater {
    config: UpdateConfig,
    paths: Arc<Paths>,
    started: DateTime<Utc>,
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// How long ago a file was last written, if it is there.
fn age(path: &Path, now: DateTime<Utc>) -> Option<TimeDelta> {
    let written = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    Some(now - DateTime::<Utc>::from(written))
}

impl Updater {
    pub fn new(config: UpdateConfig, paths: Paths) -> Self {
        Self {
            config,
            paths: Arc::new(paths),
            started: Utc::now(),
        }
    }

    fn available(&self) -> bool {
        self.paths.helper.is_file() && self.paths.state.is_dir()
    }

    /// A request that is waiting for the helper and may still be taken.
    fn waiting(&self, request: &Path, now: DateTime<Utc>) -> bool {
        age(request, now).is_some_and(|age| age <= REQUEST_PATIENCE)
    }

    fn status(&self, now: DateTime<Utc>) -> Option<Status> {
        let mut status: Status = read(&self.paths.state.join("status.json"))?;
        let state = status.state.as_str();
        if RUNNING.contains(&state) {
            if now - status.at > RUN_PATIENCE {
                status.state = "interrupted".to_owned();
                status.message = Some(
                    "the update stopped part-way and never said how it ended (a power cut?). Check the version \
                     above; `sudo sensorsd-update --rollback` on the box puts the previous build back"
                        .to_owned(),
                );
            }
        } else if !FINISHED.contains(&state) {
            return None;
        }
        Some(status)
    }

    /// Where things stand, read from the helper's files as they are now.
    pub fn info(&self, now: DateTime<Utc>) -> Info {
        let current = Build {
            version: version::VERSION.to_owned(),
            commit: version::commit().map(str::to_owned),
            build: version::BUILD.to_owned(),
        };
        let channel = self.config.channel.as_str();
        let checked: Option<CheckFile> = read(&self.paths.state.join("check.json"));
        let failed: Option<CheckFailedFile> = read(&self.paths.state.join("check-failed.json"));
        // The helper reads the channel from the config with a plainer parser than the daemon's.
        // A check made since this start for another channel means the two read it differently.
        let problem = checked
            .as_ref()
            .filter(|check| check.channel != channel && check.at > self.started)
            .map(|check| {
                format!(
                    "the update helper reads the channel as \"{}\" where sensorsd reads \"{channel}\": in the \
                     config, write it as `channel = \"{channel}\"` on a line of its own under [update]",
                    check.channel
                )
            });
        let latest = checked
            .filter(|check| check.channel == channel)
            .map(|check| Latest {
                build: Build {
                    build: format!("{}+{}", check.latest.version, short(&check.latest.commit)),
                    version: check.latest.version,
                    commit: Some(check.latest.commit),
                },
                built: check.latest.built,
                checked: check.at,
            });
        let update_available = latest
            .as_ref()
            .is_some_and(|latest| latest.build.commit != current.commit);
        let failed = failed.filter(|failed| latest.as_ref().is_none_or(|latest| failed.at >= latest.checked));
        let check = Check {
            running: self.waiting(&self.paths.check_request(), now),
            at: failed
                .as_ref()
                .map(|failed| failed.at)
                .or(latest.as_ref().map(|latest| latest.checked)),
            error: failed.map(|failed| {
                failed
                    .message
                    .unwrap_or_else(|| "the check didn't finish".to_owned())
            }),
        };
        let last = self.status(now);
        let state = if self.waiting(&self.paths.start_request(), now) {
            "queued"
        } else {
            last.as_ref()
                .map(|status| status.state.as_str())
                .filter(|state| RUNNING.contains(state))
                .unwrap_or("idle")
        }
        .to_owned();
        Info {
            available: self.available(),
            current,
            channel: self.config.channel,
            auto: self.config.auto,
            check_interval_h: self.config.check_interval_h,
            latest,
            update_available,
            check,
            running: state != "idle",
            state,
            last,
            problem,
        }
    }

    fn request(&self, request: &Path, now: DateTime<Utc>) -> Result<(), Refused> {
        if !self.available() {
            return Err(Refused::Unavailable);
        }
        if self.info(now).running {
            return Err(Refused::Busy);
        }
        // The helper never reads this; the time is for whoever looks in the directory.
        std::fs::write(request, format!("{}\n", now.to_rfc3339()))?;
        Ok(())
    }

    /// Ask the helper to look for a newer build on the configured channel.
    pub fn request_check(&self, now: DateTime<Utc>) -> Result<(), Refused> {
        self.request(&self.paths.check_request(), now)
    }

    /// Ask the helper to install the configured channel's newest build.
    pub fn request_start(&self, now: DateTime<Utc>) -> Result<(), Refused> {
        self.request(&self.paths.start_request(), now)
    }

    /// What is due now: clear requests nobody took, then an automatic update or a check.
    fn tend(&self, now: DateTime<Utc>) {
        if !self.available() {
            return;
        }
        for request in [self.paths.check_request(), self.paths.start_request()] {
            if age(&request, now).is_some_and(|age| age > REQUEST_PATIENCE) {
                tracing::warn!(
                    request = %request.display(),
                    "the update helper didn't take a request; is sensorsd-update.path enabled?"
                );
                let _ = std::fs::remove_file(&request);
            }
        }
        let info = self.info(now);
        if info.running || info.check.running {
            return;
        }
        // One attempt per check: an update that was refused or rolled back waits for the next
        // check to see the build again, and a build that was rolled back isn't tried twice.
        let tried = |last: &Status| {
            // The helper knows the installed build's commit by its first seven digits only.
            let same_build = match (
                last.to.as_ref().and_then(|to| to.commit.as_deref()),
                info.latest.as_ref().and_then(|l| l.build.commit.as_deref()),
            ) {
                (Some(tried), Some(latest)) => latest.starts_with(tried) || tried.starts_with(latest),
                _ => false,
            };
            let seen_since = info.latest.as_ref().is_some_and(|l| l.checked >= last.at);
            !seen_since || (same_build && last.state != "refused")
        };
        if self.config.auto && info.update_available && !info.last.as_ref().is_some_and(tried) {
            tracing::info!(
                build = info.latest.as_ref().map(|l| l.build.build.as_str()),
                "a newer build is out; asking the update helper to install it"
            );
            if let Err(e) = self.request_start(now) {
                tracing::warn!("automatic update: {e}");
            }
            return;
        }
        let Some(every) = self
            .config
            .check_interval()
            .and_then(|every| TimeDelta::from_std(every).ok())
        else {
            return;
        };
        let wait = if info.check.error.is_some() {
            every.min(RETRY_FAILED_CHECK)
        } else {
            every
        };
        if info.check.at.is_none_or(|at| now - at >= wait) {
            if let Err(e) = self.request_check(now) {
                tracing::debug!("update check: {e}");
            }
        }
    }

    /// Check on the configured interval, and install what a check finds when `auto` is on.
    /// Does nothing on a box without the helper. Never returns.
    pub async fn run(self) {
        let mut tick = tokio::time::interval(TEND_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let updater = self.clone();
            if let Err(e) = tokio::task::spawn_blocking(move || updater.tend(Utc::now())).await {
                tracing::warn!("update check: {e}");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A box with the helper "installed" under a temporary directory.
    pub(crate) struct Installed {
        _dir: tempfile::TempDir,
        pub paths: Paths,
    }

    impl Installed {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths {
                helper: dir.path().join("sensorsd-update"),
                requests: dir.path().join("requests"),
                state: dir.path().join("state"),
            };
            std::fs::write(&paths.helper, "#!/bin/sh\n").unwrap();
            std::fs::create_dir(&paths.requests).unwrap();
            std::fs::create_dir(&paths.state).unwrap();
            Self { _dir: dir, paths }
        }

        pub(crate) fn updater(&self, config: UpdateConfig) -> Updater {
            Updater::new(config, self.paths.clone())
        }

        /// What the helper would write.
        pub(crate) fn helper_wrote(&self, file: &str, json: serde_json::Value) {
            std::fs::write(self.paths.state.join(file), json.to_string()).unwrap();
        }

        pub(crate) fn asked_for(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.paths.requests)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::testing::Installed;
    use super::*;

    const OTHER: &str = "0123456789abcdef0123456789abcdef01234567";

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    fn at(now: DateTime<Utc>, seconds_ago: i64) -> String {
        (now - TimeDelta::seconds(seconds_ago)).to_rfc3339()
    }

    fn dev(auto: bool) -> UpdateConfig {
        UpdateConfig {
            channel: Channel::Dev,
            auto,
            check_interval_h: 24,
        }
    }

    fn found(b: &Installed, now: DateTime<Utc>, seconds_ago: i64, commit: &str) {
        b.helper_wrote(
            "check.json",
            json!({"at": at(now, seconds_ago), "channel": "dev",
                   "latest": {"version": "0.1.0", "commit": commit, "built": "2026-12-18T10:00:00Z"}}),
        );
    }

    #[test]
    fn a_box_without_the_helper_offers_nothing_and_asks_for_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let updater = Updater::new(
            dev(true),
            Paths {
                helper: dir.path().join("missing"),
                requests: dir.path().to_owned(),
                state: dir.path().to_owned(),
            },
        );
        let info = updater.info(now());
        assert!(!info.available);
        assert_eq!(info.state, "idle");
        assert_eq!(info.current.build, version::BUILD);
        assert!(matches!(updater.request_start(now()), Err(Refused::Unavailable)));
        assert!(matches!(updater.request_check(now()), Err(Refused::Unavailable)));
        updater.tend(now());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_request_is_a_file_by_name_and_says_nothing_about_what_to_install() {
        let b = Installed::new();
        let updater = b.updater(dev(false));
        updater.request_check(now()).unwrap();
        assert_eq!(b.asked_for(), ["update-request-check"]);
        assert!(updater.info(now()).check.running);

        updater.request_start(now()).unwrap();
        assert_eq!(b.asked_for(), ["update-request-check", "update-request-start"]);
        let info = updater.info(now());
        assert_eq!((info.state.as_str(), info.running), ("queued", true));
        // Nothing in either names a channel, a version or a place.
        for name in b.asked_for() {
            let said = std::fs::read_to_string(b.paths.requests.join(name)).unwrap();
            assert!(DateTime::parse_from_rfc3339(said.trim()).is_ok(), "{said}");
        }
        assert!(matches!(updater.request_start(now()), Err(Refused::Busy)));
    }

    #[test]
    fn the_latest_build_is_what_the_helper_found_on_this_channel() {
        let b = Installed::new();
        let updater = b.updater(dev(false));
        let now = now();
        assert_eq!(updater.info(now).latest, None);
        assert!(!updater.info(now).update_available);

        found(&b, now, 30, OTHER);
        let info = updater.info(now);
        let latest = info.latest.unwrap();
        assert_eq!(latest.build.build, "0.1.0+0123456");
        assert_eq!(latest.build.commit.as_deref(), Some(OTHER));
        assert!(info.update_available);
        assert_eq!(info.check.at, Some(latest.checked));
        assert_eq!(info.check.error, None);

        // The same commit as the one running is not an update.
        if let Some(mine) = version::commit() {
            found(&b, now, 30, mine);
            assert!(!updater.info(now).update_available);
        }

        // What another channel offers says nothing about this one.
        let stable = b.updater(UpdateConfig::default());
        let info = stable.info(now);
        assert_eq!(info.latest, None);
        assert!(!info.update_available);
    }

    #[test]
    fn a_failed_check_keeps_what_was_known_and_says_why() {
        let b = Installed::new();
        let updater = b.updater(dev(false));
        let now = now();
        found(&b, now, 7200, OTHER);
        b.helper_wrote(
            "check-failed.json",
            json!({"at": at(now, 60), "channel": "dev", "code": "offline", "message": "couldn't reach GitHub"}),
        );
        let info = updater.info(now);
        assert!(info.latest.is_some());
        assert!(info.update_available);
        assert_eq!(info.check.error.as_deref(), Some("couldn't reach GitHub"));
        assert!(info.check.at.unwrap() > info.latest.unwrap().checked);
    }

    #[test]
    fn the_helpers_status_is_the_progress_and_then_the_result() {
        let b = Installed::new();
        let updater = b.updater(dev(false));
        let now = now();
        let status = |state: &str, seconds_ago: i64| {
            json!({"state": state, "at": at(now, seconds_ago), "channel": "dev",
                   "from": {"version": "0.1.0", "commit": "aaaaaaa"},
                   "to": {"version": "0.1.0", "commit": OTHER}, "code": null, "message": null})
        };
        b.helper_wrote("status.json", status("health", 5));
        let info = updater.info(now);
        assert_eq!((info.state.as_str(), info.running), ("health", true));
        assert!(matches!(updater.request_start(now), Err(Refused::Busy)));
        assert!(matches!(updater.request_check(now), Err(Refused::Busy)));

        b.helper_wrote("status.json", status("rolled-back", 5));
        let info = updater.info(now);
        assert_eq!((info.state.as_str(), info.running), ("idle", false));
        assert_eq!(info.last.unwrap().state, "rolled-back");

        // A run that stopped reporting was cut off; it doesn't block the next one for ever.
        b.helper_wrote("status.json", status("swapping", 3600));
        let info = updater.info(now);
        assert_eq!((info.state.as_str(), info.running), ("idle", false));
        assert_eq!(info.last.unwrap().state, "interrupted");
        updater.request_start(now).unwrap();

        // Anything else in the file is not a status.
        b.helper_wrote("status.json", json!({"state": "rm -rf /", "at": at(now, 5)}));
        assert_eq!(updater.info(now).last, None);
        std::fs::write(b.paths.state.join("status.json"), "not json").unwrap();
        assert_eq!(updater.info(now).last, None);
    }

    #[test]
    fn checks_come_round_on_the_interval_and_sooner_after_a_failure() {
        let b = Installed::new();
        let now = now();
        // Never checked: check.
        b.updater(dev(false)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-check"]);
        std::fs::remove_file(b.paths.requests.join("update-request-check")).unwrap();

        found(&b, now, 23 * 3600, OTHER);
        b.updater(dev(false)).tend(now);
        assert!(b.asked_for().is_empty(), "checked an hour early");
        found(&b, now, 24 * 3600, OTHER);
        b.updater(dev(false)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-check"]);
        std::fs::remove_file(b.paths.requests.join("update-request-check")).unwrap();

        // Offline half an hour ago: wait; over an hour ago: try again.
        let failed = |seconds_ago| json!({"at": at(now, seconds_ago), "channel": "dev", "code": "offline", "message": "x"});
        b.helper_wrote("check-failed.json", failed(1800));
        b.updater(dev(false)).tend(now);
        assert!(b.asked_for().is_empty());
        b.helper_wrote("check-failed.json", failed(3700));
        b.updater(dev(false)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-check"]);
        std::fs::remove_file(b.paths.requests.join("update-request-check")).unwrap();

        // An interval of 0 never checks unasked, and without `auto` nothing is installed unasked.
        let mut never = dev(false);
        never.check_interval_h = 0;
        b.updater(never).tend(now);
        assert!(b.asked_for().is_empty());
    }

    #[test]
    fn auto_installs_what_a_check_finds_once_and_never_retries_a_build_that_was_rolled_back() {
        let b = Installed::new();
        let now = now();
        found(&b, now, 60, OTHER);
        b.updater(dev(false)).tend(now);
        assert!(b.asked_for().is_empty(), "auto is off");

        b.updater(dev(true)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-start"]);
        std::fs::remove_file(b.paths.requests.join("update-request-start")).unwrap();

        let ended = |state: &str, seconds_ago: i64| {
            json!({"state": state, "at": at(now, seconds_ago), "channel": "dev", "from": null,
                   "to": {"version": "0.1.0", "commit": OTHER}, "code": "x", "message": "x"})
        };
        // Refused since the check (a download failed): wait for the next check, don't hammer.
        b.helper_wrote("status.json", ended("refused", 30));
        b.updater(dev(true)).tend(now);
        assert!(b.asked_for().is_empty());
        // The next check still sees the build: try again.
        b.helper_wrote("status.json", ended("refused", 120));
        b.updater(dev(true)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-start"]);
        std::fs::remove_file(b.paths.requests.join("update-request-start")).unwrap();
        // Rolled back: that build is not tried again, however many checks see it.
        b.helper_wrote("status.json", ended("rolled-back", 120));
        b.updater(dev(true)).tend(now);
        assert!(b.asked_for().is_empty());
        // Nor one an owner rolled back by hand, which the helper names by its short commit.
        let mut by_hand = ended("rolled-back", 120);
        by_hand["to"]["commit"] = json!(&OTHER[..7]);
        b.helper_wrote("status.json", by_hand);
        b.updater(dev(true)).tend(now);
        assert!(b.asked_for().is_empty());
        // A newer build is.
        found(&b, now, 60, "ffffffffffffffffffffffffffffffffffffffff");
        b.updater(dev(true)).tend(now);
        assert_eq!(b.asked_for(), ["update-request-start"]);
    }

    #[test]
    fn a_request_nobody_took_is_cleared_and_a_channel_read_two_ways_is_reported() {
        let b = Installed::new();
        let updater = b.updater(dev(false));
        let now = now();
        updater.request_start(now).unwrap();
        let later = now + TimeDelta::seconds(121);
        assert_eq!(updater.info(later).state, "idle");
        found(&b, later, 0, OTHER);
        updater.tend(later);
        assert!(b.asked_for().is_empty());

        // The helper checked "stable" after this daemon started on "dev".
        b.helper_wrote(
            "check.json",
            json!({"at": at(later, -1), "channel": "stable", "latest": {"version": "1.0.0", "commit": OTHER}}),
        );
        let info = updater.info(later + TimeDelta::seconds(2));
        assert_eq!(info.latest, None);
        assert!(info.problem.unwrap().contains("channel = \"dev\""));
    }
}
