---
type: "Plan"
title: "Implementation plan"
description: "Phased build plan for the pH and EC box, with parallelism markers: repo bootstrap, hardware bring-up, the Rust daemon, local API and calibration, publishers, core's ingest endpoint, display, and 1.0."
status: "draft"
generated: {"by": "claude/opus-5.5", "at": "2026-12-18T06:30:00+00:00"}
sources: [{"resource": "./adr/index.md", "title": "Architecture decision records"}, {"resource": "./hardware/bom.md", "title": "Bill of materials"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod/core ADR 0033: Readings from external sources"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/implementation-plan.md", "title": "seedypod/core implementation plan (format)"}]
---

# Implementation plan

**Status:** Phase 0 docs done (2026-12-17); parts in hand · **Author:** @ng (drafted with Claude)

Legend: **∥** = can run in parallel with the preceding item(s) · **⛔** = hard
dependency · **⏱** = rough effort for one person.

The software is written against a fake I²C bus first (ADR 0004), so nothing
but Phase 1 and the end-to-end checks needs the box.

---

## Phase 0 — Repo bootstrap  ⏱ 1 day

| # | Task | ∥ | Notes |
|---|---|---|---|
| 0.1 | `seedypod/sensors`, public, AGPL-3.0; `dev` default, `main` for releases; ruleset requires a PR and `validate` | | done 2026-12-17 |
| 0.2 | OKF bundles (`docs/`, `knowledge/`), validator and CI; ADRs 0001–0005; [bill of materials](hardware/bom.md) | | done 2026-12-17 |
| 0.3 | Cargo workspace; CI `rust.yml`: fmt, clippy `-D warnings`, test, `cross` build for `aarch64-unknown-linux-gnu`; add its checks to the ruleset | ∥ 0.2 | copy the shape of core's `rust.yml` |
| 0.4 | `release.yml`: semantic-release on `main`, attach the `aarch64` binary and its SHA-256 | ⛔ 0.3 | |

**Exit:** a PR runs fmt, clippy, tests and the cross build; a `feat:` PR to
`main` cuts a release with a binary.

## Phase 1 — Hardware bring-up  ⏱ ½ day hands-on  **∥ everything else**

| # | Task | ∥ | Notes |
|---|---|---|---|
| 1.1 | Flash Raspberry Pi OS Lite (64-bit) on the Pi 3 B+; hostname, Wi-Fi, SSH | | Imager settings |
| 1.2 | Confirm each EZO's mode (`i` over UART at 9600 baud), then switch: `I2C,99` (pH), `I2C,100` (EC) | ∥ 1.1 | USB-to-TTL cable; or Atlas's PGND-to-TX method |
| 1.3 | Seat both circuits on the i3 InterLink, shield on the Pi, probes on the SMA jacks; enable I²C | ⛔ 1.1, 1.2 | keep the pH probe wet |
| 1.4 | `i2cdetect -y 1` shows 63 and 64; raw `R` reads with `i2ctransfer` give plausible pH and EC | ⛔ 1.3 | |
| 1.5 | Record what was seen in `knowledge/`: read times, idle values in tap water, any surprises | ⛔ 1.4 | feeds the fake bus's timings |
| 1.6 | Check whether the shield passes the GPIO header through (for the display in Phase 6) | ∥ 1.4 | else plan an EYESPI adapter |

## Phase 2 — The daemon  ⏱ 1 week  ⛔ 0.3

| # | Task | ∥ | Notes |
|---|---|---|---|
| 2.1 | `I2cBus` trait; `rppal` implementation behind `hardware`; a fake that scripts EZO replies, including busy (254), errors and slow reads | | |
| 2.2 | Port the EZO protocol from core's `hal-drivers/src/ezo.rs`: framing, parsing, `R`, calibration, `T,<°C>`, `Cal,?`, `Slope,?`; port its tests | ⛔ 2.1 | credit the source revision in a header (ADR 0004) |
| 2.3 | Config: one TOML file (probes and addresses, interval, history retention, publishers); `--check` validates it and talks to each circuit | ∥ 2.2 | |
| 2.4 | Reading loop: fixed interval (default 60 s), timestamp at read time, quality `good`/`suspect`, temperature compensation when an RTD is fitted | ⛔ 2.2, 2.3 | reading never waits on publishing (AGENTS.md) |
| 2.5 | History in SQLite with retention; queries for current, range and per-publisher cursors | ∥ 2.4 | |
| 2.6 | Install script for stock Pi OS: binary, config, systemd unit, `i2c` group, enable I²C | ⛔ 0.4 | |

**Exit:** on the fake bus, the daemon reads on schedule and keeps history; on
the box, `--check` finds both circuits and the service survives a reboot.

## Phase 3 — Local API, page and calibration  ⏱ 3–5 days  ⛔ 2.4, 2.5

| # | Task | ∥ | Notes |
|---|---|---|---|
| 3.1 | JSON API on the LAN: current readings, history, calibration status, health | | the pull API of ADR 0005 |
| 3.2 | Calibration API: pH mid, low, high; EC dry, low, high; clear; records each calibration's time | ∥ 3.1 | the box owns calibration |
| 3.3 | Local page served by the daemon: readings, a trend per probe, a calibration wizard | ⛔ 3.1, 3.2 | one static page, no build step if possible |
| 3.4 | `knowledge/`: calibration protocol for each probe, with Atlas's values and sources | ∥ 3.2 | |

## Phase 4 — Publishers  ⏱ 2–3 days  ⛔ 2.5

| # | Task | ∥ | Notes |
|---|---|---|---|
| 4.1 | Publisher trait; each publisher runs on its own task with its own history cursor, backoff, and batched catch-up oldest first | | |
| 4.2 | seedypod publisher: `POST /api/readings` with the source token; handles per-reading refusals | ⛔ 4.1 | tested against a mock server; end to end ⛔ C.2 |
| 4.3 | Tests: core down for an hour, then back; a refused reading; a token revoked | ⛔ 4.2 | |

## Core track — seedypod/core ADR 0033  ⏱ 1 week  **∥ Phases 2–4**

| # | Task | ∥ | Notes |
|---|---|---|---|
| C.1 | External sources in Settings: create and revoke, token shown once, hashed at rest | | |
| C.2 | `POST /api/readings`: validation, unit conversion, per-reading refusals, OpenAPI entry | ⛔ C.1 | follows `POST /api/analyses/results` |
| C.3 | Merging `HalClient`: freshness, one source per quantity, `calibrate()` refused | ∥ C.2 | tests with `SimHal` |
| C.4 | Sensors screen: External sources section | ⛔ C.1, C.3 | |
| C.5 | Update core's Adding a probe guide | ⛔ C.4 | |

## Phase 5 — End to end  ⏱ 1 day hands-on, then a two-week soak  ⛔ 1.4, 3.3, 4.2, C.4

| # | Task | ∥ | Notes |
|---|---|---|---|
| 5.1 | Calibrate both probes on the box; probes into the Gardyn's tank | | |
| 5.2 | Register the box in seedypod; readings appear under Water quality, in Home Assistant and HomeKit | ⛔ 5.1 | |
| 5.3 | Pull the network for an hour; the box keeps reading and catches up; seedypod shows the gap as stale, then backfills history | ⛔ 5.2 | |
| 5.4 | Two-week soak: drift against a pH 7 check, posting failures, memory and SD writes | ⛔ 5.2 | record in `knowledge/` |

## Phase 6 — Display  ⏱ 2–3 days  ⛔ 2.4 · **∥ Phases 3–5**

| # | Task | ∥ | Notes |
|---|---|---|---|
| 6.1 | Wire the ST7789 on SPI (through the shield's header, or an EYESPI adapter per 1.6) | | |
| 6.2 | Screens: current pH and EC with status, last calibration, network and publisher state | ⛔ 6.1 | |
| 6.3 | Decide on buttons for calibrating at the box, or keep calibration on the local page | ∥ 6.2 | the display has no buttons |

## 1.0  ⛔ Phases 2–5

Mark ADRs 0002, 0004 and 0005 accepted (and core ADR 0033 after 5.2), write
the build guide, cut `v1.0.0`.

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

## Open questions

1. **Buttons or not?** The display has none; calibration may stay on the local page. (6.3)
2. **Wi-Fi or Ethernet at the tank?** Wi-Fi near the Gardyn has been lossy; an Ethernet drop would settle it. (5.2)
3. **History retention.** A year of 60-second pH and EC readings is about 1 M rows; pick a retention and whether to downsample. (2.5)
4. **Read interval.** 60 s is a guess; the soak in 5.4 will show whether a slower interval loses anything. (2.4)
