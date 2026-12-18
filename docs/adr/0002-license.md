---
type: "Decision record"
title: "ADR 0002: License"
description: "AGPL-3.0, the same as seedypod/core and seedypod/training."
status: "draft"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:20:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0002-license.md", "title": "seedypod/core ADR 0002: License"}]
---

# ADR 0002: License

**Status:** Proposed
**Date:** 2026-12-17

## Context

seedypod/core and seedypod/training are AGPL-3.0. ADR 0004 plans to port the
EZO protocol code from core's `hal-drivers`, which is AGPL-3.0.

## Decision

**AGPL-3.0-only**, the same as the rest of seedypod. Code ported from core keeps
its license with no relicensing question. Facts about the parts (I²C addresses,
command syntax, calibration values) come from Atlas Scientific's public
datasheets and are credited in `knowledge/`.

## Consequences

- Anyone running a modified version as a network service must publish their
  changes.
- No code from Atlas Scientific's sample repositories is copied; the protocol is
  implemented from the datasheets.

**Authors**: @ng
