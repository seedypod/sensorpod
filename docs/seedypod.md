---
type: "Guide"
title: "Connecting to seedypod"
description: "How to join the box to a seedypod tower so its pH and conductivity readings appear there and its charts are shaded with the light's hours and pump runs: the steps on both sides, what to expect afterwards, and troubleshooting."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T04:30:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md", "title": "seedypod core ADR 0033: external readings (POST /api/readings, external sources and their tokens)"}, {"resource": "https://github.com/seedypod/core/blob/dev/src/components/Sensors/ExternalSources.tsx", "title": "seedypod core: Sensors, External sources (adding a source, the token shown once, revoking)"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/packaging/config.example.toml", "title": "packaging/config.example.toml: the [[publishers]] and [[events]] blocks"}, {"resource": "./configuration.md", "title": "Configuration: [[publishers]] and [[events]]"}, {"resource": "./adr/0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "./adr/0009-events-from-other-systems.md", "title": "ADR 0009: Events from other systems"}]
---

# Connecting to seedypod

The box works alone. Joined to a seedypod tower, two things are added,
both started from the box, over your network:

| Direction | What | For |
|---|---|---|
| Box → tower | Its `good` readings, pushed as they are taken (`POST /api/readings`) | pH and conductivity appear on the tower's Sensors page and charts |
| Box ← tower | When the light was on and the pump ran, pulled when a chart is shown (`GET /api/events`) | The box's charts are shaded, so a dip can be put down to a pump run |

One token covers both. The tower never reaches into the box: it can't
calibrate it, change it, or ask it for anything.

The tower's side of this is in seedypod's own guide,
[External sources](https://github.com/seedypod/core/blob/dev/docs/EXTERNAL_SOURCES.md): the
Sensors screen step by step, how long a reading counts there, and its
charts of pH and conductivity against the light and the pump.

## What you need

- The box installed and reading ([README](https://github.com/seedypod/sensorpod#install)), ideally
  calibrated first: only readings the box vouches for are sent.
- A seedypod tower on the same network, on a build with external sources
  ([core ADR 0033](https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md)).
- SSH access to the box, with `sudo`. The token goes in a root-owned file;
  the page can't set it, on purpose.

## 1. On the tower: add an external source

1. Open the tower's app and go to **Sensors**.
2. Under **External sources**, choose **Add external source**.
3. Name the device, for example "sensorpod box". The name is only so
   you can tell it from another.
4. **Add and show token.** The token is shown **once**. Copy it now; if it
   is lost, revoke the source and add a new one.

seedypod's guide shows the screen itself:
[the screen, step by step](https://github.com/seedypod/core/blob/dev/docs/EXTERNAL_SOURCES.md#the-screen-step-by-step).

## 2. On the box: give it the tower's address and the token

Edit `/etc/sensorsd/config.toml` as root and add both blocks, with the
tower's address and the token in place of the placeholder:

```toml
[[publishers]]
kind = "seedypod"
name = "seedypod"
url = "http://seedypod.local:3000"
token = "PASTE-THE-TOKEN-HERE"

[[events]]
name = "seedypod"
url = "http://seedypod.local:3000"
token = "PASTE-THE-TOKEN-HERE"
kinds = ["light", "pump"]
```

Then check the file and restart. `--check` talks to the probes, so stop
the service first:

```sh
sudo systemctl stop sensorsd
sudo sensorsd --check --config /etc/sensorsd/config.toml
sudo systemctl start sensorsd
```

The file should stay readable only by root and the `sensorsd` group
(`root:sensorsd`, mode `0640`), as the installer leaves it: it now holds a
secret. Every key is described in
[Configuration](configuration.md#publishers).

## 3. Check it

Within a minute or two:

- **On the box**, Settings shows the publisher as *ok* and the event
  source as *ok* once a chart has been opened. `GET /api/health` shows the
  same: the publisher's `state`, `delivered`, `lag` and `last_success`.
- **On the tower**, the source's row under External sources shows when it
  last posted and which measurements it carries (`ph`, `ec`), and pH and
  conductivity appear with the other sensors.
- **On the box's Readings view**, the charts gain a legend, "Light on" and
  "Pump running", and shading behind the line.

A box with history sends it all on first contact, oldest first, so the
`delivered` count starts in the hundreds or thousands.

## How it behaves

- **The tower is off or unreachable.** The box keeps reading. The
  publisher backs off and retries, and when the tower is back it catches
  up from where it stopped; the readings carry the time they were taken.
  Charts are drawn without shading meanwhile.
- **The pump runs.** The tower tells the box, and the box reads every ten
  seconds until ten minutes after the pump stops, so a watering can be
  followed on both charts. Nothing needs setting up: the box says with its
  readings where it can be told, and the tower uses the address they came
  from. A tower too old to know about this simply doesn't
  ([Be told when the pump runs](https://github.com/seedypod/core/blob/dev/docs/EXTERNAL_SOURCES.md#be-told-when-the-pump-runs),
  on the tower's side).
- **The box is off.** The tower receives nothing, and nothing is made up
  for the gap.
- **Doubted readings stay on the box.** Readings flagged while a probe is
  being calibrated, or for any other reason
  ([why a reading is doubted](using-the-page.md#why-a-reading-is-doubted)),
  are kept in the box's own history but not sent.
- **Clearing the box's stored readings** doesn't remove what the tower
  already has.
- **Light and pump history** starts when the tower began recording it; an
  older stretch of chart has no shading
  ([what the tower serves](https://github.com/seedypod/core/blob/dev/docs/EXTERNAL_SOURCES.md#read-the-lights-and-pumps-times)).

## Troubleshooting

| Seen | Cause | Fix |
|---|---|---|
| Publisher *unauthorized*; event source "it refused the token (401)" | The token is wrong, or the source was revoked on the tower | Paste the right token into both blocks, or add a new source and use its token. Restart `sensorsd` |
| Publisher *backing off* | The tower didn't answer: off, restarting, or a wrong `url` | Check the address from the box: `curl -i http://seedypod.local:3000/api/readings` should answer `401`, quickly |
| Event source *failing*, "it didn't answer in time" | The tower took longer than six seconds. A tower on weak Wi-Fi does this now and then | It retries the next time a chart asks, and usually clears within a minute or two. If it stays, check the tower's network |
| `seedypod.local` isn't found from the box | mDNS isn't getting through (some routers and guest networks block it) | Use the tower's IP address in both `url`s, and give the tower a fixed address on the router |
| Publisher *rejected* | The tower turns down what is sent. Settings on the box shows its last refusal | Read the refusal; a tower and box on very different builds is the likely cause, so update both |
| Publisher state says to check the url | Something answered at that address that isn't seedypod | Correct the `url`: scheme, host and port, no path needed |
| Readings arrive on the tower with odd times, or not at all just after the box starts | The box's clock wasn't set yet; such readings are flagged and held back | Give the box a network with a time server. The page says when the clock isn't set |
| Nothing on the tower although the box says *ok* | You are looking at a different tower, or the source's row is under Revoked | Compare the `url` with the tower you have open |

To disconnect, remove both blocks and restart `sensorsd`, then revoke the
source on the tower.
