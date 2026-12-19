---
type: "Decision record"
title: "ADR 0006: Display and calibration input"
description: "The on-box display only shows; calibration stays on the local page. No buttons. The display is an ST7789 driven by mipidsi over rppal."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T07:05:00+00:00"}
sources: [{"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "../hardware/display.md", "title": "Display wiring"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ph.md", "title": "pH calibration"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ec.md", "title": "EC calibration"}, {"resource": "https://www.adafruit.com/product/5394", "title": "Adafruit: 1.9\" 320x170 Color IPS TFT Display (ST7789), product 5394"}, {"resource": "https://docs.rs/mipidsi/0.10.0/mipidsi/", "title": "mipidsi 0.10.0: MIPI DCS display driver for embedded-graphics"}]
---

# ADR 0006: Display and calibration input

**Status:** Proposed
**Date:** 2026-12-18

## Context

The display ([ADR 0003](0003-hardware.md)) is a bare 320×170 panel with no
buttons. [ADR 0005](0005-readings-and-publishing.md) has calibration run
from the box, "its local page first, its buttons and display later". The
implementation plan left open whether those buttons should exist (item 6.3).

What calibrating involves:

- It's a sequence, not a press. pH is three solutions and EC a dry point and
  two solutions, each with a rinse, a wait for the reading to settle, and a
  confirmation; a mistake means clearing and starting again. It takes
  minutes, with wet hands, at the tank.
- It's rare: EC at installation, pH about yearly with a monthly check
  against pH 7.
- The local page has a wizard for it (plan item 3.3), with the live
  reading, the steps in words and room for an error message. A phone is in hand at the
  tank anyway.

What buttons would cost:

- At least three GPIO inputs with debouncing, and a cut-out per button in
  an enclosure that sits above a tank.
- A second calibration interface on a 1.9" screen: the same steps, cancel
  and error paths as the page, in a few words per screen, driven by two or
  three unlabelled buttons. Two interfaces to the same stored points have
  to be kept correct together.
- A way to be calibrated by a knock or a curious hand.

What they would buy is calibration with no other device. The box reads
and shows with no network, and its calibration is stored on the EZO
circuits, so being offline never loses or blocks anything but starting a
new calibration. The local page needs only a path from a phone or laptop to
the box, not the internet: the home LAN or a phone's hotspot the box has
joined. An Ethernet cable straight to a laptop should serve too (the
Pi 3 B+ has a port), but that hasn't been tried and may need link-local
addressing set up on the box. The case buttons alone would cover is a box
with no network it has ever joined, at the moment a calibration is due.

## Decision

- **No buttons. The display only shows.** Calibration stays on the local
  page and its API, which are the box's own: this keeps "the box owns its
  calibration" (nothing remote drives it) and replaces ADR 0005's "its
  buttons and display later".
- **The display helps with calibrating instead of doing it.** One page
  shows when each probe was last calibrated, with "not calibrated" called
  out, and the address of the local page. Another shows the box's name,
  address and each publisher's state.
- **Pages cycle on a timer** (8 s by default), since there's nothing to
  press. A probe that's failing or stale is said on every page.
- **Driver:** `mipidsi` for the ST7789, on `rppal`'s SPI and GPIO through
  the `embedded-hal` 1.0 traits, behind the `hardware` feature. Screens are
  drawn with `embedded-graphics` into a frame in memory by functions of
  plain data, so they're tested and rendered to images off the Pi. Wiring
  and panel settings are in [Display wiring](../hardware/display.md).

## Consequences

- One calibration interface to build, test and keep correct.
- The enclosure needs a window, not button holes; no input GPIO is used.
- Calibrating needs a second device that can reach the box. The offline
  route (Ethernet straight to a laptop) has to be tried and, if it works,
  described in the build guide.
- A box that has never joined any network can't be calibrated until it
  joins one or gets a cable. It still reads, with whatever calibration its
  circuits hold.
- With no input, the display can't be woken, paged or dimmed by hand; the
  timer and the config file are its only controls.

## What would change this

- Boxes being used where there's routinely no LAN and no laptop (a
  greenhouse or an allotment). The first answer there is the box offering
  its own Wi-Fi access point when it has no network, which keeps the one
  interface; buttons only if that proves unworkable.
- Calibration becoming frequent, such as a probe that needs a weekly
  one-point check, where walking up and pressing a button would beat
  finding a phone.
- A display with buttons already on it replacing this one, which removes
  the wiring and enclosure cost but not the second interface.

**Authors**: @ng
