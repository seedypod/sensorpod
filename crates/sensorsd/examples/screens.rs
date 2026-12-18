//! Saves each display screen as a PNG, to look at the layout without the
//! panel: `cargo run -p sensorsd --example screens -- <directory>`.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sensorsd::display::framebuffer::Framebuffer;
use sensorsd::display::screens::{self, Page, SIZE};
use sensorsd::display::view::{NetworkView, ProbeView, PublisherState, PublisherView, Status, View};
use sensorsd::reading::SensorKind;

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(86_400);

fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/screens".to_owned()),
    );
    std::fs::create_dir_all(&dir)?;

    let healthy = healthy();
    let troubled = troubled();
    let mut three = healthy.clone();
    three.probes.push(probe(
        SensorKind::WaterTemp,
        Some(21.9),
        Status::Good,
        wave(21.5, 0.6, 1.0),
        None,
    ));
    three.probes[1].value = Some(12.88);
    let starting = View {
        probes: vec![
            probe(SensorKind::Ph, None, Status::Waiting, Vec::new(), None),
            probe(SensorKind::Ec, None, Status::Waiting, Vec::new(), None),
        ],
        ..View::default()
    };

    let frames = [
        frame("readings", |f| screens::draw(f, &healthy, Page::Readings))?,
        frame("readings-trouble", |f| {
            screens::draw(f, &troubled, Page::Readings)
        })?,
        frame("calibration", |f| screens::draw(f, &healthy, Page::Calibration))?,
        frame("calibration-trouble", |f| {
            screens::draw(f, &troubled, Page::Calibration)
        })?,
        frame("network", |f| screens::draw(f, &healthy, Page::Network))?,
        frame("network-trouble", |f| screens::draw(f, &troubled, Page::Network))?,
        frame("readings-three", |f| screens::draw(f, &three, Page::Readings))?,
        frame("calibration-three", |f| {
            screens::draw(f, &three, Page::Calibration)
        })?,
        frame("readings-starting", |f| {
            screens::draw(f, &starting, Page::Readings)
        })?,
        frame("network-none", |f| screens::draw(f, &starting, Page::Network))?,
        frame("stopped", screens::draw_stopped)?,
    ];
    for (name, frame) in &frames {
        save(
            &dir.join(format!("{name}.png")),
            SIZE.width,
            SIZE.height,
            &frame.to_rgb888(),
        )?;
    }
    let (width, height, rgb) = sheet(&frames);
    save(&dir.join("sheet.png"), width, height, &rgb)?;

    println!("{}", dir.display());
    Ok(())
}

fn healthy() -> View {
    View {
        probes: vec![
            probe(
                SensorKind::Ph,
                Some(6.42),
                Status::Good,
                wave(6.3, 0.15, 2.0),
                Some(12 * DAY),
            ),
            probe(
                SensorKind::Ec,
                Some(1.41),
                Status::Good,
                wave(1.5, 0.1, 0.5),
                Some(40 * DAY),
            ),
        ],
        network: NetworkView {
            hostname: Some("sensors".to_owned()),
            address: Some("192.168.1.50".parse().unwrap()),
            port: 8080,
        },
        publishers: vec![PublisherView {
            name: "seedypod".to_owned(),
            state: PublisherState::UpToDate,
        }],
    }
}

fn troubled() -> View {
    let mut gappy = wave(1.5, 0.1, 0.5);
    gappy[20..32].fill(None);
    gappy.truncate(50);
    gappy.resize(60, None);
    View {
        probes: vec![
            probe(
                SensorKind::Ph,
                Some(3.07),
                Status::Suspect,
                wave(6.3, 0.15, 2.0),
                None,
            ),
            probe(
                SensorKind::Ec,
                Some(1.38),
                Status::Error(Some(42 * MINUTE)),
                gappy,
                Some(3 * 3600 * Duration::from_secs(1)),
            ),
        ],
        network: NetworkView {
            hostname: Some("a-rather-long-hostname-for-a-box".to_owned()),
            address: None,
            port: 8080,
        },
        publishers: vec![
            PublisherView {
                name: "seedypod".to_owned(),
                state: PublisherState::Failing("connection refused (os error 111)".to_owned()),
            },
            PublisherView {
                name: "home-assistant".to_owned(),
                state: PublisherState::Behind(1280),
            },
            PublisherView {
                name: "third".to_owned(),
                state: PublisherState::Unknown,
            },
        ],
    }
}

fn probe(
    sensor: SensorKind,
    value: Option<f64>,
    status: Status,
    trend: Vec<Option<f64>>,
    calibrated: Option<Duration>,
) -> ProbeView {
    ProbeView {
        sensor,
        value,
        status,
        trend,
        calibrated,
    }
}

fn wave(centre: f64, swing: f64, turns: f64) -> Vec<Option<f64>> {
    (0..60)
        .map(|i| Some(centre + swing * (i as f64 / 60.0 * turns * std::f64::consts::TAU).sin()))
        .collect()
}

fn frame<E: std::fmt::Debug>(
    name: &'static str,
    draw: impl FnOnce(&mut Framebuffer) -> Result<(), E>,
) -> anyhow::Result<(&'static str, Framebuffer)> {
    let mut frame = Framebuffer::new(SIZE);
    draw(&mut frame).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    anyhow::ensure!(
        frame.clipped() == 0,
        "{name} draws {} pixels off the panel",
        frame.clipped()
    );
    Ok((name, frame))
}

fn save(path: &Path, width: u32, height: u32, rgb: &[u8]) -> anyhow::Result<()> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(rgb)?;
    Ok(())
}

/// Every frame at twice its size, two to a row, on grey.
fn sheet(frames: &[(&str, Framebuffer)]) -> (u32, u32, Vec<u8>) {
    const GAP: u32 = 12;
    let (w, h) = (SIZE.width * 2, SIZE.height * 2);
    let rows = frames.len().div_ceil(2) as u32;
    let (width, height) = (2 * w + 3 * GAP, rows * (h + GAP) + GAP);
    let mut rgb = vec![72u8; (width * height * 3) as usize];
    for (i, (_, frame)) in frames.iter().enumerate() {
        let (left, top) = (GAP + (i as u32 % 2) * (w + GAP), GAP + (i as u32 / 2) * (h + GAP));
        let source = frame.to_rgb888();
        for y in 0..h {
            for x in 0..w {
                let from = ((y / 2 * SIZE.width + x / 2) * 3) as usize;
                let to = (((top + y) * width + left + x) * 3) as usize;
                rgb[to..to + 3].copy_from_slice(&source[from..from + 3]);
            }
        }
    }
    (width, height, rgb)
}
