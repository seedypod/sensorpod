//! The few settings the box's page may change: its name, how often it
//! reads, and each probe's target range (ADR 0010). Everything else stays in
//! the config file and nowhere else.
//!
//! **Where a change is kept.** Not in the config file: that is root's
//! (`0640 root:sensorsd`), the installer never overwrites it, and the daemon
//! can't write it. A change from the page goes to a small file of the
//! daemon's own, `settings.toml` beside the history, holding only what was
//! changed. At start it is laid over the config file's values; a key it
//! doesn't have keeps the config file's. Setting a value back to what the
//! config file says removes the override. An override that no longer makes
//! sense (the file names a probe the box lost, a hand edit) is dropped with a
//! warning and never stops the daemon.
//!
//! **What applies when.** All three apply at once, with no restart: the name
//! and targets are only ever read through here, and the interval is followed
//! by the reading loop, the API, the publishers and the display.
//!
//! **Versions.** A save names the version it was made against: a digest of
//! the config file as it is on disk now and of the overrides. If either has
//! changed since the page loaded them (another tab, a hand edit), the save is
//! refused and nothing is written.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::watch;

use crate::config::{name_problem, Config, Target, Targets, MAX_NAME_CHARS};
use crate::reading::SensorKind;

/// The intervals the page offers, in seconds. The config file may hold any
/// other; the page then shows that one too, as the file's.
pub const INTERVAL_CHOICES: [u64; 4] = [30, 60, 300, 900];
const FILE_NAME: &str = "settings.toml";
const SENSORS: [SensorKind; 3] = [SensorKind::Ph, SensorKind::Ec, SensorKind::WaterTemp];

/// The reading interval as it is now, for whoever needs it after start: it
/// can change while the daemon runs.
#[derive(Debug, Clone)]
pub struct Interval(Arc<AtomicU64>);

impl Interval {
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs(self.get())
    }

    #[cfg(test)]
    pub(crate) fn set(&self, seconds: u64) {
        self.0.store(seconds, Ordering::Relaxed);
    }
}

impl From<u64> for Interval {
    fn from(seconds: u64) -> Self {
        Self(Arc::new(AtomicU64::new(seconds)))
    }
}

/// The three settings, whole.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Values {
    pub name: Option<String>,
    pub interval_s: u64,
    pub targets: Targets,
}

/// What the page has changed; `None` keeps the config file's value. As JSON
/// it is the settings part of a backup, with only the changed values in it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Overrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interval_s: Option<u64>,
    targets: TargetOverrides,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct TargetOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    ph: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ec: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    water_temp: Option<Target>,
}

impl TargetOverrides {
    fn slot(&mut self, sensor: SensorKind) -> &mut Option<Target> {
        match sensor {
            SensorKind::Ph => &mut self.ph,
            SensorKind::Ec => &mut self.ec,
            SensorKind::WaterTemp => &mut self.water_temp,
        }
    }

    fn of(&self, sensor: SensorKind) -> Option<Target> {
        let mut copy = *self;
        *copy.slot(sensor)
    }
}

/// A save from the page. A field left out is left alone; `null` puts it
/// back to the config file's value.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// The version the page loaded, from [`View::version`].
    pub version: String,
    #[serde(default, deserialize_with = "given")]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "given")]
    pub interval_s: Option<Option<u64>>,
    #[serde(default)]
    pub targets: TargetChanges,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TargetChanges {
    #[serde(deserialize_with = "given")]
    pub ph: Option<Option<Target>>,
    #[serde(deserialize_with = "given")]
    pub ec: Option<Option<Target>>,
    #[serde(deserialize_with = "given")]
    pub water_temp: Option<Option<Target>>,
}

/// A field that is present, even as `null`.
fn given<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

/// What the page is shown, and what a save answers with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    /// Send this back with a save.
    pub version: String,
    #[serde(flatten)]
    pub values: Values,
    /// The settings that were changed from the page: `name`, `interval_s`, `targets.ph`, …
    pub from_page: Vec<String>,
    /// What the config file says, which a setting goes back to when cleared.
    pub file: Values,
    pub limits: Limits,
    /// The config file was edited after the daemon read it: it takes effect at the next start.
    pub restart_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Limits {
    pub name_max_chars: usize,
    pub interval_choices: Vec<u64>,
    /// The shortest interval a round of this box's probes fits in.
    pub interval_min_s: u64,
    /// What a target may span, per sensor.
    pub targets: BTreeMap<&'static str, Target>,
}

#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// The settings changed since the page loaded them. Carries them as they are now.
    Stale(Box<View>),
    /// What is wrong, by field: `name`, `interval_s`, `targets.ph.low`, `targets.ph.high`, …
    Invalid(BTreeMap<String, String>),
    /// The change is fine and couldn't be kept.
    Failed(String),
}

/// Where the config came from, to notice it changing under the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub path: PathBuf,
    /// Of the file's bytes as they were loaded.
    pub digest: u64,
}

pub fn digest(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

struct Inner {
    file: Values,
    origin: Option<Origin>,
    /// `None` keeps changes in memory only (tests, and a box with nowhere to write).
    path: Option<PathBuf>,
    floor_s: u64,
    overrides: RwLock<Overrides>,
    interval: Interval,
    changes: watch::Sender<Duration>,
    /// One save at a time.
    saving: Mutex<()>,
}

/// A cheap clone of the one set of settings the daemon runs on.
#[derive(Clone)]
pub struct Settings(Arc<Inner>);

impl Settings {
    /// The config file's values with the page's changes laid over them, read
    /// from `settings.toml` beside the history.
    pub fn open(config: &Config) -> Self {
        let path = config.history.path.parent().map(|dir| dir.join(FILE_NAME));
        let overrides = match path.as_deref().map(std::fs::read_to_string) {
            Some(Ok(text)) => toml::from_str::<Overrides>(&text).unwrap_or_else(|e| {
                tracing::warn!(
                    "the settings saved from the page can't be read ({}); using the config file's",
                    e.message()
                );
                Overrides::default()
            }),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(
                    "the settings saved from the page can't be read ({e}); using the config file's"
                );
                Overrides::default()
            }
            _ => Overrides::default(),
        };
        let settings = Self::with(config, path);
        let (kept, dropped) = settings.sound(overrides);
        for (field, why) in dropped {
            tracing::warn!(
                field,
                why,
                "a setting saved from the page no longer holds; using the config file's"
            );
        }
        settings.put(kept);
        settings
    }

    /// The config's values alone; changes are kept in memory.
    pub fn detached(config: &Config) -> Self {
        Self::with(config, None)
    }

    fn with(config: &Config, path: Option<PathBuf>) -> Self {
        let file = Values {
            name: config.name.clone(),
            interval_s: config.interval_s,
            targets: config.targets,
        };
        let (changes, _) = watch::channel(config.interval());
        Self(Arc::new(Inner {
            interval: Interval::from(file.interval_s),
            file,
            origin: config.origin.clone(),
            path,
            floor_s: config.min_interval_s(),
            overrides: RwLock::default(),
            changes,
            saving: Mutex::default(),
        }))
    }

    /// Lay the settings over the config the daemon is about to run on.
    pub fn apply(&self, config: &mut Config) {
        let values = self.values();
        config.name = values.name;
        config.interval_s = values.interval_s;
        config.targets = values.targets;
    }

    fn overrides(&self) -> Overrides {
        self.0.overrides.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn effective(&self, overrides: &Overrides) -> Values {
        let file = &self.0.file;
        let mut targets = file.targets;
        for sensor in SENSORS {
            if let Some(target) = overrides.targets.of(sensor) {
                targets.set(sensor, target);
            }
        }
        Values {
            name: overrides.name.clone().or_else(|| file.name.clone()),
            interval_s: overrides.interval_s.unwrap_or(file.interval_s),
            targets,
        }
    }

    pub fn values(&self) -> Values {
        self.effective(&self.overrides())
    }

    pub fn name(&self) -> Option<String> {
        self.values().name
    }

    pub fn targets(&self) -> Targets {
        self.values().targets
    }

    /// The reading interval as it is now.
    pub fn interval(&self) -> Interval {
        self.0.interval.clone()
    }

    /// Told each time the interval changes, for the reading loop.
    pub fn interval_changes(&self) -> watch::Receiver<Duration> {
        self.0.changes.subscribe()
    }

    fn put(&self, overrides: Overrides) {
        let interval_s = self.effective(&overrides).interval_s;
        *self.0.overrides.write().unwrap_or_else(|e| e.into_inner()) = overrides;
        if self.0.interval.get() != interval_s {
            self.0.interval.0.store(interval_s, Ordering::Relaxed);
            self.0.changes.send_replace(Duration::from_secs(interval_s));
        }
    }

    /// What is wrong with a value, by field.
    fn problems(&self, overrides: &Overrides) -> BTreeMap<String, String> {
        let mut problems = BTreeMap::new();
        if let Some(why) = overrides.name.as_deref().and_then(name_problem) {
            problems.insert("name".to_owned(), format!("The name {why}."));
        }
        if let Some(interval_s) = overrides.interval_s {
            if !INTERVAL_CHOICES.contains(&interval_s) {
                problems.insert(
                    "interval_s".to_owned(),
                    "Choose 30 seconds, 1 minute, 5 minutes or 15 minutes.".to_owned(),
                );
            } else if interval_s < self.0.floor_s {
                problems.insert(
                    "interval_s".to_owned(),
                    format!(
                        "One round of this box's probes can take {} seconds; choose a longer interval.",
                        self.0.floor_s
                    ),
                );
            }
        }
        for sensor in SENSORS {
            let Some(target) = overrides.targets.of(sensor) else {
                continue;
            };
            let (floor, ceiling) = Target::limits(sensor);
            let (key, unit) = (sensor.as_str(), sensor.unit());
            let mut say = |end: &str, why: String| {
                problems.insert(format!("targets.{key}.{end}"), why);
            };
            if !target.low.is_finite() {
                say("low", "Enter a number.".to_owned());
            } else if target.low < floor || target.low > ceiling {
                say(
                    "low",
                    format!("The lowest must be between {floor} and {ceiling} {unit}."),
                );
            }
            if !target.high.is_finite() {
                say("high", "Enter a number.".to_owned());
            } else if target.high < floor || target.high > ceiling {
                say(
                    "high",
                    format!("The highest must be between {floor} and {ceiling} {unit}."),
                );
            } else if target.low.is_finite() && target.low >= target.high {
                say("high", "The highest must be above the lowest.".to_owned());
            }
        }
        problems
    }

    /// The overrides that still hold, and the ones that don't with why.
    fn sound(&self, mut overrides: Overrides) -> (Overrides, Vec<(String, String)>) {
        let mut dropped = Vec::new();
        for (field, why) in self.problems(&overrides) {
            match field.split('.').collect::<Vec<_>>().as_slice() {
                ["name"] => overrides.name = None,
                ["interval_s"] => overrides.interval_s = None,
                ["targets", sensor, _] => {
                    if let Some(sensor) = SENSORS.into_iter().find(|s| s.as_str() == *sensor) {
                        *overrides.targets.slot(sensor) = None;
                    }
                }
                _ => {}
            }
            dropped.push((field, why));
        }
        (overrides, dropped)
    }

    /// The config file's digest on disk now; `None` when it can't be read or there is none.
    fn config_now(&self) -> Option<u64> {
        let origin = self.0.origin.as_ref()?;
        std::fs::read(&origin.path).ok().map(|bytes| digest(&bytes))
    }

    fn version(&self, overrides: &Overrides) -> String {
        let loaded = self.0.origin.as_ref().map(|origin| origin.digest);
        let state = format!("{:?}|{:?}|{overrides:?}", loaded, self.config_now());
        format!("{:016x}", digest(state.as_bytes()))
    }

    pub fn view(&self) -> View {
        let overrides = self.overrides();
        let mut from_page = Vec::new();
        if overrides.name.is_some() {
            from_page.push("name".to_owned());
        }
        if overrides.interval_s.is_some() {
            from_page.push("interval_s".to_owned());
        }
        for sensor in SENSORS {
            if overrides.targets.of(sensor).is_some() {
                from_page.push(format!("targets.{}", sensor.as_str()));
            }
        }
        View {
            version: self.version(&overrides),
            values: self.effective(&overrides),
            from_page,
            file: self.0.file.clone(),
            limits: Limits {
                name_max_chars: MAX_NAME_CHARS,
                interval_choices: INTERVAL_CHOICES.to_vec(),
                interval_min_s: self.0.floor_s,
                targets: SENSORS
                    .into_iter()
                    .map(|sensor| {
                        let (low, high) = Target::limits(sensor);
                        (sensor.as_str(), Target { low, high })
                    })
                    .collect(),
            },
            restart_pending: match (&self.0.origin, self.config_now()) {
                (Some(origin), Some(now)) => origin.digest != now,
                _ => false,
            },
        }
    }

    /// Check a change, keep it, and put it into effect; all of it or none.
    pub fn save(&self, change: Change) -> Result<View, SaveError> {
        let _one_at_a_time = self.0.saving.lock().unwrap_or_else(|e| e.into_inner());
        let mut overrides = self.overrides();
        if change.version != self.version(&overrides) {
            return Err(SaveError::Stale(Box::new(self.view())));
        }
        let file = &self.0.file;
        if let Some(name) = change.name {
            let name = name.map(|n| n.trim().to_owned());
            overrides.name = name.filter(|n| Some(n) != file.name.as_ref());
        }
        if let Some(interval_s) = change.interval_s {
            overrides.interval_s = interval_s.filter(|s| *s != file.interval_s);
        }
        let targets = [
            (SensorKind::Ph, change.targets.ph),
            (SensorKind::Ec, change.targets.ec),
            (SensorKind::WaterTemp, change.targets.water_temp),
        ];
        for (sensor, target) in targets {
            if let Some(target) = target {
                *overrides.targets.slot(sensor) = target.filter(|t| *t != file.targets.of(sensor));
            }
        }
        self.keep(overrides)
    }

    /// What the page has changed, for a backup.
    pub fn saved(&self) -> Overrides {
        self.overrides()
    }

    /// A backup's settings as this box would keep them: a value its config
    /// file already has is no change.
    fn tidy(&self, mut saved: Overrides) -> Overrides {
        let file = &self.0.file;
        saved.name = saved.name.map(|n| n.trim().to_owned());
        saved.name = saved.name.filter(|n| Some(n) != file.name.as_ref());
        saved.interval_s = saved.interval_s.filter(|s| *s != file.interval_s);
        for sensor in SENSORS {
            let slot = saved.targets.slot(sensor);
            *slot = slot.filter(|t| *t != file.targets.of(sensor));
        }
        saved
    }

    /// What keeps a backup's settings from being restored on this box, by
    /// field; nothing when they can be.
    pub fn check(&self, saved: &Overrides) -> BTreeMap<String, String> {
        self.problems(&self.tidy(saved.clone()))
    }

    /// Put a backup's settings in place of everything the page has changed;
    /// all of it or none.
    pub fn restore(&self, saved: Overrides) -> Result<View, SaveError> {
        let _one_at_a_time = self.0.saving.lock().unwrap_or_else(|e| e.into_inner());
        self.keep(self.tidy(saved))
    }

    /// Check the overrides, write them and put them into effect. The caller holds `saving`.
    fn keep(&self, overrides: Overrides) -> Result<View, SaveError> {
        let problems = self.problems(&overrides);
        if !problems.is_empty() {
            return Err(SaveError::Invalid(problems));
        }
        if let Some(path) = &self.0.path {
            write(path, &render(&overrides)).map_err(|e| {
                SaveError::Failed(format!(
                    "the box couldn't keep the change ({e}); nothing was changed. It writes to {}",
                    path.display()
                ))
            })?;
        }
        self.put(overrides);
        Ok(self.view())
    }
}

/// The overrides as the file holds them. Written by hand: it is a dozen lines,
/// and a person may open it.
fn render(overrides: &Overrides) -> String {
    let mut text = String::from(
        "# Changed from the box's Settings page. A value here takes the place of the one in\n\
         # /etc/sensorsd/config.toml; delete a line, or this file, to go back to the config\n\
         # file's (restart sensorsd afterwards). The page rewrites this file when it saves.\n",
    );
    if let Some(name) = &overrides.name {
        text.push_str(&format!("name = {}\n", toml::Value::String(name.clone())));
    }
    if let Some(interval_s) = overrides.interval_s {
        text.push_str(&format!("interval_s = {interval_s}\n"));
    }
    for sensor in SENSORS {
        if let Some(target) = overrides.targets.of(sensor) {
            text.push_str(&format!(
                "\n[targets.{}]\nlow = {:?}\nhigh = {:?}\n",
                sensor.as_str(),
                target.low,
                target.high
            ));
        }
    }
    text
}

/// The whole file or none of it: written beside itself, synced, then moved into place.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let partial = path.with_extension("toml.partial");
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_PROBES: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n";

    /// A config file in `dir` with its history beside it, loaded as the daemon loads it.
    fn box_in(dir: &Path, extra: &str) -> Config {
        let path = dir.join("config.toml");
        let text = format!(
            "{extra}{TWO_PROBES}[history]\npath = {:?}\n",
            dir.join("history.db").to_str().unwrap()
        );
        std::fs::write(&path, text).unwrap();
        Config::load(&path).unwrap()
    }

    fn change(json: serde_json::Value) -> Change {
        serde_json::from_value(json).unwrap()
    }

    fn invalid(result: Result<View, SaveError>) -> BTreeMap<String, String> {
        match result {
            Err(SaveError::Invalid(problems)) => problems,
            other => panic!("expected problems, got {other:?}"),
        }
    }

    #[test]
    fn a_change_is_kept_beside_the_history_and_laid_over_the_config_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let config = box_in(dir.path(), "interval_s = 60\n");
        let settings = Settings::open(&config);
        let view = settings.view();
        assert_eq!((view.values.interval_s, view.values.name.clone()), (60, None));
        assert!(view.from_page.is_empty() && !view.restart_pending);

        let saved = settings
            .save(change(serde_json::json!({
                "version": view.version, "name": " Lettuce tank ", "interval_s": 300,
                "targets": {"ph": {"low": 5.8, "high": 6.2}},
            })))
            .unwrap();
        assert_eq!(saved.values.name.as_deref(), Some("Lettuce tank"));
        assert_eq!(saved.values.interval_s, 300);
        assert_eq!(saved.values.targets.ph, Target { low: 5.8, high: 6.2 });
        assert_eq!(saved.values.targets.ec, Targets::default().ec);
        assert_eq!(saved.from_page, ["name", "interval_s", "targets.ph"]);
        assert_eq!(saved.file.interval_s, 60);
        assert_ne!(saved.version, view.version);
        // In effect at once.
        assert_eq!(settings.interval().get(), 300);
        assert_eq!(*settings.interval_changes().borrow(), Duration::from_secs(300));

        // The config file is untouched; the change is in the daemon's own file, and no partial is left.
        let kept = std::fs::read_to_string(dir.path().join("settings.toml")).unwrap();
        assert!(
            kept.contains("name = \"Lettuce tank\"") && kept.contains("interval_s = 300"),
            "{kept}"
        );
        assert!(kept.contains("[targets.ph]\nlow = 5.8\nhigh = 6.2"), "{kept}");
        assert!(!dir.path().join("settings.toml.partial").exists());
        assert!(!std::fs::read_to_string(dir.path().join("config.toml"))
            .unwrap()
            .contains("Lettuce"));

        // The next start lays it over the config.
        let mut config = box_in(dir.path(), "interval_s = 60\n");
        let again = Settings::open(&config);
        again.apply(&mut config);
        assert_eq!(
            (config.interval_s, config.name.as_deref()),
            (300, Some("Lettuce tank"))
        );
        assert_eq!(config.targets.ph, Target { low: 5.8, high: 6.2 });
    }

    #[test]
    fn null_or_the_config_files_own_value_removes_an_override() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(&box_in(dir.path(), "name = \"Tank\"\n"));
        let v = settings.view().version;
        let v = settings
            .save(change(
                serde_json::json!({"version": v, "interval_s": 900, "name": "Other"}),
            ))
            .unwrap()
            .version;
        let back = settings
            .save(change(
                serde_json::json!({"version": v, "interval_s": null, "name": "Tank"}),
            ))
            .unwrap();
        assert_eq!(
            (back.values.interval_s, back.values.name.as_deref()),
            (60, Some("Tank"))
        );
        assert!(back.from_page.is_empty());
        // A field left out is left alone.
        let v = settings
            .save(change(
                serde_json::json!({"version": back.version, "interval_s": 30}),
            ))
            .unwrap();
        let v = settings
            .save(change(serde_json::json!({"version": v.version, "name": "Shelf"})))
            .unwrap();
        assert_eq!(v.from_page, ["name", "interval_s"]);
    }

    #[test]
    fn what_the_page_changed_goes_into_a_backup_and_comes_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(&box_in(dir.path(), "interval_s = 60\n"));
        let version = settings.view().version;
        settings
            .save(change(serde_json::json!({
                "version": version, "name": "Lettuce tank", "targets": {"ph": {"low": 5.8, "high": 6.2}},
            })))
            .unwrap();
        let saved = settings.saved();
        assert_eq!(
            serde_json::to_value(&saved).unwrap(),
            serde_json::json!({"name": "Lettuce tank", "targets": {"ph": {"low": 5.8, "high": 6.2}}})
        );

        // Another box, with other changes of its own and the backup's interval already in its file.
        let other = tempfile::tempdir().unwrap();
        let settings = Settings::open(&box_in(other.path(), "interval_s = 300\n"));
        let version = settings.view().version;
        settings
            .save(change(serde_json::json!({"version": version, "interval_s": 900})))
            .unwrap();
        let backup: Overrides = serde_json::from_value(serde_json::json!({
            "name": " Lettuce tank ", "interval_s": 300, "targets": {"ph": {"low": 5.8, "high": 6.2}},
        }))
        .unwrap();
        assert!(settings.check(&backup).is_empty());
        let view = settings.restore(backup).unwrap();
        assert_eq!(view.values.name.as_deref(), Some("Lettuce tank"));
        assert_eq!(
            view.from_page,
            ["name", "targets.ph"],
            "the file's own interval is no change"
        );
        assert_eq!(settings.interval().get(), 300);
        let kept = std::fs::read_to_string(other.path().join("settings.toml")).unwrap();
        assert!(
            kept.contains("Lettuce tank") && !kept.contains("interval_s"),
            "{kept}"
        );

        // One that doesn't hold here is refused whole.
        let bad: Overrides =
            serde_json::from_value(serde_json::json!({"name": "Basil", "interval_s": 7})).unwrap();
        assert_eq!(settings.check(&bad).keys().collect::<Vec<_>>(), ["interval_s"]);
        assert!(invalid(settings.restore(bad)).contains_key("interval_s"));
        assert_eq!(settings.name().as_deref(), Some("Lettuce tank"));
        assert!(serde_json::from_value::<Overrides>(serde_json::json!({"listen": "0.0.0.0:80"})).is_err());
    }

    #[test]
    fn a_save_against_an_old_version_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let config = box_in(dir.path(), "");
        let settings = Settings::open(&config);
        let loaded = settings.view().version;

        // Another tab saves first.
        settings
            .save(change(serde_json::json!({"version": loaded, "interval_s": 300})))
            .unwrap();
        let late = settings.save(change(serde_json::json!({"version": loaded, "interval_s": 30})));
        let Err(SaveError::Stale(now)) = late else {
            panic!("expected a stale save, got {late:?}");
        };
        assert_eq!(now.values.interval_s, 300);
        assert_eq!(settings.interval().get(), 300);

        // The config file is edited by hand while the page is open.
        let loaded = settings.view().version;
        let path = dir.path().join("config.toml");
        let edited = std::fs::read_to_string(&path).unwrap() + "\n# retention next\n";
        std::fs::write(&path, edited).unwrap();
        let late = settings.save(change(serde_json::json!({"version": loaded, "interval_s": 30})));
        let Err(SaveError::Stale(now)) = late else {
            panic!("expected a stale save, got {late:?}");
        };
        assert!(
            now.restart_pending,
            "the page is told the file is waiting for a restart"
        );
        assert_eq!(settings.interval().get(), 300);
        // With the version it now has, the save goes through.
        assert!(settings
            .save(change(
                serde_json::json!({"version": now.version, "interval_s": 30})
            ))
            .is_ok());
    }

    #[test]
    fn every_bad_field_is_named_and_nothing_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(&box_in(dir.path(), ""));
        let v = settings.view().version;
        let problems = invalid(settings.save(change(serde_json::json!({
            "version": v, "name": "x".repeat(41), "interval_s": 45,
            "targets": {"ph": {"low": 7.0, "high": 6.0}, "ec": {"low": -1.0, "high": 300.0}},
        }))));
        assert_eq!(
            problems.keys().collect::<Vec<_>>(),
            [
                "interval_s",
                "name",
                "targets.ec.high",
                "targets.ec.low",
                "targets.ph.high"
            ]
        );
        assert_eq!(
            problems["targets.ph.high"],
            "The highest must be above the lowest."
        );
        assert!(problems["targets.ec.high"].contains("between 0 and 200 mS/cm"));
        assert_eq!(settings.view().version, v);
        assert!(!dir.path().join("settings.toml").exists());
        assert!(
            invalid(settings.save(change(serde_json::json!({"version": v, "name": "  "}))))["name"]
                .contains("empty")
        );

        // Only the four offered intervals, and unknown fields are refused outright.
        for interval in [0, 4, 29, 86_400] {
            let said =
                invalid(settings.save(change(serde_json::json!({"version": v, "interval_s": interval}))));
            assert!(said["interval_s"].contains("30 seconds"), "{interval}");
        }
        for body in [
            serde_json::json!({"version": v, "publishers": []}),
            serde_json::json!({"version": v, "token": "x"}),
            serde_json::json!({"version": v, "targets": {"orp": {"low": 1, "high": 2}}}),
            serde_json::json!({"interval_s": 30}),
        ] {
            assert!(serde_json::from_value::<Change>(body.clone()).is_err(), "{body}");
        }
    }

    #[test]
    fn a_saved_setting_that_no_longer_holds_is_dropped_and_the_rest_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.toml"),
            "name = \"Tank\"\ninterval_s = 45\n[targets.ph]\nlow = 9\nhigh = 3\n[targets.ec]\nlow = 1.2\nhigh = 2.4\n",
        )
        .unwrap();
        let view = Settings::open(&box_in(dir.path(), "")).view();
        assert_eq!(view.from_page, ["name", "targets.ec"]);
        assert_eq!(view.values.interval_s, 60);
        assert_eq!(view.values.targets.ph, Targets::default().ph);

        // A file that isn't the box's own writing doesn't stop it starting either.
        std::fs::write(
            dir.path().join("settings.toml"),
            "interval_s = \"often\"\ntoken = 1\n",
        )
        .unwrap();
        assert!(Settings::open(&box_in(dir.path(), ""))
            .view()
            .from_page
            .is_empty());
    }

    #[test]
    fn a_change_that_cannot_be_written_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = box_in(dir.path(), "");
        config.history.path = dir.path().join("gone").join("history.db");
        let settings = Settings::open(&config);
        let v = settings.view().version;
        let failed = settings.save(change(serde_json::json!({"version": v, "interval_s": 300})));
        assert!(
            matches!(&failed, Err(SaveError::Failed(why)) if why.contains("nothing was changed")),
            "{failed:?}"
        );
        assert_eq!(settings.interval().get(), 60);
        assert_eq!(settings.view().version, v);
    }
}
