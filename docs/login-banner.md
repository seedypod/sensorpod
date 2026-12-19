---
type: "Reference"
title: "SSH login banner"
description: "The logo and live facts an interactive SSH login to the box opens with: what each line means, where the files live, how the banner finds sensorsd, what it costs a login, how to turn it off, and how to regenerate the logo from an SVG."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-18T21:30:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/login-logo/login-logo", "title": "scripts/login-logo/login-logo: the logo, the layout and the terminal fallbacks"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/login-logo/login-stats", "title": "scripts/login-logo/login-stats: the facts and their states"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/login-logo/sensorsd-login.sh", "title": "scripts/login-logo/sensorsd-login.sh: the /etc/profile.d hook and its guards"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/scripts/login-logo/generate.py", "title": "scripts/login-logo/generate.py: the frame generator"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/login.rs", "title": "crates/sensorsd/src/api/login.rs: the login summary"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/tests/login/test_login.py", "title": "tests/login/test_login.py: the behaviour the tests pin"}, {"resource": "https://github.com/seedypod/core/blob/dev/docs/INSTALLATION.md", "title": "seedypod/core installation guide: the tower's login screen this follows"}]
---

# SSH login banner

An interactive SSH login to the box opens with a logo, the version, the
page's address and the box's live facts, the same screen
[seedypod's tower](https://github.com/seedypod/core/blob/dev/docs/INSTALLATION.md)
opens with. The scripts are ported from core's `scripts/login-logo`; what
differs is the facts and where they come from.

```text
      ▄▄████████████████████████▄▄       sensorpod
    ▄██████████████████████████████▄     0.1.0
   ██████████████████████████████████    http://sensors.local
  ████████████████▀  ▀████████████████
  ██████████████▀      ▀██████████████   web     http://192.168.2.19
  █████████████   ▄██▄   █████████████   status  sensorsd up · for 3d 4h
  ███████████▀   ██████   ▀███████████   ph      6.21 · 35s ago
  ██████████▀  ▄████████▄  ▀██████████   ec      1.41 mS/cm · 34s ago
  █████████   ▄██████████▄   █████████   ph cal  3 of 3 points · 12d ago
  ████████▀  ▄████████████▄  ▀████████   ec cal  2 of 2 points · today
  ████████   ██████████████   ████████   publish seedypod
  ████████   ██████████████   ████████   uptime  3d 4h · load 0.10
  █████████   ████████████   █████████   cpu     50°C
  █████████▄   ▀████████▀   ▄█████████   ram     [██░░░░░░░░] 24% 226M/910M
  ███████████▄    ▀▀▀▀    ▄███████████   disk    [█░░░░░░░░░] 8% 2.0G/28.6G
   ████████████▄▄▄▄  ▄▄▄▄████████████    wifi    -52 dBm · wlan0
    ▀██████████████████████████████▀     power   ok
      ▀▀████████████████████████▀▀
```

The values above are an example, and the logo is drawn here without its
colours (it is the page's green tile with the droplet in the page's ink, at
half a character cell a pixel). Lines are tinted green, amber or red by state;
a fact with no source (no Wi-Fi link, no `vcgencmd`) is left out.

## When it shows

Only for an interactive login shell on a terminal. `ssh host cmd` (with or
without `-t`), `scp`, `sftp`, `rsync`, cron and systemd never see it: they
aren't interactive shells, or have no terminal. Nor do tmux and screen panes,
a shell started from a shell that has shown it, `sudo -i` and `su -`. Any
failure in it is silent, and a login carries on.

To turn it off for a login, `touch ~/.hushlogin`. For every login, set
`SENSORSD_NO_LOGO=1` in `/etc/environment`.

| Terminal | What it gets |
|---|---|
| Truecolor (`COLORTERM=truecolor`, a `TERM` such as `xterm-kitty`, `xterm-ghostty`, `alacritty`, or iTerm2's forwarded `LC_TERMINAL`), at least 20 rows and wide enough for the address beside the logo | The logo fills in over 0.4 s, then the facts. Any key skips to the end |
| 256 colours (`TERM=*256color*`), same size | The still logo and the facts, with no animation |
| Narrower or shorter, `NO_COLOR` set, `TERM=dumb`, `linux` or unset, or a locale that isn't UTF-8 | Plain lines: `sensorpod 0.1.0  http://sensors.local`, then one line per fact. No escape sequences; ASCII only outside UTF-8 |

SSH passes `TERM` and little else, so most truecolor terminals arrive as
`xterm-256color` and get the still logo. The terminal is never asked what it
supports: a query it doesn't know is printed as text by some.

## The facts

| Line | Says | Amber or red when |
|---|---|---|
| under the name | The version `sensorsd` runs, or the installed one while it isn't answering; then `http://<hostname>.local`, with the port unless it is 80 | |
| `name` | What the config's `name` calls the box, when it has one | |
| `web` | The page by the address this SSH connection came in on, for where `.local` names don't resolve | |
| `status` | `sensorsd up` and for how long | `sensorsd degraded` (`/api/health` says why); `sensorsd not answering` within 0.6 s; `sensorsd down` (the unit isn't running) |
| `clock` | Only when the clock hasn't been set from the network since boot | always: readings taken meanwhile are `suspect` |
| `ph`, `ec`, `water` | The last reading and its age | `suspect`, and why where there is room (`being calibrated`, `out of range`, `no temperature`, `clock not set`); `stale`; `not reading`, with the last value and its age; `waiting for a reading` after a start |
| `ph cal`, `ec cal` | Points on the circuit out of a full calibration, and when the box last recorded one | `not calibrated`; `due again` a year after a pH calibration |
| `publish` | Each publisher by name, up to three; `none configured` | `retrying`, `token refused`, `readings rejected`, `not started`; and how many readings behind |
| `uptime` | The Pi's uptime and load | |
| `cpu` | CPU temperature | from 70 °C; red from 80 °C, where the Pi throttles |
| `ram`, `disk` | Used, as a bar, a percentage and used/total | under 10% of memory available; under 15% of the card free, red under 5% |
| `wifi` | Signal of the first wireless interface with a link | weaker than -70 dBm; red weaker than -80 dBm |
| `power` | `vcgencmd get_throttled` | under-voltage or throttling, now (red) or since boot |

While `sensorsd` is down or doesn't answer, the lines from `ph` to `publish`
are left out and the Pi's own still show.

The calibration lines never ask the circuits. `sensorsd` asks each as it
starts and every ten minutes after, and remembers what a calibration from the
page leaves, so the count is the circuit's as last heard; until a circuit has
answered since the start the line gives only the box's record
(`calibrated · 12d ago`).

## How it works

| Path | |
|---|---|
| `/etc/profile.d/sensorsd-login.sh` | The hook every login shell sources. POSIX `sh`, and it holds the guards above. It lives in `profile.d` because `pam_motd` runs with no terminal, so nothing there can animate, see the window size or take a keypress |
| `/usr/local/share/sensorsd/login-logo` | Draws the logo and lays out the facts. Bash and `stty` |
| `/usr/local/share/sensorsd/login-stats` | Gathers the facts, one tab-separated line each. Bash built-ins, `df` and `vcgencmd` |
| `/usr/local/share/sensorsd/logo.frames` | The logo, pre-rendered ([below](#the-logo)) |
| `/usr/local/share/sensorsd/version` | The installed version, for when `sensorsd` isn't answering |
| `/run/sensorsd/listen` | Where the API listens, written by `sensorsd` ([below](#finding-sensorsd)) |

All of it is root-owned, since every login runs it, root's included.
`scripts/install` installs these and `--uninstall` removes them; a failure to
install them is a warning, and the rest of the install carries on. On a release
they are four assets: `login-logo`, `login-stats`, `logo.frames` and
`sensorsd-login.sh`.

`login-stats` makes one request, `GET /api/login-summary`
([Local API](api.md#login-summary)), over bash's `/dev/tcp` with `Host:
localhost`, and gathers the Pi's own facts from `/proc` and `/sys` while
`sensorsd` answers. `sensorsd` gets 0.6 s (`SENSORSD_API_MS`); `login-logo`
stops waiting for facts 1 s after it started (`SENSORSD_STATS_MS`) and shows
what it has. Everything is read-only.

### Finding sensorsd

`[api] listen` can move the API off port 80, and a login can't read the
config: it is `0640 root:sensorsd` because it holds the publisher's token. So
`sensorsd` writes the address it bound, such as `0.0.0.0:80`, to
`/run/sensorsd/listen` (`0644`) when it starts serving. The directory is the
unit's `RuntimeDirectory=`, kept while the service is stopped
(`RuntimeDirectoryPreserve=yes`) so the banner still names the right address
then. Without the file (before the first start since boot, or `sensorsd` run by
hand) the banner assumes port 80. A wildcard address is asked on `127.0.0.1`;
a specific one on itself.

### What a login waits

Measured over a real `sshd` under systemd in `debian:trixie` and `bookworm`
containers on an Apple M-series host: the median of 20 logins on a
pseudo-terminal, from starting `ssh` to its exit, against the same login with
the hook moved away (115 ms on trixie, 214 ms on bookworm).

| Login | Added, trixie | Added, bookworm |
|---|---|---|
| 256 colours (the usual case), `sensorsd` answering | 7 ms | 3 ms |
| plain lines (`TERM=dumb`) | 5 ms | 5 ms |
| `sensorsd` stopped | 2 ms | 4 ms |
| truecolor, with the animation | 503 ms | 507 ms |
| something on the port that never answers | 627 ms | 620 ms |

The first three are within the run-to-run spread of about 10 ms. The animation
is 0.42 s of frames, and a `sensorsd` that takes the connection and says
nothing costs its 0.6 s deadline. `login-stats` alone takes 2 to 7 ms there. A
Pi 3 B+ is several times slower; it hasn't been measured on the box.

## The logo

`logo.frames` is made by `scripts/login-logo/generate.py` from the page's
logo slot, `crates/sensorsd/assets/logo.png`, so one file is the logo on the
page, in the browser tab and at login, and the Pi only prints it. That file
is the sensors icon at 128 pixels: a seedling in its pod over a sensor layer
and water. To change the logo, replace that file and run:

```sh
scripts/login-logo/generate.py
```

It needs `python3`, and takes a path to another 8-bit RGBA PNG, or to an SVG,
which also needs `rsvg-convert` (`apt install librsvg2-bin`, `brew install
librsvg`).
The artwork is trimmed to what it draws, scaled to 18 terminal rows (two
pixels a row, at most 40 columns) and animated the same way whatever it is:
it fills from the bottom, a sheen crosses it, and the name is written beside
it. A pixel is on or off, so partly transparent edges are cut at half, and
it takes the colour most of it is, not a blend, so flat artwork stays flat in
256 colours too.
Commit `logo.frames` with the logo; CI fails when the two don't agree, cell for
cell, with colours within a shade (librsvg's antialiasing varies by version).
The animation is short on purpose, 0.4 s against the tower's 1.35 s, and isn't
drawn for the artwork as the tower's is; this logo may deserve its own.

`generate.py` also writes the still logo, in 256 colours, into `scripts/install`
between its logo markers: the installer draws it at the top of a run, with what
it is installing beside it, and colours its steps. It runs before anything is
unpacked, so it carries its own copy; commit `scripts/install` with the logo
too. Off a terminal (a log, `tee`, the update helper's journal), with
`NO_COLOR` set or with `TERM=dumb`, the installer prints plain lines and no
logo.

The name beside the logo is `WORD` in `generate.py`, and the same words in
`login-logo`'s plain line. On the page the name is the logo's own wordmark,
an outlined path in `index.html` that takes the text colour of either theme.

## Tests

```sh
python3 -m unittest discover -s tests/login -v
shellcheck -S warning scripts/login-logo/login-logo scripts/login-logo/login-stats
shellcheck -S warning -s sh scripts/login-logo/sensorsd-login.sh
```

`tests/login` runs the scripts on a real pseudo-terminal against a fake
`sensorsd` and a fake `/proc`, `/sys` and `/run`. It needs bash 5, which the
box has and macOS doesn't (Homebrew's is used when it is installed). CI runs
both in the `fmt + clippy + test` job.

## Not checked on the box

The banner has run over a real `sshd` under systemd in `debian:trixie` and
`bookworm` containers, not yet on the Pi: Raspberry Pi OS's own `sshd` and PAM
settings, `vcgencmd`, `/proc/net/wireless` and the time a login takes there are
for bring-up.
