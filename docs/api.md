---
type: "API reference"
title: "Local API"
description: "The JSON API sensorsd serves on the LAN: current readings, history, calibration, health and self-update, with each route's parameters, response shape, status codes and errors, the calibration order rules, and the cross-origin and Host guards."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T03:30:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/mod.rs", "title": "crates/sensorsd/src/api/mod.rs: router, trust model, cross-origin guard"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/page.rs", "title": "crates/sensorsd/src/api/page.rs: the local page's files, their types and caching"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/readings.rs", "title": "crates/sensorsd/src/api/readings.rs: current readings and read-now"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/history.rs", "title": "crates/sensorsd/src/api/history.rs: raw and bucketed history"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/calibration.rs", "title": "crates/sensorsd/src/api/calibration.rs: calibration status, points and order rules"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/health.rs", "title": "crates/sensorsd/src/api/health.rs: health"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/error.rs", "title": "crates/sensorsd/src/api/error.rs: error codes and statuses"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/tests.rs", "title": "crates/sensorsd/src/api/tests.rs: the behaviour the tests pin"}, {"resource": "./adr/0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/update.rs", "title": "crates/sensorsd/src/api/update.rs: the update routes"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/update.rs", "title": "crates/sensorsd/src/update.rs: what GET /api/update reports"}, {"resource": "./adr/0011-self-update.md", "title": "ADR 0011: Self-update from the local page"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/snapshots.rs", "title": "crates/sensorsd/src/api/snapshots.rs: calibration snapshots and restoring one"}, {"resource": "./adr/0013-calibration-snapshots.md", "title": "ADR 0013: The box keeps each circuit's calibration as it changes"}]
---

# Local API

> The example responses were captured from the daemon on its simulated bus
> (`--fake-bus`). The box has since run on its hardware; where a route is
> still unverified there, its section says so.

New to the box? [Using the page](using-the-page.md) is the tour of what a
person sees, and [How it works](how-it-works.md) the outline behind it.

`sensorsd` serves its local page at `/` and a JSON API under `/api/`, on
`api.listen` ([Configuration](configuration.md); `0.0.0.0:80` by default, so
the page is at `http://<the box>/`). This is the pull API of
[ADR 0005](adr/0005-readings-and-publishing.md) and what the page itself
uses. The page's API view lists the `GET` endpoints and shows each one's
answer as it comes, refreshed every ten seconds, with the URL, a `curl` line
and the JSON ready to copy; `#api/health` in the page's address opens it on
that endpoint. It sends no `POST`.

## Trust

There is no authentication. Anyone who can reach the box on the LAN can read
it, calibrate it, change the three settings its page offers (its name,
reading interval and target ranges), have it read faster for up to an hour
([Reading faster](#reading-faster)), say where its messages go or turn
them off ([Notifications](#notifications)), take a backup of both and put one
back ([Backup](#backup)), and have it install the official build
for its configured update channel ([Update](#update)); nothing else can be
installed that way. Don't expose the port beyond the LAN.

Two guards keep a web page from somewhere else, open in a browser on the
LAN, from using the box behind its owner's back. Neither stops a person or a
program on the LAN, which can send any headers it likes.

**Cross-origin forms and fetches.**

- Every write (`POST`, `PUT`; anything but `GET` and `HEAD`) must carry
  `Content-Type: application/json` (parameters such as `; charset=utf-8` are
  fine), even with an empty body. Without it the reply is
  `415 unsupported_media_type`. A browser only sends that header
  cross-origin after a preflight.
- A write that says it comes from another site is refused with
  `403 cross_origin`: an `Origin` header that doesn't name the same host as
  `Host`, or a `Sec-Fetch-Site` other than `same-origin` or `none`. A
  request with neither header (`curl`, a script) is unaffected.
- No CORS headers are ever sent and `OPTIONS` is answered `405`, so the
  preflight fails.
- The page is served with a Content-Security-Policy that forbids framing it
  and lets it load scripts, styles, fonts and pictures from the box alone, with
  nothing inline.

**DNS rebinding** (a page's own domain re-pointed at the box, so its
requests count as same-origin). Every request, to the page and the API
alike, must name the box in its `Host` header, with any port or none (a
browser leaves the port out when it is 80):

- an IP address (`192.168.1.20`, `[fe80::1]`),
- `localhost`,
- the machine's hostname, or the hostname with `.local`,
- a name listed in `allowed_hosts` under `[api]`
  ([Configuration](configuration.md)): add the name there if you reach the
  box by another DNS name or through a reverse proxy.

Names are compared without regard to case or a trailing dot. Anything else,
or a request with no usable `Host`, gets `421 unknown_host`, and the message
lists the names the box answers to. The hostname is read once, when the
daemon starts.

## Conventions

- Timestamps are RFC 3339, UTC. Readings carry the time the probe was read.
  History and calibration times are kept to the millisecond.
- Values are in the sensor's unit: `ph` in pH, `ec` in mS/cm, `water_temp`
  in °C.
- `{sensor}` is `ph`, `ec` or `water_temp`, and must be a probe this box has
  configured; otherwise `404 not_found`.
- API responses carry `Cache-Control: no-store`.
- Examples that need an address use `http://sensors.local`. With another
  port in `api.listen`, add it: `http://sensors.local:8080`.
- A request body may be at most 4096 bytes; a backup being restored, 64 kB.

## Routes

| Method | Path | What it does |
|---|---|---|
| `GET` | `/` | The local page (HTML) |
| `GET` | `/assets/{file}` | The page's stylesheet, scripts, fonts and three.js ([The page's files](#the-pages-files)) |
| `GET` | `/api/readings` | Where every probe stands now |
| `GET` | `/api/readings/{sensor}` | One probe's entry from the above |
| `POST` | `/api/readings/{sensor}/read` | Read one probe now; nothing is stored |
| `POST` | `/api/readings/{sensor}/live` | Watch one probe: the last 30 s of back-to-back readings, for calibration |
| `GET` | `/api/history/{sensor}` | Raw readings in a time span |
| `GET` | `/api/history/{sensor}/buckets` | The span reduced to mean, min and max per bucket |
| `POST` | `/api/history/{sensor}/clear` | Delete one sensor's stored readings |
| `POST` | `/api/history/clear` | Delete every sensor's stored readings |
| `GET` | `/api/calibration` | Calibration state of every calibrated probe |
| `GET` | `/api/calibration/{sensor}` | One probe's calibration state |
| `POST` | `/api/calibration/{sensor}/{point}` | Store a calibration point, or clear the calibration |
| `POST` | `/api/calibration/{sensor}/done` | Say the calibration session is over, so readings are trusted again |
| `GET` | `/api/calibration/{sensor}/snapshots` | The calibrations the box has kept for this probe, newest first |
| `POST` | `/api/calibration/{sensor}/snapshots/{id}/restore` | Put a kept calibration back on the circuit |
| `GET` | `/api/backup` | The settings changed from the page and each circuit's calibration, as one document |
| `POST` | `/api/backup/restore` | Put such a document back |
| `GET` | `/api/events` | When the light was on and the pump ran, pulled from the configured event sources |
| `GET` | `/api/boost` | Whether the box is reading faster than its interval, why and until when |
| `POST` | `/api/boost` | Read every 10 seconds for a while |
| `GET` | `/api/notify` | Where the box's messages go and how delivery is doing; never the webhook's address |
| `PUT` | `/api/notify` | Choose Slack, Discord, a custom webhook, or none |
| `POST` | `/api/notify/test` | Send one message now and report the webhook's answer |
| `GET` | `/api/summary` | The last 24 hours in words, as the daily message has them |
| `POST` | `/api/summary/send` | Send that summary to the webhook now |
| `GET` | `/api/settings` | The name, reading interval and targets in effect, and what only the config file decides |
| `PUT` | `/api/settings` | Change the name, reading interval or targets |
| `GET` | `/api/health` | Version, uptime, probes, history, publishers, event sources |
| `GET` | `/api/update` | The build running, the channel's newest, and how the last update went |
| `POST` | `/api/update/check` | Ask the update helper to look for a newer build |
| `POST` | `/api/update/start` | Ask the update helper to install the channel's newest build |
| `GET` | `/api/login-summary` | What the SSH login banner shows, flat, without going to the probes |

## Errors

Every failure is JSON with a stable `error` code and a `message` for a
person:

```json
{"error": "not_found", "message": "this box has no \"orp\" probe; it has: ph, ec"}
```

| Status | `error` | When |
|---|---|---|
| 400 | `bad_request` | A query parameter, body or calibration reference that can't be used; a body over 4096 bytes (64 kB for a backup being restored) |
| 404 | `not_found` | No such endpoint, a sensor this box doesn't have, a point the sensor doesn't have, calibrating `water_temp` |
| 405 | `method_not_allowed` | The path exists but not with that method |
| 409 | `busy` | Another request has held the probes for more than 10 s; try again. Or, on the update routes, an update is already queued or running |
| 409 | `out_of_order` | A calibration point asked for before the one it depends on |
| 403 | `cross_origin` | A write sent by another site's page ([Trust](#trust)) |
| 409 | `stale` | A settings save made against an older `version`; nothing was written |
| 415 | `unsupported_media_type` | A write without `Content-Type: application/json` |
| 422 | `invalid_settings` | A settings save with values that can't be used; `fields` says which |
| 422 | `invalid_backup` | A backup that can't be restored whole; `problems` says why, and nothing was changed |
| 502 | `restore_incomplete` | A restore of which a part failed after the check; `parts` says which went in |
| 502 | `restore_failed` | A kept calibration that couldn't be put back on its circuit; the message says whether the circuit was touched |
| 500 | `settings_failed` | A settings save the box couldn't keep; nothing was changed |
| 421 | `unknown_host` | The request's `Host` isn't a name the box goes by ([Trust](#trust)) |
| 500 | `history_failed` | The box couldn't read its history database, or couldn't write to its calibration log before an EC `dry` or `clear` (nothing was sent to the circuit) |
| 500 | `internal` | A calibration step stopped unexpectedly; check the calibration state |
| 502 | `probe_unavailable` | The circuit didn't answer, or gave an answer the box can't use |
| 503 | `probe_unavailable` | The circuit was still busy, or the daemon has stopped talking to its probes; waiting can help |
| 500 | `update_failed` | The box couldn't leave its request for the update helper, or read the helper's state |
| 503 | `update_unavailable` | The update helper isn't installed on this box; run `scripts/install` on it once |
| 502, or the status of the failed query | `unconfirmed` | A calibration point was sent but the box can't tell whether it was stored; repeat the step |

## Readings

### `GET /api/readings`

```json
{
  "now": "2026-12-18T07:19:04.002378Z",
  "name": null,
  "interval_s": 60,
  "stale_after_s": 180,
  "clock_synchronized": true,
  "boost": null,
  "top_off": null,
  "advice": [],
  "readings": [
    {"sensor": "ph", "unit": "pH", "value": 6.0, "ts": "2026-12-18T07:19:00.892188Z",
     "quality": "good", "flag": null, "age_s": 3, "status": "good", "error": null,
     "calibrated": true, "target": {"low": 5.5, "high": 6.5}, "position": "within"},
    {"sensor": "ec", "unit": "mS/cm", "value": 1.5, "ts": "2026-12-18T07:19:01.800600Z",
     "quality": "good", "flag": null, "age_s": 2, "status": "good", "error": null,
     "calibrated": false, "target": {"low": 1.0, "high": 2.0}, "position": "within"}
  ]
}
```

`name` is the box's name from the config, or `null`. `clock_synchronized` is
as in [health](#health).

`interval_s` is how far apart readings are being taken now: the reading
interval, or 10 while the box has been asked to read faster, and then
`boost` says why and until when, as [`GET /api/boost`](#reading-faster)
does. `boost` is `null` otherwise.

`top_off` is the last top-off the box noticed, for a day after it, on a
box whose `usage` is `hydroponics` ([ADR 0015](adr/0015-top-offs.md)):

```json
{"state": "settled", "at": "2026-12-18T10:05:01Z", "settled_at": "2026-12-18T10:17:01Z",
 "before": {"ec": 3.07, "ph": 7.8}, "after": {"ec": 2.5, "ph": 7.2}}
```

`at` is the reading that showed it: conductivity at least 8 % and
0.1 mS/cm under the median of the readings before. `before` is that
median, and the pH over the same readings (`null` without a pH probe).
`state` is `settling` until ten minutes of conductivity readings agree,
and the box reads fast until then; `settled_at` and `after` are `null`
meanwhile. `after` stays `null` when the box stopped waiting after 45
minutes. While it is `settling`, where the readings sit against their
targets says nothing yet.

`advice` is what to do about the water, in the order to do it, on a box
whose `usage` is `hydroponics` ([ADR 0016](adr/0016-advice-and-slack.md));
empty when the water is fine:

```json
[{"about": "ec", "text": "EC is above target: add plain water, no nutrients, until it is within 1 to 2 mS/cm. If the tank is full, take some out first."},
 {"about": "ph", "text": "pH is above target: once EC is in range (changing it shifts pH too), add pH Down a few drops at a time. Wait 15 to 20 minutes and read again before adding more, until it is within 5.5 to 6.5."}]
```

`about` is `ec`, `ph` or `top_off`. Conductivity comes before pH. While a
top-off settles the one entry says to wait. A reading the box doesn't
stand by (uncalibrated, stale, doubted, not answering) is not advised on.

One entry per configured probe, in the config's order. `stale_after_s` is
three regular intervals, whatever `boost` says. `value`, `ts`, `quality`
and `age_s` are `null` until the
probe has a reading; before the first round after a start, the newest
reading in the history stands in.

| `status` | Meaning |
|---|---|
| `good` | The last round read it, and the reading's `quality` is `good` |
| `suspect` | The last round read it, but the reading's `quality` is `suspect`: out of the probe's range, uncompensated with an RTD configured, or taken before the clock was synchronised |
| `stale` | No error, but the reading is older than `stale_after_s` |
| `error` | The last round got no reading; `error` says why. The last good reading, if any, is still given with its own `ts` |
| `waiting` | Nothing read yet |

Status is decided here, on the box, and the page shows it as it is
([ADR 0007](adr/0007-what-the-page-is-told.md)). Beside it:

| Field | |
|---|---|
| `flag` | Why the reading is `suspect`, the first that holds: `calibration` (a person is reading or calibrating this probe on its own, in a session that [`done`](#post-apicalibrationsensordone) ends or that lapses two minutes after the last live read or step, so it is probably in a buffer or on the bench), `out_of_range`, `uncompensated` (an RTD is configured and this read went without its temperature), `clock_unset`. `null` for a good reading, and for a suspect one stored before the box kept reasons |
| `calibrated` | Whether the circuit holds at least one calibration point: `true` for a partial calibration too. From the circuit's own count, asked at start, every ten minutes and after each calibration step; `null` until first asked and for `water_temp` |
| `target` | The range the reading should sit in, from `[targets]` in the [configuration](configuration.md) |
| `position` | `below`, `within` or `above` the target; `null` with no value |

### `GET /api/readings/{sensor}`

One object of the `readings` array above. `404` for a sensor the box doesn't
have.

### `POST /api/readings/{sensor}/read`

Reads that one probe now, for watching a value settle during calibration.
No body. The reading isn't stored or published, and no temperature is sent
to the circuit first. Takes about a second.

```json
{"sensor": "ph", "unit": "pH", "value": 6.0, "ts": "2026-12-18T07:19:04.938917Z", "quality": "good"}
```

Errors: `404`, `409 busy`, `502`/`503 probe_unavailable`.

### `POST /api/readings/{sensor}/live`

Watches one probe, for the calibration wizard
([ADR 0008](adr/0008-watching-a-probe.md)). No body. While anyone has asked
within the last five seconds, the box reads that probe back to back and
keeps the last 30 seconds of samples; every request is answered at once
from what it holds and never waits on the bus. Poll it once a second.

```json
{
  "sensor": "ph", "unit": "pH", "now": "2026-12-18T21:06:20.512Z", "window_s": 30,
  "samples": [
    {"value": 7.03, "ts": "2026-12-18T21:06:18.604Z"},
    {"value": 7.02, "ts": "2026-12-18T21:06:19.507Z"}
  ],
  "error": null
}
```

`samples` are oldest first and empty on the first request, before a read
has answered. If the circuit stops answering, `error` says why and `samples`
is emptied. One probe is watched at a time: asking for another ends the
first watch. Samples aren't stored or published, but watching marks the
probe as handled, so the regular readings taken meanwhile and for five
minutes after are `suspect` with `flag: "calibration"`. It is a `POST` so
that a page from elsewhere can't start it.

Errors: `404`.

## History

Both routes take the same span, `from <= ts < to`:

| Query | Default | |
|---|---|---|
| `to` | now | RFC 3339 time (write a `+` offset as `%2B`) |
| `from` | `last` before `to` | RFC 3339 time; not together with `last` |
| `last` | `24h` | A whole number of minutes, hours or days: `90m`, `24h`, `7d`. Measured on the box's clock |

`from` must be before `to`. Anything unusable is `400 bad_request` with a
message that says what to send. Readings are kept to the millisecond, so a
bound given more finely is moved up to the next whole millisecond, which
selects the same readings; the response's `from` and `to` are the bounds
used.

### `GET /api/history/{sensor}`

Raw readings, oldest first.

| Query | Default | Range |
|---|---|---|
| `limit` | 1000 | 1 to 10000 |

```json
{
  "sensor": "ph", "unit": "pH",
  "from": "2026-12-18T06:19:04.956410Z", "to": "2026-12-18T07:19:04.956410Z",
  "limit": 2, "truncated": false, "next_from": null,
  "intervals": [{"from": "2026-12-18T07:18:50.102Z", "interval_s": 60}],
  "readings": [
    {"value": 6.0, "ts": "2026-12-18T07:18:55.891Z", "quality": "good", "flag": null},
    {"value": 6.0, "ts": "2026-12-18T07:19:00.892Z", "quality": "good", "flag": null}
  ]
}
```

`truncated: true` means the span holds more than `limit` readings and these
are the oldest. `next_from` is then the last `ts` plus one millisecond: ask
again with `from` set to it, and the same `to`, for the next page, until
`truncated` is `false`. Otherwise `next_from` is `null`.

`flag` is as in [readings](#get-apireadings). `intervals` says how often the
box was reading over the span: the interval in force at `from`, if the box
knows it, then each change inside the span, oldest first. Two readings more
than three of those intervals apart have a gap between them. The box notes
its interval when it starts and when it changes; a span from before it began
doing so has an empty list.

### `GET /api/history/{sensor}/buckets`

The span cut into equal buckets, for charts.

| Query | Default | Range |
|---|---|---|
| `buckets` | 240 | 1 to 2000 |

```json
{
  "sensor": "ph", "unit": "pH",
  "from": "2026-12-18T06:19:04.964583Z", "to": "2026-12-18T07:19:04.964583Z",
  "bucket_s": 1800.0,
  "intervals": [{"from": "2026-12-18T06:20:11.530Z", "interval_s": 60}],
  "buckets": [
    {"start": "2026-12-18T06:49:04.964Z", "mean": 6.0, "min": 6.0, "max": 6.0, "count": 2, "suspect": 0,
     "calibration": 0, "good_mean": 6.0, "good_min": 6.0, "good_max": 6.0}
  ]
}
```

Oldest first. A bucket with no readings is left out. `count` includes
suspect readings; `suspect` says how many of them there were, and
`calibration` how many of those were taken while the probe was being
calibrated. `mean`, `min` and `max` cover every reading in the bucket;
`good_mean`, `good_min` and `good_max` cover the `good` ones alone, and are
`null` when the bucket has none. `intervals` is as in the raw history. `bucket_s` is
the width the span was actually cut into: `to - from` over `buckets`,
rounded up to a whole millisecond.

### `POST /api/history/{sensor}/clear` and `POST /api/history/clear`

Delete the stored readings of one sensor, or of all of them. It is for
readings taken before a calibration: they are on the old scale, and would
stay in the charts and the hourly trend until they aged out.

```json
{ "sensor": "ph", "cleared": 1840 }
```

`sensor` is `null` when all were cleared. The calibration log, the record of
reading intervals and each publisher's place stay. A reading a publisher
hadn't delivered yet is deleted with the rest; what a consumer already
received is not touched. The current reading stays in `GET /api/readings`
(it is the sampler's, not the store's). Like every `POST` it needs the JSON
content type. `404 not_found` for a sensor the box doesn't have; `500
history_failed` if the database couldn't be written.

## Calibration

The box owns its calibration (AGENTS.md): the points live on the EZO
circuits, and the box records when each was stored. Only `ph` and `ec` are
calibrated here. The procedures are in the knowledge bundle:
[pH](https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ph.md),
[EC](https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ec.md).

### `GET /api/calibration` and `GET /api/calibration/{sensor}`

`/api/calibration` returns `{"now": …, "sensors": [ … ]}` with one object
per calibrated probe; `/api/calibration/{sensor}` returns that one object:

```json
{
  "sensor": "ph",
  "points": 1,
  "max_points": 3,
  "slope": {"acid_pct": 99.7, "base_pct": 100.3, "zero_mv": -0.89, "health": "good"},
  "last_calibrated": "2026-12-18T07:19:09.547Z",
  "age_days": 0,
  "recalibrate_after_days": 365,
  "error": null,
  "log": [{"point": "mid", "at": "2026-12-18T07:19:09.547Z", "reference": 7.0, "reading": 7.12}],
  "record": [{"point": "mid", "at": "2026-12-18T07:19:09.547Z", "reference": 7.0, "reading": 7.12}],
  "earlier": ["2025-11-12T09:00:00Z"]
}
```

| Field | |
|---|---|
| `points` | Points the circuit holds (`Cal,?`); `null` when it didn't answer |
| `max_points` | What a full calibration reports: 3 for pH; 2 for EC (dry, low and high) |
| `slope` | pH only (`Slope,?`); `null` for EC and on firmware without the command. `health` is `good` when both sides are at 90 % or more and the zero offset is within ±15 mV, `check` otherwise, `null` with no points |
| `last_calibrated`, `age_days` | From the box's record; `null` if never calibrated, cleared since, or (EC) a dry point or a clear was sent and the box has no record that it finished |
| `recalibrate_after_days` | 365 for pH; `null` for EC, which has no schedule |
| `error` | Why the circuit's side is missing (it didn't answer, or the probes were busy). The request still succeeds with what the box itself knows |
| `log` | This sensor's last 20 calibration events, newest first. `reference` is the solution's value in the sensor's unit (`null` for `dry` and `clear`, and for events recorded before the box kept it); `reading` is what the probe read just before the point was stored, taken from the [live watch](#post-apireadingssensorlive) if one was running, else `null` |
| `record` | The calibration in force as the box recorded it (a `restore` entry in `log` marks points put back from a [backup](#backup), which keep the times they were first stored): its points in the order they are done (`mid`, `low`, `high`; `dry`, `low`, `high`), each as in `log`. A pH `mid` or an EC `dry` begins a new one; a `clear` leaves it empty. `points` is the circuit's own count and can differ, for a circuit calibrated elsewhere |
| `earlier` | When each earlier calibration was begun, newest first, ten at most |

### `POST /api/calibration/{sensor}/{point}`

Stores one point with the probe sitting in its reference. The body is
`{"reference": <number>}` in the sensor's unit, or empty for the usual
solution. Unknown fields are refused.

| Sensor | Point | Reference (default; accepted) | Order rule |
|---|---|---|---|
| `ph` | `mid` | 7.00; 6 to 8 | First. It clears low and high |
| `ph` | `low` | 4.00; 1 to 6 | Needs at least one point on the circuit |
| `ph` | `high` | 10.00; 8 to 13 | Needs at least one point on the circuit |
| `ec` | `dry` | none | First, probe dry and in air |
| `ec` | `low` | 12.88; above 0, at most 200 mS/cm | Needs a recorded dry point since the last clear |
| `ec` | `high` | 80; above 0, at most 200 mS/cm | Needs a recorded low point since the last dry point |
| either | `clear` | none | Deletes the calibration |

Breaking an order rule is `409 out_of_order`. The pH rule is checked against
the circuit's own point count. The EC circuit doesn't report a dry or a low
point, so its rules are checked against the box's calibration log: an EC
circuit calibrated elsewhere has to be taken through dry, low and high again
here.

That log has to stay true when a step goes wrong. Before an EC `dry` or
`clear` is sent to the circuit, the box notes in its log that the
calibration is starting over; from then on the earlier dry and low points
count for nothing, even if the reply is lost or the step can't be recorded
afterwards. If the note itself can't be written, the step is refused with
`500 history_failed` and the circuit isn't touched. So an EC `low` or `high`
can come back `out_of_order` although the step before it was done: the
message says the box has no record of it, and
[`/api/health`](#health) says whether the history is working. Do the earlier
step again. The note isn't listed in `log`.

A success is the status object above, plus what was recorded and any
warnings:

```json
{
  "sensor": "ph", "points": 1, "max_points": 3,
  "slope": {"acid_pct": 99.7, "base_pct": 100.3, "zero_mv": -0.89, "health": "good"},
  "last_calibrated": "2026-12-18T07:19:09.547Z", "age_days": 0, "recalibrate_after_days": 365,
  "error": null,
  "log": [{"point": "mid", "at": "2026-12-18T07:19:09.547Z", "reference": 7.0, "reading": 7.12}],
  "record": [{"point": "mid", "at": "2026-12-18T07:19:09.547Z", "reference": 7.0, "reading": 7.12}],
  "earlier": [],
  "recorded": {"point": "mid", "at": "2026-12-18T07:19:09.547Z", "reference": 7.0, "reading": 7.12},
  "warnings": []
}
```

`warnings` says what's worth knowing on a step that worked: a new mid point
has just cleared low and high; the circuit stored the point but its first
reply was lost; the point is stored but the box couldn't record when; the
box's clock hasn't been set from the network since it started
(`clock_synchronized` in [health](#health)), so the recorded time may be
wrong; the calibration this step replaced wasn't kept, because no
[snapshot](#snapshots) could be taken.

If the circuit goes quiet after the point was sent, the box asks it again.
When the point count proves the point went in, the step succeeds with a
warning. When it can't (EC dry and low don't change the count), the reply is
`unconfirmed` and nothing is recorded: repeat the step, which is harmless if
the point was in fact stored.

The step runs to completion on the box even if the client disconnects.

Errors: `400` (reference out of range, a reference where none is taken, bad
JSON), `404` (no such sensor or point), `409 busy`, `409 out_of_order`,
`500 history_failed` (EC `dry` and `clear` only), `502`/`503
probe_unavailable`, `unconfirmed`.

### `POST /api/calibration/{sensor}/done`

Says the person is done with this probe and it is back in the water. The
box ends its watch of the probe, if one is running, and stops flagging the
probe's readings `calibration`: the next round's reading is trusted. No body.

```json
{ "sensor": "ph", "watching": true }
```

`watching` is whether a watch of this probe was running and was ended. It
is harmless with no session open, and a later live read or calibration
step opens a new one. The wizard sends it when the last point is saved and
on Cancel, "Finish later" and Done; a session nobody ends lapses two
minutes after the box's last look at the probe. `404 not_found` for a
sensor the box doesn't have, `409 busy` while a calibration step holds the
bus.

### Snapshots

The box keeps each circuit's calibration as it changes
([ADR 0013](adr/0013-calibration-snapshots.md)), so one that is cleared or
calibrated over by mistake can be put back. A snapshot is the circuit's
export, as in a [backup](#backup), with the box's record of the points in
force. One is taken after every point the circuit confirms, and before a
`clear`, a pH `mid`, an EC `dry` or a restore replaces what a circuit with
points holds. A snapshot the same as the sensor's newest isn't stored
again, a circuit with no points isn't kept, and the newest 50 per sensor
are kept.

Taking one adds a few seconds to the step. It never fails the step: after
a point a failure is only logged, and before a replacing step it is a
`warning` on the step's reply.

> The export underneath has been read from the real circuits (five strings
> from the pH circuit, ten from the EC). The import, so every restore,
> hasn't been run on the hardware yet; ADR 0012 and ADR 0013 list what to
> check.

#### `GET /api/calibration/{sensor}/snapshots`

Never goes to the circuit.

| Parameter | |
|---|---|
| `strings` | `1` to include each snapshot's export strings. Left out, or `0`, they aren't sent |

```json
{
  "sensor": "ph",
  "kept": 50,
  "snapshots": [
    {
      "id": 2, "at": "2026-12-19T03:43:38.139Z", "why": "after:low", "points": 2,
      "circuit": "pH", "firmware": "2.14",
      "record": [
        {"point": "mid", "at": "2026-12-19T03:43:28.447Z", "reference": 7.0, "reading": null},
        {"point": "low", "at": "2026-12-19T03:43:36.313Z", "reference": 4.0, "reading": null}
      ]
    },
    {
      "id": 1, "at": "2026-12-19T03:43:30.276Z", "why": "after:mid", "points": 1,
      "circuit": "pH", "firmware": "2.14",
      "record": [{"point": "mid", "at": "2026-12-19T03:43:28.447Z", "reference": 7.0, "reading": null}]
    }
  ]
}
```

| Field | |
|---|---|
| `kept` | How many the box keeps per sensor before the oldest go |
| `id` | What a restore names. Ids are the box's own and aren't reused |
| `at` | When the snapshot was taken |
| `why` | `after:<point>` (the point just stored), `before:clear`, `before:mid` or `before:dry` (what was about to replace it), `before:restore`, or `restored` |
| `points` | Points the circuit held |
| `circuit`, `firmware` | How the circuit named itself |
| `record` | The box's record of the calibration in force then, as in [calibration](#get-apicalibration-and-get-apicalibrationsensor); empty for a circuit calibrated elsewhere |
| `strings` | The circuit's export, only with `strings=1` |

Errors: `400` (a `strings` that is neither), `404` (no such sensor, or one
that isn't calibrated here), `500 history_failed`.

#### `POST /api/calibration/{sensor}/snapshots/{id}/restore`

Replaces the calibration on the sensor's circuit with the snapshot's, the
way a [backup's](#post-apibackuprestore) goes back: what the circuit holds
is kept as a snapshot first, a `reset` entry goes into the log before the
first string is sent, then `restore`, then the snapshot's record with its
own times. No body. It takes up to half a minute and runs to completion on
the box even if the client disconnects.

The reply is the sensor's calibration state, as after a calibration step,
with `restored` (the snapshot, as listed) and `warnings`: the calibration
replaced wasn't kept; the circuit holds another number of points than the
snapshot was taken with; the box couldn't record the restore.

A restore that fails is `502 restore_failed`. The message says whether
anything was sent to the circuit. If something was, the box can't tell what
the circuit now holds and the log's `reset` stands: restore again, or
calibrate.

Errors: `403 cross_origin`, `404` (no such sensor, or no snapshot of that
id for it), `409 busy`, `415`, `500 history_failed`, `500 internal`,
`502 restore_failed`.

The page's Calibration view lists a probe's snapshots under its record as
"Earlier states", asked for when the list is opened, each with "Restore…";
the confirmation names when the calibration is from and which points it
holds.

## Backup

What would otherwise have to be given to the box again by hand, as one JSON
document ([ADR 0012](adr/0012-backup.md)): the settings changed from the
page, and each probe's calibration read off its circuit. The config file,
the history and the publishers' tokens are not in it.

The page's Settings view has a Backup card that downloads the document as
`sensors-backup-<date>.json` and restores from such a file, asking first
which parts to put back.

> The export has been read from the real circuits (five strings from the
> pH circuit, ten from the EC; their `Export,?` count includes the closing
> `*DONE`). The import, so every restore, hasn't been run on the hardware
> yet; ADR 0012 lists what to check.

### `GET /api/backup`

Asks each calibrated circuit for its calibration (some fifteen short
commands a circuit, about eight seconds for two, during which a round of
readings waits) and answers with the document. Nothing on the box changes.

```json
{
  "format": 1,
  "kind": "sensorsd-backup",
  "made_at": "2026-12-19T03:16:11.341559Z",
  "build": "0.1.0+0a66524",
  "name": "Lettuce tank",
  "settings": {"name": "Lettuce tank", "targets": {"ph": {"low": 5.8, "high": 6.2}}},
  "calibration": [
    {
      "sensor": "ph", "circuit": "pH", "firmware": "2.14", "points": 3,
      "strings": ["70483A313131", "303B"],
      "record": [
        {"point": "mid", "at": "2026-12-19T03:15:46.359Z", "reference": 7.0, "reading": 7.212},
        {"point": "low", "at": "2026-12-19T03:15:50.297Z", "reference": 4.0, "reading": 4.31},
        {"point": "high", "at": "2026-12-19T03:15:54.248Z", "reference": 10.0, "reading": 9.87}
      ]
    },
    {"sensor": "ec", "circuit": null, "firmware": null, "points": null, "strings": null, "record": [],
     "error": "the ec circuit isn't answering (I²C bus: no ACK from 0x64); check that it's seated on the shield and in I²C mode (its LED is blue)"}
  ]
}
```

| Field | |
|---|---|
| `format`, `kind` | What the document is. A build restores only a `kind` and `format` it knows |
| `made_at`, `build`, `name` | When, by which build and on which box it was made. For a person; never read back |
| `settings` | What the page has changed, and only that: `name`, `interval_s`, `targets.<sensor>`. A setting left at the config file's value isn't in it |
| `calibration[].sensor` | `ph` or `ec` |
| `calibration[].circuit`, `firmware` | What the circuit says it is (`pH`, `EC`) and its firmware version |
| `calibration[].points` | Points the circuit held (`Cal,?`) |
| `calibration[].strings` | The circuit's export, in order: its own format, opaque to the box. `null` when the circuit didn't answer, with why in `error` |
| `calibration[].record` | The calibration in force as the box recorded it, as `record` in [Calibration](#calibration) |

A circuit that doesn't answer, or a bus that stays busy for 10 s, is an
`error` on that entry and not a failed request.

Errors: `500 history_failed`.

### `POST /api/backup/restore`

The body is a document as above, at most 64 kB. It puts back the parts the
document carries:

- `settings`, in place of **everything** the page has changed. `{}` puts
  every setting back to the config file's value. A value the box's config
  file already has is no change.
- each `calibration` entry that has `strings`, onto the circuit of that
  sensor, **replacing the calibration it holds**.

A part left out is left alone: delete `settings`, or an entry, to restore
the rest. `made_at`, `build`, `name` and an entry's `error` are ignored.

**The whole document is checked first.** `422 invalid_backup` with a
`problems` list, and nothing changed, for: another `kind` or `format`;
settings this box can't use (as `PUT /api/settings` would refuse them); a
sensor this box doesn't have or doesn't calibrate; two entries for one
sensor; an entry whose `circuit` isn't the kind that sensor is read by;
strings that can't be an export (1 to 32 of them, each 1 to 12 letters and
digits); a `record` with a point the sensor doesn't have; a document with
nothing to restore.

Then the settings are saved, and each circuit in turn is given its strings
and restarts on them. In the calibration log a `reset` goes in before the
first string, as before an EC `dry`; after the import a `restore` entry,
then the document's `record` with its own times. So `last_calibrated` and
`age_days` are the backup's, not today's, and a document with no `record`
leaves them `null`. The readings of a restored probe are `suspect` with
`flag: "calibration"` for two minutes, as after a calibration step
nobody said was done.

```json
{"parts": [
  {"part": "settings", "restored": true},
  {"part": "calibration.ph", "restored": true, "points": 3},
  {"part": "calibration.ec", "restored": true, "points": 2,
   "warnings": ["The backup was made with 2 point(s) on the circuit, and it now holds 1."]}
]}
```

If a part fails after the check, the reply is `502 restore_incomplete`
with the same `parts`, the failed ones with `restored: false` and an
`error`; the parts before it stay restored. A circuit that failed part-way
may hold anything: look at `GET /api/calibration/{sensor}`, then restore
again or calibrate it.

Errors: `400`, `403 cross_origin`, `409 busy`, `415`, `422 invalid_backup`,
`500 internal`, `502 restore_incomplete`.

## Events

### `GET /api/events`

What happened around the tank over a span, for the charts to shade: when
the grow light was on, when the pump ran. The box doesn't know this itself.
It pulls it from the event sources in its
[configuration](configuration.md#events) (seedypod core, first), merges
their answers and serves them in the shape those sources use
([ADR 0009](adr/0009-events-from-other-systems.md)).

| Query | Default | |
|---|---|---|
| `to` | now | RFC 3339 time |
| `from` | `last` before `to` | RFC 3339 time; not together with `last` |
| `last` | `24h` | As for [history](#history): `90m`, `24h`, `7d` |
| `kinds` | every kind | Comma-separated: `light,pump`. Empty is every kind. A kind nobody has is not an error |

The span may be at most 400 days.

```json
{
  "from": "2026-12-17T20:00:00Z",
  "to": "2026-12-18T20:00:00Z",
  "kinds": ["light", "pump"],
  "events": [
    {"kind": "light", "start": "2026-12-18T14:00:00Z", "end": "2026-12-19T06:00:00Z", "level": 0.8},
    {"kind": "pump", "start": "2026-12-18T15:00:00Z", "end": "2026-12-18T15:05:00Z"},
    {"kind": "light", "start": "2026-12-18T19:40:00Z", "end": null, "level": 1.0, "label": "Follow the sun"}
  ],
  "truncated": false
}
```

An event is an interval that overlaps the span, given with its own bounds,
not clipped. `end: null` means it was still going when the source answered.
`level` (0 to 1, the light's brightness) and `label` are left out when the
source gave none. Events are sorted by `start`, then `kind`. `kinds` lists
the kinds the sources reported. `truncated` is `true` when a source dropped
its oldest events to stay within its limit, or the box did (5000 a source).

A stretch with no event means the source has nothing recorded for it, not
that the light was off: sources only report what they were watching.

With no sources configured, or none answering, the reply is still `200`,
with no events: a chart without shading is still the chart. Why a source
isn't answering is in [health](#health). An answer is reused for 60 seconds
for any span inside it, and a source is asked at most once every 2 seconds,
so this endpoint can't be used to flood one. The sources' addresses and
tokens are never in any reply.

Errors: `400` (a span that can't be used, or longer than 400 days).

## Reading faster

For when something is happening to the tank and a reading a minute hides
it: the pump is running, water has just gone in
([ADR 0014](adr/0014-reading-faster-for-a-while.md)). The readings taken
meanwhile are ordinary ones: stored, charted and published.

### `GET /api/boost`

```json
{"active": true, "interval_s": 10, "until": "2026-12-18T10:20:00Z",
 "reasons": [{"reason": "pump", "until": "2026-12-18T10:20:00Z"}]}
```

`interval_s` is how far apart readings are due now. With nothing asked for
it is the reading interval, `active` is `false`, `until` is `null` and
`reasons` is empty. `reasons` is in the order they end; `until` is the last
of them.

### `POST /api/boost`

```json
{"reason": "pump", "for_s": 900}
```

Reads every 10 seconds for the next `for_s` seconds, and answers as the
`GET` does. Both fields may be left out, and so may the body.

| Field | |
|---|---|
| `reason` | Who is asking, as a short name in lower-case letters, digits, `-` and `_`: `pump`, `top_off`. `manual` when left out. A request replaces the earlier one with the same reason and leaves the others alone |
| `for_s` | Seconds from now, 0 to 3600; 600 when left out. `0` ends this reason at once. To carry on past an hour, ask again |

The box reads fast while any reason holds and goes back to its interval by
itself. It never reads faster than one round of its probes takes, nor
slower than its interval already is. Nothing is kept across a restart.

Errors: `400 bad_request` (a `for_s` over 3600, a `reason` that isn't a
plain name, a body that isn't this), `409 busy` (eight reasons are held
already).

seedypod sends this when the pump starts and stops
([Connecting to seedypod](seedypod.md)).

## Notifications

One webhook takes the box's messages: a top-off noticed, a top-off settled
with what to do, and the daily summary
([ADR 0016](adr/0016-advice-and-slack.md)). The address is a secret, so it
can be set here and is never given back.

### `GET /api/notify`

```json
{"kind": "slack", "host": "hooks.slack.com", "daily": "08:00", "from_page": true, "file": false,
 "state": "ok", "last_success": "2026-12-19T16:00:01Z", "last_error": null}
```

| Field | |
|---|---|
| `kind` | `slack`, `discord` or `custom`; `null` when nothing is sent |
| `host` | The host the webhook's address names, and nothing else of it |
| `daily` | The time of the daily summary by the box's clock, `HH:MM`, or `null` |
| `from_page` | Whether this was chosen here; `false` when it is `[notify]` in the config file |
| `file` | Whether the config file has a webhook to go back to |
| `state` | `off`; or `idle` until the first message, then `ok` or `failing` |
| `last_success`, `last_error` | When a message was last taken, and why the last one wasn't, such as `it answered 404 no_service` |

### `PUT /api/notify`

```json
{"kind": "discord", "url": "https://discord.com/api/webhooks/…", "daily": "08:00"}
```

Answers as the `GET` does, and applies at once.

| Field | |
|---|---|
| `kind` | `slack`, `discord`, `custom`, `off`, or `file` to go back to the config file's |
| `url` | The webhook's address: `https://`, and for `custom` `http://` too. Left out, the address already set for this kind is kept |
| `daily` | `HH:MM`, 24-hour; left out or `null` for no daily summary |

What each kind is sent: `slack` gets `{"text": …}` in Slack's markup;
`discord` gets `{"content": …}` in Discord's, 2000 characters at most;
`custom` gets `{"source": <the box's name>, "event": …, "text": …, "sent":
<RFC 3339>}` with plain text, where `event` is `top_off_detected`,
`top_off_settled`, `summary` or `test`.

Errors: `400 bad_request` (a body that isn't this; it is never quoted
back), `422 invalid_settings` with `fields` naming `kind`, `url` or
`daily`.

### `POST /api/notify/test`

Sends one message and waits for the webhook's answer: `{"sent": true}`.

Errors: `404 not_found` (no webhook), `429 too_soon` (one was sent less
than 5 seconds ago), `502 not_delivered` with the webhook's answer or why
there was none, never its address.

## Summary

### `GET /api/summary`

The 24 hours up to now in words, as the daily message has them. Any box
answers this, with or without a webhook.

```json
{"to": "2026-12-18T16:00:00Z",
 "text": "Lettuce tank · the last 24 hours\n• pH 7.20 · down 0.60 · low 7.20, high 7.80 · above its target of 5.5 to 6.5\n• EC 2.50 mS/cm · down 0.57 · low 2.50, high 3.07 · above its target of 1 to 2 mS/cm\n• 1 top-off at 02:00 UTC\nWhat to do\n• EC is above target: …"}
```

Per configured probe: the newest reading the box stands by, its change
against the mean of the first hour of the span ("steady" under 0.05 pH,
0.025 mS/cm, 0.5 °C; "over 3 h" when the readings cover less than the
day), the lowest and highest, and where the newest sits against its
target. Then the top-offs, and on a hydroponic box the `advice`. The text
here is plain; what is sent carries the webhook's own markup for bold and
for times in the reader's zone.

Errors: `500 history_failed`.

### `POST /api/summary/send`

Sends the summary to the webhook now and answers `{"sent": true}` once it
is queued; whether it was taken is in [`GET /api/notify`](#notifications).

Errors: `404 not_found` (no webhook), `429 too_soon` (one was sent less
than a minute ago).

## Settings

The page may change three things: the box's name, how often it reads, and
each probe's target range. Everything else is in the config file alone
([ADR 0010](adr/0010-settings-from-the-page.md)). A change is kept in a file
of the daemon's own and applies at once; see
[Configuration](configuration.md#settings-changed-from-the-page).

### `GET /api/settings`

```json
{
  "version": "ceff8a0f84210447",
  "name": "Lettuce tank",
  "interval_s": 300,
  "targets": {"ph": {"low": 5.5, "high": 6.5}, "ec": {"low": 1.0, "high": 2.0}, "water_temp": {"low": 18.0, "high": 24.0}},
  "from_page": ["name", "interval_s"],
  "file": {"name": null, "interval_s": 60, "targets": {"ph": {"low": 5.5, "high": 6.5}, "ec": {"low": 1.0, "high": 2.0}, "water_temp": {"low": 18.0, "high": 24.0}}},
  "limits": {
    "name_max_chars": 40, "interval_choices": [30, 60, 300, 900], "interval_min_s": 4,
    "targets": {"ec": {"low": 0.0, "high": 200.0}, "ph": {"low": 0.0, "high": 14.0}, "water_temp": {"low": 0.0, "high": 50.0}}
  },
  "restart_pending": false,
  "file_only": {
    "path": "/etc/sensorsd/config.toml", "listen": "0.0.0.0:80", "usage": "hydroponics",
    "probes": [{"sensor": "ph", "address": 99}, {"sensor": "ec", "address": 100}],
    "history": {"retention_days": 365},
    "publishers": [{"name": "seedypod", "kind": "seedypod", "url": "http://seedypod.local:3000"}],
    "events": [{"name": "seedypod", "url": "http://seedypod.local:3000", "kinds": null}]
  }
}
```

| Field | |
|---|---|
| `version` | Send it back with a save. It changes whenever the settings do, and when the config file is edited on disk |
| `name`, `interval_s`, `targets` | As in effect now |
| `from_page` | Which of them were changed from the page: `name`, `interval_s`, `targets.ph`, … The rest are the config file's |
| `file` | What the config file says, which a setting goes back to when cleared |
| `limits` | What a change is checked against. `interval_min_s` is the shortest interval a round of this box's probes fits in |
| `restart_pending` | The config file was edited after the daemon read it; its changes wait for a restart |
| `file_only` | Set in the config file and nowhere else. A publisher's or an event source's token is never here, or in any other reply |

### `PUT /api/settings`

The body is the `version` and the settings to change. A field left out is
left alone; `null` puts one back to the config file's value. A target is
sent whole, `low` and `high`. Any other field is `400 bad_request`.

```json
{"version": "ceff8a0f84210447", "interval_s": 300, "targets": {"ph": {"low": 5.8, "high": 6.2}}, "name": null}
```

| Setting | Valid |
|---|---|
| `name` | Not empty, at most 40 characters, no control characters |
| `interval_s` | 30, 60, 300 or 900, and at least `interval_min_s` |
| `targets.{sensor}` | `low` below `high`, both within the sensor's limits |

The box checks the whole change, keeps it, puts it into effect and answers
`200` with the settings as [`GET`](#get-apisettings) gives them. Otherwise
nothing changes:

- `409 stale`: the `version` is no longer current (another tab saved, or
  the config file was edited). The reply carries the settings as they now
  are under `settings`.
- `422 invalid_settings`: `fields` maps each field that can't be used to a
  sentence for the person: `name`, `interval_s`, `targets.ph.low`,
  `targets.ph.high`, …

```json
{"error": "invalid_settings", "message": "Nothing was saved: some values can't be used.",
 "fields": {"targets.ph.high": "The highest must be above the lowest."}}
```

A new interval takes over at once: the next round of readings is one new
interval after the change, a reading counts as stale after three of the new
intervals, and history replies list the change under `intervals`. Stored
readings keep the spacing they were taken at. Targets change `target` and
`position` in [readings](#get-apireadings), never what is stored or
published.

Errors: `400`, `403 cross_origin`, `409 stale`, `415`, `422
invalid_settings`, `500 settings_failed`.

## Health

### `GET /api/health`

Always `200` while the daemon answers.

```json
{
  "status": "ok",
  "version": "0.1.0",
  "name": null,
  "now": "2026-12-18T07:19:12.290074Z",
  "uptime_s": 17,
  "clock_synchronized": true,
  "interval_s": 60,
  "boost": {"active": false, "interval_s": 60, "until": null, "reasons": []},
  "probes": [
    {"sensor": "ph", "address": 99, "ok": true, "error": null},
    {"sensor": "ec", "address": 100, "ok": true, "error": null}
  ],
  "history": {"rows": 8, "oldest": "2026-12-18T07:18:55.891Z", "newest": "2026-12-18T07:19:11.975Z",
              "last_id": 8, "size_bytes": 24576},
  "publishers": [],
  "events": [],
  "notify": {"kind": null, "host": null, "daily": null, "from_page": false, "file": false,
             "state": "off", "last_success": null, "last_error": null}
}
```

| Field | |
|---|---|
| `status` | `ok`, or `degraded` when a probe failed its last round or the history can't be read. Publisher state doesn't change it |
| `clock_synchronized` | `false` until systemd-timesyncd has set the clock since boot (the Pi has no clock of its own); readings taken before that are `suspect`. Also `false` if the kernel can't be asked (the log says so once); always `true` on a system that isn't Linux |
| `interval_s` | The reading interval from the settings, also while the box is reading faster |
| `boost` | Whether it is, as [`GET /api/boost`](#reading-faster) answers |
| `probes[].ok` | Whether the last round got a reading from it; `error` says why not |
| `history` | Row count, oldest and newest timestamps, the highest reading id ever given, and the database file's size. `{"error": …}` if it can't be read |
| `publishers` | One entry per configured publisher, below |
| `events` | One entry per configured event source: `name`; `state` (`idle` until a chart first asks, then `ok` or `failing`); `last_success`; `last_error`, such as `it answered 503` or `it refused the token (401); check the token`. Never the token or the url. Event sources don't change `status` |
| `notify` | Where the box's messages go and how delivery is doing, as [`GET /api/notify`](#notifications) answers. Never the webhook's address. It doesn't change `status` |

A publisher entry:

| Field | |
|---|---|
| `name`, `kind` | As configured |
| `state` | `ok` (caught up or delivering), `backing_off` (last attempt failed, retrying), `unauthorized` (token refused), `rejected` (the consumer turns down what's sent), `failed` (couldn't be started) |
| `last_success` | When the consumer last answered for a batch, or `null` |
| `last_error` | Why the last failed attempt failed; cleared by the next success |
| `last_refusal` | The most recent refused reading, as `sensor: reason` |
| `lag` | Readings stored after this publisher's position, including ones it will pass over |
| `delivered`, `refused`, `dropped`, `lost` | Counts since the daemon started: taken by the consumer, refused for good, dropped as unparsable, pruned before delivery |

## Login summary

### `GET /api/login-summary`

What the [SSH login banner](login-banner.md) shows, in one flat object: its
script has no JSON parser and picks each value out by key, and every login
waits on it. It never goes to the probes. `GET /api/calibration` asks each
circuit, which took 0.93 s on the box (three runs, against 7 to 12 ms for
`/api/readings` and `/api/health`) and makes a round of readings wait behind
it; that is too slow and too intrusive for every login, and is why this
endpoint exists.

```json
{
  "version": "0.1.0", "name": null, "status": "ok", "uptime_s": 2316, "clock_synchronized": true,
  "sensors": "ph ec",
  "ph_value": 6.21, "ph_unit": "pH", "ph_status": "good", "ph_flag": null, "ph_age_s": 35,
  "ph_cal_points": 3, "ph_cal_max_points": 3, "ph_cal_age_days": 12, "ph_cal_due": false,
  "ec_value": 1.413, "ec_unit": "mS/cm", "ec_status": "good", "ec_flag": null, "ec_age_s": 34,
  "ec_cal_points": 0, "ec_cal_max_points": 2, "ec_cal_age_days": null, "ec_cal_due": false,
  "publishers": 1,
  "publisher_1_name": "seedypod", "publisher_1_state": "ok", "publisher_1_lag": 0
}
```

| Field | |
|---|---|
| `version`, `name`, `status`, `uptime_s`, `clock_synchronized` | As in [`/api/health`](#health) |
| `sensors` | The configured sensors' names, in the config's order, separated by spaces. Each has the five fields below under its name |
| `{sensor}_value`, `_unit`, `_status`, `_flag`, `_age_s` | As `value`, `unit`, `status`, `flag` and `age_s` in [`/api/readings`](#readings) |
| `{sensor}_cal_points` | Points the circuit held when it was last asked, which is what `calibrated` in [`/api/readings`](#readings) goes by: as the daemon starts, every ten minutes, and at every `GET` or `POST` under `/api/calibration`. `null` until it has answered once since the start. `ph` and `ec` only, like the three below |
| `{sensor}_cal_max_points` | 3 for pH, 2 for EC |
| `{sensor}_cal_age_days` | Days since the box last recorded a point, as `age_days` in [`/api/calibration`](#calibration) |
| `{sensor}_cal_due` | `true` once a pH calibration is 365 days old |
| `publishers` | How many are configured. Each has the three fields below, numbered from 1 in the config's order |
| `publisher_{n}_name`, `_state`, `_lag` | As `name`, `state` and `lag` in a [health](#health) publisher entry |

The calibration is the box's to change ([ADR 0005](adr/0005-readings-and-publishing.md)),
so the remembered point count only goes wrong if something else writes to a
circuit, and then for at most ten minutes.

## Update

The box updates itself: the page's Software card, under Settings, uses these
three routes. What happens behind them, and who is trusted with what, is
[ADR 0011](adr/0011-self-update.md). In short: the daemon has no privileges
and only leaves a request; a root helper downloads the official build for
the channel in the config's `[update]` section
([Configuration](configuration.md#update)), checks it, swaps it in, and puts
the previous build back if the new one doesn't answer `GET /api/health`.

Neither `POST` takes parameters, and a body is ignored. A request can't name
a channel, a version or a place to download from, so the most a caller can
cause is the configured channel's official build being installed.

### `GET /api/update`

```json
{
  "available": true,
  "current": {
    "version": "0.1.0",
    "commit": "3333333333333333333333333333333333333333",
    "build": "0.1.0+3333333"
  },
  "channel": "dev",
  "auto": false,
  "check_interval_h": 24,
  "latest": {
    "version": "0.1.0",
    "commit": "3333333333333333333333333333333333333333",
    "build": "0.1.0+3333333",
    "built": "2026-12-18T20:53:44Z",
    "checked": "2026-12-18T20:56:19Z"
  },
  "update_available": false,
  "check": {
    "running": false,
    "at": "2026-12-18T20:56:19Z",
    "error": null
  },
  "state": "idle",
  "running": false,
  "last": {
    "state": "done",
    "at": "2026-12-18T20:56:31Z",
    "channel": "dev",
    "from": {
      "version": "0.1.0",
      "commit": "2222222"
    },
    "to": {
      "version": "0.1.0",
      "commit": "3333333333333333333333333333333333333333"
    },
    "code": null,
    "message": "updated to 0.1.0+3333333"
  },
  "problem": null
}
```

| Field | |
|---|---|
| `available` | Whether this box can update itself: the helper is installed. `false` on a box installed before the helper existed, and on a development machine |
| `current` | The build answering: `version`, the full `commit` it was built from (`null` if the build doesn't know), and `build`, which is what `sensorsd --version` prints |
| `channel`, `auto`, `check_interval_h` | The config's `[update]` section |
| `latest` | The channel's newest build as of the last check that got through, with `built` (when CI built it) and `checked` (when the box saw it); `null` before the first one, and after the channel is changed |
| `update_available` | `latest` is a different commit from `current`. Different, not newer: the published build is the one to run |
| `check` | The last attempt to check: `running` while one is under way, `at`, and `error` when it didn't get through (no network, no build on the channel yet). A failed check keeps the `latest` it had |
| `state` | `idle`; `queued` (asked for, the helper hasn't begun); or the helper's step: `downloading`, `verifying`, `swapping`, `starting`, `health`, `rolling-back` |
| `running` | `state` isn't `idle` |
| `last` | The helper's account of the run in progress or the last one, or `null`: `state` (a step, or how it ended), `at`, `channel`, `from` and `to` (each a `version` and `commit`; `from`'s commit is the short one), `code` and `message` |
| `problem` | Something about the update machinery that needs a person, or `null` |

How a run ends, in `last.state`:

| `last.state` | |
|---|---|
| `done` | The new build is running and answered its health check |
| `refused` | Nothing on the box changed or restarted. `code` says why: `up_to_date`, `offline`, `no_release` (the channel has no build yet), `download`, `checksum` (a file doesn't match the release's manifest), `wrong_build`, `arch`, `not_installed`, `manifest`, `internal` |
| `rolled-back` | The new build was put in place and taken out again, and the previous one is running. `code` is `unhealthy` (it didn't answer within 90 s), `swap`, `interrupted`, or `manual` (`sudo sensorsd-update --rollback` on the box) |
| `rollback-failed` | The same, but the previous build isn't answering either; the box needs a look (`journalctl -u sensorsd`) |
| `interrupted` | The helper stopped reporting part-way for 15 minutes, as after a power cut |

While an update restarts `sensorsd`, these routes don't answer for a few
seconds; a rollback is a second restart. Keep asking: `state` returns to
`idle` and `last` says how it went. If `current.build` has changed, the page
you hold is the old build's and should be reloaded; the local page does that
by itself.

### `POST /api/update/check`

Leaves the request and answers `202` with the same body as
`GET /api/update`, where `check.running` is now `true`. The result shows
there within a few seconds: `latest` and `check.at` on success,
`check.error` otherwise. If the helper hasn't taken the request after two
minutes it is dropped.

### `POST /api/update/start`

Leaves the request and answers `202` with the same body, `state: "queued"`.
The helper checks the channel itself, so this works without a check first;
when there is nothing to install it ends as `refused` with `up_to_date`.

Both answer `409 busy` while an update is queued or running, and
`503 update_unavailable` on a box without the helper.

```sh
curl -X POST -H 'Content-Type: application/json' http://sensors.local/api/update/start
```

## The page's files

The page is static files built into the binary: `index.html`, a stylesheet,
one script per view (`app.js` for the shell and Readings, `calibrate.js`,
`settings.js`, `notify.js`, `update.js`, `backup.js`, `api.js`, with what they share in `util.js`), the charts
(`chart.js` lays a chart out, `chart-gl.js` and `chart-svg.js` draw it),
`logo.png`, `splash.png`, three font files and three.js, which draws the charts.
`logo.png` is the page's whole logo slot: the mark beside the wordmark (the
sidebar on a wide screen, the top line on a phone) and the tab icon all load
that one file, so replacing it replaces the logo everywhere; the
[SSH login banner](login-banner.md#the-logo)'s frames are made from it too,
by one command. `splash.png` is the same icon at 256 px for the loading
screen, which covers the page until the box's first answer (700 ms at
least, so it never only flickers): dots of light climb between the icon's
three layers, drawn by an inline SVG over the picture, and stand still under
reduced motion. A new logo needs both files replaced. There is
no build step, and nothing is fetched from anywhere but the box
([ADR 0004](adr/0004-software-stack.md)); what isn't ours is listed in
[Third-party material](third-party.md).

`/` and each `/assets/{file}` answer with the file's own `Content-Type`,
`X-Content-Type-Options: nosniff`, `Cache-Control: no-cache` and an `ETag`
made of the daemon's version and a hash of the file. A browser keeps its
copy and asks each time whether it still stands: a request whose
`If-None-Match` carries that tag gets `304` with no body, so after an
upgrade the new files are fetched once and an unchanged box sends them only
the first time. A path that isn't one of the files is `404 not_found`, as
JSON. The `Host` guard above applies to them as well.

`chart.js` turns a series into a list of marks in pixels (target band, line,
gap brackets, calibration spans, doubted readings as rings or edge arrows,
the light and pump lane under the axis, newest point, labels) and both
renderers draw
that list, so they can't differ in where anything goes. three.js and
`chart-gl.js` are fetched only when the Readings view is first shown and the
browser has WebGL. Without WebGL, if three.js can't be loaded, or when a
chart's WebGL context is lost, the same chart is drawn as SVG. All chart
text is HTML laid over the plot in both. Nothing animates in a loop: a chart
is drawn when its data, its size or the theme changes.

The Readings view asks `/api/readings` about once per reading interval, just
after the box is due to have read, and every five seconds while the box
doesn't answer; it says it has lost contact after two unanswered polls. It
asks nothing while the page is hidden. The thresholds it judges by (what
counts as a steady trend, how many readings a chart draws singly) are named
constants at the top of `util.js`.
