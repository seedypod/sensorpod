//! The on-box display: three screens cycling on a timer, redrawn when the
//! reading loop publishes a round. It only ever reads the loop's watch
//! channel and the history, and the panel is written from a blocking
//! thread, so a slow or broken display can't hold up a reading. If the
//! panel can't be opened or a write fails, that's logged and tried again
//! now and then; the daemon carries on either way.
//!
//! Screens are drawn from plain data ([`view`]) into memory
//! ([`framebuffer`]) by pure functions ([`screens`]); only the ST7789
//! driver needs the Pi, behind the `hardware` feature.

pub mod framebuffer;
pub mod screens;
#[cfg(feature = "hardware")]
mod st7789;
pub mod view;

use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::config::{Config, PublisherConfig};
use crate::history::History;
use crate::reading::SensorKind;
use crate::sampler::Latest;
use framebuffer::Framebuffer;
use screens::Page;
use view::{NetworkView, ProbeView, PublisherState, PublisherView, View, TREND_POINTS, TREND_SPAN};

/// How long to leave a panel that failed before trying it again.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Where the network screen gets each publisher's state, asked at every redraw.
pub type PublisherSource = Box<dyn Fn() -> Vec<PublisherView> + Send>;

/// Something a finished frame can be put on.
pub trait Panel: Send + 'static {
    fn show(&mut self, frame: &Framebuffer) -> anyhow::Result<()>;
}

/// The configured publishers with nothing known about them yet, for a
/// daemon that has no publisher state to report.
pub fn unreported(publishers: &[PublisherConfig]) -> PublisherSource {
    let names: Vec<String> = publishers.iter().map(|p| p.name().to_owned()).collect();
    Box::new(move || {
        names
            .iter()
            .map(|name| PublisherView {
                name: name.clone(),
                state: PublisherState::Unknown,
            })
            .collect()
    })
}

/// Start the display if `config.display.enabled`. The task ends, leaving
/// "stopped" on the panel, when the reading loop drops its end of `latest`;
/// wait on the handle briefly at shutdown to let it.
pub fn spawn(
    config: &Config,
    latest: watch::Receiver<Latest>,
    history: History,
    publishers: PublisherSource,
    interval: crate::settings::Interval,
) -> Option<JoinHandle<()>> {
    if !config.display.enabled {
        return None;
    }
    start(
        config,
        latest,
        Sources::new(config, history, publishers).following(interval),
    )
}

#[cfg(feature = "hardware")]
fn start(config: &Config, latest: watch::Receiver<Latest>, sources: Sources) -> Option<JoinHandle<()>> {
    let display = config.display;
    let period = Duration::from_secs(display.page_s);
    let open = move || st7789::St7789::open(&display);
    Some(tokio::spawn(run(open, latest, sources, period, RETRY_AFTER)))
}

#[cfg(not(feature = "hardware"))]
fn start(_: &Config, _: watch::Receiver<Latest>, _: Sources) -> Option<JoinHandle<()>> {
    tracing::warn!(
        "display.enabled is set, but this build can't drive a display \
         (it was built without the `hardware` feature); carrying on without one"
    );
    None
}

/// What a frame is made from, besides the loop's latest round.
pub struct Sources {
    sensors: Vec<SensorKind>,
    /// As it is now: it can be changed from the page while the display runs.
    interval: crate::settings::Interval,
    history: History,
    port: u16,
    publishers: PublisherSource,
}

impl Sources {
    /// Follow the reading interval as the daemon's settings have it.
    pub fn following(mut self, interval: crate::settings::Interval) -> Self {
        self.interval = interval;
        self
    }

    pub fn new(config: &Config, history: History, publishers: PublisherSource) -> Self {
        Self {
            sensors: config.probes.iter().map(|p| p.sensor).collect(),
            interval: config.interval_s.into(),
            history,
            port: config.api.listen.port(),
            publishers,
        }
    }

    fn view(&self, latest: &Latest, now: DateTime<Utc>) -> View {
        let calibrated = self.history.last_calibrated().unwrap_or_else(|e| {
            tracing::debug!("display: reading calibration times: {e:#}");
            Default::default()
        });
        let from = now - TREND_SPAN;
        let width = TREND_SPAN / TREND_POINTS as u32;
        let probes = self
            .sensors
            .iter()
            .map(|&sensor| {
                let trend = match self.history.buckets(sensor, from, now, TREND_POINTS) {
                    Ok(buckets) => view::trend_slots(buckets.iter().map(|b| (b.start, b.mean)), from, width),
                    Err(e) => {
                        tracing::debug!("display: reading the {} trend: {e:#}", sensor.as_str());
                        Vec::new()
                    }
                };
                let calibrated = calibrated.get(&sensor).copied();
                ProbeView::build(sensor, latest, now, self.interval.duration(), trend, calibrated)
            })
            .collect();
        View {
            probes,
            network: NetworkView {
                hostname: hostname(),
                address: lan_address(),
                port: self.port,
            },
            publishers: (self.publishers)(),
        }
    }
}

fn hostname() -> Option<String> {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
}

/// The address the box would send from, which is the one to reach it at.
/// Connecting a UDP socket sends nothing: it only asks the kernel for a
/// route, so this needs a default route but no internet. The destination is
/// a documentation address (RFC 5737).
fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_unspecified() && !address.is_loopback()).then_some(address)
}

/// The panel and what's on it. Moved onto a blocking thread for every
/// frame, since gathering reads the history and showing writes SPI.
struct Worker<P, O> {
    open: O,
    panel: Option<P>,
    shown: Option<Framebuffer>,
    retry_at: Option<Instant>,
    retry_after: Duration,
    complaint: Option<String>,
    sources: Sources,
}

impl<P, O> Worker<P, O>
where
    P: Panel,
    O: FnMut() -> anyhow::Result<P>,
{
    fn redraw(&mut self, latest: &Latest, page: Page) {
        let mut frame = Framebuffer::new(screens::SIZE);
        let view = self.sources.view(latest, Utc::now());
        let Ok(()) = screens::draw(&mut frame, &view, page);
        self.show(frame);
    }

    fn stopped(&mut self) {
        let mut frame = Framebuffer::new(screens::SIZE);
        let Ok(()) = screens::draw_stopped(&mut frame);
        self.retry_at = None;
        self.show(frame);
    }

    fn show(&mut self, frame: Framebuffer) {
        if self.shown.as_ref() == Some(&frame) || self.retry_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        let result = match self.panel.as_mut() {
            Some(panel) => panel.show(&frame),
            None => (self.open)().and_then(|mut panel| {
                panel.show(&frame)?;
                self.panel = Some(panel);
                Ok(())
            }),
        };
        match result {
            Ok(()) => {
                if self.complaint.take().is_some() {
                    tracing::info!("display is showing again");
                }
                self.shown = Some(frame);
                self.retry_at = None;
            }
            Err(e) => {
                let complaint = format!("{e:#}");
                // Once per change, not once per retry, while it stays broken.
                if self.complaint.as_ref() != Some(&complaint) {
                    tracing::warn!(error = %complaint, "display failed; readings carry on, retrying it now and then");
                }
                self.complaint = Some(complaint);
                self.panel = None;
                self.shown = None;
                self.retry_at = Some(Instant::now() + self.retry_after);
            }
        }
    }
}

/// Drive a panel: redraw on every round of readings and every
/// `page_period`, when the page turns, until the loop's end of `latest` is
/// dropped. `retry_after` a failure `open` is called again, without waiting
/// for a round or a page turn.
pub async fn run<P, O>(
    open: O,
    mut latest: watch::Receiver<Latest>,
    sources: Sources,
    page_period: Duration,
    retry_after: Duration,
) where
    P: Panel,
    O: FnMut() -> anyhow::Result<P> + Send + 'static,
{
    let mut worker = Worker {
        open,
        panel: None,
        shown: None,
        retry_at: None,
        retry_after,
        complaint: None,
        sources,
    };
    let mut page = Page::Readings;
    let mut turns = tokio::time::interval_at(tokio::time::Instant::now() + page_period, page_period);
    turns.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        let round = latest.borrow_and_update().clone();
        let drawn = tokio::task::spawn_blocking(move || {
            worker.redraw(&round, page);
            worker
        });
        worker = match drawn.await {
            Ok(worker) => worker,
            Err(e) => {
                tracing::error!("display stopped: {e}");
                return;
            }
        };
        // Armed by a failure and cleared by the next frame that shows.
        let retry = worker.retry_at.map(tokio::time::Instant::from_std);
        tokio::select! {
            changed = latest.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = turns.tick() => page = page.next(),
            _ = async {
                match retry {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
    let _ = tokio::task::spawn_blocking(move || worker.stopped()).await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use embedded_graphics::prelude::*;

    use super::*;
    use crate::reading::{Quality, Reading};

    const TWO_PROBES: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n";
    const NEVER: Duration = Duration::from_secs(3600);
    const SOON: Duration = Duration::from_millis(20);

    /// A panel that keeps its frames, and can be made to fail.
    #[derive(Clone, Default)]
    struct Fake {
        frames: Arc<Mutex<Vec<Framebuffer>>>,
        opens: Arc<AtomicUsize>,
        unplugged: Arc<AtomicBool>,
        write_failed: Arc<tokio::sync::Notify>,
    }

    impl Panel for Fake {
        fn show(&mut self, frame: &Framebuffer) -> anyhow::Result<()> {
            if self.unplugged.load(Ordering::SeqCst) {
                self.write_failed.notify_one();
                anyhow::bail!("write failed");
            }
            self.frames.lock().unwrap().push(frame.clone());
            Ok(())
        }
    }

    impl Fake {
        fn opener(&self) -> impl FnMut() -> anyhow::Result<Fake> + Send + 'static {
            let fake = self.clone();
            move || {
                fake.opens.fetch_add(1, Ordering::SeqCst);
                anyhow::ensure!(!fake.unplugged.load(Ordering::SeqCst), "no SPI device");
                Ok(fake.clone())
            }
        }

        fn frames(&self) -> usize {
            self.frames.lock().unwrap().len()
        }

        async fn wait_for_frames(&self, count: usize) {
            let enough = async {
                while self.frames() < count {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), enough)
                .await
                .unwrap_or_else(|_| panic!("only {} of {count} frames", self.frames()));
        }
    }

    fn sources() -> Sources {
        let config: Config = TWO_PROBES.parse().unwrap();
        let history = History::open_in_memory(NEVER).unwrap();
        Sources::new(&config, history, unreported(&config.publishers))
    }

    fn round(ph: f64) -> Latest {
        let mut latest = Latest::default();
        for (sensor, value) in [(SensorKind::Ph, ph), (SensorKind::Ec, 1.41)] {
            let reading = Reading {
                sensor,
                value,
                ts: Utc::now(),
                quality: Quality::Good,
                flag: None,
            };
            latest.readings.insert(sensor, reading);
        }
        latest
    }

    fn drawn(view: &View, page: Page) -> Framebuffer {
        let mut frame = Framebuffer::new(screens::SIZE);
        let Ok(()) = screens::draw(&mut frame, view, page);
        frame
    }

    #[tokio::test]
    async fn a_new_round_of_readings_is_drawn_without_waiting_for_the_page_to_turn() {
        let fake = Fake::default();
        let (tx, rx) = watch::channel(round(6.42));
        let task = tokio::spawn(run(fake.opener(), rx, sources(), NEVER, NEVER));
        fake.wait_for_frames(1).await;

        tx.send_replace(round(7.03));
        fake.wait_for_frames(2).await;
        let frames = fake.frames.lock().unwrap().clone();
        assert_ne!(frames[0], frames[1]);
        assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn the_pages_turn_on_the_timer() {
        let fake = Fake::default();
        let (_tx, rx) = watch::channel(round(6.42));
        let task = tokio::spawn(run(fake.opener(), rx, sources(), SOON, NEVER));
        fake.wait_for_frames(4).await;
        task.abort();

        // The same view on each page, to tell which page a frame is.
        let view = View {
            probes: Vec::new(),
            ..sources().view(&Latest::default(), Utc::now())
        };
        let title = |frame: &Framebuffer| {
            let band: Vec<_> = (0..24 * 320).map(|i| frame.pixels()[i]).collect();
            Page::ALL
                .into_iter()
                .find(|&page| drawn(&view, page).pixels()[..24 * 320] == band[..])
        };
        let frames = fake.frames.lock().unwrap().clone();
        let pages: Vec<_> = frames[1..4].iter().map(title).collect();
        assert_eq!(
            pages,
            [Some(Page::Calibration), Some(Page::Network), None],
            "after the readings come calibration and network, then the readings again"
        );
    }

    #[tokio::test]
    async fn an_unchanged_frame_is_not_written_again() {
        let fake = Fake::default();
        let latest = round(6.42);
        let (tx, rx) = watch::channel(latest.clone());
        let task = tokio::spawn(run(fake.opener(), rx, sources(), NEVER, NEVER));
        fake.wait_for_frames(1).await;
        tx.send_replace(latest);
        tx.send_replace(round(6.5));
        fake.wait_for_frames(2).await;
        assert_eq!(fake.frames(), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_panel_that_fails_is_reopened_later_and_drawn_again() {
        let fake = Fake::default();
        fake.unplugged.store(true, Ordering::SeqCst);
        let (tx, rx) = watch::channel(round(6.42));
        let task = tokio::spawn(run(fake.opener(), rx, sources(), NEVER, SOON));

        // Rounds keep coming while the panel is away; none of them blocks.
        for i in 0..5 {
            tokio::time::sleep(SOON).await;
            tx.send_replace(round(6.0 + f64::from(i) / 10.0));
        }
        assert_eq!(fake.frames(), 0);
        let opens = fake.opens.load(Ordering::SeqCst);
        assert!((2..=6).contains(&opens), "{opens} opens");

        fake.unplugged.store(false, Ordering::SeqCst);
        fake.wait_for_frames(1).await;

        // A write that fails drops the panel; the next frame opens it again.
        let opens = fake.opens.load(Ordering::SeqCst);
        fake.unplugged.store(true, Ordering::SeqCst);
        tx.send_replace(round(7.1));
        // Rendering can take longer than the retry delay under coverage.
        tokio::time::timeout(Duration::from_secs(10), fake.write_failed.notified())
            .await
            .expect("the unplugged panel should fail a write");
        fake.unplugged.store(false, Ordering::SeqCst);
        tx.send_replace(round(7.2));
        fake.wait_for_frames(2).await;
        assert!(fake.opens.load(Ordering::SeqCst) > opens);
        task.abort();
    }

    #[tokio::test]
    async fn a_failed_panel_is_tried_again_without_a_new_reading_or_a_page_turn() {
        let fake = Fake::default();
        fake.unplugged.store(true, Ordering::SeqCst);
        let (_tx, rx) = watch::channel(round(6.42));
        let task = tokio::spawn(run(fake.opener(), rx, sources(), NEVER, SOON));

        let retried = async {
            while fake.opens.load(Ordering::SeqCst) < 3 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), retried)
            .await
            .expect("the panel should be tried again every retry_after");
        assert_eq!(fake.frames(), 0);

        fake.unplugged.store(false, Ordering::SeqCst);
        fake.wait_for_frames(1).await;

        // Showing again, there is nothing to retry.
        let opens = fake.opens.load(Ordering::SeqCst);
        tokio::time::sleep(SOON * 5).await;
        assert_eq!((fake.frames(), fake.opens.load(Ordering::SeqCst)), (1, opens));
        task.abort();
    }

    #[tokio::test]
    async fn the_panel_says_stopped_when_the_reading_loop_ends() {
        let fake = Fake::default();
        let (tx, rx) = watch::channel(round(6.42));
        let task = tokio::spawn(run(fake.opener(), rx, sources(), NEVER, NEVER));
        fake.wait_for_frames(1).await;
        drop(tx);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();

        let mut stopped = Framebuffer::new(screens::SIZE);
        let Ok(()) = screens::draw_stopped(&mut stopped);
        assert_eq!(fake.frames.lock().unwrap().last(), Some(&stopped));
    }

    #[tokio::test]
    async fn a_disabled_display_is_not_started() {
        let config: Config = TWO_PROBES.parse().unwrap();
        let (_tx, rx) = watch::channel(Latest::default());
        let history = History::open_in_memory(NEVER).unwrap();
        assert!(spawn(&config, rx, history, unreported(&config.publishers), 60.into()).is_none());
    }

    #[cfg(not(feature = "hardware"))]
    #[tokio::test]
    async fn an_enabled_display_without_the_hardware_build_is_skipped_not_fatal() {
        let config: Config = format!("{TWO_PROBES}[display]\nenabled = true\n")
            .parse()
            .unwrap();
        let (_tx, rx) = watch::channel(Latest::default());
        let history = History::open_in_memory(NEVER).unwrap();
        assert!(spawn(&config, rx, history, unreported(&config.publishers), 60.into()).is_none());
    }

    #[test]
    fn the_view_takes_trend_and_calibration_from_the_history() {
        let sources = sources();
        // On a whole second: the history keeps milliseconds.
        let now = DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap();
        let hour = chrono::Duration::hours(1);
        let reading = |sensor, value, ts| Reading {
            sensor,
            value,
            ts,
            quality: Quality::Good,
            flag: None,
        };
        sources
            .history
            .insert(&[
                reading(SensorKind::Ph, 6.0, now - hour * 23),
                reading(SensorKind::Ph, 6.4, now - hour),
                reading(SensorKind::Ph, 9.9, now - hour * 30),
            ])
            .unwrap();
        sources
            .history
            .record_calibration(SensorKind::Ph, "mid", now - hour * 48)
            .unwrap();

        let view = sources.view(&round(6.42), now);
        assert_eq!(
            view.probes.iter().map(|p| p.sensor).collect::<Vec<_>>(),
            [SensorKind::Ph, SensorKind::Ec]
        );
        let ph = &view.probes[0];
        assert_eq!(ph.trend.len(), TREND_POINTS);
        assert_eq!(ph.trend.iter().flatten().copied().collect::<Vec<_>>(), [6.0, 6.4]);
        assert!(
            ph.trend[0].is_none() && ph.trend[2] == Some(6.0),
            "{:?}",
            ph.trend
        );
        assert_eq!(ph.calibrated, Some(Duration::from_secs(48 * 3600)));
        assert_eq!(view.probes[1].calibrated, None);
        assert!(view.probes[1].trend.iter().all(Option::is_none));
        assert_eq!(view.network.port, 80);
        assert!(view.publishers.is_empty());
    }

    #[test]
    fn configured_publishers_show_as_unknown_until_something_reports_on_them() {
        let config: Config = format!(
            "{TWO_PROBES}[[publishers]]\nkind = \"seedypod\"\nname = \"tank\"\nurl = \"http://a\"\ntoken = \"t\"\n"
        )
        .parse()
        .unwrap();
        assert_eq!(
            unreported(&config.publishers)(),
            [PublisherView {
                name: "tank".to_owned(),
                state: PublisherState::Unknown
            }]
        );
    }

    #[test]
    fn the_frame_is_the_size_of_the_panel() {
        assert_eq!(Framebuffer::new(screens::SIZE).size(), Size::new(320, 170));
    }
}
