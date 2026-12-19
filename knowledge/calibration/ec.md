---
type: "Reference"
title: "EC calibration protocol"
description: "How to calibrate the EZO-EC with the K 1.0 probe: probe type, dry first, then low 12,880 and high 80,000 µS/cm, the commands and replies, temperature, output units, bubbles and settling."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T06:40:00+00:00"}
sources: [{"resource": "https://files.atlas-scientific.com/EC_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-EC datasheet V 6.7, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/EC_K_1.0_probe.pdf", "title": "Atlas Scientific: Conductivity Probe K 1.0 (ENV-40-EC-K1.0) datasheet V 4.2, read 2026-12-18"}, {"resource": "https://atlas-scientific.com/calibration-solutions/conductivity-set-k-1-0/", "title": "Atlas Scientific: Conductivity Calibration K 1.0 Set (ASEC-K1.0), read 2026-12-18"}, {"resource": "https://web.archive.org/web/20250112141254/https://atlas-scientific.com/files/EC_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-EC datasheet V 6.2, archived 2025-01-12 (calibrating in I²C mode), read 2026-12-18"}, {"resource": "https://github.com/seedypod/core/blob/dev/knowledge/nutrients/gardyn-feeding-guidance.md", "title": "seedypod/core: Gardyn feeding guidance (EC targets for a tower)"}]
---

# EC calibration protocol

For the EZO-EC circuit (I²C address 100, 0x64) with the K 1.0 probe (ENV-40-EC-K1.0) and the ASEC-K1.0 set in the [BOM](https://github.com/seedypod/sensorpod/blob/dev/docs/hardware/bom.md): two 20 ml pouches each of 12,880 µS/cm and 80,000 µS/cm. Those are the two values Atlas recommends for a K 1.0 probe. Framing, response codes and delays shared by all EZO circuits are in [EZO I²C protocol](../hardware/ezo-i2c-protocol.md). Nothing here has been checked on our hardware yet.

## Order

1. **Probe type.** `K,1.0`. K 1.0 is the circuit's default, so this only confirms it; `K,?` reads it back.
2. **Dry**, with the probe connected, dry, in air: `Cal,dry`. Always first, even when the dry reading already shows 0.00.
3. **Low**, in 12,880 µS/cm: `Cal,low,12880`. **Readings don't change after this command.** The low point only takes effect once the high point is in.
4. Rinse the probe.
5. **High**, in 80,000 µS/cm: `Cal,high,80000`. Readings change now, and calibration is complete.

Atlas calls dry + low + high a three-point calibration, and recommends it for the widest range. The alternative is dry plus a single solution, `Cal,n` (a "two-point" calibration), accurate in a narrow band around `n`; readings change as soon as it's sent.

| Probe | Low | High |
|---|---|---|
| K 0.1 | 84 µS/cm | 1,413 µS/cm |
| **K 1.0** | **12,880 µS/cm** | **80,000 µS/cm** |
| K 10 | 12,880 µS/cm | 150,000 µS/cm |

These are Atlas's recommendations; the circuit accepts any values. The K 10 set's high solution is wrong for our probe.

## Commands

Commands aren't case sensitive. `n` is always in µS/cm.

| Command | Does | Wait | Reply (after the response byte) |
|---|---|---|---|
| `K,1.0` | Sets the probe's K value | 300 ms | none |
| `K,?` | Reads it back | 300 ms (one example on the page shows 600 ms) | `?K,1.0` (the I²C example prints it without the `?`) |
| `Cal,dry` | Dry point | 600 ms | none |
| `Cal,low,12880` | Low point | 600 ms | none |
| `Cal,high,80000` | High point | 600 ms | none |
| `Cal,n` | Single point | 600 ms | none |
| `Cal,clear` | Deletes the calibration | 300 ms | none |
| `Cal,?` | State | 300 ms | `?CAL,0` none, `?CAL,1` dry + single point, `?CAL,2` dry + low + high |
| `T,n` / `T,?` | Compensation temperature, °C | 300 ms | `?T,19.5` |
| `RT,n` | Sets temperature and takes a reading | 900 ms as printed (the example looks copied from the pH datasheet) | the reading |
| `O,?` | Enabled outputs | 300 ms | `?,O,EC,TDS,S,SG` when all four are on |
| `O,EC,1` … | Enables (1) or disables (0) an output: `EC`, `TDS`, `S`, `SG` | 300 ms | none |
| `R` | One reading | 600 ms | `1413` (see Output) |

The EC circuit answers `Cal,?` with `?CAL` in upper case, where the pH circuit uses `?Cal`. The datasheet doesn't say what `Cal,?` returns after `Cal,dry` alone, or after `Cal,low` without `Cal,high`. Calibration is stored on the circuit and survives power loss; `Factory` clears it. The datasheet's list of settings kept across a power cut doesn't mention the K value, so read it back with `K,?` at start rather than assume.

## Settling

- Pour a little solution into a cup (or put the probe in the opened pouch, as Atlas's photos show). The whole sensing area must be under the surface.
- **Air bubbles** caught between the probe's two graphite plates throw the reading off. Shake or lightly tap the probe to clear them. A reading of 0.00 in solution means a bad connection, and can't be calibrated.
- Before calibration the reading may be up to **±40 %** off the solution's value. That's expected: wait for it to stop moving, not for it to be right. In the datasheet's example the uncalibrated probe settles at 13,756 in the 12,880 solution and 56,493 in the 80,000 solution.
- Send the `Cal` command once consecutive readings are steady; small movement from one reading to the next is normal. The datasheet gives **no settling time** for EC. The probe itself responds to 90 % within 1 s.
- Never calibrate blind: a point taken while the reading is still moving leaves readings that drift afterwards.
- In I²C mode the circuit only reads when asked, so the wizard has to keep sending `R` while the user waits (the archived V 6.2 datasheet says this outright).

## Temperature

- The circuit compensates to a temperature set with `T,n`; the default is **25 °C**, and it isn't kept across a power cut.
- **Leave it at 25 °C for the whole calibration.** With an RTD fitted, the daemon must not send `T` between `Cal,dry` and `Cal,high`, and should set `T,25` before starting if it had sent anything else.
- If the solution is 5 °C or more away from 25 °C, calibrate to the value in the solution's own temperature table instead of the nominal one.

12,880 µS/cm solution (the bottle's table as reproduced in the datasheet; the solution is certified ±5 µS/cm at 25 °C):

| °C | µS/cm | °C | µS/cm |
|---|---|---|---|
| 5 | 8,220 | 30 | 14,120 |
| 10 | 9,330 | 35 | 15,550 |
| 15 | 10,480 | 40 | 16,880 |
| 20 | 11,670 | 45 | 18,210 |
| 25 | 12,880 | 50 | 19,550 |

The 35 °C figure is as printed; the step into it is larger than its neighbours', so treat it with some suspicion.

**80,000 µS/cm: not found.** The datasheet prints tables for 1,413 and 12,880 only, and Atlas's photos of the pouches don't show one. If the pouch itself carries a table, copy it here; otherwise calibrate the high point with the solution within 5 °C of 25 °C.

## Output

- Unit: **µS/cm**. The daemon's canonical unit is mS/cm: divide by 1,000.
- A reading is a comma-separated string in the fixed order EC, TDS, salinity, specific gravity, holding only the enabled outputs. **Only EC is enabled by default** (since firmware 2.10; earlier firmware sent all four). The daemon should take the first field and not depend on the others being off, or send `O,TDS,0`, `O,S,0`, `O,SG,0` once at start. The output selection survives power loss.
- With every output disabled the reading is the text `no output`.
- Resolution scales with the value: only the first four digits are significant, the rest are zeros.

| Range (µS/cm) | Resolution |
|---|---|
| 0.07–99.99 | 0.01 |
| 100.1–999.9 | 0.1 |
| 1,000–9,999 | 1 |
| 10,000–99,990 | 10 |
| 100,000–999,900 | 100 |

- **Unverified, check at bring-up:** the datasheet's byte-level example of a reading is `1,413`, with a comma (0x2C) as a thousands separator, which would collide with the output list's own commas. Its TDS example, `100,54`, is EC then TDS. The comma in `1,413` is most likely a drawing error, but only a reading above 999 µS/cm on the real circuit settles it (plan item 1.4).

## Range and the tank

The K 1.0 probe is rated 5–200,000 µS/cm at ±2 %. A hydroponic tank runs at roughly 800–3,500 µS/cm (core's feeding guidance), well below the 12,880 low point. Atlas's recommended pair is still the documented choice for this probe, and it's what was bought; whether a point nearer the tank's range (1,413 µS/cm, sold for K 0.1 probes) would read better there is an open question for bring-up, not something Atlas states.

## Probe care

| | |
|---|---|
| Recalibration | None on a schedule: the graphite plates don't wear, and Atlas lists about 10 years. Recalibrate after changing the cable length or moving the circuit to another board. |
| Cleaning | Deposits change the reading. Soft coatings: brush lightly around the sensing area. Hard coatings: chemically, with Atlas's conductivity probe cleaner. |
| Submersion | Fully submersible up to the SMA connector, indefinitely; 1–110 °C. |
| Still water | In water that doesn't move, continuous reading slowly raises the reading (the datasheet's example: 100 → 105 after an hour → 126 after 10 hours); moving the probe or the water resets it. A tank with a circulating pump shouldn't show it, but it's worth knowing when testing in a cup. |
| Interference | Each EC reading puts current into the water and disturbs a pH probe in the same tank; see [i3 InterLink and isolation](../hardware/i3-interlink.md). |

## Not verified

- The 80,000 µS/cm temperature table, and the 35 °C entry of the 12,880 one.
- What `Cal,?` returns part-way through a calibration, and whether the K value survives a power cut.
- Whether readings above 999 µS/cm contain a comma.
- The processing delay for `RT,n` and `K,?`, where the datasheet's page contradicts itself; 900 ms covers both.
- Real settling times and read times: plan items 1.4 and 1.5.
