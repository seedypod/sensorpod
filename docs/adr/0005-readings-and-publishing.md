---
type: "Decision record"
title: "ADR 0005: Readings, calibration and publishing"
description: "The box owns calibration and history; readings carry their own timestamps; publishers are pluggable, buffered and never block reading. seedypod's ingest endpoint is the first publisher."
status: "draft"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:20:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod/core ADR 0033: Readings from external sources"}, {"resource": "https://atlas-scientific.com/embedded-solutions/ezo-conductivity-circuit/", "title": "Atlas Scientific: EZO Conductivity Circuit (2 or 3 point calibration, temperature compensation)"}]
---

# ADR 0005: Readings, calibration and publishing

**Status:** Proposed
**Date:** 2026-12-17

## Context

ADR 0001 makes the box a product of its own, with seedypod as one consumer. The
box has to be useful with no network, and a consumer that's offline must not
lose readings or slow the box down.

## Decision

### Readings

- The daemon reads each probe on a fixed interval (default 60 s). Each reading
  has a sensor (`ph`, `ec`, `water_temp`), a value, a unit (pH, mS/cm, °C), the
  time it was read and a quality (`good`, `suspect`).
- With an RTD fitted, its temperature is sent to the pH and EC circuits
  (`T,<°C>`) before each read.
- History is kept on the box (SQLite), with a retention limit, for the display's
  trends and for publishers to catch up from.

### Calibration

- **The box owns calibration.** pH (mid, then low and high) and EC (dry, then
  low and high) are run from the box: its local page first, its buttons and
  display later. The points are stored on the EZO circuits.
- The box records when each probe was last calibrated, and publishes it with
  the readings, so a consumer can remind someone to recalibrate.
- Nothing remote can calibrate the box.

### Publishing

- **Publishers are pluggable**, each configured in the TOML file. Each keeps
  its own position in the history and catches up after an outage, in batches,
  oldest first.
- **Reading never waits on publishing.** A publisher runs on its own task, with
  backoff, and gives up readings that fall out of the history's retention.
- **First publisher: seedypod**, posting to core's `POST /api/readings` with
  that source's token (core ADR 0033).
- **Pull API:** the box also serves its current readings and history as JSON on
  the LAN, so Home Assistant or anything else can read it without a publisher.

## Consequences

- With no publishers, the box still reads, calibrates, displays and keeps
  history.
- Adding Home Assistant (MQTT discovery) or another consumer later is a new
  publisher, not a change to the reading loop.
- Late deliveries carry their original timestamps, so consumers can tell
  current readings from backfill.

**Authors**: @ng

## Amendment (2026-12-18): no buttons; suspect readings stay on the box

**Calibration input.** [ADR 0006](0006-display-and-calibration-input.md)
replaces "its local page first, its buttons and display later": calibration
stays on the local page and its API, and the display only shows. The box
still owns its calibration; nothing remote drives it.

**Suspect readings aren't published to seedypod.** Core's ADR 0033 has no
quality field, so core would show a `suspect` reading as current, record it
and let automation act on it. The seedypod publisher therefore sends only
`good` readings and moves its position past the rest. A reading is `suspect`
when its value is outside the probe's range, when an RTD is configured but
the read went uncompensated, or when the box's clock hasn't been
synchronised since boot, in which case its timestamp can't be trusted
either. Suspect readings stay in the local history, on the local page and in
the [local API](../api.md). While every reading is suspect, seedypod gets
none and the sensor goes stale there. This is a rule of the seedypod
publisher, not of publishers in general: each says which readings it wants.
