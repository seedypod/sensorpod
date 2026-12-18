# Docs update log

## 2026-12-18

- **Update**: [Local API](api.md), the page's files: one chart layout drawn by a three.js or an SVG renderer, when each is used, and how often the Readings view asks the box. [Implementation plan](implementation-plan.md): 7.3 and 7.4 done.
- **Creation**: [ADR 0007](adr/0007-what-the-page-is-told.md) (proposed): status, the reason a reading is suspect, calibrated state (one point counts), target ranges and the interval over time are decided on the box and served additively by the API.
- **Update**: [Local API](api.md) and [Configuration](configuration.md): `flag`, `calibrated`, `target` and `position` on readings; `intervals` and good-only bucket statistics in history; `name` and `[targets]` in the config. [Implementation plan](implementation-plan.md) gains Phase 7, the page rebuild.
- **Update**: [Local API](api.md): the page's script is split into one file per view, the palette takes the implementation doc's values under seedypod's `--lp-*` names, and `logo.svg` is the single logo slot (sidebar, phone top line, tab icon), so the page's policy now allows pictures from the box itself.
- **Creation**: [Third-party material](third-party.md): three.js 0.170.0 (MIT) and the Hanken Grotesk and IBM Plex Mono fonts (OFL 1.1) vendored for the local page, with paths, versions and checksums.
- **Update**: [ADR 0004](adr/0004-software-stack.md) amended: the local page is static files built into the binary with no build step, three.js and the fonts are vendored so nothing comes from the network, and the page is on port 80 with `CAP_NET_BIND_SERVICE` as the service's only capability.
- **Update**: [Local API](api.md), [Configuration](configuration.md), [Display wiring](hardware/display.md) and the [implementation plan](implementation-plan.md): `api.listen` defaults to `0.0.0.0:80`; the page's files under `/assets/` with their caching; the page's tabs; running by hand needs a port above 1023.
- **Update**: [Implementation plan](implementation-plan.md): the core track is written and open as core#335; the publisher has delivered to it from the fake bus through an outage and a revoked token; Home Assistant and HomeKit don't show external readings yet.
- **Update**: [Configuration](configuration.md) and [Local API](api.md): `--fake-bus` refuses the default history path and `--publish` runs the publishers on simulated readings; `clock_synchronized` is `false` when the kernel can't be asked.
- **Update**: [Local API](api.md) and [Configuration](configuration.md) after review: the `Host` allowlist and `[api] allowed_hosts`, `next_from` for walking raw history, the `reset` entry in the calibration log, `interval_s` capped at a day, the publisher url rules and that the token travels as-is, and stopping the service before `--check`.
- **Creation**: [Local API](api.md): every route under `/api/` with its parameters, response shape, status codes and error body, the calibration order rules, the cross-origin guard and the LAN trust statement; examples captured from the daemon on its simulated bus.
- **Creation**: [Configuration](configuration.md): every key of the TOML config with type, default and valid range, the command-line flags, and the paths on the Pi.
- **Update**: [Implementation plan](implementation-plan.md): each task's state. The software of Phases 0, 2, 3, 4 and 6 is written and tested on a fake bus; nothing has run on the hardware; Phase 1, the core track and Phase 5 are open. Open question 1 answered by ADR 0006, question 3 built as 365 days at full resolution; a "Found while building" list for bring-up.
- **Update**: [ADR 0003](adr/0003-hardware.md) amended and the [bill of materials](hardware/bom.md) corrected: the i3 InterLink has two isolated slots and one non-isolated, not three isolated; pH and EC take the isolated pair, so the decision stands.
- **Update**: [ADR 0005](adr/0005-readings-and-publishing.md) amended: ADR 0006 replaces "its buttons and display later", and the seedypod publisher doesn't send suspect readings.
- **Update**: [Index](index.md) lists the configuration and API references, the display wiring and ADR 0006.
- **Creation**: [ADR 0006](adr/0006-display-and-calibration-input.md) (proposed): no buttons, the display only shows, calibration stays on the local page; and [Display wiring](hardware/display.md) for the ST7789 on SPI0, not yet verified on the panel.
- **Creation**: [Implementation plan](implementation-plan.md): Phase 0 bootstrap, hardware bring-up in parallel with everything, the daemon on a fake bus, local API and calibration, publishers, core's ADR 0033 track, end to end with a two-week soak, the display, then 1.0.

## 2026-12-17

- **Creation**: The first ADRs: [0001](adr/0001-new-repository.md) a standalone repository with seedypod as a consumer, [0002](adr/0002-license.md) AGPL-3.0 (proposed), [0003](adr/0003-hardware.md) Pi 3 B+ with the i3 InterLink, [0004](adr/0004-software-stack.md) one Rust daemon with the EZO protocol ported from core (proposed), [0005](adr/0005-readings-and-publishing.md) calibration and history on the box, buffered publishers, seedypod first (proposed).
- **Creation**: Established the docs bundle with the [bill of materials](hardware/bom.md) for the first box: Pi 3 B+, i3 InterLink shield, EZO-pH and EZO-EC, Lab Grade pH and K 1.0 probes, $492.92 of Atlas parts.
