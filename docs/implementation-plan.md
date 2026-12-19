---
type: "Plan"
title: "Implementation plan"
description: "Phased build plan for the pH and EC box, with parallelism markers: repo bootstrap, hardware bring-up, the Rust daemon, local API and calibration, publishers, core's ingest endpoint, display, and 1.0."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T16:00:00+00:00"}
sources: [{"resource": "./adr/index.md", "title": "Architecture decision records"}, {"resource": "./hardware/bom.md", "title": "Bill of materials"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod/core ADR 0033: Readings from external sources"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/implementation-plan.md", "title": "seedypod/core implementation plan (format)"}, {"resource": "./adr/0011-self-update.md", "title": "ADR 0011: Self-update from the local page"}]
---

# Implementation plan

**Status:** the software of Phases 0, 2, 3, 4 and 6 is written and tested on a fake I²C bus (2026-12-18); none of it has run on the hardware yet. The core track is written and open as [core#335](https://github.com/seedypod/core/pull/335). Phase 1 and Phase 5 are open; parts in hand · **Author:** @ng (drafted with Claude)

Legend: **∥** = can run in parallel with the preceding item(s) · **⛔** = hard
dependency · **⏱** = rough effort for one person.

The software is written against a fake I²C bus first (ADR 0004), so nothing
but Phase 1 and the end-to-end checks needs the box.

In the Notes, **done** means built and tested off the box; **written** means
the code or script exists but hasn't been exercised where it has to work;
**open** means not started.

---

## Phase 0 — Repo bootstrap  ⏱ 1 day

| # | Task | ∥ | Notes |
|---|---|---|---|
| 0.1 | `seedypod/sensorpod` (created as `seedypod/sensors`, renamed 2026-12-19), public, AGPL-3.0; `dev` default, `main` for releases; ruleset requires a PR and `validate` | | done 2026-12-17 |
| 0.2 | OKF bundles (`docs/`, `knowledge/`), validator and CI; ADRs 0001–0005; [bill of materials](hardware/bom.md) | | done 2026-12-17 |
| 0.3 | Cargo workspace; CI `rust.yml`: fmt, clippy `-D warnings`, test, `cross` build for `aarch64-unknown-linux-gnu`; add its checks to the ruleset | ∥ 0.2 | done 2026-12-18, except the ruleset, which still requires only `validate`: add `fmt + clippy + test` and `build aarch64-unknown-linux-gnu` once they've run on `dev` |
| 0.4 | `release.yml`: semantic-release on `main`, attach the `aarch64` binary and its SHA-256 | ⛔ 0.3 | written 2026-12-18; not exercised: no release has been cut yet |
| 0.5 | `dev-release.yml`: every push to `dev` rebuilds the rolling prerelease `dev-latest`, with the same assets and a manifest of their SHA-256s | ⛔ 0.3 | written 2026-12-18 ([ADR 0011](adr/0011-self-update.md)); it is what boxes on the dev channel update to, and needs no release from `main` |

**Exit:** a PR runs fmt, clippy, tests and the cross build; a `feat:` PR to
`main` cuts a release with a binary.

## Phase 1 — Hardware bring-up  ⏱ ½ day hands-on  **∥ everything else**

| # | Task | ∥ | Notes |
|---|---|---|---|
| 1.1 | Flash Raspberry Pi OS Lite (64-bit) on the Pi 3 B+; hostname, Wi-Fi, SSH | | open; Imager settings |
| 1.2 | Confirm each EZO's mode (`i` over UART at 9600 baud), then switch: `I2C,99` (pH), `I2C,100` (EC) | ∥ 1.1 | open; USB-to-TTL cable, or Atlas's PGND-to-TX method |
| 1.3 | Seat both circuits on the i3 InterLink, shield on the Pi, probes on the SMA jacks; enable I²C | ⛔ 1.1, 1.2 | open; pH and EC in the two isolated slots; keep the pH probe wet |
| 1.4 | `i2cdetect -y 1` shows 63 and 64; raw `R` reads with `i2ctransfer` give plausible pH and EC | ⛔ 1.3 | open; include an EC solution above 999 µS/cm (see [Found while building](#found-while-building)); written 2026-12-18, core#335. Adds a 503 while the unit's clock isn't trusted |
| 1.5 | Record what was seen in `knowledge/`: read times, idle values in tap water, any surprises | ⛔ 1.4 | open; feeds the fake bus's timings and replies |
| 1.6 | Check whether the shield passes the GPIO header through (for the display in Phase 6) | ∥ 1.4 | open; Atlas says every pin stays available, not checked on the board; else plan an EYESPI adapter |

## Phase 2 — The daemon  ⏱ 1 week  ⛔ 0.3

| # | Task | ∥ | Notes |
|---|---|---|---|
| 2.1 | `I2cBus` trait; `rppal` implementation behind `hardware`; a fake that scripts EZO replies, including busy (254), errors and slow reads | | done 2026-12-18; the `rppal` bus is built by CI and has never talked to a circuit |
| 2.2 | Port the EZO protocol from core's `hal-drivers/src/ezo.rs`: framing, parsing, `R`, calibration, `T,<°C>`, `Cal,?`, `Slope,?`; port its tests | ⛔ 2.1 | done 2026-12-18, against the fake; the source revision is credited in `crates/ezo/src/protocol.rs` |
| 2.3 | Config: one TOML file (probes and addresses, interval, history retention, publishers); `--check` validates it and talks to each circuit | ∥ 2.2 | done 2026-12-18; [Configuration](configuration.md) |
| 2.4 | Reading loop: fixed interval (default 60 s), timestamp at read time, quality `good`/`suspect`, temperature compensation when an RTD is fitted | ⛔ 2.2, 2.3 | done 2026-12-18, on the fake; reading never waits on publishing (AGENTS.md) |
| 2.5 | History in SQLite with retention; queries for current, range and per-publisher cursors | ∥ 2.4 | done 2026-12-18; 365 days by default, full resolution |
| 2.6 | Install script for stock Pi OS: binary, config, systemd unit, `i2c` group, enable I²C | ⛔ 0.4 | written 2026-12-18 and tried in a container; not yet run on the Pi, and there's no release for it to download |
| 2.7 | Self-update: a root helper started by a systemd path unit on the daemon's request; `stable` and `dev` channels; SHA-256-checked downloads, swap, health check, rollback; `[update]` config and `/api/update` | ⛔ 0.5, 2.6 | done 2026-12-18 under systemd in Debian trixie and bookworm containers with fake releases: a good update, a refused checksum, a rollback, a changed unit and helper, no network ([ADR 0011](adr/0011-self-update.md), proposed); not yet run on the Pi, which needs one last manual install to get the helper |

**Exit:** on the fake bus, the daemon reads on schedule and keeps history; on
the box, `--check` finds both circuits and the service survives a reboot. The first
half is met; the second waits for Phase 1.

## Phase 3 — Local API, page and calibration  ⏱ 3–5 days  ⛔ 2.4, 2.5

| # | Task | ∥ | Notes |
|---|---|---|---|
| 3.1 | JSON API on the LAN: current readings, history, calibration status, health | | done 2026-12-18; the pull API of ADR 0005, described in [Local API](api.md) |
| 3.2 | Calibration API: pH mid, low, high; EC dry, low, high; clear; records each calibration's time | ∥ 3.1 | done 2026-12-18, on the fake; the box owns calibration |
| 3.3 | Local page served by the daemon: readings, a trend per probe, a calibration wizard | ⛔ 3.1, 3.2 | done 2026-12-18: static files in the binary, no build step; reworked the same day into tabs (readings with live three.js charts, calibration, settings, API) in seedypod's look, on port 80; the wizard hasn't calibrated a real probe |
| 3.4 | `knowledge/`: calibration protocol for each probe, with Atlas's values and sources | ∥ 3.2 | done 2026-12-18; the 80,000 µS/cm temperature table wasn't found |
| 3.5 | Software card on the Settings tab: build, channel, check, install, live progress, the outcome | ⛔ 2.7, 3.3 | done 2026-12-18; driven in a headless browser through an update, a rollback and a refusal |

## Phase 4 — Publishers  ⏱ 2–3 days  ⛔ 2.5

| # | Task | ∥ | Notes |
|---|---|---|---|
| 4.1 | Publisher trait; each publisher runs on its own task with its own history cursor, backoff, and batched catch-up oldest first | | done 2026-12-18 |
| 4.2 | seedypod publisher: `POST /api/readings` with the source token; handles per-reading refusals | ⛔ 4.1 | done 2026-12-18 against a mock server, and against core#335 on its simulator from the fake bus (delivery, a 14 s outage with catch-up, a revoked token); from the box ⛔ 5.2 |
| 4.3 | Tests: core down for an hour, then back; a refused reading; a token revoked | ⛔ 4.2 | done 2026-12-18 |

## Core track — seedypod/core ADR 0033  ⏱ 1 week  **∥ Phases 2–4**

All open: this is work in seedypod/core, where only the ADR exists so far.

| # | Task | ∥ | Notes |
|---|---|---|---|
| C.1 | External sources in Settings: create and revoke, token shown once, hashed at rest | | written 2026-12-18, core#335 (open) |
| C.2 | `POST /api/readings`: validation, unit conversion, per-reading refusals, OpenAPI entry | ⛔ C.1 | follows `POST /api/analyses/results`; has to match what the publisher sends and expects (see [Found while building](#found-while-building)) |
| C.3 | Merging `HalClient`: freshness, one source per quantity, `calibrate()` refused | ∥ C.2 | tests with `SimHal`; written 2026-12-18, core#335 |
| C.4 | Sensors screen: External sources section | ⛔ C.1, C.3 | written 2026-12-18, core#335 |
| C.5 | Update core's Adding a probe guide | ⛔ C.4 | written 2026-12-18, core#335 |

## Phase 5 — End to end  ⏱ 1 day hands-on, then a two-week soak  ⛔ 1.4, 3.3, 4.2, C.4

All open: needs the box brought up (Phase 1) and core's endpoint (C.1–C.4).

| # | Task | ∥ | Notes |
|---|---|---|---|
| 5.1 | Calibrate both probes on the box; probes into the Gardyn's tank | | |
| 5.2 | Register the box in seedypod; readings appear under Water quality, in Home Assistant and HomeKit | ⛔ 5.1 | core#335 shows them under Water quality; Home Assistant and HomeKit don't get external readings yet and need a decision in core |
| 5.3 | Pull the network for an hour; the box keeps reading and catches up; seedypod shows the gap as stale, then backfills history | ⛔ 5.2 | |
| 5.4 | Two-week soak: drift against a pH 7 check, posting failures, memory and SD writes | ⛔ 5.2 | record in `knowledge/` |

## Phase 6 — Display  ⏱ 2–3 days  ⛔ 2.4 · **∥ Phases 3–5**

| # | Task | ∥ | Notes |
|---|---|---|---|
| 6.1 | Wire the ST7789 on SPI (through the shield's header, or an EYESPI adapter per 1.6) | | driver and [wiring doc](hardware/display.md) written 2026-12-18; not wired, nothing verified on the panel |
| 6.2 | Screens: current pH and EC with status, last calibration, network and publisher state | ⛔ 6.1 | done 2026-12-18 as rendered images; never shown on the panel |
| 6.3 | Decide on buttons for calibrating at the box, or keep calibration on the local page | ∥ 6.2 | decided 2026-12-18: no buttons, the display only shows ([ADR 0006](adr/0006-display-and-calibration-input.md), proposed) |

## Phase 7 — The page, rebuilt to the design  ⏱ 1 week  ⛔ 3.3 · **∥ Phases 1, 5**

The owner's implementation doc (2026-12-18) takes the page from "shows the
API" to "answers the question": a verdict line, target bands, a full-screen
calibration wizard, editable settings. Its build order, each step leaving the
page working:

| # | Task | ∥ | Notes |
|---|---|---|---|
| 7.1 | Tokens and shell: the doc's palette under seedypod's names, the logo slot, one script per view | | done 2026-12-18 |
| 7.2 | Readings data: target ranges, a reason on suspect readings, calibrated state, the interval over time, good-only bucket statistics | ⛔ 7.1 | done 2026-12-18; [ADR 0007](adr/0007-what-the-page-is-told.md) |
| 7.3 | Verdict line and card states | ⛔ 7.2 | done 2026-12-18; the first matching rule names its probe, in an `h1` that is rewritten only when it changes |
| 7.4 | Charts: one layout, SVG and three.js renderers, bands, gaps, suspect points | ⛔ 7.2 | done 2026-12-18; lines are triangle strips, so no three.js addon is vendored; labels are HTML over the plot in both renderers; a doubted reading doesn't set the scale |
| 7.5 | Calibration: a live reading once a second, the steady rule, the wizard, the record | ⛔ 7.1 | done 2026-12-18 on the fake bus; [ADR 0008](adr/0008-watching-a-probe.md); the thresholds are the doc's proposals and the wizard hasn't calibrated a real probe |
| 7.6 | API view: endpoint list, status line, copy fallbacks | ∥ 7.5 | done 2026-12-18 |
| 7.7 | Settings that can be changed from the page | ⛔ 7.3 | done 2026-12-18: name, interval and targets, kept in an overrides file and applied live; publishers and event sources stay file only; [ADR 0010](adr/0010-settings-from-the-page.md) |
| 7.8 | Events from seedypod (light, pump) behind the charts | ⛔ 7.4 | done 2026-12-18 against a stand-in that speaks the contract; [ADR 0009](adr/0009-events-from-other-systems.md); not yet run against core |
| 7.9 | A pass over both themes: contrast, keyboard, reduced motion | ⛔ all | open |

## 1.0  ⛔ Phases 2–5

Open. Mark ADRs 0002, 0004, 0005, 0006, 0007 and 0011 accepted (and core ADR 0033 after
5.2), write the build guide, cut `v1.0.0`.

---

## Critical path

```
0.3 ─► 2.1 ─► 2.2 ─► 2.4 ─┬─► 3.x (local API, calibration) ─┐
                          ├─► 4.x (publishers) ─────────────┼─► 5.x end to end ─► 1.0
Phase 1 (box) ────────────┼─────────────────────────────────┤
C.1 ─► C.2/C.3 ─► C.4 ────┴─────────────────────────────────┘
                          └─► 6.x display (any time after 2.4)
```

## Later

- EZO-RTD and a PT-1000 probe in the third slot; temperature compensation on.
- A Home Assistant publisher (MQTT discovery), for setups without seedypod.
- An enclosure, printed, with the probe cables' 1 m reach in mind.

## Found while building

For bring-up and the core track to check:

- **EC above 999 µS/cm.** The EC datasheet's example reply shows `1,413` with a comma, and the driver takes the first comma-separated field as the reading. Read a solution above 999 µS/cm in 1.4 and look at the raw bytes.
- **The fake bus answers as the datasheets say**, not as the hardware has been seen to. Correct its replies and timings from 1.5.
- **Temperature during EC calibration.** With an RTD configured, every round sends `T,<°C>` to the EC circuit, also between calibration steps, which [EC calibration](https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ec.md) says not to do. Fix it in `crates/sensorsd/src/probes.rs` before fitting an RTD.
- **The display's rotation, offsets and pin labels** come from Adafruit's drivers and are unverified: the list is in [Display wiring](hardware/display.md#to-check-on-the-real-panel).
- **The SSH login banner** has run over a real `sshd` in Debian containers, not on the Pi: check an interactive login, `ssh host true`, the `wifi` and `power` lines and how long a login takes ([SSH login banner](login-banner.md#not-checked-on-the-box)).
- **What core's C.2 has to match** (request body, the `refused` reply, status codes) is in the module doc of `crates/sensorsd/src/publish/seedypod.rs`.
- **The first update on the Pi.** Self-update has only run in containers. On the box, check that the helper's health wait (90 s) is long enough for a Pi 3 B+ start, and that a check works over the tank's Wi-Fi.
- **Suspect readings stay on the box.** A reading taken with the clock not synchronised, out of the probe's range, or uncompensated with an RTD configured is kept in the local history and shown locally, but the seedypod publisher doesn't send it. A box whose clock never syncs sends seedypod nothing.

## Open questions

1. ~~**Buttons or not?**~~ Answered by [ADR 0006](adr/0006-display-and-calibration-input.md): no buttons; calibration stays on the local page. (6.3)
2. **Wi-Fi or Ethernet at the tank?** Wi-Fi near the Gardyn has been lossy; an Ethernet drop would settle it. (5.2)
3. **History retention.** Built as 365 days by default (`history.retention_days`), at full resolution: nothing is downsampled at rest, charts are bucketed at query time. A year of 60-second pH and EC readings is about 1.05 M rows, estimated at about 50 MB, or 80 MB with an RTD (roughly 50 bytes a row; not measured on the box). Open to revisit after the soak in 5.4. (2.5)
4. **Read interval.** 60 s is a guess; the soak in 5.4 will show whether a slower interval loses anything. (2.4)
