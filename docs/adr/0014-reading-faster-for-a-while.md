---
type: "Decision record"
title: "ADR 0014: Reading faster for a while, when asked"
description: "Whoever knows something is happening to the tank (seedypod when the pump runs, the box itself after a top-off, a person at the page) can ask the box to read every ten seconds until a time they name; the readings are ordinary ones, stored, charted and published, and the box goes back to its interval by itself."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T06:40:00+00:00"}
sources: [{"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "./0008-watching-a-probe.md", "title": "ADR 0008: Watching a probe during calibration"}, {"resource": "./0009-events-from-other-systems.md", "title": "ADR 0009: Events from other systems, pulled for the charts"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/boost.rs", "title": "crates/sensorsd/src/boost.rs: the requests, their reasons and the period the loop follows"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/boost.rs", "title": "crates/sensorsd/src/api/boost.rs: GET and POST /api/boost"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/publish/seedypod.rs", "title": "crates/sensorsd/src/publish/seedypod.rs: boost_port in the batch"}]
---

# ADR 0014: Reading faster for a while, when asked

**Status:** Proposed
**Date:** 2026-12-18

## Context

The box reads once a minute. Water drifts over hours, so a minute is
plenty, and a pump run measured on the first box moved conductivity by
under one percent.

The first top-off on that box showed where a minute falls short. Plain
water went into the tank at 10:05: conductivity fell from 3.07 to 2.50 mS/cm
and pH from 7.8 to 7.2 between one reading and the next, and for the next
twenty minutes, while the pump mixed the tank, the page had a handful of
points to show whether the water had settled. The person at the tank was
waiting on exactly that.

The box can't know when to look closer: it doesn't pump or dose
(AGENTS.md: sensors only). seedypod knows when the pump runs. The watcher
of [ADR 0008](0008-watching-a-probe.md) reads one probe every second, but
stores nothing and flags the regular readings as doubted, which is right
for a probe in a buffer and wrong for water in the tank.

## Decision

1. **A request, with a reason and an end.** `POST /api/boost` with
   `{"reason": "pump", "for_s": 900}` has the box read every 10 seconds for
   the next `for_s` seconds, an hour at most. Both fields may be left out:
   the reason is then `manual` and the time ten minutes.
2. **Each reason has its own end.** A request replaces the earlier one with
   the same reason and leaves the others alone; `for_s: 0` ends that
   reason. The box reads fast while any reason holds. So seedypod can say
   "the pump started, 15 minutes", then "it stopped, 10 more", without
   cutting short what a top-off or a person asked for. Eight reasons at
   most.
3. **Fast readings are ordinary readings.** The reading loop follows one
   period: the interval, or 10 seconds while a reason holds. Everything
   after the loop is unchanged, so the readings are stored, charted and
   published like any other. Ten minutes of them is 120 rows where there
   would have been 20. Never faster than a round of the box's probes
   takes, and never slower than the interval already is.
4. **The box goes back by itself.** Nothing has to say stop, so a
   requester that goes away costs at most an hour of fast readings.
   Requests aren't kept across a restart.
5. **What is reported.** `/api/readings` gives `interval_s` as readings are
   due now, so the page asks at the right pace, and `boost` with the
   reasons and their ends. `stale_after_s` stays three regular intervals.
   `/api/health` keeps the regular `interval_s` and carries the same
   `boost`.
6. **Pushed, not pulled.** Events for the charts are pulled
   ([ADR 0009](0009-events-from-other-systems.md)) because a chart can
   wait a minute. This can't: a pump run is over in minutes, and polling
   seedypod every few seconds over a lossy link to catch one would cost far
   more than being told. The message is a hint; nothing depends on it
   arriving.
7. **How seedypod finds the box.** The seedypod publisher adds
   `"boost_port"` to `source` in each batch: the port the box's API listens
   on. seedypod tells the address the batch came from, on that port (core
   ADR 0035). No address is configured on either side.
8. **From the page.** A "Read faster" control beside the countdown asks for
   ten minutes as `manual`, and ends them.

**Amended 2026-12-18: the control is a button named Live.** The text link
beside the countdown went unseen on the first box. It is now a button
beside the time ranges, lit with the time it ends whenever the box is
reading fast, whoever asked.

## Consequences

- The API has no login, so anyone on the LAN can have the box read fast,
  an hour at a time. That costs card writes and nothing else: 360 rows an
  hour per probe against 60. It is the same trust as the rest of the API.
- Readings arrive at seedypod in the publisher's usual batches, so its
  chart fills in a minute at a time with ten-second points.
- The history's `intervals` record is unchanged by a request: the charts
  use it to tell a gap from readings that are simply further apart, and
  readings closer together are never a gap.
- The display and what counts as stale go by the regular interval.
