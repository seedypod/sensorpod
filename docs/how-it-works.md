---
type: "Explanation"
title: "How it works"
description: "The box from probe to chart on one page: the EZO circuits on I²C, the reading loop, quality and flags, the history database, the calibration watcher, publishers and the events pull, self-update, and what survives a power cut, with links to the decisions behind each."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T04:30:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/probes.rs", "title": "crates/sensorsd/src/probes.rs: the probes' one thread, quality and flags"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/sampler.rs", "title": "crates/sensorsd/src/sampler.rs: the reading loop"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/history.rs", "title": "crates/sensorsd/src/history.rs: the history database and its durability settings"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/live.rs", "title": "crates/sensorsd/src/api/live.rs: the watcher"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/events.rs", "title": "crates/sensorsd/src/events.rs: pulling events from other systems"}, {"resource": "./adr/0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "./adr/0007-what-the-page-is-told.md", "title": "ADR 0007: What the page is told"}, {"resource": "./adr/0008-watching-a-probe.md", "title": "ADR 0008: Watching a probe"}, {"resource": "./adr/0009-events-from-other-systems.md", "title": "ADR 0009: Events from other systems"}, {"resource": "./adr/0011-self-update.md", "title": "ADR 0011: Self-update from the local page"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/hardware/i3-interlink.md", "title": "i3 InterLink and isolation"}]
---

# How it works

The box is a Raspberry Pi running one program, `sensorsd`. It reads the
probes, keeps what it read, serves a page and an API on the network, and
optionally sends its readings elsewhere. It needs no other machine and no
internet to do the first three.

## Probes and circuits

Each probe plugs into an Atlas Scientific EZO circuit on the i3 InterLink
shield. The circuit does the measuring: it drives the probe, converts the
signal and holds the calibration. The Pi talks to the circuits over I²C,
each at its own address (pH 99, conductivity 100).

The pH and conductivity circuits sit in the shield's two electrically
isolated slots, because a conductivity probe puts a voltage into the water
that a pH probe would otherwise pick up
([i3 InterLink and isolation](https://github.com/seedypod/sensorpod/blob/dev/knowledge/hardware/i3-interlink.md),
[ADR 0003](adr/0003-hardware.md)).

Units are the box's own throughout: pH, mS/cm for conductivity, °C.

## The reading loop

Every interval (60 seconds unless changed) the box asks each circuit for
one reading. A read takes most of a second: the circuit is sent `R`, the
box waits, then collects the answer.

It can be asked to read every ten seconds for a while, when something is
happening to the tank: by seedypod while the pump runs and for ten minutes
after, or from the page
([ADR 0014](adr/0014-reading-faster-for-a-while.md)). Those readings are
kept and sent like any other, and the box goes back to its interval by
itself.

One thread owns the bus. Every command to a circuit, from the loop, the
calibration wizard or a backup, goes through it one at a time and in
order, so two things never talk to a circuit at once. The loop itself
never waits on the network, the page or a publisher
([ADR 0005](adr/0005-readings-and-publishing.md)).

A probe that doesn't answer is an error for that probe only; the others
are still read, and the box's health becomes `degraded` until it answers
again.

## Quality and flags

Each reading is stored with the time the probe was read and a quality:
`good`, or `suspect` with the first reason that holds
([ADR 0007](adr/0007-what-the-page-is-told.md)):

- `calibration`: the probe was watched or calibrated within the last five
  minutes, so it is probably in a buffer or in the air.
- `out_of_range`: the value is beyond what the probe measures.
- `uncompensated`: a temperature probe is configured and this read went
  without it.
- `clock_unset`: the box had not had the time from the network since it
  started. A Pi has no clock of its own.

In a hydroponic tank the box also tells a top-off from drift: a sudden
fall in conductivity is water going in. It says the water is settling,
reads every ten seconds until ten minutes of readings agree, and counts
the trend from there ([ADR 0015](adr/0015-top-offs.md)).

The box also decides, and tells the page, whether a circuit is calibrated,
where a reading sits against its target, and when it counts as stale
(older than three intervals). The page only presents those.

## History

Readings go into a SQLite database on the SD card,
`/var/lib/sensorsd/history.db`, kept for 365 days by default at full
resolution. The same database holds the calibration log, the record of
when the interval changed, each circuit's calibration snapshots, the
top-offs the box has noticed, and how far each publisher has got.

The charts read it two ways: reading by reading for a short span, and as
buckets (average, lowest, highest) for a long one.

## Calibration and the watcher

Calibration points are stored on the circuits. The box sends the command
and records what it did; it holds no calibration maths of its own.

A person calibrating wants a fresh value every second, not every minute.
So while the wizard is on a step the box runs a *watcher*: one task that
reads that one probe back to back and keeps the last thirty seconds, and
every page that asks is answered from what it holds
([ADR 0008](adr/0008-watching-a-probe.md)). The regular loop still runs,
at most one read late. The watcher stops five seconds after the last
page stops asking. What it reads is never stored or published; the
readings the loop stores meanwhile are flagged `calibration`.

After each point the circuit confirms, the box reads the circuit's whole
calibration back out and keeps it as a snapshot
([ADR 0013](adr/0013-calibration-snapshots.md)), and it does the same
before anything that would wipe one.

## Publishers

A publisher sends readings to another system; seedypod is the first
([Connecting to seedypod](seedypod.md)). Each publisher keeps its own
place in the history. It sends what is new, oldest first, in batches; if
the other end is down it backs off and tries again, and when it returns
it catches up from where it stopped. Nothing is lost short of the
history's retention, and late readings carry the time they were taken.

Only `good` readings are sent to seedypod. With no publisher configured
the box does everything else just the same.

Anything that would rather ask than be told can use the
[Local API](api.md) on the LAN instead.

## Notifications

Given a webhook, the box sends word to a Slack channel, a Discord channel
or any address that takes JSON: when it notices a top-off, when the
top-off has settled with what to do about the water, and once a day a
summary of the last 24 hours
([ADR 0016](adr/0016-advice-and-slack.md)). The webhook is chosen on the
page's Settings and kept beside the history. It is the one thing the box
sends beyond the LAN, and only when set up. A message that isn't taken is
dropped after three tries; reading goes on regardless.

## Events from other systems

The box knows nothing about lights or pumps. A system that does can serve
them as intervals, and the box pulls them when a chart asks, caches each
answer for a minute, and serves them on its own API for the page to shade
behind the charts ([ADR 0009](adr/0009-events-from-other-systems.md)).
The page never contacts the other system, so its address and token stay
on the box. A source that is down costs the shading and nothing else.

## The page

The page is static files built into the `sensorsd` binary: nothing is
fetched from the internet, so it works on a network with no way out. It
only uses the API documented in [Local API](api.md);
[Using the page](using-the-page.md) is the tour.

## Updates

`sensorsd` runs as an unprivileged user and can't replace itself. When
asked from the page it leaves a request; a small root helper, started by
systemd, downloads the configured channel's official build, checks every
file against the release's manifest, swaps it in and restarts the
service. If the new build doesn't answer its health check, the helper
puts the previous one back ([ADR 0011](adr/0011-self-update.md)). An
update interrupts reading for a few seconds.

## What survives a power cut

| | |
|---|---|
| Calibration | Kept. It is on the circuits, which hold it without power |
| History | Kept, except possibly the last few seconds of readings. The database is never left half-written |
| The calibration log | Kept; each entry is written through to the card before the step is reported done |
| Settings changed from the page | Kept, in `settings.toml` beside the history; the webhook for notifications in `notify.toml` there |
| What publishers still owe | Kept: each publisher's place is in the database, and it catches up after the restart |
| The clock | Lost until the network gives the time again. Readings taken before then are flagged `clock_unset` |
| The watcher, an open wizard | Gone. Points already saved are on the circuit; open the wizard again and go straight to the next point |

The service starts by itself when power returns. On the first box a
reboot in the middle of a calibration evening lost none of the stored
points.
