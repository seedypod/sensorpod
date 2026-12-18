---
type: "Reference"
title: "EZO I²C protocol"
description: "What the daemon needs to talk to EZO-pH, EZO-EC and EZO-RTD over I²C: addresses, framing, response codes, processing delays per command, reply formats, switching from UART, LED colours and firmware differences."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T06:40:00+00:00"}
sources: [{"resource": "https://files.atlas-scientific.com/pH_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-pH datasheet V 6.2, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/EC_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-EC datasheet V 6.7, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/EZO_RTD_Datasheet.pdf", "title": "Atlas Scientific: EZO-RTD datasheet V 3.7, read 2026-12-18"}, {"resource": "https://files.atlas-scientific.com/i3-interlink-datasheet.pdf", "title": "Atlas Scientific: i3 InterLink datasheet V 1.1, read 2026-12-18"}]
---

# EZO I²C protocol

Taken from Atlas Scientific's datasheets for the three circuits, restated in our own words; no Atlas sample code was used. Nothing here has been checked on our hardware yet. Calibration itself is in [pH calibration](../calibration/ph.md) and [EC calibration](../calibration/ec.md).

## Addresses and bus

| Circuit | Default address | Reading time (cover page) | Supply |
|---|---|---|---|
| EZO-pH | 99 (0x63) | 800 ms | 3.3–5.5 V |
| EZO-EC | 100 (0x64) | 600 ms | 3.3–5.5 V |
| EZO-RTD | 102 (0x66) | 1 reading per second | 3.3–5.5 V |

- 7-bit addresses; any of 1–127 can be set with `I2C,n`.
- Clock: **100–400 kHz**. The Pi's default 100 kHz is in range.
- Pull-ups: the datasheets note a 4.7 kΩ resistor "may be needed" on SDA and SCL.
- The circuits ship in **UART mode** (9,600 baud, continuous readings once a second). The i3 InterLink is I²C only, so each circuit must be switched before it can be read on the shield.

## Framing

**Write:** the command as ASCII bytes, with all its arguments, in one I²C write to the circuit's address. No terminator is shown. Commands aren't case sensitive.

**Wait** for the command's processing delay.

**Read:** one I²C read. The first byte is a response code (a number, not a character); the rest is the reply as ASCII, ended by a null byte (0), with every byte after it also null.

| Code | Meaning |
|---|---|
| 1 | Success |
| 2 | Syntax error |
| 254 | Still processing, not ready |
| 255 | No data to send |

- Reading too early always gives 254. The daemon should wait the full delay, then retry a 254 a bounded number of times.
- Reading the response is optional for commands with no reply, but it's how a syntax error is noticed.
- Replies are at most 40 characters (the smallest reading is 3 or 4), so a read of 1 + 40 + 1 bytes always holds a whole reply.
- Example, a pH reading of 9.560: bytes `1, '9', '.', '5', '6', '0', 0`.

## Processing delays

| Command | pH | EC | RTD |
|---|---|---|---|
| `R` (one reading) | **900 ms** | **600 ms** | **600 ms** |
| `Cal,…` that sets a point (`mid`/`low`/`high`; `dry`/`low`/`high`/`n`; RTD `Cal,n`) | 900 ms | 600 ms | 600 ms |
| `RT,n` (set temperature and read) | 900 ms | 900 ms as printed | — |
| `Cal,clear`, `Cal,?` | 300 ms | 300 ms | 300 ms |
| `Slope,?` | 300 ms | — | — |
| `T,n`, `T,?` | 300 ms | 300 ms | — |
| `K,n`, `K,?`, `O,…`, `TDS,…` | — | 300 ms | — |
| `S,…` (temperature scale) | — | — | 300 ms |
| `i`, `Status`, `L,…`, `Find`, `Name,…`, `Plock,…`, `Export`, `Import` | 300 ms | 300 ms | 300 ms |
| `Sleep`, `I2C,n`, `Factory`, `Baud,n` | no reply | no reply | no reply |

So core's two constants hold: 900 ms covers every read and calibration point on all three circuits, and 300 ms covers the rest. 300 ms is too short for a calibration point on any of them. Using 600 ms for EC and RTD reads saves 300 ms each per cycle and is within the datasheet.

## Replies

| Command | Reply text | Notes |
|---|---|---|
| `R` | pH: `9.560`. EC: `1413`. RTD: `25.104` | pH has three decimals. EC is µS/cm, a comma-separated list when more outputs are enabled; see [EC calibration](../calibration/ec.md#output). RTD is °C by default (`S,c`); `S,k` and `S,f` change it, so the daemon should check `S,?` or set `S,c`. |
| `i` | `?i,pH,1.98` · `?i,EC, 2.16` · `?i,RTD,2.01` | `?i`, circuit type, firmware version. The EC example has a space before the version: trim each field. |
| `Status` | `?Status,P,5.038` | Reason for the last restart, then the voltage at the circuit's VCC pin. `P` powered off, `S` software reset, `B` brown-out, `W` watchdog, `U` unknown. |
| `Cal,?` | pH: `?Cal,0`…`?Cal,3`. EC: `?CAL,0`…`?CAL,2` | **Different case on the two circuits.** Compare the prefix without regard to case. |
| `Slope,?` | `?Slope,99.7,100.3,-0.89` | Acid %, base %, offset mV. pH only. |
| `T,?` | `?T,19.5` | °C. |
| `K,?` | `?K,1.0` | EC only. |
| `O,?` | `?,O,EC,TDS,S,SG` | EC only; lists the enabled outputs. Note the comma after the `?`. |
| `L,?` | `?L,1` or `?L,0` | LED on or off. |
| `Plock,?` | `?Plock,1` or `?Plock,0` | |
| `Name,?` | `?Name,zzt` | Up to 16 characters, no spaces. |

Commands that only set something reply with the response code and nothing else.

## Commands that don't answer

- **`Sleep`**: no reply, and the datasheet says not to read the status byte after it. Any command (any character) wakes the circuit. Standby draws about 14–18 mA per circuit and sleep about 0.4–1.2 mA, so on a mains-powered box there's little reason to use it.
- **`I2C,n`**: changes the address and reboots; no reply. The circuit is then silent at the old address.
- **`Factory`**: reboots; no reply. It clears the calibration, turns the LED on and re-enables response codes, but keeps I²C mode and the address.
- **`Baud,n`**: reboots into UART mode; no reply. `Plock,1` locks the circuit in I²C mode so this (and the manual method) can't switch it back by accident; the default is `Plock,0`.

## What survives a power cut

Kept: calibration, the I²C address and mode, LED setting, protocol lock, the EC circuit's enabled outputs, the RTD's temperature scale. **Not kept: the compensation temperature** (back to 25 °C), sleep, and `Find`. A daemon that compensates with an RTD must re-send `T,n` after every start of the circuit, which sending it before each read already does.

## Switching from UART to I²C

By command, over a USB-to-TTL cable at 9,600 baud, 8 data bits, no parity, 1 stop bit, commands ended with a carriage return:

| Circuit | Command | Reply |
|---|---|---|
| EZO-pH | `I2C,99` | `*OK`, then it reboots in I²C mode |
| EZO-EC | `I2C,100` | same |
| EZO-RTD | `I2C,102` | same |

A value above 127 gets `*ER`.

By hand, with no serial cable. This always sets the circuit's **default** address:

1. Power off (disconnect ground).
2. Disconnect TX and RX.
3. Short TX to **PGND** on the pH circuit, or to a probe pin on the others (the EC datasheet says "the right PRB" pin, the RTD's just "PRB"). Leave RX unconnected.
4. Power on and wait for the LED to go from green to blue.
5. Power off, remove the short, reconnect everything.

The same procedure in I²C mode switches back to UART (blue to green).

## LED colours

| Colour | In I²C mode | In UART mode |
|---|---|---|
| Blue | Standby | — (solid blue means the circuit is in I²C mode) |
| Green | Taking a reading | Standby (solid green means it's still in UART mode, and won't answer on the bus) |
| Cyan | — | Taking a reading |
| Purple | Changing the I²C address | Changing the baud rate |
| Red | Command not understood | Command not understood |
| White, blinking fast | `Find` | `Find` |

At bring-up: a blue LED that blinks green on each read is right. `L,0` turns the LED off.

## Firmware differences

| Circuit | Version | Change that affects us |
|---|---|---|
| pH | 1.96 | Fixed: a power loss 900 ms into start-up could erase the stored settings |
| pH | 2.11 | `i` returns `pH`; before, `PH` |
| pH | 2.12 | Fixed: `Cal,clear` didn't clear the stored calibration; `RT` added |
| pH | 2.13 | "Calibration offset" added to `Slope,?`, so older firmware presumably returns two fields, not three |
| pH | 2.16 | Fixed: an I²C timing and sleep-mode bug |
| EC | 1.96 | Fixed: the same power-loss bug, which could drop the circuit back to UART mode |
| EC | 2.10 | A reading is conductivity only by default; before, always four values |
| EC | 2.12 | Fixed: waking from sleep at a different I²C address |
| EC | 2.13 | `RT` added |
| EC | 2.15 | Fixed: output not always rounding to 0 |

The latest listed are pH 2.17 and EC 2.17 (2023). The daemon should compare the circuit type in `i` without regard to case, log the version at start, and tolerate a two-field slope.

## Surprises

- `?CAL` (EC) against `?Cal` (pH), and a possible space in the EC's `i` reply.
- The EC datasheet's example reading has a thousands comma; see [EC calibration](../calibration/ec.md#output). Unverified.
- The EC's low point changes nothing until the high point is sent; the pH's mid point wipes the other two.
- The pH read is 900 ms but the EC and RTD reads are 600 ms.
- The RTD can be set to report kelvin or Fahrenheit, and the setting is kept across power loss, so a circuit that was ever set to `S,f` stays there.
- Readings are only taken on request in I²C mode; there's no continuous mode to listen to.

## Not verified

- Everything above is from the datasheets. Plan items 1.4 and 1.5 record what our circuits do: real read times, the firmware versions fitted, and whether a write needs a terminating null.
- Which pin is "the right PRB" on the EC circuit for the manual switch.
