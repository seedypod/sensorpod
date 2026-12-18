# Project guidance

This repository is a standalone pH and EC monitor: a Raspberry Pi reading
Atlas Scientific EZO circuits. It isn't part of seedypod's core and doesn't
share its HAL contract. seedypod is one consumer of its readings, through core's
ingest endpoint (core ADR 0033).

## Layout

- `docs/`: OKF bundle. `adr/` holds the decisions; `hardware/` the parts list
  and wiring.
- `knowledge/`: OKF bundle for facts and evidence (probe specs, calibration
  values, measurements), each with sources.
- `scripts/validate_knowledge.py`: validates both bundles; CI runs it.

## Docs

- ADRs follow core's format: `# ADR NNNN: Title`, Status and Date, Context,
  Decision, Consequences, amendments appended. OKF frontmatter on top;
  `status: stable` is Accepted, `draft` is Proposed.
- Every concept needs `type`, `title`, `description`, `status`, `generated`
  and at least one source. `index.md` and `log.md` are reserved files; add a
  dated entry to the bundle's `log.md` (newest first) with each change.
- Run `python scripts/validate_knowledge.py` before committing.

## Invariants

- **The box owns its calibration.** Calibration points are stored on the EZO
  circuits and driven from the box. Nothing remote calibrates it.
- **Reading never waits on publishing.** A sink that's down or slow buffers or
  drops; it never stalls the probe loop or the display.
- **Every reading carries its own timestamp** from when the probe was read, so
  buffered readings stay honest when they're delivered late.
- **Sensors only.** The box doesn't dose or drive pumps.

Use conventional commit subjects. Keep PRs small and single-concern.
