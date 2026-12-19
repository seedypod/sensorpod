---
type: "Decision record"
title: "ADR 0015: A sudden fall in conductivity is a top-off, not drift"
description: "In a hydroponic tank the box reads a step down in conductivity as water going in: it says the water is settling instead of reporting a trend, reads fast while it mixes, counts the trend from where it settled, and keeps each top-off in its history. The rule, its thresholds, and what turns it off."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T07:00:00+00:00"}
sources: [{"resource": "./0007-what-the-page-is-told.md", "title": "ADR 0007: What the box says about a reading"}, {"resource": "./0014-reading-faster-for-a-while.md", "title": "ADR 0014: Reading faster for a while, when asked"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/water.rs", "title": "crates/sensorsd/src/water.rs: the rule, its thresholds and the watch"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/history.rs", "title": "crates/sensorsd/src/history.rs: the top_offs table (schema 5)"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/app.js", "title": "crates/sensorsd/assets/app.js: the verdict and the trend around a top-off"}]
---

# ADR 0015: A sudden fall in conductivity is a top-off, not drift

**Status:** Proposed
**Date:** 2026-12-18

## Context

On the first box, a tank that had read pH 7.8 and 3.07 mS/cm was topped
off with plain water at 10:05. The next reading was pH 7.2 and 2.50. The
page said "Both probes are above target … Down 0.57 over the last hour",
in the same words and the same warning it uses for water drifting off
target.

That is the wrong reading of it twice over. The fall was one step, not an
hour's trend, and it was the owner's own doing. And the reading right after
a top-off is not yet the tank's: the added water hasn't mixed, so anything
the page says about targets invites an adjustment that will have to be
undone twenty minutes later.

Plants take nutrients up over days. Nothing but adding water lowers a
tank's conductivity by a tenth in a minute.

## Decision

1. **The rule is on the box**, as every judgement of a reading is
   ([ADR 0007](0007-what-the-page-is-told.md)), and the page presents it.
2. **Only for hydroponics.** A new config key, `usage`, says what the
   probes sit in: `hydroponics` (the default, as the default targets
   already are) or `other`. With `other`, or with no conductivity probe,
   nothing here runs. A step down in a pool or an aquarium means something
   else, and the box shouldn't guess.
3. **Detecting.** Only readings the box stands by count. The newest
   conductivity is compared with a baseline: the median of the last five
   readings before it that are between 90 seconds and 20 minutes older. A
   fall of at least 8 % of the baseline, and at least 0.1 mS/cm, is a
   top-off. The 90 seconds keep the baseline clear of a pour that takes a
   few readings to show when the box is reading fast. Two things that look
   the same are ruled out: a reading under 0.05 mS/cm (the probe is out of
   the water), and a calibration since the baseline (the scale moved, not
   the water).
4. **Settling.** The water has settled when ten minutes have passed and
   the last ten minutes of conductivity span less than 2 % of their median,
   or 0.03 mS/cm if that is more. More water during the wait is the same
   top-off. After 45 minutes the box stops waiting and records no resting
   level.
5. **Reading fast meanwhile.** On detecting one the box asks itself for
   fast readings ([ADR 0014](0014-reading-faster-for-a-while.md)) under
   the reason `top_off`, and ends them when the water has settled.
6. **What is said.** `/api/readings` carries `top_off` for a day: when,
   the levels before, `state` (`settling` or `settled`), and when and
   where it settled. While it settles the page's verdict is "Top-off
   detected, waiting for it to settle" in place of any verdict about
   targets, and each card's trend reads "Settling after a top-off". A
   reading the page can't vouch for (not answering, stale, uncalibrated,
   doubted) still comes first. For an hour afterwards the trend counts
   from where the water settled: "Steady since the top-off".
7. **Kept.** Each top-off is a row in the history (schema 5, `top_offs`),
   so a restart in the middle of one carries on, and one that has settled
   is not found again. Clearing the conductivity readings clears them.

## Consequences

- A top-off too small to move conductivity by 8 % goes unnoticed, and the
  trend treats it as before. The thresholds are a first proposal from one
  tank and one top-off.
- Nutrients going in raise conductivity and are not detected; nor is pH
  Up or Down, which moves pH alone. The same shape of rule would cover
  them.
- A tank drained and refilled reads as one large top-off.
- The charts don't mark a top-off: the step is plain on the line.
- seedypod detects the same thing from the readings it is sent, by the
  same rule; the two don't tell each other.
