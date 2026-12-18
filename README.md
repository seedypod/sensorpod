# seedypod sensors

A standalone water-quality monitor for hydroponic tanks: Atlas Scientific EZO
pH and conductivity circuits on a Raspberry Pi, with its own display, local
page and history. It works on its own, and it can post its readings to
[seedypod](https://github.com/seedypod/core) or to anything else that accepts
them.

**Status:** the software is written and tested against a simulated I²C bus.
It hasn't run on the hardware yet, and seedypod's ingest endpoint isn't built
yet, so nothing has been posted to a real seedypod. What's done and what's
open is in the [implementation plan](docs/implementation-plan.md); the
decisions are in [docs/adr](docs/adr/index.md).

## Hardware

A Raspberry Pi 3 B+ with Atlas's i3 InterLink shield, which carries three EZO
circuits: two electrically isolated slots and one that isn't
([why that matters](knowledge/hardware/i3-interlink.md)).

- EZO-pH with a Lab Grade pH probe (ENV-40-pH), in an isolated slot
- EZO-EC with a K 1.0 conductivity probe (ENV-40-EC-K1.0), in the other
  isolated slot
- the non-isolated slot is kept for an EZO-RTD water-temperature probe later

The full parts list, with prices and calibration supplies, is in
[docs/hardware/bom.md](docs/hardware/bom.md).

## Install

On a Raspberry Pi running Raspberry Pi OS (64-bit):

```sh
curl -fsSL https://github.com/seedypod/sensors/releases/latest/download/install | sudo bash
```

There is no release yet, so this doesn't work until the first one is cut
from `main`. The installer puts `sensorsd` in `/usr/local/bin`, writes
`/etc/sensorsd/config.toml` if there isn't one, enables I²C and starts the
service. The local page is then at `http://<the Pi>/` (port 80). An SSH
login to the box opens with a logo and its live readings, calibration and
health ([SSH login banner](docs/login-banner.md)).

## Develop

One Rust daemon, `sensorsd`, in a Cargo workspace:

```sh
cargo test --workspace
cargo run -p sensorsd -- --fake-bus --config <file>
```

`--fake-bus` runs against simulated EZO circuits, so no Pi is needed. For
`<file>`, copy `packaging/config.example.toml` and point `[history] path`
somewhere else: `--fake-bus` refuses the example's, `/var/lib/sensorsd/history.db`,
so simulated readings never land in an installed box's history. Also set
`[api] listen` to a port above 1023, such as `"127.0.0.1:8080"`: the example's
port 80 usually can't be bound without root. Publishers in
the config are not started unless `--publish` is given too, which posts the
simulated readings. The `hardware` feature
(the Pi's I²C bus and the display) builds only on Linux; CI cross-builds it
for `aarch64`.

- [Configuration](docs/configuration.md): every config key, the command-line
  flags and the paths on the Pi.
- [Local API](docs/api.md): the JSON API the box serves on the LAN, and the
  local page's files.
- [SSH login banner](docs/login-banner.md): what a login shows, how to turn it
  off, and how to regenerate the logo from an SVG.
- [Third-party material](docs/third-party.md): what the binary carries that
  isn't ours (three.js, the page's fonts), with versions and licences.
- [Display wiring](docs/hardware/display.md): the optional ST7789 display.

## How it relates to seedypod

seedypod's core doesn't drive this box. The box reads and calibrates its own
probes, and seedypod takes its readings through a documented ingest endpoint
([core ADR 0033](https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md)).
Anything that speaks that endpoint can feed seedypod the same way.

## Docs

`docs/` and `knowledge/` are [OKF v0.2](knowledge/references/okf.md) bundles,
the same profile as seedypod/core. Validate them before committing:

```sh
pip install pyyaml
python scripts/validate_knowledge.py
```

## License

[AGPL-3.0](LICENSE), like the rest of seedypod ([ADR 0002](docs/adr/0002-license.md)).
