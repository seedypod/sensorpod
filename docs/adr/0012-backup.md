---
type: "Decision record"
title: "ADR 0012: A backup of the settings and the calibration"
description: "One JSON document holds what the page has changed and each probe's calibration as its EZO circuit exports it, with the box's record of that calibration. Restore checks the whole document before changing anything, replaces what it carries, and writes the calibration log so the earlier points authorise nothing and the restored ones keep their own dates."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T03:30:00+00:00"}
sources: [{"resource": "https://files.atlas-scientific.com/pH_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-pH datasheet (I²C mode: Export, Import)"}, {"resource": "https://files.atlas-scientific.com/EC_EZO_Datasheet.pdf", "title": "Atlas Scientific: EZO-EC datasheet (I²C mode: Export, Import)"}, {"resource": "0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "0008-watching-a-probe.md", "title": "ADR 0008: Watching a probe during calibration"}, {"resource": "0010-settings-from-the-page.md", "title": "ADR 0010: Settings changed from the page"}, {"resource": "../api.md", "title": "Local API: Backup"}]
---

# ADR 0012: A backup of the settings and the calibration

**Status:** Proposed
**Date:** 2026-12-18

## Context

The box owns its calibration (ADR 0005): the points live on the EZO
circuits, and nowhere else. A calibration takes two solutions per probe, a
quarter of an hour and some care; a circuit that is replaced, reset or
cleared by mistake takes all of it with it. The settings changed from the
page (ADR 0010) live in one small file beside the history and go the same
way when the SD card does. Neither could be taken off the box.

The EZO circuits have a pair of commands for exactly this: `Export` gives
the calibration as a handful of short strings, and `Import` puts such
strings back, on that circuit or another of its kind.

## Decision

**One document, made by the box, put back by the box.** `GET /api/backup`
answers with JSON: a format number, when and by which build it was made,
the settings the page has changed, and per calibrated probe the circuit's
export strings beside the box's own record of that calibration.
`POST /api/backup/restore` takes such a document. The page's Settings view
has a Backup card that downloads the one and uploads the other.

- **The settings part is only what the page changed.** A value left at the
  config file's isn't in it, so restoring on a box with another config file
  doesn't carry the old file's values over. Restoring it replaces
  everything the page had changed; a value the box's config file already
  has is no change.
- **The calibration is the circuit's own export, opaque to the box.** The
  box reads it string by string and checks only that the count and length
  the circuit announced are what it got. It doesn't interpret the strings,
  and takes back only strings of the same shape: one to twelve letters and
  digits each.
- **A circuit that doesn't answer doesn't stop a backup.** Its entry says
  so and carries no strings; the rest is still worth having.
- **A part left out is left alone.** A document may carry the settings,
  one probe, or everything. The page offers each part with a tick; a
  calibration backed up from an uncalibrated circuit starts unticked,
  because restoring it clears the circuit.
- **Everything is checked before anything is changed.** An unknown format,
  a setting this box can't use, a sensor it doesn't have, an entry made
  from another kind of circuit, strings that can't be an export: any of
  them refuses the whole document with nothing touched.
- **The log follows the rule of a calibration step.** A `reset` entry is
  written before the first string goes to the circuit, so the earlier
  points authorise nothing whatever happens next; if it can't be written,
  the circuit isn't touched. After the import a `restore` entry is
  recorded, then the document's record with its own times. The box so
  shows the calibration as old as it is: a restore doesn't reset the yearly
  pH reminder. A document without a record leaves the box not claiming to
  know when the probe was calibrated.
- **The import is one command on the bus**, as an export is: the probe
  thread runs it start to finish, so a round of readings can't land between
  two strings. It runs whoever is still listening, like a calibration. The
  circuit restarts on what it was given; the box waits two seconds, meets
  it again from first contact, and asks what it holds.
- **Not in the backup:** the config file (it is a file on the box already,
  and holds tokens), the history, and anything of the publishers.

**Trust.** Restoring is one more thing anyone on the LAN can do, beside
calibrating and clearing, which it is no worse than: it changes the same
two things the page can already change. The same cross-origin and `Host`
guards apply. The document holds no secret.

## Consequences

- Reading two circuits' exports is some thirty short commands, about eight
  seconds during which the reading round waits.
- A calibration restored onto a *different* probe is that other probe's
  calibration: the page says what it replaces, and the box can't tell.
  Moving a backup between circuits of one kind is what Atlas describes the
  commands for; moving it between probes is the user's judgement.
- The restore of a probe that fails part-way leaves the circuit in a state
  the box can't name. The reply says so; the log already holds the `reset`.
- Not checked on hardware when written: see below.

## To check on the real circuits

Built on the simulated bus, from the datasheets as remembered. Before this
is relied on:

- `Export,?` answers `?EXPORT,<strings>,<characters>`, each `Export` gives
  one string of at most twelve characters, and the last answer is `*DONE`.
  **Seen on the box, 2026-12-18:** the count includes the closing `*DONE`
  (pH `6,60` for five strings, EC `11,120` for ten). The driver takes
  either count and holds the characters to the total.
- Whether `Export,?` rewinds an export that was left half read. The driver
  assumes it may not, and reads a second time when the first doesn't add up.
- The strings are letters and digits only (the datasheets show hex). A
  string with anything else would be exported and then refused on restore.
- `Import,<string>` answers code 1 for each string, and what the circuit
  answers after the last one before it restarts. The driver takes "no
  answer" and "no data" there as the restart.
- Two seconds is long enough for the restart, and the EC circuit keeps
  `O,EC,1` and its `K` value across an import.
- An import stopped part-way: what the circuit holds, and whether it has
  to be power-cycled before it takes commands again.
- A restore gives the same readings in the buffers as before the backup.
