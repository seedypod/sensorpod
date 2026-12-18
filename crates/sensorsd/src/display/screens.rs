//! The three screens, drawn from a [`View`] onto anything that takes
//! RGB565 pixels. The panel is 320×170 with no buttons, so the pages cycle
//! on a timer and each is laid out to be read at a glance: the readings in
//! numerals legible from across a room, everything else in a few lines.
//! A probe that's failing or stale is said on every page, not only on its own.
//!
//! All text is FreeUniversal (SIL Open Font License) from `u8g2-fonts`.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Circle, Line, PrimitiveStyle, Rectangle};
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{fonts, FontRenderer};

use super::view::{format_age, format_value, label, ProbeView, PublisherState, Status, View};
use crate::reading::SensorKind;

/// The panel in the orientation the screens are designed for.
pub const SIZE: Size = Size::new(320, 170);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Readings,
    Calibration,
    Network,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::Readings, Page::Calibration, Page::Network];

    pub fn next(self) -> Page {
        match self {
            Page::Readings => Page::Calibration,
            Page::Calibration => Page::Network,
            Page::Network => Page::Readings,
        }
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}

pub const BACKGROUND: Rgb565 = Rgb565::new(0, 0, 0);
pub const TEXT: Rgb565 = rgb(240, 240, 232);
pub const DIM: Rgb565 = rgb(140, 148, 144);
pub const RULE: Rgb565 = rgb(48, 52, 50);
pub const TREND: Rgb565 = rgb(176, 184, 180);
pub const GOOD: Rgb565 = rgb(96, 208, 128);
pub const WARN: Rgb565 = rgb(255, 184, 48);
pub const BAD: Rgb565 = rgb(255, 88, 72);

/// Numerals, largest first; a value takes the largest that fits its row.
const NUMERALS: [FontRenderer; 7] = [
    FontRenderer::new::<fonts::u8g2_font_fub49_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub42_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub35_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub30_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub25_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub20_tn>(),
    FontRenderer::new::<fonts::u8g2_font_fub14_tn>(),
];
const HEADING: FontRenderer = FontRenderer::new::<fonts::u8g2_font_fub20_tf>();
const BODY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_fur17_tf>();
const SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_fur14_tf>();
const SMALL_BOLD: FontRenderer = FontRenderer::new::<fonts::u8g2_font_fub14_tf>();
const TINY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_fur11_tf>();

const MARGIN: i32 = 8;
/// The right edge of the content; the page dots sit beyond it.
const RIGHT: i32 = 304;
const ALERT_HEIGHT: i32 = 24;

/// Draws `page` of `view` over the whole target.
pub fn draw<D>(target: &mut D, view: &View, page: Page) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.clear(BACKGROUND)?;
    match page {
        Page::Readings => readings(target, view)?,
        Page::Calibration => {
            calibration(target, view)?;
            footer(target, view)?;
        }
        Page::Network => {
            network(target, view)?;
            footer(target, view)?;
        }
    }
    page_dots(target, page)
}

/// What's left on the panel when the daemon stops, so old readings aren't
/// taken for current ones.
pub fn draw_stopped<D>(target: &mut D) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.clear(BACKGROUND)?;
    let centre = Point::new(SIZE.width as i32 / 2, SIZE.height as i32 / 2);
    text(target, &HEADING, "sensorsd stopped", centre, Anchor::Centre, DIM)
}

fn readings<D>(target: &mut D, view: &View) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let rows = view.probes.len().clamp(1, 3) as i32;
    let height = SIZE.height as i32 / rows;
    for (i, probe) in view.probes.iter().take(3).enumerate() {
        let top = i as i32 * height;
        if i > 0 {
            rule(target, top)?;
        }
        reading_row(target, probe, top, height)?;
    }
    Ok(())
}

/// One probe across the screen: its name and unit, the value, then its
/// status over a day's trend.
fn reading_row<D>(target: &mut D, probe: &ProbeView, top: i32, height: i32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    const VALUE_LEFT: i32 = 60;
    const VALUE_RIGHT: i32 = 204;
    const SIDE_LEFT: i32 = 214;
    const STATUS_LINE: i32 = 18;
    const NOTE_LINE: i32 = 14;
    let middle = top + height / 2;

    let (name, unit) = match probe.sensor {
        SensorKind::Ph => ("pH", None),
        SensorKind::Ec => ("EC", Some("mS/cm")),
        SensorKind::WaterTemp => ("\u{b0}C", None),
    };
    match unit {
        Some(unit) => {
            text(
                target,
                &HEADING,
                name,
                Point::new(MARGIN, middle - 1),
                Anchor::BottomLeft,
                DIM,
            )?;
            text(
                target,
                &TINY,
                unit,
                Point::new(MARGIN, middle + 3),
                Anchor::TopLeft,
                DIM,
            )?;
        }
        None => text(
            target,
            &HEADING,
            name,
            Point::new(MARGIN, middle),
            Anchor::MiddleLeft,
            DIM,
        )?,
    }

    let value = probe
        .value
        .map_or("--".to_owned(), |v| format_value(probe.sensor, v));
    let font = NUMERALS
        .iter()
        .find(|font| {
            let (width, digit_height) = (width(font, &value), cap_height(font));
            width <= VALUE_RIGHT - VALUE_LEFT && digit_height <= height - 16
        })
        .unwrap_or(&NUMERALS[NUMERALS.len() - 1]);
    let colour = if probe.status.is_current() { TEXT } else { DIM };
    let baseline = middle + cap_height(font) / 2;
    text(
        target,
        font,
        &value,
        Point::new(VALUE_RIGHT, baseline),
        Anchor::BaselineRight,
        colour,
    )?;

    let gap = if height >= 80 { 6 } else { 2 };
    let side = RIGHT - SIDE_LEFT;
    let (word, colour) = status_word(probe.status);
    text(
        target,
        &SMALL_BOLD,
        word,
        Point::new(SIDE_LEFT, top + gap),
        Anchor::TopLeft,
        colour,
    )?;
    let note = match probe.status {
        Status::Stale(age) | Status::Error(Some(age)) => format!("{} ago", format_age(age)),
        Status::Error(None) => "no reading".to_owned(),
        _ if probe.trend.iter().any(Option::is_some) => "24 h".to_owned(),
        _ => String::new(),
    };
    let note_top = top + height - gap - NOTE_LINE;
    text(
        target,
        &TINY,
        &fit(&TINY, &note, side),
        Point::new(SIDE_LEFT, note_top),
        Anchor::TopLeft,
        DIM,
    )?;

    let chart = Rectangle::with_corners(
        Point::new(SIDE_LEFT, top + gap + STATUS_LINE + gap),
        Point::new(RIGHT - 1, note_top - gap - 1),
    );
    let tip = if probe.status.is_current() { colour } else { DIM };
    sparkline(target, &probe.trend, probe.sensor, chart, tip)
}

fn status_word(status: Status) -> (&'static str, Rgb565) {
    match status {
        Status::Good => ("good", GOOD),
        Status::Suspect => ("suspect", WARN),
        Status::Stale(_) => ("stale", WARN),
        Status::Error(_) => ("error", BAD),
        Status::Waiting => ("waiting", DIM),
    }
}

/// The least range a trend line's height stands for, so a steady tank draws
/// a flat line rather than its noise at full height.
fn least_span(sensor: SensorKind) -> f64 {
    match sensor {
        SensorKind::Ph => 0.5,
        SensorKind::Ec => 0.25,
        SensorKind::WaterTemp => 2.0,
    }
}

fn sparkline<D>(
    target: &mut D,
    trend: &[Option<f64>],
    sensor: SensorKind,
    area: Rectangle,
    tip: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let values = || trend.iter().flatten().copied().filter(|v| v.is_finite());
    let (Some(low), Some(high)) = (values().reduce(f64::min), values().reduce(f64::max)) else {
        return Ok(());
    };
    if area.size.width < 2 || area.size.height < 2 || trend.len() < 2 {
        return Ok(());
    }
    let span = (high - low).max(least_span(sensor));
    let floor = (low + high) / 2.0 - span / 2.0;
    let (left, bottom) = (area.top_left.x, area.top_left.y + area.size.height as i32 - 1);
    let (reach, rise) = ((area.size.width - 1) as f64, (area.size.height - 1) as f64);
    let at = |i: usize, value: f64| {
        let x = left + (i as f64 * reach / (trend.len() - 1) as f64).round() as i32;
        let y = bottom - ((value - floor) / span * rise).round() as i32;
        Point::new(x, y)
    };

    let stroke = PrimitiveStyle::with_stroke(TREND, 2);
    let mut previous = None;
    let mut last = None;
    for (i, value) in trend.iter().enumerate() {
        let point = value.filter(|v| v.is_finite()).map(|v| at(i, v));
        match (previous, point) {
            (Some(from), Some(to)) => Line::new(from, to).into_styled(stroke).draw(target)?,
            (None, Some(alone)) => Pixel(alone, TREND).draw(target)?,
            _ => {}
        }
        previous = point;
        last = point.or(last);
    }
    // The newest point, so the eye finds where the line ends.
    if let Some(end) = last {
        let dot = Rectangle::with_center(end, Size::new(5, 5)).intersection(&area);
        dot.into_styled(PrimitiveStyle::with_fill(tip)).draw(target)?;
    }
    Ok(())
}

fn calibration<D>(target: &mut D, view: &View) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    title(target, "Calibration")?;
    for (i, probe) in view.probes.iter().take(3).enumerate() {
        let top = 38 + i as i32 * 34;
        text(
            target,
            &HEADING,
            label(probe.sensor),
            Point::new(MARGIN, top),
            Anchor::TopLeft,
            TEXT,
        )?;
        let (said, colour) = match probe.calibrated {
            Some(age) if age.as_secs() < 60 => ("just now".to_owned(), TEXT),
            Some(age) => (format!("{} ago", format_age(age)), TEXT),
            None => ("not calibrated".to_owned(), WARN),
        };
        text(
            target,
            &BODY,
            &said,
            Point::new(100, top + 3),
            Anchor::TopLeft,
            colour,
        )?;
    }
    if alert(view).is_none() {
        // Where calibrating is done (ADR 0006), in as many words as fit.
        let url = view.network.name_url().or_else(|| view.network.address_url());
        let across = RIGHT - MARGIN;
        let hint = url.and_then(|url| {
            [format!("calibrate at {url}"), url]
                .into_iter()
                .find(|said| width(&SMALL, said) <= across)
        });
        if let Some(hint) = hint {
            let bottom = SIZE.height as i32 - 6;
            text(
                target,
                &SMALL,
                &hint,
                Point::new(MARGIN, bottom),
                Anchor::BottomLeft,
                DIM,
            )?;
        }
    }
    Ok(())
}

fn network<D>(target: &mut D, view: &View) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    title(target, "Network")?;
    let across = RIGHT - MARGIN;
    let urls = [view.network.name_url(), view.network.address_url()];
    let mut top = 34;
    for (i, url) in urls.iter().flatten().enumerate() {
        // The first is the one to type; either works.
        let (font, colour) = if i == 0 { (&BODY, TEXT) } else { (&SMALL, DIM) };
        let font = if width(font, url) <= across { font } else { &SMALL };
        text(
            target,
            font,
            &fit(font, url, across),
            Point::new(MARGIN, top),
            Anchor::TopLeft,
            colour,
        )?;
        top += 26;
    }
    if view.network.address.is_none() {
        text(
            target,
            &BODY,
            "no network",
            Point::new(MARGIN, top),
            Anchor::TopLeft,
            WARN,
        )?;
    }

    rule(target, 88)?;
    if view.publishers.is_empty() {
        return text(
            target,
            &SMALL,
            "no publishers",
            Point::new(MARGIN, 96),
            Anchor::TopLeft,
            DIM,
        );
    }
    let room = if alert(view).is_some() { 2 } else { 3 };
    let shown = if view.publishers.len() > room {
        room - 1
    } else {
        view.publishers.len()
    };
    for (i, publisher) in view.publishers.iter().take(shown).enumerate() {
        let top = 96 + i as i32 * 20;
        let (said, colour) = match &publisher.state {
            PublisherState::Unknown => ("starting".to_owned(), DIM),
            PublisherState::UpToDate => ("up to date".to_owned(), GOOD),
            PublisherState::Behind(n) => (format!("{n} to send"), WARN),
            PublisherState::Failing(why) => (format!("failing: {why}"), BAD),
        };
        let name = fit(&SMALL, &publisher.name, across / 3);
        text(
            target,
            &SMALL,
            &name,
            Point::new(MARGIN, top),
            Anchor::TopLeft,
            TEXT,
        )?;
        let left = MARGIN + width(&SMALL, &name) + 12;
        text(
            target,
            &SMALL,
            &fit(&SMALL, &said, RIGHT - left),
            Point::new(left, top),
            Anchor::TopLeft,
            colour,
        )?;
    }
    if shown < view.publishers.len() {
        let more = format!("and {} more", view.publishers.len() - shown);
        text(
            target,
            &SMALL,
            &more,
            Point::new(MARGIN, 96 + shown as i32 * 20),
            Anchor::TopLeft,
            DIM,
        )?;
    }
    Ok(())
}

/// Probes whose value isn't current, in a few words, and how bad it is.
fn alert(view: &View) -> Option<(String, Rgb565)> {
    let said: Vec<String> = view
        .probes
        .iter()
        .filter_map(|probe| match probe.status {
            Status::Error(_) => Some(format!("{} error", label(probe.sensor))),
            Status::Stale(age) => Some(format!("{} stale {}", label(probe.sensor), format_age(age))),
            _ => None,
        })
        .collect();
    let failing = view.probes.iter().any(|p| matches!(p.status, Status::Error(_)));
    (!said.is_empty()).then(|| (said.join(", "), if failing { BAD } else { WARN }))
}

/// The bottom of the pages that aren't the readings: what's wrong with a
/// probe if anything is, otherwise where the local page is.
fn footer<D>(target: &mut D, view: &View) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let top = SIZE.height as i32 - ALERT_HEIGHT;
    let middle = top + ALERT_HEIGHT / 2;
    if let Some((said, colour)) = alert(view) {
        Rectangle::new(Point::new(0, top), Size::new(SIZE.width, ALERT_HEIGHT as u32))
            .into_styled(PrimitiveStyle::with_fill(colour))
            .draw(target)?;
        let said = fit(&SMALL_BOLD, &said, SIZE.width as i32 - 2 * MARGIN);
        return text(
            target,
            &SMALL_BOLD,
            &said,
            Point::new(MARGIN, middle),
            Anchor::MiddleLeft,
            BACKGROUND,
        );
    }
    Ok(())
}

fn title<D>(target: &mut D, said: &str) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    text(
        target,
        &SMALL_BOLD,
        said,
        Point::new(MARGIN, 6),
        Anchor::TopLeft,
        DIM,
    )
}

fn rule<D>(target: &mut D, y: i32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    Line::new(Point::new(MARGIN, y), Point::new(RIGHT - 1, y))
        .into_styled(PrimitiveStyle::with_stroke(RULE, 1))
        .draw(target)
}

/// Which page of the cycle this is, down the right edge.
fn page_dots<D>(target: &mut D, page: Page) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let top = (SIZE.height as i32 - (Page::ALL.len() as i32 * 10 - 6)) / 2;
    for (i, &dot) in Page::ALL.iter().enumerate() {
        let colour = if dot == page { TEXT } else { RULE };
        Circle::new(Point::new(SIZE.width as i32 - 9, top + i as i32 * 10), 4)
            .into_styled(PrimitiveStyle::with_fill(colour))
            .draw(target)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Anchor {
    TopLeft,
    MiddleLeft,
    BottomLeft,
    BaselineRight,
    Centre,
}

fn text<D>(
    target: &mut D,
    font: &FontRenderer,
    said: &str,
    at: Point,
    anchor: Anchor,
    colour: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let (vertical, horizontal) = match anchor {
        Anchor::TopLeft => (VerticalPosition::Top, HorizontalAlignment::Left),
        Anchor::MiddleLeft => (VerticalPosition::Center, HorizontalAlignment::Left),
        Anchor::BottomLeft => (VerticalPosition::Bottom, HorizontalAlignment::Left),
        Anchor::BaselineRight => (VerticalPosition::Baseline, HorizontalAlignment::Right),
        Anchor::Centre => (VerticalPosition::Center, HorizontalAlignment::Center),
    };
    let said = printable(said);
    match font.render_aligned(
        said.as_str(),
        at,
        vertical,
        horizontal,
        FontColor::Transparent(colour),
        target,
    ) {
        Err(u8g2_fonts::Error::DisplayError(e)) => Err(e),
        // A glyph the font lacks is left out; `printable` keeps to what the fonts have.
        _ => Ok(()),
    }
}

/// `said` in the characters the fonts carry (Latin-1), others as `?`.
fn printable(said: &str) -> String {
    said.chars()
        .map(|c| match c {
            ' '..='~' | '\u{a1}'..='\u{ff}' => c,
            _ => '?',
        })
        .collect()
}

fn width(font: &FontRenderer, said: &str) -> i32 {
    font.get_rendered_dimensions(printable(said).as_str(), Point::zero(), VerticalPosition::Top)
        .map_or(0, |d| d.advance.x)
}

/// The height of the font's digits.
fn cap_height(font: &FontRenderer) -> i32 {
    font.get_rendered_dimensions("0", Point::zero(), VerticalPosition::Baseline)
        .ok()
        .and_then(|d| d.bounding_box)
        .map_or(0, |b| b.size.height as i32)
}

/// `said`, cut short with `..` if it's wider than `room`.
fn fit(font: &FontRenderer, said: &str, room: i32) -> String {
    let mut said = printable(said);
    if width(font, &said) <= room {
        return said;
    }
    while !said.is_empty() && width(font, &format!("{said}..")) > room {
        said.pop();
    }
    said + ".."
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::framebuffer::Framebuffer;
    use super::super::view::{NetworkView, PublisherView};
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);
    const DAY: Duration = Duration::from_secs(86_400);

    fn probe(sensor: SensorKind, value: f64, status: Status) -> ProbeView {
        let trend = (0..60).map(|i| Some(value + f64::from(i % 7) / 50.0)).collect();
        ProbeView {
            sensor,
            value: Some(value),
            status,
            trend,
            calibrated: Some(12 * DAY),
        }
    }

    fn healthy() -> View {
        View {
            probes: vec![
                probe(SensorKind::Ph, 6.42, Status::Good),
                probe(SensorKind::Ec, 1.41, Status::Good),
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

    fn with_ec(status: Status) -> View {
        let mut view = healthy();
        view.probes[1].status = status;
        view
    }

    fn drawn(view: &View, page: Page) -> Framebuffer {
        let mut frame = Framebuffer::new(SIZE);
        let Ok(()) = draw(&mut frame, view, page);
        assert_eq!(frame.clipped(), 0, "{page:?} draws off the panel");
        frame
    }

    fn area(left: i32, top: i32, right: i32, bottom: i32) -> Rectangle {
        Rectangle::with_corners(Point::new(left, top), Point::new(right - 1, bottom - 1))
    }

    fn count(frame: &Framebuffer, area: Rectangle, colour: Rgb565) -> usize {
        area.points().filter(|&p| frame.pixel(p) == Some(colour)).count()
    }

    fn lit(frame: &Framebuffer, area: Rectangle) -> usize {
        area.points()
            .filter(|&p| frame.pixel(p) != Some(BACKGROUND))
            .count()
    }

    const WHOLE: Rectangle = Rectangle::new(Point::zero(), SIZE);
    /// Where each row of a two-probe readings page keeps its value and its status.
    const PH_VALUE: Rectangle = Rectangle::new(Point::new(60, 0), Size::new(146, 85));
    const EC_VALUE: Rectangle = Rectangle::new(Point::new(60, 86), Size::new(146, 84));
    const EC_SIDE: Rectangle = Rectangle::new(Point::new(212, 86), Size::new(92, 84));

    /// Views that strain the layout: every status, long values, long names,
    /// three probes, nothing at all.
    fn awkward() -> Vec<View> {
        let mut long = healthy();
        long.probes[0].value = Some(-14.25);
        long.probes[1].value = Some(123_456.789);
        long.probes
            .push(probe(SensorKind::WaterTemp, 101.5, Status::Stale(400 * DAY)));
        long.network.hostname = Some("a-hostname-much-longer-than-the-panel-is-wide".to_owned());
        long.network.address = Some("fe80::1ff:fe23:4567:890a".parse().unwrap());
        long.publishers = (0..5)
            .map(|i| PublisherView {
                name: format!("publisher-with-a-long-name-{i}"),
                state: PublisherState::Failing(
                    "error sending request for url (http://seedypod.local:3000)".into(),
                ),
            })
            .collect();

        let mut odd = healthy();
        odd.probes[0].value = Some(f64::NAN);
        odd.probes[0].trend = vec![
            Some(f64::NAN),
            Some(f64::INFINITY),
            None,
            Some(1e300),
            Some(-1e300),
        ];
        odd.probes[1].trend = vec![Some(1.0)];
        odd.network.hostname = Some("caf\u{e9}-\u{6f22}\u{5b57}".to_owned());
        odd.publishers[0].state = PublisherState::Behind(u64::MAX);

        let mut views = vec![healthy(), long, odd, View::default()];
        for status in [
            Status::Suspect,
            Status::Stale(5 * MINUTE),
            Status::Error(Some(400 * DAY)),
            Status::Error(None),
            Status::Waiting,
        ] {
            let mut view = with_ec(status);
            view.probes[0].status = status;
            view.probes[0].calibrated = None;
            views.push(view);
        }
        views
    }

    #[test]
    fn nothing_is_ever_drawn_off_the_panel() {
        for view in awkward() {
            for page in Page::ALL {
                drawn(&view, page);
            }
        }
        let mut frame = Framebuffer::new(SIZE);
        let Ok(()) = draw_stopped(&mut frame);
        assert_eq!(frame.clipped(), 0);
        assert!(lit(&frame, WHOLE) > 500);
    }

    #[test]
    fn long_values_shrink_to_stay_in_their_column() {
        let mut view = healthy();
        let usual = drawn(&view, Page::Readings);
        view.probes[1].value = Some(123_456.789);
        let long = drawn(&view, Page::Readings);
        // Nothing of the value reaches the name on its left or the status on its right.
        let beside = area(0, 86, 60, 170);
        assert_eq!(count(&long, beside, TEXT), 0);
        assert_eq!(count(&long, EC_SIDE, TEXT), 0);
        assert!(count(&long, EC_VALUE, TEXT) > 200);
        assert_ne!(usual, long);
    }

    #[test]
    fn the_readings_are_large() {
        let frame = drawn(&healthy(), Page::Readings);
        for value in [PH_VALUE, EC_VALUE] {
            let rows: Vec<i32> = value
                .points()
                .filter(|&p| frame.pixel(p) == Some(TEXT))
                .map(|p| p.y)
                .collect();
            let height = rows.iter().max().unwrap() - rows.iter().min().unwrap() + 1;
            assert!(height >= 45, "numerals are {height} px tall");
        }
    }

    #[test]
    fn a_new_value_changes_only_its_own_row() {
        let before = drawn(&healthy(), Page::Readings);
        let mut view = healthy();
        view.probes[0].value = Some(7.03);
        let after = drawn(&view, Page::Readings);
        let differs = |area: Rectangle| area.points().any(|p| before.pixel(p) != after.pixel(p));
        assert!(differs(PH_VALUE));
        assert!(!differs(area(0, 86, 320, 170)));
    }

    #[test]
    fn each_status_shows_in_its_colour_and_a_value_that_is_not_current_is_dimmed() {
        for (status, colour, current) in [
            (Status::Good, GOOD, true),
            (Status::Suspect, WARN, true),
            (Status::Stale(5 * MINUTE), WARN, false),
            (Status::Error(Some(5 * MINUTE)), BAD, false),
        ] {
            let frame = drawn(&with_ec(status), Page::Readings);
            assert!(count(&frame, EC_SIDE, colour) > 30, "{status:?}");
            let (bright, dim) = (count(&frame, EC_VALUE, TEXT), count(&frame, EC_VALUE, DIM));
            assert_eq!((bright > 200, dim > 200), (current, !current), "{status:?}");
            // The other probe is untouched by it.
            assert!(count(&frame, PH_VALUE, TEXT) > 200);
        }
    }

    #[test]
    fn a_stale_or_failed_reading_says_how_old_it_is() {
        let fresh = drawn(&with_ec(Status::Good), Page::Readings);
        let note = area(212, 148, 304, 170);
        for status in [Status::Stale(5 * MINUTE), Status::Error(Some(5 * MINUTE))] {
            let frame = drawn(&with_ec(status), Page::Readings);
            // "5 min ago" is longer than the "24 h" it replaces.
            assert!(lit(&frame, note) > lit(&fresh, note) + 20, "{status:?}");
        }
    }

    #[test]
    fn an_error_or_stale_reading_is_flagged_on_the_other_pages_too() {
        let strip = area(0, 146, 320, 170);
        for page in [Page::Calibration, Page::Network] {
            let calm = drawn(&healthy(), page);
            assert_eq!(count(&calm, WHOLE, BAD), 0);
            assert_eq!(count(&calm, strip, WARN), 0);

            let failing = drawn(&with_ec(Status::Error(None)), page);
            assert!(count(&failing, strip, BAD) > 5000, "{page:?}");
            let stale = drawn(&with_ec(Status::Stale(5 * MINUTE)), page);
            assert!(count(&stale, strip, WARN) > 5000, "{page:?}");
            // Suspect is a quality of a current reading, not a missing one.
            let suspect = drawn(&with_ec(Status::Suspect), page);
            assert_eq!(count(&suspect, strip, WARN), 0);
        }
    }

    #[test]
    fn a_probe_that_was_never_calibrated_stands_out() {
        let rows = area(0, 32, 304, 140);
        let calibrated = drawn(&healthy(), Page::Calibration);
        assert_eq!(count(&calibrated, rows, WARN), 0);
        let mut view = healthy();
        view.probes[1].calibrated = None;
        let not = drawn(&view, Page::Calibration);
        assert!(count(&not, rows, WARN) > 100);
        assert!(
            count(&not, area(0, 32, 304, 70), WARN) == 0,
            "pH is still calibrated"
        );
    }

    #[test]
    fn the_network_page_shows_the_address_and_each_publishers_state() {
        let urls = area(0, 30, 304, 86);
        let publishers = area(0, 90, 304, 170);
        let frame = drawn(&healthy(), Page::Network);
        assert!(count(&frame, urls, TEXT) > 300);
        assert!(count(&frame, publishers, GOOD) > 50);

        let mut view = healthy();
        view.network.address = None;
        view.publishers[0].state = PublisherState::Failing("connection refused".to_owned());
        let frame = drawn(&view, Page::Network);
        assert!(count(&frame, urls, WARN) > 100, "no network");
        assert!(count(&frame, publishers, BAD) > 50);

        view.publishers.clear();
        let none = drawn(&view, Page::Network);
        assert_eq!(count(&none, publishers, BAD) + count(&none, publishers, GOOD), 0);
        assert!(count(&none, publishers, DIM) > 50, "says there are none");
    }

    #[test]
    fn every_page_marks_its_place_in_the_cycle() {
        let dots = area(308, 0, 320, 170);
        let frames = Page::ALL.map(|page| drawn(&healthy(), page));
        for frame in &frames {
            assert_eq!(count(frame, dots, TEXT), count(&frames[0], dots, TEXT));
            assert!(count(frame, dots, TEXT) > 0);
        }
        let at = |frame: &Framebuffer| dots.points().find(|&p| frame.pixel(p) == Some(TEXT));
        assert!(at(&frames[0]) < at(&frames[1]) && at(&frames[1]) < at(&frames[2]));
        assert_eq!(Page::Network.next(), Page::Readings);
    }
}
