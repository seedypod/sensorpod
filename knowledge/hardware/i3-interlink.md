---
type: "Reference"
title: "i3 InterLink and isolation"
description: "Why pH and EC in one tank need electrical isolation, and what Atlas's i3 InterLink shield provides: two isolated slots, one non-isolated, I²C only, every Pi pin still available."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T06:40:00+00:00"}
sources: [{"resource": "https://files.atlas-scientific.com/i3-interlink-datasheet.pdf", "title": "Atlas Scientific: i3 InterLink datasheet V 1.1, read 2026-12-18"}, {"resource": "https://atlas-scientific.com/electrical-isolation/i3-interlink/", "title": "Atlas Scientific: i3 InterLink – Raspberry Pi Shield (i3-IL), read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/pH_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-pH datasheet V 6.2, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/EC_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-EC datasheet V 6.7, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/EZO_RTD_Datasheet.pdf", "title": "Atlas Scientific: EZO-RTD datasheet V 3.7, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/pH_probe.pdf", "title": "Atlas Scientific: Lab Grade pH Probe (ENV-40-pH) datasheet V 5.1, read 2026-12-18"}]
---

# i3 InterLink and isolation

## Why isolate

- An EC reading works by driving current through the water. That current reaches other probes in the same water; Atlas names pH, ORP and dissolved oxygen as the ones it disturbs.
- A pH probe is passive and reads tiny voltages, so it also picks up pumps, solenoid valves and other probes. The symptom is a reading that jumps around or sits pinned at 0 or 14. The quick test: the same probe in a cup of water by itself reads steadily. The probe datasheet adds that stray voltage slowly damages the probe.
- An EC probe is also a low-resistance path from the water into the electronics, so a surge in the water travels up it. Isolation stops that too.
- Atlas's advice for both circuits: isolate whenever pH or EC is read alongside other sensors.

## What the shield provides

| | |
|---|---|
| Slots 1 and 2 | **Isolated** EZO circuit slots, each with an SMA jack |
| Slot 3 | **Non-isolated** EZO circuit slot with an SMA jack |
| Ports 4 and 5 | Non-isolated 5-pin connectors (ALM, 3V3, GND, SDA, SCL) for Atlas's data-cable sensors |
| Flow port | For a flow meter's breakout, used with an EZO-FLOW in slot 3 |
| Protocol | **I²C only** |
| Pi pins used | 3V3, GND, SDA, SCL |
| Pi header | Atlas states all Raspberry Pi pins, including those four, stay available through the shield |
| Size | 65 × 64.5 mm overall, mounting holes on a 58 × 49 mm rectangle, 23.6 mm tall from the bottom of its header socket to the top of its pins |
| Current | 56 mA with nothing fitted: each isolated channel draws 28 mA all the time. An isolated channel with an EZO-pH draws 44 mA, with an EZO-EC 55 mA |

So the shield has **two isolated slots, not three**. ADR 0003's original text said three isolated slots, which is wrong by Atlas's datasheet and product page; its 2026-12-18 amendment corrects it, and the BOM now lists two isolated slots and one that isn't.

For this box it makes no practical difference:

- **EZO-pH and EZO-EC go in slots 1 and 2**, the isolated ones. Atlas lists pH, ORP, dissolved oxygen and EC as the circuits that need isolation.
- **A later EZO-RTD goes in slot 3.** Atlas lists the RTD among the circuits that don't need isolation, and its datasheet's cover says the same.

Budget about 100 mA at 3.3 V for the shield with both circuits, from the figures above (44 + 55 mA).

## The display (plan item 1.6)

Atlas says every Pi pin remains available with the shield fitted, and the shield itself only uses the I²C pins and power, so the ST7789's SPI pins aren't taken. The datasheet's side view draws pins rising above the board over the Pi header's socket, which reads as a stacking header: the display's wires would plug onto those pins. **Not verified:** that the pins are really there and long enough to take jumper sockets with the EZO circuits fitted; the datasheet doesn't describe them in words. A look at the board settles whether the display wires straight on or needs an EYESPI adapter.

## Not verified

- The physical pass-through, above (plan item 1.6).
- The isolated supply voltage the circuits see on slots 1 and 2. Atlas's published isolator design (ADM3260-based, in the circuit datasheets) outputs 3.9 V whatever the input; the i3's datasheet doesn't state its own. `Status` on each circuit reports the voltage at its VCC pin and will answer this at bring-up.
- Whether the shield carries its own I²C pull-ups.
