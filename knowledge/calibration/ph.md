---
type: "Reference"
title: "pH calibration protocol"
description: "How to calibrate the EZO-pH with the Lab Grade probe: mid 7.00 first, then low 4.00 and high 10.00, the commands and replies, settling time, buffer values by temperature, slope, and probe care."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T06:40:00+00:00"}
sources: [{"resource": "https://files.atlas-scientific.com/pH_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-pH datasheet V 6.2, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/pH_probe.pdf", "title": "Atlas Scientific: Lab Grade pH Probe (ENV-40-pH) datasheet V 5.1, read 2026-12-18"}, {"resource": "https://atlas-scientific.com/calibration-solutions/ph-4-00-calibration-solution-chem-ph-4/", "title": "Atlas Scientific: pH 4.00 calibration solution (label photo with the temperature table), read 2026-12-18"}, {"resource": "https://atlas-scientific.com/calibration-solutions/ph-7-00-calibration-solution/", "title": "Atlas Scientific: pH 7.00 calibration solution (label photo with the temperature table), read 2026-12-18"}, {"resource": "https://atlas-scientific.com/calibration-solutions/ph-10-00-calibration-solution/", "title": "Atlas Scientific: pH 10.00 calibration solution (label photo with the temperature table), read 2026-12-18"}, {"resource": "https://atlas-scientific.com/calibration-solutions/ph-storage-solution/", "title": "Atlas Scientific: pH/ORP probe storage solution, read 2026-12-18"}]
---

# pH calibration protocol

For the EZO-pH circuit (I²C address 99, 0x63) with the Lab Grade probe (ENV-40-pH) and Atlas's pH 4.00, 7.00 and 10.00 buffers. Framing, response codes and delays shared by all EZO circuits are in [EZO I²C protocol](../hardware/ezo-i2c-protocol.md). Nothing here has been checked on our hardware yet.

## Order

1. **Mid, pH 7.00, always first.** It sets the probe's zero point. `Cal,mid,n` also **clears the low and high points**, so recalibrating mid means redoing all three.
2. **Low, pH 4.00.**
3. **High, pH 10.00.**

One, two or three points are all valid calibrations; three gives accuracy across the whole range. The pH datasheet doesn't mention rinsing between buffers (the EC one does, between its two solutions); rinsing and shaking off the probe before each buffer is our own step, to keep one buffer out of the next.

## Commands

Commands aren't case sensitive. Delays are the I²C processing delays from the datasheet.

| Command | Does | Wait | Reply (after the response byte) |
|---|---|---|---|
| `Cal,mid,7.00` | Mid point; clears low and high | 900 ms | none |
| `Cal,low,4.00` | Low point | 900 ms | none |
| `Cal,high,10.00` | High point | 900 ms | none |
| `Cal,clear` | Deletes the calibration | 300 ms | none |
| `Cal,?` | Points stored | 300 ms | `?Cal,0` none, `?Cal,1` one point, `?Cal,2` two, `?Cal,3` three |
| `Slope,?` | Probe slope | 300 ms | `?Slope,99.7,100.3,-0.89` |
| `T,n` | Sets compensation temperature, °C | 300 ms | none |
| `T,?` | Reads it back | 300 ms | `?T,19.5` |
| `RT,n` | Sets temperature and takes a reading | 900 ms | the reading |
| `R` | One reading | 900 ms | `9.560` (three decimals) |

`n` in a `Cal` command is the buffer's pH; any value is accepted, so the box should check it's plausible for the point before sending. Calibration is stored on the circuit and survives power loss. `Factory` clears it.

## Settling

- Put the probe in the buffer, take readings continuously (in I²C mode: keep sending `R`), and send the `Cal` command only once consecutive readings stop moving. The datasheet's figures show this taking **1–2 minutes** per buffer.
- Never calibrate blind. A point taken while the reading is still moving leaves readings that drift afterwards.
- Don't wait far longer than needed either: the datasheet warns that a very long soak before calibrating (its figure shows an hour) makes calibrated readings slow to settle.
- Stirring the probe in the liquid brings fresh solution to the glass and speeds the response.
- A new probe still in its soaker bottle reads about pH 3.8–4.2 (the probe datasheet says roughly 3–4). A reading stuck at 0, 7 or 14 in every solution means the probe can't be calibrated and may be damaged; the same symptom can come from flux residue on the circuit's probe pins.

For the wizard: show live readings, and enable the confirm button when they've held steady. The datasheet gives no numeric stability threshold; choosing one (for example a spread under 0.02 pH over several consecutive reads) is our decision, to be tuned at bring-up.

## Buffer values by temperature

Atlas's buffers are certified ±0.02 pH at 25 °C. The table printed on each 125 ml bottle:

| °C | pH 4.00 | pH 7.00 | pH 10.00 |
|---|---|---|---|
| 5 | 4.00 | 7.09 | 10.25 |
| 10 | 4.00 | 7.06 | 10.18 |
| 15 | 4.00 | 7.04 | 10.12 |
| 20 | 4.00 | 7.02 | 10.06 |
| 25 | 4.00 | 7.00 | 10.00 |
| 30 | 4.01 | 6.99 | 9.96 |
| 35 | 4.02 | 6.98 | 9.92 |
| 40 | 4.03 | 6.97 | 9.88 |
| 45 | 4.04 | 6.97 | 9.85 |
| 50 | 4.05 | 6.96 | 9.82 |

Read from Atlas's product photos of the labels. Between 20 and 30 °C the 4.00 and 7.00 buffers stay within 0.02 of nominal; the 10.00 buffer moves by up to 0.06.

The circuit's compensation temperature defaults to 25 °C and isn't kept across a power cut, so it must be re-sent after every start if it's used. Firmware 2.13 added "calibration with temperature compensation", but the current datasheet doesn't say whether, away from 25 °C, to send the bottle's table value, the nominal value with `T` set, or both. **Unverified:** until that's settled on hardware, calibrate with the buffers near 25 °C and send the nominal values.

## Slope

`Slope,?` returns three numbers: how closely the acid side (below 7) and the base side (above 7) match an ideal probe, in percent, and the probe's offset at pH 7 in millivolts. It only changes when a `Cal` command is sent.

| Reading | Meaning |
|---|---|
| `100,100,0` | Not calibrated (a real probe is never perfect) |
| `100,100,-9.4` | Mid point only; the two slopes fill in after low and high |
| both slopes above 90 %, close to each other, offset within about ±15 mV | A new, healthy probe |
| slopes far apart, e.g. `71.3,89.5,22.9` | An ageing probe; Atlas pairs this with a slow response (22 s to go from pH 10 to pH 4, against under 9 s for a good probe) |

A large offset by itself isn't proof of a bad probe: a contaminated buffer gives the same result. Check the slope once, after all three points, and store it with the calibration record.

## Probe care

| | |
|---|---|
| Keep wet | The glass must never dry out. The probe ships in a soaker bottle of storage solution; keep the bottle and store the probe in it when it's out of the tank. |
| Storage solution | Atlas's pH/ORP storage solution is 3 M KCl with a preservative; 2-year shelf life. |
| White crust on the probe or bottle | Dried KCl from the storage solution. Rinse it off; the probe isn't damaged. |
| Bubbles in the bulb | Shake the probe downward, like a clinical thermometer. |
| Cleaning | Soft coatings: stir hard or rinse with a squirt bottle. Hard or organic coatings: a light bleach solution. Never a brush or anything abrasive. A coated bulb reads with a shortened slope. |
| Submersion | Fully submersible up to the SMA connector, indefinitely; −5 to 99 °C. |
| Recalibration | In weak acids and bases (Atlas names hydroponics and fish tanks): once a year for the first two years, then about every six months. Atlas advises against recalibrating more often than needed: a careless recalibration costs more accuracy than drift does. |
| Life | About 2.5 years working, about 5 years stored. |
| Electrical noise | The probe is passive and picks up voltages in the water (pumps, the EC probe), which skews readings and slowly damages it; see [i3 InterLink and isolation](../hardware/i3-interlink.md). |

## Not verified

- Whether the table value or the nominal value should be sent when the buffer isn't at 25 °C (above).
- Read times, the real settling time in each buffer, and the slope of our probe: plan items 1.4 and 1.5.
- Atlas's page for the 4/7/10 set and the storage solution say nothing about storing the probe in distilled water; the BOM's warning against it isn't from a source read here.
