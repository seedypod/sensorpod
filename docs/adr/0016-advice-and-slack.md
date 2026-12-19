---
type: "Decision record"
title: "ADR 0016: What to do about the water, and saying it in Slack"
description: "On a hydroponic box the API and the page say what to do next about the water, conductivity before pH and nothing while a top-off settles; with a Slack webhook in the config the box also posts when a top-off is noticed and when it has settled, and a summary of the last 24 hours each day."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2026-12-19T07:30:00+00:00"}
sources: [{"resource": "./0007-what-the-page-is-told.md", "title": "ADR 0007: What the box says about a reading"}, {"resource": "./0015-top-offs.md", "title": "ADR 0015: A sudden fall in conductivity is a top-off, not drift"}, {"resource": "./0005-readings-and-publishing.md", "title": "ADR 0005: Readings, calibration and publishing"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/advice.rs", "title": "crates/sensorsd/src/advice.rs: what to do, in order"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/notify.rs", "title": "crates/sensorsd/src/notify.rs: the messages, the webhook and the daily time"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/src/api/notify.rs", "title": "crates/sensorsd/src/api/notify.rs: GET /api/summary and POST /api/summary/send"}, {"resource": "https://api.slack.com/messaging/webhooks", "title": "Slack: sending messages using incoming webhooks"}]
---

# ADR 0016: What to do about the water, and saying it in Slack

**Status:** Proposed
**Date:** 2026-12-18

## Context

The page says where a reading sits: "EC 2.50 mS/cm against 1 to 2". It
doesn't say what to do, and with two readings off the order matters. After
the first box's top-off, with pH and conductivity both still above target,
the right next step was more plain water and no nutrients, then pH Down,
in that order: the water that lowers conductivity moves pH too, so pH
adjusted first is adjusted twice.

The owner isn't looking at the page when the water changes. They asked for
the action item in Slack when a top-off lands, and a daily line on pH and
conductivity with their trend.

## Decision

1. **Advice is the box's**, like every judgement
   ([ADR 0007](0007-what-the-page-is-told.md)): `/api/readings` carries
   `advice`, a list of `{about, text}` in the order to act on, and the page
   shows it under the verdict as it is. Slack gets the same lines.
2. **The rules**, for `usage = "hydroponics"` only:
   - A top-off still settling: wait, and nothing else is said.
   - Conductivity above target: plain water, no nutrients. Below: nutrients
     a little at a time.
   - pH above target: pH Down a few drops at a time, 15 to 20 minutes
     between; below: pH Up. When conductivity is off too, after it.
   - Only readings the box stands by are advised on: calibrated, fresh and
     not doubted.
   No amounts are given. The box doesn't know the tank's volume or what the
   nutrients are.
3. **Slack is a webhook in the config file**, `[notify.slack]`. It is a
   secret (whoever has it can post to the channel), so it is kept as a
   token is: never in a reply, never in the log, and the HTTP client's
   errors are stripped of their URL. The page can't set it.
4. **Three messages.** A top-off noticed: what moved, and to wait. A
   top-off settled: before and after, and what to do. Each day at `daily`,
   by the box's clock: per probe the newest value, the change against the
   first hour of the last 24, the day's low and high and where it sits
   against its target; the top-offs; what to do. Times are written so Slack
   shows them in the reader's zone.
5. **Never in the way.** Messages are composed and sent on tasks of their
   own. One that Slack doesn't take is tried three times over a little more
   than a minute and then dropped. `/api/health` reports `slack` (`idle`,
   `ok`, `failing`, the last error) and it never makes the box `degraded`.
6. **The summary on request.** `GET /api/summary` gives the text on any
   box. `POST /api/summary/send` sends it to Slack now, at most once a
   minute: the API has no login, and the channel is someone's.

**Amended 2026-12-19: Slack, Discord or a custom webhook, chosen from the
page.** The same day the Slack webhook shipped, setting it meant an SSH
session and sudo for one line of config, and the owner asked for Discord
and an address of their own as well.

- **One outlet, three kinds.** `slack` posts `{"text"}` with Slack's bold
  and date markup; `discord` posts `{"content"}` with Discord's (`**bold**`,
  `<t:…:t>`), cut to its 2000 characters; `custom` posts
  `{"source", "event", "text", "sent"}` to any address, with plain text and
  `event` one of `top_off_detected`, `top_off_settled`, `summary`, `test`.
  The messages are composed once and marked up for where they go.
- **Set from the page.** Settings has a Notifications card: the kind, the
  address, the daily time, Save, and Send a test, which posts one message
  and reports the webhook's answer. `GET` and `PUT /api/notify` and
  `POST /api/notify/test` are behind it. A change applies at once.
- **Still a secret, now with a way in.** Decision 3 kept the address out of
  the page altogether. It may now be *given* from the page and is never
  given *back*: replies carry the kind and the host it names, nothing more.
  It is kept in `notify.toml` beside the history, readable by the daemon
  alone, and is in no backup. This widens what someone on the LAN can do:
  they can point the box's messages at an address of their own, or turn
  them off. They could already read everything those messages say.
- **The config file** takes `[notify]` with `kind`, `url` and `daily`
  (`[notify.slack]` is gone; it had been out for hours). The page's choice
  takes its place, `off` included, until the page lets go of it.
- `GET /api/summary` now gives plain text. `/api/health` reports `notify`
  where it had `slack`, on every box.

## Consequences

- This is the first thing the box sends beyond the LAN, and only when the
  owner puts a webhook in the config. Without one nothing changes, and the
  box still needs no way out.
- Messages are not queued across a restart, and a day's summary that
  failed is not sent late.
- A message can be sent by anyone on the LAN once a minute; it says only
  what the page already shows them.
- The advice is general hydroponic practice, not a recipe for a crop.
  seedypod, which knows what is planted, is the place for more.
