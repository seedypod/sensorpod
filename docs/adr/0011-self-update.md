---
type: "Decision record"
title: "ADR 0011: Self-update from the local page"
description: "The unprivileged daemon leaves a request file; a root helper started by a systemd path unit downloads the configured channel's CI-built release from GitHub, checks every file against the release's manifest, swaps the binary and unit keeping the previous ones, and rolls back if the new build doesn't answer its health check. Two channels, stable and a rolling dev prerelease."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T16:00:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0026-web-update.md", "title": "seedypod/core ADR 0026: One-click update from the web UI"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0012-deployment-and-trust.md", "title": "seedypod/core ADR 0012: Deployment and trust model"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/sensorsd-update", "title": "packaging/sensorsd-update: the root update helper"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/sensorsd-update.path", "title": "packaging/sensorsd-update.path: the unit that starts the helper on a request"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/update.rs", "title": "crates/sensorsd/src/update.rs: the daemon's side"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/.github/workflows/dev-release.yml", "title": ".github/workflows/dev-release.yml: the rolling dev prerelease"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/build-release", "title": "scripts/build-release: a release's assets and manifest"}, {"resource": "https://www.freedesktop.org/software/systemd/man/latest/systemd.path.html", "title": "systemd.path: path-based activation"}, {"resource": "./0004-software-stack.md", "title": "ADR 0004: Software stack"}]
---

# ADR 0011: Self-update from the local page

**Status:** Proposed
**Date:** 2026-12-18

## Context

A new build reaches the box by SSH and `sudo scripts/install --local …`. The
owner wants to update it from its own page, and optionally have it update
itself, with no SSH and no sudo password, including while the project is
before 1.0 and lives on `dev`.

seedypod/core solved the same problem in its ADR 0026: a root helper with
fixed arguments, two channels, prebuilt artifacts checked by sha256, a swap
that keeps the previous version, a health check and a rollback. This ADR
reuses that design and changes one thing, how the helper is started.

Core runs its helper through `sudo` with a sudoers file that lists each
allowed command line. `sensorsd` can't: its unit sets `NoNewPrivileges=yes`
and holds one capability, `CAP_NET_BIND_SERVICE`, so a setuid `sudo` gains
nothing when the daemon runs it. That hardening is worth more than the
convenience of calling a helper directly, so it stays.

## Decision

### The daemon asks; root does the work

`sensorsd` never gains privilege. To ask for something it creates a file in
its own state directory, the only place it can write:

- `/var/lib/sensorsd/update-request-check`: look for a newer build
- `/var/lib/sensorsd/update-request-start`: install the newest build

`sensorsd-update.path`, a root-owned systemd path unit, watches for those
two names and starts `sensorsd-update.service`, a oneshot that runs
`/usr/local/sbin/sensorsd-update --requested` as root.

**The file's name is the whole request.** The helper never reads a request
file's contents, and it takes one argument from a fixed list (`--requested`,
`--check`, `--start`, `--rollback`, `--status`, and `--apply`, which it uses
on itself). What it installs and from where are constants in the script. The
channel comes from `/etc/sensorsd/config.toml`, which is root's and which the
helper reads itself. Nothing from the daemon, the page or the network is put
into a command or a path: the manifest is read line by line against fixed
patterns, and the values are only compared, or written into the status file
after everything but plain characters is dropped.

The request files sit directly in `/var/lib/sensorsd`, whose parent is
root's, so the two names can only be entries in that directory. The helper
removes them without following links.

This fits better than core's sudoers rule here, and not only because sudo is
out of reach: the daemon has no way to run anything as root, with any
arguments, so there is no command line to get wrong.

### Channels and what a release holds

- **stable**: the newest release from `main`
  (`releases/latest/download/`), cut by semantic-release.
- **dev**: the rolling prerelease `dev-latest`
  (`releases/download/dev-latest/`), rebuilt by `dev-release.yml` on every
  push to `dev`. It needs no release from `main` to exist, and none has been
  cut: the first would be `1.0.0`, which the plan keeps for later.

`[update] channel` in the config picks one; the default is `stable`.

Both are assembled by `scripts/build-release` and hold the same files: the
`aarch64` binary and its `.sha256`, `sensorsd.service`, the helper
`sensorsd-update` with `sensorsd-update.service` and `sensorsd-update.path`,
`config.example.toml`, `install`, and `sensorsd-manifest.txt`:

```text
format 1
version 0.1.0
commit 989ccdc…                (40 hex digits)
channel dev
built 2026-12-18T10:00:00Z
sha256 <64 hex digits>  sensorsd-aarch64-unknown-linux-gnu
sha256 <64 hex digits>  sensorsd.service
…
```

**Which build is this?** On dev every build has the same version, so the
commit is stamped into the binary: `sensorsd --version` prints
`sensorsd 0.1.0+989ccdc`, and `GET /api/update` gives the full hash. An
update is available when the channel's manifest names a commit other than
the one running. That is "different", not "newer": the box can't order two
commits without asking GitHub's API, and on a rolling channel the published
build is by definition the one to run. It also makes a channel switch work:
a box moved from dev to stable is offered the stable build.

### What an update does

1. Lock, read the channel, write `downloading` to the status file, remove
   the request.
2. Download the channel's manifest. If its commit is the installed one, stop
   (`refused`, `up_to_date`).
3. Download the release's own helper, check it against the manifest, and
   `exec` it with `--apply`. From here the release's helper is the one
   running (see below).
4. Download the binary and the three units; check each against the manifest.
   Run the new binary with `--version` as the `sensorsd` user: it must start
   on this Pi and print the manifest's version and commit.
5. Copy the running binary and unit to `/var/lib/sensorsd-update/previous/`.
6. Replace `/usr/local/bin/sensorsd` and
   `/etc/systemd/system/sensorsd.service`, each by a rename, reload systemd
   and restart the service.
7. Healthy means: the service is active, `GET /api/health` answers, and
   `GET /api/update` names the new build, three times running two seconds
   apart from one process. It has 90 seconds.
8. Healthy: install the new helper and its units for next time; status
   `done`. Not healthy: put the previous binary and unit back, restart, and
   wait for `GET /api/health` again; status `rolled-back`, or
   `rollback-failed` if the old build doesn't answer either.

Anything that goes wrong before step 6 ends as `refused`, and nothing on the
box has changed or restarted: a failed download, a checksum that doesn't
match, a build that isn't the one the manifest names. A run cut off between
steps 6 and 8 (a signal, a timeout) rolls back on the way out.

`status: "degraded"` from `/api/health` doesn't fail an update. It reports
the probes, the history and the publishers, which the build didn't change:
a box with a probe unplugged can still be updated.

The helper never opens `/etc/sensorsd/config.toml` for writing and never
touches the history. `sudo sensorsd-update --rollback`, for an owner on SSH,
puts the previous build back by hand; the daemon can't ask for it.

### The helper updates itself first

Core refreshes its helper after a successful update, so a release that
changes how updating works is still installed the old way once, and it took
two updates for a helper fix to take effect. Here the installed helper does
only steps 1 to 3: it finds the build, fetches that build's helper, checks
it, and hands over. The release's own helper does everything else, so a
change to the swap, the health check or the list of files applies to the
very update that brings it.

What that leaves fixed across versions is small, and a future helper must
keep it: the manifest's `format 1` lines (`version`, `commit`,
`sha256 <hash>  sensorsd-update`), the asset name `sensorsd-update`, and
`--apply` meaning "the manifest is in the stage directory; do the rest". If
that contract ever has to break, the release that breaks it needs one manual
`scripts/install`.

The new helper runs as root before the new build has passed its health
check. That is no more trust than before: the same release's helper would be
installed and run as root after the update anyway, and it is checked against
the same manifest as the binary.

### The daemon's side

`[update]` in the config:

| Key | Default | |
|---|---|---|
| `channel` | `"stable"` | `"stable"` or `"dev"` |
| `auto` | `false` | Install what a check finds without being asked |
| `check_interval_h` | `24` | Hours between checks; `0` checks only when asked |

The defaults are the suggested ones: stable, ask first, look daily. A box
that measures a tank shouldn't restart itself unasked unless its owner said
so, and a daily look costs one small download.

The daemon exposes `GET /api/update`, `POST /api/update/check` and
`POST /api/update/start` ([Local API](../api.md#update)). The POSTs write a
request file and return `202`; the helper's `status.json`, `check.json` and
`check-failed.json` in `/var/lib/sensorsd-update` (root's, world-readable)
are what `GET /api/update` reports. A task of its own asks for a check when
one is due (an hour after a failed one) and, with `auto`, for an update when
a check has found a build. It makes one attempt per check, and never retries
a build that was rolled back, by the helper or by hand, so a bad release
can't put the box in a loop.

None of this is on the reading loop's path: the handlers and the task read
three small files and write one, and never touch the bus.

On a box without the helper (`available: false`), the page says to run the
installer once and the POSTs answer `503`.

### The exception to "no network needed"

The box still reads, keeps history and serves its page with no internet. The
daemon itself still makes no connection for updates; only the helper does:

- a check: one GET of the manifest from `github.com`, redirected to GitHub's
  asset storage. By default once a day, and when someone presses **Check
  now**.
- an update: the manifest, then five more files (the helper, the binary and
  three units).

The requests carry no box id, only `User-Agent: sensorsd-update`; GitHub
sees the box's public address, as it does for `scripts/install`. A check
that can't get through writes why to `check-failed.json`, which the page
shows next to what was last known; nothing is logged as an error, nothing
retries faster than hourly, and nothing else on the box notices.
`check_interval_h = 0` turns the daily look off.

### Trust: who can cause what

**Anyone on the LAN can press the button.** The page has no login
([Local API](../api.md#trust)), so anyone who can reach the box can ask for
a check or an update, as often as they like. What that can cause:

- the helper downloading the manifest from GitHub;
- the box installing **the official build for the configured channel**, and
  restarting `sensorsd` (readings pause for a few seconds);
- if that build is bad, a rollback to the one that was running.

What it can't cause: installing anything else. A request can't name a URL, a
repository, a version, a channel or a file, because the request has no
contents and the POST bodies are ignored. It can't pick the channel: that is
in the config, which only root can change. It can't downgrade to an
arbitrary old build, install a build twice, or roll back. The cross-origin
and DNS-rebinding guards on every POST keep a web page elsewhere from
pressing the button through someone's browser.

A compromised `sensorsd` process gets no more than that either. It can write
request files, which is what the API does for anyone, and it can't write the
helper, its units, its state directory, the config or its own binary.

**The trust root is GitHub**: TLS to `github.com`, and whoever can publish
releases to `seedypod/sensorpod` or push to `dev` or `main`. The sha256 checks
catch a corrupt, truncated or half-replaced download; they don't protect
against a malicious release, because the manifest comes from the same
release. That is the trust `scripts/install` already asks for. A box on
`dev` with `auto = true` runs whatever is merged to `dev` within a day;
that is the owner's choice to make, and off by default. Signed releases
(minisign or Sigstore, with the public key in the helper) would narrow the
root to the signing key and are left for later.

**The test override.** The end-to-end tests serve fake releases from a local
server. The helper takes that address from `SENSORSD_UPDATE_BASE_URL` in its
own environment, and logs loudly when it is set. The helper's environment is
what systemd gives `sensorsd-update.service`, which is the unit file and its
drop-ins, all root's; `sudo` scrubs it for a person on SSH. Neither the
daemon, a request file nor the page can set it. Whoever can set it is
already root.

## Consequences

- One last manual install puts the helper and its units in place
  (`scripts/install`, which now lays them down and takes `--channel`). After
  that, ordinary updates need no SSH.
- An update replaces the binary, `sensorsd.service`, the helper and the
  helper's two units. It doesn't redo the rest of `scripts/install`: the
  service user and its groups, enabling I²C, the config. A release that
  needs a new group or a new system package needs the installer again, and
  the update that brings it rolls back until then.
- An update restarts `sensorsd`, so a round of readings can be missed and
  the page loses contact for a few seconds. A rollback is two restarts.
- The helper finds the config's channel and listen address with `awk`, not a
  TOML parser, so they must be written the ordinary way: `channel = "dev"`
  on a line of its own under `[update]`. If the helper and the daemon read
  different channels, `GET /api/update` says so in `problem`.
- The health check asks the box's own API, so a box whose `[api] listen`
  can't be bound can't be updated from the page (it has no page) and an
  automatic update of it rolls back, once per build.
- `/var/lib/sensorsd-update/previous/` costs one binary's disk space.
- The dev prerelease is replaced file by file. A box that downloads in that
  window sees a mismatch and refuses; the next check tries again.
- `sensorsd-update.service` isn't sandboxed beyond
  `PrivateTmp` and `ProtectHome`: it has to replace files under `/usr/local`
  and `/etc/systemd` and talk to systemd.
- Not verified on the Pi yet: everything here was exercised under systemd in
  Debian containers on `aarch64`, with fake releases.
