---
type: "Bill of materials"
title: "Bill of materials"
description: "Parts for the pH and EC box: Pi 3 B+, Atlas i3 InterLink shield, EZO-pH and EZO-EC, Lab Grade probes, calibration supplies; prices as ordered in December 2026."
status: "stable"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:10:00+00:00"}
sources: [{"resource": "https://atlas-scientific.com/probes/ph-probe/", "title": "Atlas Scientific: Lab Grade pH Probe (ENV-40-pH)"}, {"resource": "https://atlas-scientific.com/probes/conductivity-probe-k-1-0/", "title": "Atlas Scientific: Conductivity Probe K 1.0 (ENV-40-EC-K1.0)"}, {"resource": "https://atlas-scientific.com/circuits/ezo-ph-circuit/", "title": "Atlas Scientific: EZO pH Circuit"}, {"resource": "https://atlas-scientific.com/embedded-solutions/ezo-conductivity-circuit/", "title": "Atlas Scientific: EZO Conductivity Circuit"}, {"resource": "https://atlas-scientific.com/calibration-solutions/conductivity-set-k-1-0/", "title": "Atlas Scientific: Conductivity Calibration K 1.0 Set"}, {"resource": "https://www.adafruit.com/product/3775", "title": "Adafruit: Raspberry Pi 3 Model B+"}]
---

# Bill of materials

Prices are single units in USD, as ordered in December 2026. Check them before
ordering again.

## Atlas Scientific

| Part | SKU | Qty | Price |
|---|---|---|---|
| i3 InterLink – Raspberry Pi Shield (three EZO slots with SMA jacks: two isolated, one not) | i3-IL | 1 | $74.99 |
| EZO pH Circuit | EZO-pH | 1 | $45.99 |
| EZO Conductivity Circuit | EZO-EC | 1 | $67.99 |
| Lab Grade pH Probe, SMA plug, no adapter | ENV-40-pH | 1 | $99.99 |
| Conductivity Probe K 1.0, SMA plug, no adapter | ENV-40-EC-K1.0 | 1 | $149.99 |
| pH 4.00 / 7.00 / 10.00 Calibration Solutions, 125 ml bottles | | 1 | $23.99 |
| pH/ORP Probe Storage Solution | | 1 | $13.99 |
| Conductivity Calibration K 1.0 Set: 2 × 12,880 µS/cm and 2 × 80,000 µS/cm, 20 ml pouches | ASEC-K1.0 | 1 | $15.99 |
| **Total** | | | **$492.92** |

Both probes end in SMA plugs, which fit the shield's jacks directly. pH and EC
go in the shield's two isolated slots
([i3 InterLink and isolation](https://github.com/seedypod/sensorpod/blob/dev/knowledge/hardware/i3-interlink.md)). The K 10
calibration set is for K 10 probes; don't use it with the K 1.0.

## Pi and power (Adafruit)

| Part | PID | Qty |
|---|---|---|
| Raspberry Pi 3 Model B+ | 3775 | 1 |
| 5 V 2.5 A switching power supply, micro-USB | 1995 | 1 |
| USB to TTL serial cable, for switching the EZO circuits to I²C | 954 | 1 |
| 1.9" 320×170 ST7789 IPS TFT, for the on-box display (later) | 5394 | 1 |
| microSD card, 16–32 GB, A1 | | 1 |

The Pi 3 B+ is the host because the shield is the full HAT size: it bolts down
on the 3 B+ but overhangs a Zero 2 W ([ADR 0003](../adr/0003-hardware.md)).

## Later

| Part | Why |
|---|---|
| EZO-RTD circuit and a PT-1000 probe | Water temperature, and temperature compensation for pH and EC; fits the shield's third slot, the non-isolated one, which is all an RTD needs |

## Probe life

| Probe | Recalibrate | Life |
|---|---|---|
| Lab Grade pH (ENV-40-pH) | about yearly per Atlas; check monthly in pH 7 | about 2.5+ years |
| Conductivity K 1.0 | at installation; Atlas lists about 10 years | about 10 years |

Store the pH probe wet, in storage solution, never in distilled water.
