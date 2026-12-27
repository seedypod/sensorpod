# sensorpod

A standalone water-quality monitor for hydroponic tanks: Atlas Scientific EZO
pH and conductivity circuits on a Raspberry Pi, with its own display, local
page and history. It works on its own, and it can post its readings to
[seedypod](https://github.com/seedypod/core) or to anything else that accepts
them.

<p align="center">
  <a href="https://github.com/seedypod/sensorpod/actions/workflows/rust.yml"><img src="https://github.com/seedypod/sensorpod/actions/workflows/rust.yml/badge.svg?branch=dev" alt="Rust tests and ARM64 build" /></a>
  <a href="https://github.com/seedypod/sensorpod/actions/workflows/knowledge.yml"><img src="https://github.com/seedypod/sensorpod/actions/workflows/knowledge.yml/badge.svg?branch=dev" alt="Knowledge validation" /></a>
  <a href="https://codecov.io/gh/seedypod/sensorpod"><img src="https://codecov.io/gh/seedypod/sensorpod/branch/dev/graph/badge.svg" alt="Codecov" /></a>
  <a href="https://github.com/seedypod/sensorpod/releases/tag/dev-latest"><img src="https://github.com/seedypod/sensorpod/actions/workflows/dev-release.yml/badge.svg?branch=dev" alt="Dev release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL_v3-blue.svg" alt="License: AGPL v3" /></a>
  <a href="docs/index.md"><img src="https://img.shields.io/badge/docs-sensorpod-blue" alt="Docs" /></a>
  <a href="https://sensorpod.vercel.app"><img src="https://img.shields.io/badge/live_demo-sensorpod.vercel.app-brightgreen" alt="Live demo" /></a>
</p>

**[Try the demo](https://sensorpod.vercel.app)**: the box's own page in your
browser, on a made-up tank with simulated readings.
**[Read the docs](docs/index.md)** for setup, calibration and troubleshooting.

**Status:** the first box is running: it reads, has been calibrated from
its page, updates itself, and posts to a seedypod tower. There is no stable
release yet, so boxes follow the `dev` channel. Not yet checked on real
circuits: restoring a calibration (from a backup or an earlier state), the
display, and a long unattended run. What's done and what's open is in the
[implementation plan](docs/implementation-plan.md); the decisions are in
[docs/adr](docs/adr/index.md).

## Start here

1. **[Install](#install)** on the Pi, then open `http://<the Pi>/`.
2. **Calibrate** the probes from the page:
   [Your first calibration](docs/using-the-page.md#your-first-calibration).
3. **Read the water**: [Using the page](docs/using-the-page.md) explains
   every view, word and warning.
4. **Join a seedypod tower**, if you have one:
   [Connecting to seedypod](docs/seedypod.md).

[How it works](docs/how-it-works.md) is the box from probe to chart on one
page.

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
curl -fsSL https://github.com/seedypod/sensorpod/releases/download/dev-latest/install | sudo bash
```

That installs the newest build of the `dev` branch and has the box follow
it. There is no stable release yet; once the first is cut from `main`,
`…/releases/latest/download/install` installs that instead. The installer
puts `sensorsd` in `/usr/local/bin`, writes `/etc/sensorsd/config.toml` if
there isn't one, enables I²C and starts the service. The local page is then
at `http://<the Pi>/` (port 80). An SSH login to the box opens with a logo
and its live readings, calibration and health
([SSH login banner](docs/login-banner.md)).

## Update

After that one install the box updates itself: on its page, **Settings**,
then **Software**, shows the build it runs and the newest on its channel,
with a button to check and one to install. A new build is downloaded from
this repository's releases, checked, swapped in, and taken out again if it
doesn't come up healthy. `[update]` in the config picks the channel
(`stable` or `dev`) and whether updates install by themselves
([Configuration](docs/configuration.md#update)); how it works and who is
trusted with what is in [ADR 0011](docs/adr/0011-self-update.md).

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

The demo at [sensorpod.vercel.app](https://sensorpod.vercel.app) is the
page in `crates/sensorsd/assets`, copied as it is, with a made-up box
answering its requests in the browser. Everything that is only the demo's is
in `demo/`:

```sh
node demo/build.mjs          # writes demo/dist, a static site
node --test demo/tests/sim.test.mjs demo/tests/build.test.mjs
```

`demo/tests/contract.test.mjs` asks a `sensorsd --fake-bus` and the demo's
box the same things and fails when their answers differ in shape; CI runs
it, so a change to the API has to reach the demo too. Merges to `dev` deploy
it (`.github/workflows/demo.yml`).

- [Using the page](docs/using-the-page.md), [How it works](docs/how-it-works.md)
  and [Connecting to seedypod](docs/seedypod.md): the guides.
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
In the other direction the box asks seedypod when the light was on and the
pump ran, to shade its charts. Setting both up is in
[Connecting to seedypod](docs/seedypod.md).

## Docs

`docs/` and `knowledge/` are [OKF v0.2](knowledge/references/okf.md) bundles,
the same profile as seedypod/core. Validate them before committing:

```sh
pip install pyyaml
python scripts/validate_knowledge.py
```

## License

[AGPL-3.0](LICENSE), like the rest of seedypod ([ADR 0002](docs/adr/0002-license.md)).
