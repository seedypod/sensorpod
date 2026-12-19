---
type: "Decision record"
title: "ADR 0003: Hardware"
description: "Raspberry Pi 3 B+ with Atlas's i3 InterLink shield, EZO-pH and EZO-EC in I²C mode, Lab Grade SMA probes; an ST7789 display later."
status: "stable"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:20:00+00:00"}
sources: [{"resource": "../hardware/bom.md", "title": "Bill of materials"}, {"resource": "https://atlas-scientific.com/probes/ph-probe/", "title": "Atlas Scientific: Lab Grade pH Probe (ENV-40-pH)"}, {"resource": "https://atlas-scientific.com/probes/conductivity-probe-k-1-0/", "title": "Atlas Scientific: Conductivity Probe K 1.0"}, {"resource": "https://www.adafruit.com/product/5394", "title": "Adafruit: 1.9\" 320x170 ST7789 IPS TFT"}]
---

# ADR 0003: Hardware

**Status:** Accepted
**Date:** 2026-12-17

## Context

An EC circuit drives current through the water, which corrupts a pH reading in
the same tank unless the circuits are electrically isolated. Two Atlas isolated
carriers cost $66; Atlas's i3 InterLink shield costs $75 and carries three
isolated EZO slots on the Pi's header. The probes are fully submersible to their
SMA connectors.

## Decision

- **Host:** Raspberry Pi 3 B+ on stock Raspberry Pi OS Lite (64-bit). The i3
  InterLink is the full HAT size, so it bolts down on the 3 B+ and overhangs a
  Zero 2 W. The 3 B+ also has a fitted header, Ethernet and 5 GHz Wi-Fi.
- **Circuits:** EZO-pH at 0x63 and EZO-EC at 0x64, in I²C mode, on the
  i3 InterLink. The third slot is kept for an EZO-RTD (0x66).
- **Probes:** Lab Grade pH (ENV-40-pH) and K 1.0 conductivity (ENV-40-EC-K1.0),
  both with SMA plugs straight into the shield. Their cables are 1 m, so the
  box mounts within reach of the tank, above the water line.
- **Display:** Adafruit's 1.9" 320×170 ST7789 TFT on SPI, added after readings
  work end to end. SPI doesn't share pins with the shield's I²C.
- **Power:** a 5 V 2.5 A micro-USB supply of its own.

## Consequences

- The EZO circuits ship in UART mode. Each must be switched to I²C before it's
  seated, with the USB-to-TTL cable (`I2C,99` for pH, `I2C,100` for EC) or by
  Atlas's PGND-to-TX method.
- Bring-up check: `i2cdetect -y 1` shows 63 and 64.
- No custom OS image: the software installs onto stock Pi OS.
- Whether the display can reach the GPIO through the shield, or needs an
  EYESPI adapter, is checked when the display is added.

**Authors**: @ng

## Amendment (2026-12-18): two isolated slots, not three

The Context says the i3 InterLink "carries three isolated EZO slots". By
Atlas's datasheet and product page it carries **two isolated slots and one
non-isolated** ([i3 InterLink and isolation](https://github.com/seedypod/sensorpod/blob/dev/knowledge/hardware/i3-interlink.md)).
The decision stands: EZO-pH and EZO-EC take the isolated pair, which is what
keeps the EC circuit's current out of the pH reading, and the third slot was
only ever kept for an EZO-RTD, which Atlas lists among the circuits that
don't need isolation. The [bill of materials](../hardware/bom.md) is
corrected.

The display's pins, panel settings and what's still to be checked on the
real panel are now in [Display wiring](../hardware/display.md).
