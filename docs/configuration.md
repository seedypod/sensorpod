---
type: "Reference"
title: "Configuration"
description: "Every key of sensorsd's TOML config with its type, default, valid range and effect, plus the command-line flags and the paths the daemon uses on the Pi."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T16:00:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/config.rs", "title": "crates/sensorsd/src/config.rs: the config's types, defaults and validation"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/main.rs", "title": "crates/sensorsd/src/main.rs: command-line flags and logging"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/config.example.toml", "title": "packaging/config.example.toml: the config the installer writes"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/sensorsd.service", "title": "packaging/sensorsd.service: the systemd unit"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/install", "title": "scripts/install: paths, user and groups"}, {"resource": "./hardware/display.md", "title": "Display wiring"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/sensorsd-update", "title": "packaging/sensorsd-update: the update helper and its paths"}, {"resource": "./adr/0011-self-update.md", "title": "ADR 0011: Self-update from the local page"}]
---

# Configuration

`sensorsd` reads one TOML file, `/etc/sensorsd/config.toml` unless
`--config` says otherwise. The installer writes it once from
[`packaging/config.example.toml`](https://github.com/seedypod/sensorpod/blob/dev/packaging/config.example.toml)
and never overwrites it.

The file is checked whole when it's loaded. Every problem is reported at
once, in words that say what to change, and the daemon doesn't start with a
bad file. Unknown keys are refused, so a typo is an error and not a silent
default. The file is read at start only. After a change, check it with the
service stopped, because `--check` talks to the probes and two processes on
one bus garble each other's replies:

```sh
sudo systemctl stop sensorsd
sudo sensorsd --check --config /etc/sensorsd/config.toml
sudo systemctl start sensorsd
```

## Keys

### Top level

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `name` | string | none | not empty, at most 40 characters | What you call this box. Shown on the page beside "sensorpod"; the hostname stands in when there is none |
| `interval_s` | integer | `60` | at least one round's worst case: 4 for pH and EC, 7 with an RTD as well | Seconds between rounds of readings |
| `usage` | string | `"hydroponics"` | `"hydroponics"` or `"other"` | What the probes sit in. In a hydroponic tank a sudden fall in conductivity is read as a top-off ([ADR 0015](adr/0015-top-offs.md)); with `"other"` the box draws no conclusions from a change |

The floor is 1.8 s per probe (a read is a 900 ms wait, and the driver waits
once more on a circuit that's still processing), plus 600 ms for each pH or
EC probe when an RTD is configured, rounded up to a whole second.

### `[history]`

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `path` | string | `"/var/lib/sensorsd/history.db"` | a path the service can write | The SQLite database of readings, publisher positions and calibration times |
| `retention_days` | integer | `365` | 1 or more | Readings older than this are deleted, at start and then hourly. Calibration records are kept |

The service's sandbox lets it write only under `/var/lib/sensorsd`. A `path`
anywhere else passes `--check` and then fails when the service starts, unless
a drop-in (`sudo systemctl edit sensorsd`) adds `ReadWritePaths=` for its
directory, which the `sensorsd` user must be able to write.

### `[api]`

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `listen` | string | `"0.0.0.0:80"` | an IP address and port | Where the local page and [API](api.md) listen. If it can't be bound, the daemon logs it and reads on without them |
| `allowed_hosts` | list of strings | `[]` | host names, without scheme, port or path | Extra names the page and API answer to. The box always answers to its IP address, `localhost`, its hostname and `<hostname>.local`; a request under any other name gets `421` ([why](api.md#trust)). List the name here if you reach the box by another DNS name or through a reverse proxy |

Port 80 is below 1024, which an ordinary user may not bind. The installed
service may: its unit gives the `sensorsd` user `CAP_NET_BIND_SERVICE` and
nothing else. Run by hand without root (`--fake-bus` on a development
machine, for one), set `listen` to a port above 1023, such as
`"127.0.0.1:8080"`; otherwise the daemon logs that it can't listen and reads
on without the page. Any other port works under the service too, and the
display then shows it in the page's address.

### `[update]`

Self-update from the page's Software card ([ADR 0011](adr/0011-self-update.md),
[Local API](api.md#update)). It needs the update helper, which
`scripts/install` puts in place.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `channel` | string | `"stable"` | `"stable"` or `"dev"` | Which builds the box updates to: `stable` is the newest release, `dev` the rolling build of the `dev` branch. Nothing else can be named here; where builds come from is fixed in the helper |
| `auto` | boolean | `false` | | `true` installs a build when a check finds one, without being asked. `sensorsd` restarts, so a round of readings can be missed. A build that had to be rolled back isn't tried again |
| `check_interval_h` | integer | `24` | 0 to 720 | Hours between checks for a newer build: one small download from GitHub. A check that fails (no network) is tried again after an hour. `0` checks only when asked from the page |

The root update helper reads `channel` from this file too, with a plainer
parser than the daemon's. Write it as in the example, `channel = "dev"` on a
line of its own under `[update]`; if the two ever read it differently,
`GET /api/update` says so in `problem`. `scripts/install --channel dev` adds
the section to a config that has none.

### `[[probes]]`

One block per EZO circuit. At least one is required.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `sensor` | string | required | `"ph"`, `"ec"`, `"water_temp"`; each at most once | What the circuit measures: EZO-pH, EZO-EC, EZO-RTD |
| `address` | integer | `99` for `ph`, `100` for `ec`, `102` for `water_temp` (Atlas's 0x63, 0x64, 0x66) | 8 to 119, each used once | The circuit's I²C address, in decimal |

With a `water_temp` probe configured, each round reads the temperature first
and sends it to the pH and EC circuits before reading them.

### `[targets]`

The range each probe's reading should sit in, in the sensor's unit. A target
sets the band on the page's chart and whether the page says the reading is
above or below target; it never changes what is read, stored or published
([ADR 0007](adr/0007-what-the-page-is-told.md)). Give both `low` and `high`
for a probe, or neither.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `targets.ph.low`, `targets.ph.high` | number | `5.5`, `6.5` | low below high, within 0 to 14 | pH |
| `targets.ec.low`, `targets.ec.high` | number | `1.0`, `2.0` | low below high, within 0 to 200 | Conductivity, mS/cm |
| `targets.water_temp.low`, `targets.water_temp.high` | number | `18`, `24` | low below high, within 0 to 50 | Water temperature, °C |

The defaults suit lettuce and herbs in a hydroponic reservoir. Fruiting
plants are fed at a higher conductivity.

### `[[publishers]]`

Optional; the box reads and keeps history with none. `kind` selects the
consumer, and `"seedypod"` is the only one.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `kind` | string | required | `"seedypod"` | Posts to seedypod core's `POST /api/readings` ([core ADR 0033](https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md); [External sources](https://github.com/seedypod/core/blob/dev/docs/EXTERNAL_SOURCES.md) is the tower's guide to it) |
| `name` | string | required | not empty; unique among publishers | Names this publisher's position in the history. Renaming it starts it again from the oldest reading kept |
| `url` | string | required | `http://` or `https://` with a host; a port and a path are fine; no query, fragment, user name or password | Core's base URL, e.g. `http://seedypod.local:3000`. `/api/readings` is added to its path |
| `token` | string | required | not empty | The external source's token from seedypod's Sensors page ([Connecting to seedypod](seedypod.md)). Never logged |
| `batch` | integer | `500` | 1 to 1000 (core's limit) | Readings per request when catching up |

The seedypod publisher sends only readings whose quality is `good`.

The token is sent as it is, over whatever scheme `url` uses. Core serves
plain HTTP on the LAN (core ADR 0033 accepts tokens in the clear there), so
keep an `http://` url to a network you trust, or put core behind `https://`.

A reply only counts as delivered when it is core's: a `2xx` that isn't JSON
(a captive portal's page, another program at that address) is retried, and
the publisher's state says to check the url.

### `[[events]]`

Optional. A source of events for the charts to shade: when the grow light
was on, when the pump ran. One block per system that serves
`GET /api/events` as [ADR 0009](adr/0009-events-from-other-systems.md)
describes; seedypod core is the first
([core ADR 0034](https://github.com/seedypod/core/blob/dev/docs/adr/0034-events.md)). The box asks a source only when a
chart is shown, and a source that is down only costs the charts their
shading.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `name` | string | required | not empty; unique among event sources | Names the source in the log and in [health](api.md#health) |
| `url` | string | required | as a publisher's `url` | The system's base URL, e.g. `http://seedypod.local:3000`. `/api/events` is added to its path |
| `token` | string | required | not empty | The bearer token the source expects. For seedypod it is the same external-source token the publisher uses. Never logged or served |
| `kinds` | list of strings | every kind | lower-case names | The kinds to ask for, e.g. `["light", "pump"]` |

Like publishers, event sources can only be set here, not from the page: a
url that could be changed from the LAN would be a way to have the box send
its token elsewhere.

### `[notify]`

Optional, and easier from the page: Settings, Notifications sets the same
three things without the file, and what is chosen there takes this
block's place ([ADR 0016](adr/0016-advice-and-slack.md)). With a webhook
the box sends a message when a top-off is noticed and when it has settled,
with what to do about the water, and a summary of the last 24 hours each
day.

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `kind` | string | none | `"slack"`, `"discord"` or `"custom"` | What the webhook takes: Slack's or Discord's own message, or for `custom` the box's JSON (`source`, `event`, `text`, `sent`) |
| `url` | string | none | `https://…`; `http://` too for `custom` | The webhook's address. A secret: whoever has it can post to the channel. Never shown by the page or the API |
| `daily` | string | none | `HH:MM`, 24-hour | When the summary is sent each day, by the box's clock (`timedatectl` shows its time zone). Left out, there is no daily summary |

`kind` and `url` go together. Top-off messages need
`usage = "hydroponics"` and a conductivity probe; the summary doesn't.

### `[display]`

The ST7789 on SPI0. Wiring, and what's unverified, is in
[Display wiring](hardware/display.md).

| Key | Type | Default | Valid | |
|---|---|---|---|---|
| `enabled` | boolean | `false` | | Drive the display. Needs a build with the `hardware` feature, which releases are |
| `rotation` | integer | `0` | `0` or `180` | `180` turns the picture over for a display mounted the other way up |
| `backlight` | boolean | `true` | | `false` turns the backlight off, if its pin is wired |
| `page_s` | integer | `8` | 1 to 3600 | Seconds each page shows |
| `dc_pin` | integer | `25` | a BCM GPIO from 0 to 27, not 2, 3 or 7 to 11; the three pins must differ | Data/command |
| `reset_pin` | integer | `24` | same | Reset |
| `backlight_pin` | integer | `18` | same | Backlight |

The display keys are validated whether or not `enabled` is true.

## Settings changed from the page

The page's Settings view can change three of the keys above: `name`,
`interval_s` and the `[targets]` ranges
([ADR 0010](adr/0010-settings-from-the-page.md)). It never writes the config
file. A change is kept in `settings.toml` beside the history
(`/var/lib/sensorsd/settings.toml`), which holds only what was changed, and
applies at once.

At start the config file is read first and `settings.toml` is laid over it:
a value in `settings.toml` takes the place of the config file's. So an edit
to `interval_s` in the config file has no effect while the page has set
another interval; the page shows which settings were set from it, with a
"Use the file's" link that removes the override. Deleting `settings.toml`
(and restarting) returns the box to its config file. A value in it that no
longer passes the checks above is ignored with a warning in the log; it
can't stop the daemon from starting.

From the page the interval is one of 30, 60, 300 or 900 seconds. Any valid
value can still be set in the config file.

Everything else, publishers and event sources included, is set in the
config file only.

## Command line

```
sensorsd [--config <path>] [--check] [--fake-bus [--publish]]
```

| Flag | |
|---|---|
| `--config <path>` | The TOML file. Default `/etc/sensorsd/config.toml` |
| `--check` | Validate the config, ask each configured circuit what it is (`i`), print a line per probe, and exit: 0 if all answered as configured, 1 otherwise. No reading is taken and nothing is stored. Stop the service first: two processes on one bus garble each other's replies |
| `--fake-bus` | Run against a simulated bus with one circuit per configured probe, as slow as the real ones. For development; works with `--check` too. The simulated readings are stored in the history as if they were real, so it refuses to start while `[history] path` is the default, `/var/lib/sensorsd/history.db`: point it somewhere else. The configured publishers are not started |
| `--publish` | Only with `--fake-bus`: start the configured publishers anyway, so the simulated readings are posted as if they were real. For testing against a development seedypod, never one whose readings matter |
| `--version` | The build: version and the commit it was built from, e.g. `sensorsd 0.1.0+989ccdc` |
| `--help` | |

Without `--fake-bus`, a build without the `hardware` feature exits with an
error saying it can't reach an I²C bus.

Logs go to standard error, which the service sends to the journal
(`journalctl -u sensorsd`). The level is `sensorsd=info` unless `RUST_LOG` is
set. `SIGINT` and `SIGTERM` stop the daemon cleanly: the round in flight is
finished and stored first.

## Paths on the Pi

| Path | |
|---|---|
| `/usr/local/bin/sensorsd` | The binary |
| `/etc/sensorsd/config.toml` | The config; `0640 root:sensorsd`, because it holds the publisher's token |
| `/var/lib/sensorsd/settings.toml` | What was changed from the page's Settings view: name, interval, targets. Absent until something is. No secrets |
| `/var/lib/sensorsd/history.db` | The history, with SQLite's `-wal` and `-shm` files beside it. Its directory is the only place the service writes |
| `/var/lib/sensorsd/addresses.json` | The addresses the names in publisher and event source urls last resolved to. A name is looked up at most every ten minutes, and when the lookup fails or takes over three seconds the last addresses are used, so a slow mDNS resolver doesn't hold up a post. Safe to delete: it costs one lookup |
| `/run/sensorsd/listen` | The address the API is bound to, such as `0.0.0.0:80`, written by the service for the [SSH login banner](login-banner.md#finding-sensorsd), which can't read the config. `0644`; kept while the service is stopped |
| `/etc/profile.d/sensorsd-login.sh`, `/usr/local/share/sensorsd/` | The [SSH login banner](login-banner.md) |
| `/etc/systemd/system/sensorsd.service` | The unit; runs as user `sensorsd` with groups `i2c`, `spi` and `gpio`, and one capability, `CAP_NET_BIND_SERVICE`, for port 80 |
| `/usr/local/sbin/sensorsd-update` | The update helper: root's, started by systemd, never by the daemon ([ADR 0011](adr/0011-self-update.md)) |
| `/etc/systemd/system/sensorsd-update.path`, `sensorsd-update.service` | The path unit that watches for the daemon's requests, and the oneshot that runs the helper as root |
| `/var/lib/sensorsd/update-request-check`, `update-request-start` | The daemon's requests to the helper: empty of meaning beyond their names, gone as soon as the helper takes them |
| `/var/lib/sensorsd-update/` | The helper's own directory, root's and readable by all: `status.json`, `check.json`, `check-failed.json`, `update.log`, and `previous/`, the binary and unit from before the last update |
| `/dev/i2c-1` | The Pi's I²C bus, which the installer enables |
| `/dev/spidev0.0` | SPI0 for the display; not enabled by the installer |
