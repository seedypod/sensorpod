---
type: "Research note"
title: "Open Knowledge Format"
description: "Pinned upstream format and local authoring rules."
status: "draft"
generated: {"by": "claude/opus-5.5", "at": "2026-12-17T22:10:00+00:00"}
sources: [{"resource": "https://github.com/GoogleCloudPlatform/open-knowledge-format/blob/ad30107c31c06aec8a7d5636e0d1058118604e6f/SPEC.md", "title": "Official OKF specification v0.2"}, {"resource": "https://github.com/seedypod/core/blob/dev/knowledge/references/okf.md", "title": "seedypod/core OKF note (same pin, same local rules)"}]
---

# Open Knowledge Format

This bundle uses OKF v0.2, pinned to revision `ad30107c31c06aec8a7d5636e0d1058118604e6f`, the same pin as seedypod/core and sleepypod/training. Upgrades need a deliberate review in all three.

Concepts use YAML frontmatter and ordinary Markdown links. `index.md` and `log.md` are reserved. `generated` records authorship, not correctness; a `verified` attestation is added only after a human has checked the concept against hardware or a primary source. `scripts/validate_knowledge.py` enforces the local profile (frontmatter, status, actors, sources, links); it doesn't verify claims.
