---
okf_version: "0.2"
---

# seedypod sensors docs

Developer and builder documentation, authored as an OKF v0.2 bundle (same
profile as `knowledge/` and as seedypod/core). Concepts carry frontmatter with
`status`, `generated` and `sources`; `index.md` files are plain tables of
contents.

- [Using the page](using-the-page.md) — A tour for the person looking after a tank: Readings, Calibration, Settings and API, what each warning means, and a first calibration.
- [How it works](how-it-works.md) — From probe to chart on one page: the reading loop, quality, history, the watcher, publishers, events, updates, and what survives a power cut.
- [Connecting to seedypod](seedypod.md) — Joining the box to a tower: the steps on both sides, what to expect, troubleshooting.
- [Architecture decision records](adr/index.md) — Why things are the way they are, most recently [0014](adr/0014-reading-faster-for-a-while.md): the box reads every ten seconds for a while when asked, as seedypod does when the pump runs.
- [Implementation plan](implementation-plan.md) — Phases to 1.0 with parallelism markers and each task's state, including core's ingest endpoint.
- [Configuration](configuration.md) — Every key of the TOML config, the command-line flags and the paths on the Pi.
- [Local API](api.md) — The JSON API on the LAN: readings, history, calibration, backup, events, settings, health, update; and how the local page's files are served.
- [SSH login banner](login-banner.md) — The logo and live facts a login opens with, what each line means, its cost, and regenerating the logo from an SVG.
- [Third-party material](third-party.md) — three.js and the fonts built into the binary: versions, licences, checksums.
- [Bill of materials](hardware/bom.md) — Parts, prices and calibration supplies.
- [Display wiring](hardware/display.md) — The ST7789 on SPI0: pins, panel settings, what's unverified.

Facts and evidence live in the sibling bundle `knowledge/`.

[Update history](log.md)
