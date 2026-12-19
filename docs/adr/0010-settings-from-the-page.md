---
type: "Decision record"
title: "ADR 0010: Settings changed from the page"
description: "The page may change the box's name, reading interval and target ranges; they are kept in a daemon-owned overrides file laid over the root-owned config, versioned against both, applied live. Publishers and event sources stay file-only because a writable URL beside a token is a way to send the token away. Writes are refused from other origins."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T22:10:00+00:00"}
sources: [{"resource": "./0004-software-stack.md", "title": "ADR 0004: Software stack; the static page and the service's one capability"}, {"resource": "./0007-what-the-page-is-told.md", "title": "ADR 0007: What the box says about a reading (targets, the interval over time)"}, {"resource": "./0009-events-from-other-systems.md", "title": "ADR 0009: Events from other systems"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/settings.rs", "title": "crates/sensorsd/src/settings.rs: overrides, versions, validation"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/settings.rs", "title": "crates/sensorsd/src/api/settings.rs: GET and PUT /api/settings"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/mod.rs", "title": "crates/sensorsd/src/api/mod.rs: the Host, Origin and content-type guards"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/sensorsd.service", "title": "packaging/sensorsd.service: the unprivileged user and what it may write"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/install", "title": "scripts/install: the config file is root's and is never overwritten"}, {"resource": "../api.md", "title": "Local API"}, {"resource": "../configuration.md", "title": "Configuration"}]
---

# ADR 0010: Settings changed from the page

**Status:** Proposed
**Date:** 2026-12-18

## Context

The implementation doc turns Settings into "a form over the same config
file": name, reading interval, target ranges and publishers, saved with one
PUT, with a stale save rejected. It was written without sight of how the box
is installed:

- The daemon runs as the unprivileged `sensorsd` user in a sandbox that can
  write only under `/var/lib/sensorsd`.
- `/etc/sensorsd/config.toml` is `0640 root:sensorsd`. The installer writes
  it once and never again: it is the owner's file, comments and all.
- The page has no login. Anyone on the LAN can use it, and so can a web page
  from anywhere that is open in a browser on the LAN, unless the box stops
  it. A publisher is a URL the daemon posts every reading to, with a token.

## Decision

### What the page may change

**The name, the reading interval, and each probe's target range.** Nothing
else. Probes, history, where the API listens, the display, publishers and
event sources stay in the config file and are shown on the page as "file
only".

**Publishers and event sources are not editable from the page** in this
iteration, not even their on/off state. Going through what a LAN peer or a
hostile page could do with each field:

| Field | Worst case if writable without a login |
|---|---|
| Name | Text on the page. Capped at 40 characters, no control characters, only ever put on the page as text |
| Interval | Four fixed choices, 30 s to 15 min. The box reads more or less often; it can't be made to stop or to thrash the card |
| Targets | The band and the verdict. Someone can make the page say "fine" when it isn't, on a page they could equally recalibrate from. Nothing recorded or published changes |
| A publisher's or source's `url` | The daemon sends that publisher's bearer token to an address of the attacker's choosing in its next request, and every reading after it. It can also be pointed at any host and port the box can reach |
| A new publisher | The daemon posts the box's readings anywhere, for as long as nobody looks |
| On/off | Readings silently stop reaching seedypod |

The first three are bounded and visible. The last three move a secret or the
data off the box, and the owner said they would rather have fewer editable
fields than a hole. If publishers become editable later it should be with a
credential the page asks for, and with tokens that can be set but never read
back.

**Tokens are never in any response.** `GET /api/settings` lists publishers
and event sources by name, kind and url. The token type has no way to be
serialised.

### Where a change is kept

**In a file of the daemon's own, laid over the config file**:
`settings.toml` beside the history (`/var/lib/sensorsd/settings.toml`),
holding only what was changed from the page. At start it is read after the
config file, and each value in it takes the place of the config file's.

The alternative, making the config file writable by the daemon, was turned
down: the daemon would have to rewrite a file a person edits (losing or
mangling comments), a bug or a hostile request would then have the tokens'
file within reach of a write, and the sandbox would need a second writable
path.

- Setting a value to what the config file says, or sending `null` for it,
  removes the override. The page says which settings were set from it and
  offers "Use the file's".
- An override that no longer passes validation (a hand edit, a floor that
  rose because a probe was added) is dropped with a warning in the log. The
  overrides file can never stop the daemon from starting; only the config
  file can.
- The file is written whole, synced and renamed into place, and has no
  secrets in it.

### Versions: a stale save is refused

`GET /api/settings` carries a `version`: a digest of the config file as
loaded, the config file as it is on disk now, and the overrides. A `PUT`
must send the version it was made against. If another tab has saved, or the
config file has been edited by hand since the page loaded, the versions
differ: the answer is `409 stale` with the settings as they now are, and
nothing is written. When the config file on disk differs from the one the
daemon loaded, the reply also says `restart_pending`, and the page shows
that the file's changes wait for a restart.

### What applies when

All three apply at once, without a restart.

- **Name and targets** are read through the settings wherever they are
  used.
- **The interval** is followed by the reading loop, the API (and so the
  stale threshold, three intervals), the publishers' batches and the
  display. When it changes the loop's schedule starts over: the next round
  is one new interval from the change. The change is noted in the history
  (ADR 0007), so charts judge gaps in old readings by the spacing they were
  taken at. Stored readings are untouched.

Hand edits to the config file still need a restart, as before.

### Who may write

The API's guards are widened from "every POST" to every request that isn't
a plain read:

- **Host allow-list** (unchanged): the request must name the box.
- **JSON content type** on every write, `PUT` included. A browser can't
  send it cross-origin without a preflight, and the box grants none.
- **Origin**: a write that says where it comes from must come from the box
  itself. `Origin` must name the same host as `Host`, and `Sec-Fetch-Site`,
  when sent, must be `same-origin` or `none`; otherwise `403 cross_origin`.
  A request with neither header is a program, not a page, and the LAN is
  trusted with those.

None of this stops a person or a program on the LAN. That remains the
box's stated trust model.

## Consequences

- Two files decide what the box does. `sensorsd` logs at start which
  settings come from the page, and the page shows it per setting; the
  configuration reference documents the order.
- An owner who edits `interval_s` in the config file while an override
  exists sees no change until the override is cleared. The page says where
  each value comes from to make that findable.
- The doc's publisher editing (add, remove, on/off) is not built. Publisher
  states are shown, read-only.
- Removing `/var/lib/sensorsd/settings.toml` returns the box to its config
  file.
