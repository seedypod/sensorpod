---
type: "Decision record"
title: "ADR 0004: Software stack"
description: "One Rust daemon on the box; the EZO protocol ported from seedypod/core's hal-drivers rather than depended on; a fake I²C bus so it develops and tests off the Pi."
status: "draft"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:20:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/hal/crates/hal-drivers/src/ezo.rs", "title": "seedypod/core hal-drivers: EZO driver"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0006-rust-for-the-hal.md", "title": "seedypod/core ADR 0006: Rust for the hardware daemon"}]
---

# ADR 0004: Software stack

**Status:** Proposed
**Date:** 2026-12-17

## Context

seedypod/core already has a tested EZO driver in Rust (`hal-drivers/src/ezo.rs`):
I²C framing, reads, calibration commands and temperature compensation. It's
bound to core's `hal-core` types (`SensorId`, `Reading`, the `Sensor` trait),
which ADR 0001 keeps out of this repository. Core's release workflow already
cross-builds Rust for `aarch64-unknown-linux-gnu`.

## Decision

- **One Rust daemon** on the box reads the probes, serves the local page and
  JSON API, drives the display and runs the publishers.
- **Port the EZO protocol, don't depend on core.** Copy the protocol parts of
  `ezo.rs` (framing, response parsing, calibration arguments) with a header
  crediting the source revision, onto this repository's own types. A crate
  dependency on `hal-core` would pull core's contract in with it.
- **Hardware behind a trait.** An `I2cBus` trait with an `rppal` implementation
  behind a `hardware` feature and a fake for tests and development, so
  everything but the bus runs and tests on any machine.
- **Release:** cross-built `aarch64` binaries on GitHub releases, installed by a
  script onto stock Pi OS as a systemd service, configured by one TOML file.

## Consequences

- Development doesn't need the box. The fake bus simulates EZO responses,
  including busy (254), errors and slow reads.
- A fix to the EZO protocol in one repository has to be carried to the other by
  hand.
- The display uses an SPI ST7789 driver from the embedded-graphics ecosystem;
  chosen when the display is added.

**Authors**: @ng

## Amendment (2026-12-18): the local page is static files in the binary, with three.js vendored

**No build step.** The local page is hand-written HTML, CSS and JavaScript
modules under `crates/sensorsd/assets/`, compiled into the binary with
`include_bytes!` and served from `/` and `/assets/`. No bundler, no Node
project and no generated files: what is in the repository is what the
browser gets, and the release stays one binary.

**Nothing from the network.** The box has to work with no internet
([ADR 0001](0001-new-repository.md)), so the page loads nothing from a CDN.
Its charts are drawn with three.js, and it uses seedypod's typefaces; both
are vendored under `assets/vendor/` at pinned versions, each beside its
licence, and listed in [Third-party material](../third-party.md). They add
about 0.75 MB to the binary. Updating one is replacing the file and its
entry there.

**Port 80.** The page is served on port 80 by default, so its address is the
box's name alone. The service stays unprivileged; its unit grants
`CAP_NET_BIND_SERVICE` and no other capability
([Configuration](../configuration.md)).
