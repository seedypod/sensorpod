---
type: "Reference"
title: "Third-party material"
description: "What the sensorsd binary carries that this project didn't write: three.js and two typefaces for the local page, and the display's font, each with its version, source, licence and where it lives in the repository."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T11:30:00+00:00"}
sources: [{"resource": "https://github.com/mrdoob/three.js/releases/tag/r170", "title": "three.js r170 (npm three@0.170.0)"}, {"resource": "https://github.com/mrdoob/three.js/blob/r170/LICENSE", "title": "three.js licence (MIT)"}, {"resource": "https://www.npmjs.com/package/@fontsource-variable/hanken-grotesk/v/5.3.0", "title": "@fontsource-variable/hanken-grotesk 5.3.0 (Hanken Grotesk, OFL-1.1)"}, {"resource": "https://www.npmjs.com/package/@fontsource/ibm-plex-mono/v/5.3.0", "title": "@fontsource/ibm-plex-mono 5.3.0 (IBM Plex Mono, OFL-1.1)"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/page.rs", "title": "crates/sensorsd/src/api/page.rs: the files built into the binary"}, {"resource": "./adr/0004-software-stack.md", "title": "ADR 0004: Software stack (amendment: static files, three.js vendored)"}]
---

# Third-party material

Files in this repository that the project didn't write and that end up in
the `sensorsd` binary. Rust crates aren't listed here; `Cargo.lock` pins
them and each carries its own licence.

## The local page

Under `crates/sensorsd/assets/vendor/`, built into the binary and served
from `/assets/vendor/` ([Local API](api.md#the-pages-files)). The files are
byte-for-byte the upstream ones; the licence texts sit beside them and are
not served.

| File | What | Version | Licence | SHA-256 |
|---|---|---|---|---|
| `three/three.module.min.js` | three.js, the minified ES module build (`build/three.module.min.js` of npm `three`) | 0.170.0 (r170) | MIT, `three/LICENSE` | `08fd7545d13d2c7fb65ab691530a802dafefd638596501854f267d0fb13c39e7` |
| `fonts/hanken-grotesk-latin-wght-normal.woff2` | Hanken Grotesk, variable weight, Latin subset, from npm `@fontsource-variable/hanken-grotesk` | 5.3.0 | SIL OFL 1.1, `fonts/hanken-grotesk-LICENSE` | `e9201eddf1d41d0b62253295d869ce3cf65768f7102b797f02c7f8c876b4a9d5` |
| `fonts/ibm-plex-mono-latin-400-normal.woff2` | IBM Plex Mono Regular, Latin subset, from npm `@fontsource/ibm-plex-mono` | 5.3.0 | SIL OFL 1.1, `fonts/ibm-plex-mono-LICENSE` | `08949f728dc52d528e69b1667d15c89a5686a4ee9a296ff90983985f99c380f7` |
| `fonts/ibm-plex-mono-latin-500-normal.woff2` | IBM Plex Mono Medium, Latin subset, same package | 5.3.0 | SIL OFL 1.1, `fonts/ibm-plex-mono-LICENSE` | `01d285447409c8a588692162439a038b8cbd7871309ee20267b0d2d91c6e8e22` |

These are the versions seedypod/core's web app uses, and the same two
typefaces. MIT and the OFL both allow bundling with AGPL-3.0 software
([ADR 0002](adr/0002-license.md)); the OFL asks that the fonts keep their
licence with them and aren't sold on their own.

To update one: replace the file with the new upstream build, replace its
licence file if that changed, and correct its row here. The page imports
three.js by that path (`crates/sensorsd/assets/charts.js`) and names the
fonts in `crates/sensorsd/assets/app.css`.

The page's colours and spacing follow seedypod/core's design tokens
(`web/src/globals.css`, AGPL-3.0 like this repository); they were written
out again by hand, not copied as a file.

The page's icons are [Lucide](https://lucide.dev)'s (version 0.555.0, ISC
licence, `vendor/lucide/LICENSE`): the shapes of the ones used are written
into `util.js` and `index.html`, since the page loads nothing but its own
files. The brand mark and the chart legend's swatches are drawn for this
page.

## The display

The display's text is FreeUniversal from the `u8g2-fonts` crate, under the
SIL Open Font License; see [Display wiring](hardware/display.md).
