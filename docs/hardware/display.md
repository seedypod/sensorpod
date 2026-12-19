---
type: "Wiring guide"
title: "Display wiring"
description: "How the 1.9\" 320×170 ST7789 display is wired to the Pi's SPI0 beside the i3 InterLink, the panel settings the daemon uses, the [display] config, and what's still to be checked on the real panel."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T07:05:00+00:00"}
sources: [{"resource": "https://www.adafruit.com/product/5394", "title": "Adafruit: 1.9\" 320x170 Color IPS TFT Display (ST7789), product 5394"}, {"resource": "https://github.com/adafruit/Adafruit-ST7735-Library/blob/master/Adafruit_ST7789.cpp", "title": "Adafruit ST7735/ST7789 Arduino library: Adafruit_ST7789.cpp (init for the 1.9\" 170×320 panel: centred in 240×320, inversion on), read 2026-12-18"}, {"resource": "https://github.com/adafruit/Adafruit_CircuitPython_RGB_Display/blob/main/examples/rgb_display_pillow_image.py", "title": "Adafruit CircuitPython RGB Display: Raspberry Pi example (1.9\" ST7789: width 170, height 320, x_offset 35; CE0, D25, D24; 24 MHz), read 2026-12-18"}, {"resource": "https://docs.rs/mipidsi/0.10.0/mipidsi/", "title": "mipidsi 0.10.0: MIPI DCS display driver for embedded-graphics"}, {"resource": "https://docs.rs/rppal/0.22.1/rppal/", "title": "rppal 0.22.1: Raspberry Pi peripheral access (SPI, GPIO, embedded-hal 1.0 traits)"}, {"resource": "https://github.com/olikraus/u8g2/wiki/fntgrpfreeuniversal", "title": "U8g2 font group FreeUniversal: SIL Open Font License"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/hardware/i3-interlink.md", "title": "i3 InterLink and isolation (Pi pins the shield uses)"}, {"resource": "../adr/0006-display-and-calibration-input.md", "title": "ADR 0006: Display and calibration input"}]
---

# Display wiring

> **Not yet verified on hardware.** The display hasn't been wired. The pins,
> offsets and orientation below come from Adafruit's own drivers and
> examples; the screens have only been rendered to images. See
> [To check on the real panel](#to-check-on-the-real-panel).

The display is Adafruit's 1.9" 320×170 IPS TFT (product 5394), an ST7789 on
SPI ([ADR 0003](../adr/0003-hardware.md)). It shows three pages in turn:
pH and EC with their status and a day's trend, when each probe was last
calibrated, and the box's address with each publisher's state. It has no
buttons and takes no input ([ADR 0006](../adr/0006-display-and-calibration-input.md)).

## Pins

The i3 InterLink uses only 3V3, GND, SDA (GPIO2) and SCL (GPIO3), so SPI0
and the three control pins are free. The control pins are the ones
Adafruit's Raspberry Pi examples use, which keeps every wire but the
backlight's in one block of the header (pins 17 to 24).

| Display pin | Pi | Header pin | Configurable |
|---|---|---|---|
| Vin | 3V3 | 17 | |
| GND | GND | 20 | |
| SCK (clock) | GPIO11, SPI0 SCLK | 23 | no |
| MOSI (data in) | GPIO10, SPI0 MOSI | 19 | no |
| TFT CS (chip select) | GPIO8, SPI0 CE0 | 24 | no |
| DC (data/command) | GPIO25 | 22 | `dc_pin` |
| RST (reset) | GPIO24 | 18 | `reset_pin` |
| Backlight | GPIO18 | 12 | `backlight_pin` |

- MISO and the breakout's SD card chip select stay unconnected: the daemon
  only writes to the display.
- The backlight wire is optional. Adafruit's ST7789 breakouts light the
  backlight when the pin is left alone; wire it only to be able to turn it
  off with `backlight = false`. GPIO18 is chosen because it can do hardware
  PWM, should dimming be wanted later.
- The pin names are by function. Match them to the breakout's silkscreen
  when wiring; the labels haven't been checked against the board.

## Enabling SPI

SPI is off on stock Raspberry Pi OS. Turn it on once, then reboot:

```sh
sudo raspi-config nonint do_spi 0
```

`/dev/spidev0.0` should then exist. The `sensorsd` user is already in the
`spi` and `gpio` groups (`scripts/install`). The installer doesn't enable
SPI yet.

## Configuration

```toml
[display]
enabled = true       # [false]
rotation = 0         # [0]; 180 turns the picture over, for a display mounted the other way up
backlight = true     # [true]
page_s = 8           # [8] seconds each page shows
dc_pin = 25          # [25] BCM GPIO numbers
reset_pin = 24       # [24]
backlight_pin = 18   # [18]
```

`sensorsd --check` refuses a rotation other than 0 or 180 (the screens are
landscape), a page time outside 1 to 3600 s, and pins that are shared,
above 27, or on the I²C bus or SPI0 (2, 3, 7 to 11).

The display needs the `hardware` build, which is what releases ship. A
build without it logs that it can't drive a display and carries on.

## Panel settings

| Setting | Value | From |
|---|---|---|
| Driver | `mipidsi` 0.10 `ST7789` over `rppal` 0.22's SPI and GPIO (`embedded-hal` 1.0) | [ADR 0004](../adr/0004-software-stack.md): an embedded-graphics ST7789 driver |
| Native size | 170 × 320 | Adafruit Arduino `init(170, 320)`; Python `width=170, height=320` |
| Column offset | 35 (the glass sits in the middle of the controller's 240 columns) | Adafruit Python `x_offset=35`; Arduino `(240 - 170) / 2` |
| Row offset | 0 | same |
| Colour inversion | on | Adafruit Arduino init sends `INVON` |
| Orientation | landscape: `mipidsi` 90° for `rotation = 0`, 270° for `rotation = 180` | to check: which way up is a guess |
| SPI | SPI0, CE0, mode 0, 24 MHz | Adafruit's Raspberry Pi example |
| Colour | RGB565, RGB order | `mipidsi` default for the ST7789 |

A whole frame is drawn in memory and sent in one go (108,800 bytes, about
40 ms at 24 MHz), in 4096-byte transfers, spidev's default limit. A frame
identical to the one showing isn't sent.

## Behaviour

- Redraws when the reading loop finishes a round and when the page turns.
  It only reads the loop's latest values and the history; SPI writes happen
  on a blocking thread. The reading loop never waits on it.
- A reading is **stale** when it's older than three intervals. Stale or
  failing probes are dimmed on the readings page and named in a coloured
  strip at the bottom of the other two.
- If SPI or a GPIO can't be opened, or a write fails, the daemon logs it
  once and tries again every 30 s. Readings carry on.
- On a clean stop the panel is left saying "sensorsd stopped". After a
  crash or `kill -9` it keeps the last frame, since the ST7789 holds its
  picture; nothing on screen shows that the values have stopped moving.
- The page's address is shown without a port when `api.listen` is on 80,
  the default (`http://sensors.local`), and with it otherwise
  (`http://sensors.local:8080`).
- The address shown is the one the box would send from, which needs a
  default route (any DHCP network gives one). The name is the hostname with
  `.local`, which relies on avahi, as stock Raspberry Pi OS runs.

## Seeing the screens without the panel

```sh
cargo run -p sensorsd --example screens -- target/screens
```

writes each screen as a PNG, and `sheet.png` with all of them at twice the
size.

Text is FreeUniversal from the `u8g2-fonts` crate. The font is under the SIL
Open Font License, which allows bundling it with AGPL software; the crate's
code is MIT or Apache-2.0.

## To check on the real panel

- The header: whether the i3 InterLink's pass-through pins take jumper
  sockets with the EZO circuits fitted (plan item 1.6), or an EYESPI adapter
  is needed.
- The breakout's pin labels against the table above.
- The picture is the right way up with `rotation = 0` for how the display
  is mounted; if not, swap what 0 and 180 mean in `display/st7789.rs`.
- Nothing is cut off or shifted at any edge (the column offset of 35), and
  no stray column of noise shows down either side.
- Colours: black background, green "good". Inverted colours mean the
  inversion setting is wrong; red and blue swapped means the colour order.
- 24 MHz is clean over the jumper wires used. Garbled frames: shorten the
  wires or lower `SPI_HZ`.
- `backlight = false` turns the backlight off, and what the backlight draws
  from the 3V3 rail alongside the shield's roughly 100 mA.
- The numerals are readable from across the room, and the 8 s page time
  feels right.
- The EZO readings are no noisier with the display running: SPI is next to
  the shield.
