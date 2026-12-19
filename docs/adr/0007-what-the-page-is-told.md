---
type: "Decision record"
title: "ADR 0007: What the box says about a reading"
description: "Status, the reason a reading is suspect, whether a probe is calibrated, its target range and the reading interval over time are all decided on the box and served by its API, so the page, the display and every consumer agree."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T21:00:00+00:00"}
sources: [{"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "../api.md", "title": "Local API"}, {"resource": "../configuration.md", "title": "Configuration"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ph.md", "title": "pH calibration: one, two or three points are all valid calibrations"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ec.md", "title": "EC calibration: what Cal,? reports"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/probes.rs", "title": "crates/sensorsd/src/probes.rs: when a reading is suspect"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/history.rs", "title": "crates/sensorsd/src/history.rs: the flag column and the intervals table"}]
---

# ADR 0007: What the box says about a reading

**Status:** Proposed
**Date:** 2026-12-18

## Context

The rebuilt page opens with a verdict ("The water is fine", "Can't vouch for
the pH", "pH is above target") and draws a target band, hollow points for
readings it doubts and brackets over gaps. The implementation doc it is built
from was written without sight of the code and asks for six things the API
"may not carry". It also sets one rule: status is decided on the box, so the
page, the API and every publisher agree.

What the box already had: a `status` per probe (`good`, `suspect`, `stale`,
`error`, `waiting`), a `quality` on every stored reading, and readings marked
`suspect` for five minutes after a person reads or calibrates a probe on its
own (`HANDLED_FOR`), which the seedypod publisher doesn't send. (Since
2026-12-18 that mark lasts for the calibration session and no longer; see
ADR 0008's amendment.)

## Decision

Keep the endpoints and field names; add fields. Nothing that existed changes
meaning.

1. **A suspect reading says why.** `flag` on a reading is the first that
   holds of `calibration` (the probe was being handled), `out_of_range`,
   `uncompensated`, `clock_unset`; `null` on a good reading. It is decided
   where quality already is, in the probe round, and stored beside the
   reading in a new nullable `flag` column (history schema 2). "Taken during
   calibration" is therefore recorded on the reading itself, not worked out
   later from the calibration log: the log says when a point was *stored*,
   not when the probe left the water.
2. **Readings taken during calibration stay `suspect`**, as before. They are
   kept, drawn apart from the line, left out of the statistics, and not
   published to seedypod.
3. **Calibrated means at least one point on the circuit.** `calibrated` on a
   reading is `points > 0` from the circuit's own `Cal,?`. Atlas counts one
   or two pH points as valid, narrower calibrations, and an EC circuit
   reports `0` until the solution points take effect (dry and low alone
   change nothing), so the circuit's answer is the honest one for both. A
   partial calibration is calibrated for the verdict; the Calibration view
   still says how many points there are. The box asks its circuits at start
   and every ten minutes and after every calibration step, and remembers the
   answer, so `/api/readings` never touches the bus. `null` until first
   asked. Being uncalibrated does not make a reading `suspect` and does not
   stop it being published: the value is what the circuit said.
4. **Targets are configuration**, a low and high per probe under
   `[targets]`, defaulting to a leafy hydroponic reservoir: pH 5.5 to 6.5,
   EC 1.0 to 2.0 mS/cm, water 18 to 24 °C. The API gives each reading its
   `target` and its `position` (`below`, `within`, `above`). A target changes
   the band and the verdict only; nothing recorded or published depends on
   it.
5. **The interval over time.** A chart calls a hole a gap when two readings
   are more than three intervals apart, and the interval can change. The box
   notes its interval in the history at start and on each change (a row per
   change, never pruned), and history replies carry `intervals` for their
   span, so old readings are judged by the spacing they were taken at.
6. **Statistics leave out suspect readings.** Buckets gain `good_mean`,
   `good_min`, `good_max` (over `good` readings only) beside the existing
   `mean`, `min`, `max`, which still cover everything.
7. **A name.** `name` in the config is what the owner calls the box; it is
   in `/api/readings` and `/api/health`. The product name on the page stays
   "sensorpod".

The existing status words stay: the doc's "failing" is `error`.

## Consequences

- The page computes only what the doc leaves to it: the trend, where the
  gaps are (from `intervals`), and min/avg/max over what it is showing.
- A history written by this version can't be opened by an older `sensorsd`
  (schema 2); downgrading means restoring or removing the history file.
- Old rows have no flag: a suspect reading from before this change shows as
  doubted without a reason.
- `calibrated` can be up to ten minutes behind a circuit that was swapped or
  calibrated with other software.
- The default targets suit lettuce and herbs. Fruiting crops want a higher
  EC; the owner sets that in the config (and from the page once Settings can
  write, ADR 0010).
