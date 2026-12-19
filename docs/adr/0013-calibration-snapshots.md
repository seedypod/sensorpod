---
type: "Decision record"
title: "ADR 0013: The box keeps each circuit's calibration as it changes"
description: "After every calibration point, and before a clear, a new first point or a restore replaces what a circuit holds, the box exports the circuit's calibration and keeps it in its history. The page lists these earlier states under each probe and can put one back, by the same path a backup's calibration takes."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T03:45:00+00:00"}
sources: [{"resource": "0012-backup.md", "title": "ADR 0012: A backup of the settings and the calibration"}, {"resource": "0008-watching-a-probe.md", "title": "ADR 0008: Watching a probe during calibration"}, {"resource": "0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/snapshots.rs", "title": "crates/sensorsd/src/api/snapshots.rs: when a snapshot is taken, the list and the restore"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/history.rs", "title": "crates/sensorsd/src/history.rs: the calibration_snapshots table (schema 4)"}]
---

# ADR 0013: The box keeps each circuit's calibration as it changes

**Status:** Proposed
**Date:** 2026-12-18

## Context

A calibration lives on its EZO circuit and nowhere else (ADR 0005). The
backup of ADR 0012 takes it off the box, but only when someone thinks to
download one, and the moments a calibration is lost are the ones nobody
planned: a tap on Clear, a pH 7.00 point saved again (it clears the other
two), a point saved in the wrong cup, a restore of the wrong file. On the
first calibration of the real probes all three pH points and all three
conductivity points went in over an hour; one wrong tap would have taken
that hour with it.

The box already has what it needs to undo these: the circuits' `Export`
and `Import` (ADR 0012), and a history database on its own card.

## Decision

**The box keeps a snapshot of a circuit's calibration whenever it changes,
by itself.** A snapshot is the circuit's export strings, its point count,
how it named itself, and the box's record of the points in force (which
solution, what the probe read, when), stored in a `calibration_snapshots`
table in the history (schema 4).

- **After every point the circuit confirms**, so the newest snapshot is
  what the circuit holds.
- **Before whatever replaces a calibration**: a `clear`, a pH `mid`, an EC
  `dry`, and any restore. In the ordinary run this finds the newest
  snapshot already says the same and stores nothing. It is there for a
  circuit calibrated somewhere else, and for a point whose "after" snapshot
  failed.
- **After a restore**, as `restored`.
- **A circuit with no points isn't kept**, and nothing is exported to find
  that out: the count is already known from the step.
- **The same export as the sensor's newest snapshot isn't stored twice.**
- **Fifty per sensor**, oldest dropped first. A full calibration leaves
  three, so that is over a dozen calibrations back.

**A snapshot never stands in the way of a calibration.** The export runs
inside the step's own turn on the bus, a few seconds each. One that fails
after a point is logged and the step has still succeeded; the "before" of
the next replacing step will catch that state. One that fails before a
replacing step doesn't stop it either: a person who tapped Clear meant it.
The reply's `warnings` then say the calibration it replaced wasn't kept.

**Putting one back is a restore** (ADR 0012), of one circuit, from the
box's own copy: `POST /api/calibration/{sensor}/snapshots/{id}/restore`.
The log gets the same entries (`reset` before the first string, `restore`
after, then the snapshot's record with its own times), so a calibration
put back is as old as it was and the yearly pH reminder isn't reset. What
the circuit held just before is kept first, so a restore can itself be
undone.

**The page** lists them under each probe's record as "Earlier states":
when, how many points, why it was kept, which solutions. Each has
"Restore…", which asks first and names what will go back. Clearing now says
the calibration can be put back from there.

**The wizard's reading is taken before the snapshot.** The reading a
calibration event records is the watcher's newest sample, if fresher than
five seconds (ADR 0008), and the watcher gives way while a step holds the
bus. The step now takes that sample before the "before" export, which
would otherwise make it too old to use.

**Not in a backup.** `GET /api/backup` is unchanged: it reads the circuits
as they are. The snapshots stay on the box; a history file copied off the
box carries them.

## Consequences

- A calibration step holds the bus for an export longer: about two
  seconds on the simulated bus per snapshot, twice on a step that replaces
  a calibration. A round of readings waits that long behind it.
- A restore from the page takes up to half a minute (export, import,
  restart, export). The page says so and keeps its dialog up.
- Snapshots are only as good as the export and import underneath them.
  The export has been read from the real circuits (five strings of twelve
  hex characters from the pH circuit, ten from the EC); the import hadn't
  been run on one when this was written, so nothing has yet been restored
  on hardware: ADR 0012's list for it applies in full.
- A snapshot restored after the probe itself was changed is the old
  probe's calibration. The box can't tell; the dialog says what it holds.
- History schema 4; downgrading means restoring or removing the history
  file.

## To check on the real circuits

- How long one export takes on each circuit, and that the calibration
  step's reply still arrives well inside the page's forty seconds.
- That the export of a circuit is byte for byte the same when nothing has
  changed, so the "same as the newest" rule works. If a circuit's export
  varies from one read to the next, every "before" would be stored.
- What the EC circuit exports, and what `Cal,?` says, after `dry` and
  after `low` alone: whether those states are worth keeping.
- That a snapshot put back reads the same in the buffers as when it was
  taken.
