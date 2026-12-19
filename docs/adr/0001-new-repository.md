---
type: "Decision record"
title: "ADR 0001: New repository and scope"
description: "A standalone pH and EC monitor in its own repository, seedypod/sensorpod, instead of an accessory node inside seedypod's core."
status: "stable"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:20:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0025-accessory-sensor-nodes.md", "title": "seedypod/core ADR 0025: Accessory sensor nodes (superseded)"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod/core ADR 0033: Readings from external sources"}]
---

# ADR 0001: New repository and scope

**Status:** Accepted
**Date:** 2026-12-17

## Context

seedypod runs a Gardyn tower whose Pi Zero is soldered to its carrier board, so
probes can't be wired to it without soldering next to the water. Core's ADR
0025 proposed a second `hald` on its own Pi, speaking core's HAL contract to the
unit's MQTT broker, with core merging it into the unit. None of it was built.

A pH and EC monitor is useful without seedypod: on a different hydroponic
system, on a bigger tank built later, or next to Home Assistant alone. Tying it
to core's HAL contract would make it a seedypod part rather than a product.

## Decision

Build the monitor as its own product in **`seedypod/sensors`**, public, under
the seedypod organization.

- **Scope:** read water-quality probes (pH and EC first, water temperature
  later), calibrate them, show the readings on the box, keep a local history,
  and publish readings to whoever wants them.
- **Out of scope:** dosing, pumps, anything that acts on the water.
- **seedypod is a consumer, not the owner.** The box posts readings to core's
  ingest endpoint (core ADR 0033), which any other source can use too. The box
  doesn't import core's HAL contract, crates or MQTT topics.
- The name leaves room for other standalone sensor boxes later. `env-robotics`
  was considered and rejected: "Environmental Robotics" is Atlas Scientific's
  tagline, so it would read as their product.

## Consequences

- Core ADR 0025 is superseded by core ADR 0033. Core needs no `role`/`parent`
  in its contract, no composite HAL and no accessory installer.
- The box works with nothing else on the network: display, local page and
  history don't depend on seedypod.
- Conventions come from seedypod/core: OKF docs bundles, the same ADR format,
  conventional commits, `dev` as the default branch and `main` for releases.

**Authors**: @ng

## Amendment (2026-12-19): the product is sensorpod

The product is named **sensorpod** and the repository is now
`seedypod/sensorpod`. GitHub redirects the old address, so a box installed
from `seedypod/sensors` keeps updating; its next update brings a helper that
asks the new address. The page, the login banner, the installer and the docs
say sensorpod where they said "Water sensors" or "seedypod sensors". The
daemon is still `sensorsd`, and so are its crate, its systemd units, its
paths under `/etc`, `/var/lib` and `/run`, and the backup's file name:
renaming those would strand an installed box, and is left for a later change
that migrates one.
