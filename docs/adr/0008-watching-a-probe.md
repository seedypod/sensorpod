---
type: "Decision record"
title: "ADR 0008: Watching a probe during calibration"
description: "The calibration wizard's once-a-second live reading comes from one watcher task on the box that reads the probe back to back and answers every request from memory; the calibration record keeps each point's solution and the reading it was saved on."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T21:30:00+00:00"}
sources: [{"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "./0007-what-the-page-is-told.md", "title": "ADR 0007: What the box says about a reading"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/live.rs", "title": "crates/sensorsd/src/api/live.rs: the watcher"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/probes.rs", "title": "crates/sensorsd/src/probes.rs: one thread owns the bus; HANDLED_FOR"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/references/ezo-i2c-protocol.md", "title": "EZO I²C protocol: a read is a 900 ms wait (pH) or 600 ms (EC)"}, {"resource": "../api.md", "title": "Local API"}]
---

# ADR 0008: Watching a probe during calibration

**Status:** Proposed
**Date:** 2026-12-18

## Context

The rebuilt wizard decides by itself when a reading has settled: it wants a
value about once a second, keeps thirty seconds of them, and lets a point be
saved only while the last ten agree. One pH read is a 900 ms wait on the
circuit and an EC read 600 ms, the bus has one owner (a thread that runs
each command start to finish), and the reading loop's round must never be
kept waiting for long (AGENTS.md). The page had been calling
`POST /api/readings/{sensor}/read`, one read per request: two phones open on
the wizard meant two streams of reads, and a poll that arrived late lost its
sample.

## Decision

**The box watches; the page looks.** `POST /api/readings/{sensor}/live`
starts a watcher for that probe if none is running and answers at once with
the samples the watcher holds (up to thirty seconds, each with the time the
probe was read). The request itself never touches the bus.

- **One reader on the bus.** The watcher queues its next read only when the
  last has answered. Commands run in the order they were queued, so a round
  of readings waits behind at most one live read. The watcher never runs
  ahead of anything.
- **One watcher, one probe.** Asking to watch another probe ends the first.
  Any number of pages polling share it.
- **It gives way to a calibration step**, which holds the API's turn on the
  bus; the watcher only tries for that turn.
- **It stops five seconds after the last request.** A closed tab or a
  sleeping phone costs nothing.
- **Samples are never stored or published.** A live read already marks the
  probe as handled, so the rounds stored meanwhile (and, as first built,
  for five minutes after; see the amendment below) are `suspect` with `flag: "calibration"` (ADR 0007). That is where
  "taken during calibration" is recorded.
- **It is a `POST`**, although it reads. Watching has an effect (readings
  are marked as doubted and kept from seedypod), and a `GET` could be sent
  by any web page open on the LAN, as an image address for instance. A
  `POST` must carry the JSON content type, which a browser only sends
  cross-origin after a preflight the box never grants.

**The steady rule runs in the page**, on the box's samples and their own
timestamps: highest minus lowest over the last ten seconds under 0.02 pH, or
under 1 % of the reading for conductivity. The thresholds, the two-minute
give-up and the "right cup?" distances are named constants in `util.js`.
A point is always saved by a tap, never by itself.

**Amended 2026-12-18: a moving reading can be saved by asking.** On the
first calibration of the real probes the pH reading in the 4.00 buffer kept
moving by about 0.04, twice the threshold, and the point couldn't be stored
from the page at all. Once ten seconds have been watched and the reading
isn't steady, the step offers "Save anyway…", which names the spread and
the threshold and asks again before storing. The save button itself still
works only on a steady reading. The trace draws the threshold as two dashed
lines over the ten seconds it judges, so a person can see how far off steady
the reading is. The box never enforced the rule: `POST
/api/calibration/{sensor}/{point}` stores a point whenever it is asked.

**Amended 2026-12-18: the wizard can open on a later point.** It always
began at the first step, and saving pH 7.00 clears the other two, so a
wizard closed after one point (a reload, an update) left no way to store the
next without redoing the first. The introduction now lists each later point
the box's order rules would accept at that moment (pH: any point on the
circuit; conductivity: the step before is in the record), and opens on the
one chosen. From there the steps carry on as before.

**The record.** Each calibration event now keeps the solution's value and
the reading the probe gave just before the point was stored (history schema
3). The reading is the watcher's newest sample, if fresher than five
seconds; no extra command goes to the circuit for it, and a point stored
without a watch has none. The API derives from the log the calibration in
force, point by point (`record`), and when each earlier one was begun
(`earlier`).

`POST /api/readings/{sensor}/read` stays for callers that want one reading.

**Amended 2026-12-18: the doubt lasts for the session, not for five minutes
after it.** Readings were `suspect` for a flat five minutes after the last
live read or calibration step. On the first real calibration that kept the
box saying "taken while calibrating" well after the probes were back in the
tank, and an abandoned wizard and a finished one looked the same. Now a
reading is flagged `calibration` only while a session is open:

- A session opens with the first live read or calibration step of a probe.
- It closes when the page says so: `POST /api/calibration/{sensor}/done`,
  which the wizard sends when the last point is saved and on Cancel,
  "Finish later" and Done. That ends the watch of the probe too, and the
  next round's reading is trusted.
- If the page never says so (it was closed, the phone slept), the session
  closes two minutes after the box's last look at the probe
  (`HANDLED_FOR`, was five minutes).

What this gives up: the five minutes covered rinsing the probe and putting
it back. A probe still in its last buffer when the session closes is read
as trusted, and that reading goes to seedypod. The wizard's last screen says
to put the probe back now.

## Consequences

- While a wizard step is open the bus is busy almost continuously with one
  probe. The round still runs every interval; it is at most one read late.
- The first poll of a step returns no samples; the wizard shows "Settling"
  for at least ten seconds whatever the probe does.
- A hostile program on the LAN can keep a watch open and so keep a probe's
  readings doubted. It could already calibrate or clear the probe; nothing
  here stops a LAN peer (see the trust statement in the API reference).
- A history written by this version is schema 3.
