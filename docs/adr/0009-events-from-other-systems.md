---
type: "Decision record"
title: "ADR 0009: Events from other systems, pulled for the charts"
description: "The box pulls intervals (grow light on, pump running) from configured sources that serve the agreed GET /api/events, merges them and serves the same shape on its own API for the charts to shade; a source that is down costs the shading and nothing else."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T21:40:00+00:00"}
sources: [{"resource": "./0001-new-repository.md", "title": "ADR 0001: a standalone repository, seedypod is one consumer"}, {"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/events.rs", "title": "crates/sensorsd/src/events.rs: sources, cache, checks"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/events.rs", "title": "crates/sensorsd/src/api/events.rs: the box's endpoint"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod core ADR 0033: external sources and their bearer tokens"}, {"resource": "../api.md", "title": "Local API"}, {"resource": "../configuration.md", "title": "Configuration"}]
---

# ADR 0009: Events from other systems, pulled for the charts

**Status:** Proposed
**Date:** 2026-12-18

## Context

A pH line that dips every two hours means little until you can see that the
pump ran every two hours. The box doesn't dose, light or pump anything
(AGENTS.md: sensors only), so it can't know. seedypod core does. The owner
wants the box's charts to show when the grow light was on and when the pump
ran.

Two rules already stand: reading never waits on anything else, and the box
is its own product, with seedypod one consumer among possible others.

## Decision

**A contract, pulled by the consumer** (agreed with core on 2026-12-18 and
recorded there too). A system that knows what happened serves:

```
GET /api/events?from=<RFC 3339>&to=<RFC 3339>&kinds=light,pump
Authorization: Bearer <token>

200 {"from": …, "to": …, "kinds": ["light", "pump"],
     "events": [{"kind": "light", "start": …, "end": … | null, "level": 0.8, "label": "…"}],
     "truncated": false}
```

An event is an interval overlapping `[from, to)`, with its own bounds (the
client clips), `end: null` while it is still going, an optional `level`
from 0 to 1 and an optional short `label`. Events of one kind don't overlap
and are sorted by `start`, then `kind`. Kinds now: `light`, `pump`; clients
ignore kinds they don't know. Plain REST and JSON.

**On the box:**

1. **Sources are configuration**: `[[events]]` blocks with `name`, `url`,
   `token` and optional `kinds`, beside the publishers. They are in the
   config file only; the page can't add or change one (ADR 0010 has the
   reasoning: a writable URL plus a token is a way to send that token
   somewhere).
2. **The daemon fetches; the browser never does.** The page asks the box,
   `GET /api/events` with `from`/`to` or `last`, and gets the same shape,
   merged across sources. The other system's address and token stay on the
   box.
3. **Only when a chart asks**, and sparingly: each source's last answer is
   reused for 60 seconds for any span inside it, one request at a time goes
   to a source, and never two within 2 seconds, whoever asks and however
   often. The box's endpoint needs no login, so it must not be a lever for
   making the box hammer another machine.
4. **A source that is down is not an error.** The reply is `200` with
   whatever the other sources had; an answer up to an hour old stands in if
   it covers the whole span, and otherwise there is no shading. The reason
   is in `/api/health` under `events`, and on the Settings view. It never
   makes the box `degraded`.
5. **Fetching runs on the API's tasks**, with its own HTTP client and
   timeouts (3 s to connect, 6 s in all). It shares nothing with the probes,
   the bus or the reading loop.
6. **What a source sends is checked** before it is served and drawn: at
   most 5000 events and 2 MB, kinds that are plain identifiers, levels
   clamped to 0..1, labels cut to 80 characters, nothing that ends before it
   starts.

**On the chart:** the light is a full-height tint behind everything, its
strength following `level`; the pump is a thin strip along the baseline.
Intervals narrower than a pixel and a half are drawn that wide, and
neighbours that would then touch are drawn as one, so thirty days of pump
runs stay legible. A legend appears under a chart only when it has
something to explain.

**Amended 2026-12-18: the events moved to a lane under the axis.** Inside
the plot the light's tint and the pump's strip competed with the target
band, most of all in an hour that also held a calibration. They are now
drawn in a 10 px lane under the baseline, present only when there are
events: a faint bar while the light was on, a block for each pump run. The
merging of narrow intervals is unchanged, and the legend is one row under
all the charts.

## Consequences

- With no `[[events]]` configured nothing changes: no requests, no legend.
- The box depends on a contract, not on seedypod: anything that serves it
  can be a source, and several can be merged.
- The token for a seedypod event source is the same per-source token its
  publisher uses; it travels in the clear on plain HTTP, as the publisher's
  does.
- Events are not stored on the box. A chart of last month shows what the
  source says now about last month.
- Until core's side merges, this is tested against a stand-in that speaks
  the contract; the first real test is against core.
