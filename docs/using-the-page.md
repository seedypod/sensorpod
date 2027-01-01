---
type: "Guide"
title: "Using the page"
description: "A tour of the box's local page for the person looking after a tank: what the Readings, Calibration, Settings and API views show, what each word and warning means and what to do about it, and a first calibration from dry probe to pH 10."
status: "draft"
generated: {"by": "claude/fable-5.2", "at": "2027-01-01T23:10:00+00:00"}
sources: [{"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/app.js", "title": "crates/sensorsd/assets/app.js: the Readings view, the verdict line, trends and charts"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/calibrate.js", "title": "crates/sensorsd/assets/calibrate.js: the calibration record, the wizard, clearing and earlier states"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/settings.js", "title": "crates/sensorsd/assets/settings.js: the Settings view"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/backup.js", "title": "crates/sensorsd/assets/backup.js: the Backup card"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/update.js", "title": "crates/sensorsd/assets/update.js: the Software card"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/crates/sensorsd/assets/util.js", "title": "crates/sensorsd/assets/util.js: the thresholds the page judges by"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ph.md", "title": "pH calibration protocol: order, buffers by temperature, slope, probe care"}, {"resource": "https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ec.md", "title": "EC calibration protocol: dry, low and high, and when readings change"}, {"resource": "./adr/0008-watching-a-probe.md", "title": "ADR 0008: Watching a probe (the steady rule, Save anyway, opening on a later point)"}, {"resource": "./adr/0013-calibration-snapshots.md", "title": "ADR 0013: Calibration snapshots"}]
---

# Using the page

The box serves one page, at `http://<the box>/` on your network: its
hostname with `.local` (for example `http://sensors.local`), or its IP
address. There is no login: anyone on the network can open it
([who is trusted with what](api.md#trust)). It works on a phone and on a
desk, in light or dark to match the device.

The page has four views, listed in the sidebar on a wide screen and along
the bottom on a phone: **Readings**, **Calibration**, **Settings** and
**API**. It opens on a loading screen, the logo with light climbing between
its layers, until the box's first answer.

New box? Go to [Your first calibration](#your-first-calibration): until the
probes are calibrated the numbers mean little.

## Readings

### The verdict line

One sentence at the top says how the water is. The page checks these in
order and stops at the first that holds, naming the probe it is about; the
rest of the sentence reports the other probe.

| It says | Meaning | What to do |
|---|---|---|
| **The … probe isn't answering** | The circuit gave no reading on the last round. The box's own words for why follow | Check the probe's cable and that its circuit is seated; Settings, then Probes, shows each circuit |
| **Can't vouch for …**, "its last reading is 4 min old" | The newest reading is older than three intervals (stale) | Usually passes by itself; if not, look at Settings for what has stopped |
| **Can't vouch for …**, "it hasn't been calibrated" | The circuit holds no calibration point | Calibrate; the line links there |
| **Can't vouch for …**, "the box doubts the last reading because …" | The box marked the reading `suspect`; see [why a reading is doubted](#why-a-reading-is-doubted) | Depends on the reason |
| **Top-off detected, waiting for it to settle** | Conductivity fell by a tenth or more between readings, which in a tank only added water does. The line says from what and when, and where the readings stand now. It stays until ten minutes of readings agree, 45 minutes at most, and the box reads every ten seconds meanwhile | Wait. Let the pump mix the tank before adjusting anything: what the probes read now is not yet the tank's |
| **pH is above target**, **Both probes are off target** | The reading is good but outside the target range you set | What the list under the verdict says, or change the target in Settings if it is wrong for your plants |
| **The water is fine** | Every probe is calibrated, fresh, not doubted and inside its target | Nothing |
| **Lost contact with the box** | Two polls in a row went unanswered. The page retries every 5 seconds and carries on by itself | Check the box has power and network |
| **The box is restarting to finish an update** | The silence is an update's restart | Wait; about twenty seconds |

Under the verdict the page lists what to do next, when there is something
to do: plain water when conductivity is above target, nutrients when it is
below, pH Down or pH Up for pH, a few drops at a time. Conductivity comes
first, because whatever moves it moves pH too. Nothing is listed for a
reading the page can't vouch for, and while a top-off settles the only
thing to do is wait.

A top-off is only noticed when the box is set up for hydroponics, which it
is unless its config file says otherwise (Settings, under Probes, shows
"Used for").

Being off target is the last thing checked on purpose: a reading the box
can't vouch for shouldn't send anyone to adjust a tank.

When every probe is off the same way it says so once: "Both probes are
above target", then each value against its target ("pH 7.67 against 5.5 to
6.5, and EC 3.07 mS/cm against 1 to 2"), then the trend once if the probes
share it. The reason a reading is doubted is said here and nowhere else;
the cards carry only the status word.

Beside the time ranges is **Live**. Press it and the box reads every ten
seconds for ten minutes, for when you are at the tank adding something
and want to watch it mix; press it again to stop. It lights by itself,
with the time it ends, when seedypod has asked because the pump is running
or the box is watching a top-off settle; those run their course. Under it
the page counts down to the next reading.

Numbers in the verdict and in the list under it are set apart as chips. A
pH chip carries a coloured edge for its side of neutral, in the colours of
the calibration solutions: red below 6, yellow from 6 to 8, blue above 8.
The colour is a reminder of the scale, not a judgement; whether a reading
is right for the tank is what the target says.

The same verdict shows on every view. On a wide screen it is a block in the
sidebar: the verdict in two words, then each probe's value with an arrow
for its trend; it links to Readings. On a phone it is a dot on the Readings
tab, in the verdict's colour.

### The cards

Each probe has a card: the value, a status chip, a line of facts, and a
chart.

- **The chip** is an icon and a word, never colour alone: Good, Above
  target, Below target, Doubted, Not calibrated, Stale, Not answering,
  Waiting (no reading yet) or No contact. A value the page can't vouch for
  is dimmed.
- **The trend's arrow** is green when the reading is heading back toward
  its target, amber when it is outside and moving further away, and plain
  otherwise. The sidebar's arrows follow the same rule.
- **The trend** compares the newest good reading with the one an hour
  before: "Up 0.12 over the last hour", or "Steady" when the change is
  under 0.05 pH or 0.025 mS/cm. It shows nothing until the box has a
  quarter of an hour of good readings. In the hour after a calibration it
  compares only what was read since, and says "Steady since calibration"
  until there is a quarter of an hour of that and a change worth the name.
  A top-off is treated the same way: "Settling after a top-off" while the
  water mixes, then "Steady since the top-off", counted from where it
  settled. A step is never reported as a trend.
- **Change** is the line under the trend: how far the reading has moved
  over the last hour, 6 hours, 24 hours and 7 days, side by side, as
  `uptime` gives its load averages: "Change 1h +0.01 6h −0.32 24h −0.27".
  Each figure is the average of the newest 15 minutes of good readings
  less the average of the same 15 minutes that long ago, so one noisy
  reading moves none of them. A top-off or a feed is in these figures: it
  is a change, though not a trend. A stretch the box has no readings from
  the start of is left out, and one with a calibration in it shows "–",
  because what was read before it is on another scale.
- **The target** is the range from Settings. It draws the band on the chart
  and decides "above" and "below". It never changes what is recorded or
  sent anywhere.
- **The note** under the value says when it was read.
- **One current value.** The headline, the tag at the end of the chart's
  line and the sidebar always show the same number. When the newest
  reading is doubted, that number is the last reading the box stands by,
  dimmed, and the note says when it was taken.

Under the range picker a line counts down: "next reading in 36 s". The page asks the box once per reading, just after
it is due, so the value on screen is at most a second or two behind the
box.

### Why a reading is doubted

The box, not the page, decides this, and stores the reason with the
reading ([ADR 0007](adr/0007-what-the-page-is-told.md)).

| Reason shown | Why |
|---|---|
| it was taken while the probe was being calibrated or handled | Someone is watching or calibrating this probe, so it is probably in a buffer or in the air. It ends when the wizard is finished or cancelled, or two minutes after it was last open |
| the value is outside what the probe can measure | The circuit returned a value beyond the probe's range |
| it was read without the water temperature | A temperature probe is configured and this read went without its value |
| the box's clock wasn't set yet | The box had not had the time from the network since it started, so the reading's time may be wrong |

Doubted readings are drawn differently on the charts, left out of the
minimum, average and maximum, and not sent to seedypod.

### The charts

Pick a range above the cards: **1h, 6h, 24h, 7d, 30d**. The same range
applies to every card.

The box keeps every reading it takes, each at its own time: one per probe
every interval (30 seconds by default, 10 while Live or while the pump or
a top-off has it reading fast). Nothing is rolled up into minutes or hours
when it is stored. Only the drawing is: a range with more than 500
readings is drawn as averages, 5 minutes each over 24 hours and 2 hours
each over 30 days, and zooming in gets back to the readings themselves.

- **Point at the chart**, or tap it, and the reading there is marked with
  its value and time beside it; drawn as averages, also the lowest and
  highest in that average. The same words are on the line under the chart.
  The arrow keys step through the readings.
- **Zoom in** by dragging across the stretch you want, by pinching with
  two fingers, or with Ctrl and the scroll wheel (a pinch on a trackpad).
  From the keyboard, plus and minus zoom about the marked reading. Every
  card zooms together. The box is asked for that stretch's own readings,
  so a zoomed chart shows each one once the stretch holds 500 or fewer,
  and closer averages until then. Zooming stops at two minutes.
- **Zoom back out** with the button that appears beside the ranges and
  names the stretch shown, by double-clicking a chart, by pressing 0, or
  by picking a range. A stretch that reaches now keeps up with new
  readings; one that ends earlier stays where it is.

- A short range is drawn reading by reading. A long one is drawn as
  averages with their lowest and highest, so a spike still shows.
- The shaded band is the target range.
- The scale fits the target and the readings the box stands by. A doubted
  reading never sets it: one that lies beyond it is a small arrow pinned to
  the top or bottom edge, one inside it a hollow ring, and a run of them is
  thinned to one mark every few pixels. None is joined to the line.
- A calibration is one shaded span labelled "calibrating", from its first
  doubted reading to its last.
- **min, avg, max** under the chart cover the range shown, good readings
  only. If the range holds a calibration they cover what was read since
  it, and the line beside them says so: "Since 07:32, calibration left out
  · calibrated 43 min ago".
- A gap in the line is a time the box took no reading (it was off, or the
  probe wasn't answering).
- Move over the chart, or use the arrow keys on it, to read a single
  point.
- A new reading joins the end of the line as it is taken.

**The light and pump lane.** If the box is given an event source
([Connecting to seedypod](seedypod.md)), a lane under each chart's axis
shows a faint bar while the grow light was on and a block for each pump
run. They are kept out of the plot so they never compete with the target
band. That makes a dip explainable: pH and conductivity often move when the
pump stirs the tank. No source, or a source that is down, only means no
lane; it is never an error.

One legend under the cards names whatever the charts are showing just now:
a calibration, readings beyond the axis, a gap, the lane.

## Calibration

Calibration lives on the circuits themselves. The box drives it and keeps
a record; nothing remote can calibrate the box.

### The record

Each probe has a panel with a table of the calibration in force: one row
per point, with the solution it was saved in, what the probe read just
before the point was stored, and when. A row saying "not saved" is a point
the circuit doesn't hold.

Under the table:

- **On the circuit: 3 of 3 points.** The circuit's own count. For
  conductivity it reads "2 of 2 (dry and low count with high)": the circuit
  only reports a finished calibration.
- **Probe response** (pH only): how the probe compares with an ideal one,
  from the circuit: acid side and base side in percent, and the offset at
  pH 7 in millivolts. See [the response figures](#the-response-figures).
- **These points weren't saved from this box**: the circuit holds a
  calibration the box has no record of (it was calibrated elsewhere).

The last line of the panel is the nudge: "Nothing to do", or what needs
doing.

| Nudge | What to do |
|---|---|
| Not calibrated. Don't rely on these readings until it is | Calibrate |
| Calibrated at 1 of 3 points: accurate near those, less so across the whole range | Fine near pH 7; add the other points when you can |
| The base side came out at 89.2 %… | See [the response figures](#the-response-figures) |
| Last calibrated over a year ago | Calibrate again |
| The box can't ask the circuit right now | The circuit isn't answering; check the probe and try again |

### The wizard

**Calibrate…** opens a wizard for that probe. It saves one point per step,
and each point is stored on the circuit the moment you save it, so you can
stop after any step.

1. **The introduction** lists what you need. **Start** begins at the first
   point. If earlier points are already on the circuit, the introduction
   also offers the later ones ("pH 4.00 buffer", "pH 10.00 buffer"), so you
   can store or redo one point without repeating the ones before it. On a
   phone, keep the screen on: the page can't hold it awake.
2. **Each step** tells you what to do with the probe, then shows the live
   reading, about once a second, with a trace of the last thirty seconds.
3. **Settling.** The box wants the reading to hold still before a point is
   saved. It is *steady* when the highest and lowest of the last ten
   seconds differ by less than 0.02 pH, or 1 % of the reading for
   conductivity. Two dashed lines over the last ten seconds of the trace
   show that allowance: when the trace fits between them, the reading is
   steady, the lines turn green and **Save this point** lights up.
4. **The buffer's value.** The field under the reading holds the solution's
   nominal value. Change it only if your solution is away from 25 °C, to
   the value on the bottle's table.
5. **Save this point** stores it. The page then says what the probe read
   in the solution and offers the next step.

Things that can happen on the way:

- **Save anyway…** appears once ten seconds have been watched and the
  reading still moves. A probe that drifts a little may never hold within
  0.02. It shows the spread against the threshold and asks once more. The
  circuit stores whatever it reads at that moment, so a point saved while
  the reading moves is that much less exact; wait as long as you reasonably
  can first.
- **Is this the right cup?** asks before saving when a steady reading is
  far from the solution: more than 1.0 pH, more than 30 % for
  conductivity, or not near zero for a dry probe. An uncalibrated
  conductivity probe can honestly read some way off; if the bottle is
  right, save.
- **The reading won't settle** ends a step after two minutes without a
  steady reading, with things to check. Nothing was saved. Try again.
- **No signal** means a conductivity probe reads zero in a solution: it
  isn't measuring it. Check the plug and for air between the plates.
- **That point wasn't saved** shows the box's reason. Unless it says the
  box can't tell, nothing changed on the circuit.

**What each point does**

| Probe | Point | Effect |
|---|---|---|
| pH | 7.00 (mid) | Always first. **It clears the 4.00 and 10.00 points**, which must be done again after it |
| pH | 4.00 (low), 10.00 (high) | Each takes effect at once. One or two points are a valid, narrower calibration |
| EC | Dry | Always first, in air |
| EC | 12,880 µS/cm (low) | Stored, but **readings don't change yet** |
| EC | 80,000 µS/cm (high) | Low and high take effect together |

Readings taken while a wizard is open are marked as doubted. That ends
when the last point is saved, when you cancel or finish later, or two
minutes after the page last looked at the probe if it was simply closed.
Put the probe back in the tank as soon as you finish: from then on its
readings count.

### The response figures

After all three pH points the circuit reports how the probe behaves:

- **Both sides above 90 %, offset within ±15 mV:** a healthy probe. The
  page says "Probe response good".
- **The base side a little under 90 %, the acid side fine:** suspect the
  pH 10.00 buffer before the probe. It takes up carbon dioxide from the
  air and drifts down once opened, so a probe is told that a solution
  nearer 9.8 is 10.00. Redo that one point with fresh buffer, from the
  wizard's introduction. A brand-new probe with an 89 % base side is this,
  not a fault.
- **The acid side a little under 90 %, the base side fine:** suspect the
  4.00 buffer, or a point saved before the reading settled. Redo that
  point.
- **Both sides low, or far apart, with a slow response:** the probe is
  ageing. Calibrate again with fresh buffers; if it stays, replace it.
- **A large offset alone:** often a contaminated 7.00 buffer. Start again
  from fresh 7.00.

The figures only change when a point is saved.

### Stored readings

Readings taken before a calibration are on the old scale. They stay in
the charts and feed the hourly trend until they age out, so just after a
first calibration the page can say "up 3.5 over the last hour" when
nothing moved but the scale.

The **Stored readings** card clears them: one probe's, or all. It asks
first. Clearing deletes the readings from this box's charts, history and
API for good, including any not yet sent to seedypod. It leaves the
calibration record alone, and what seedypod already received stays there.

### Earlier states

The box keeps a copy of what each circuit holds after every saved point,
and before a clear or a new first point replaces it
([ADR 0013](adr/0013-calibration-snapshots.md)). **Earlier states**, under
each probe's record, lists them: when, how many points, and why it was
kept. **Restore…** puts one back on the circuit, keeping what the circuit
holds now first.

> **Restore has not been verified on the real circuits yet.** Reading a
> calibration off a circuit has; writing one back has only run against the
> simulated circuits. Until it has been checked, treat Restore as a last
> resort and expect to recalibrate if it goes wrong.

**Clear…** deletes a circuit's calibration. Its state just before is kept
under Earlier states.

## Your first calibration

About twenty minutes. You need: the two conductivity solutions (12,880 and
80,000 µS/cm), pH 7.00, 4.00 and 10.00 buffers, a cup of clean water for
rinsing, and paper towel. Everything at about room temperature.

**Conductivity first** (its solutions are salty; rinse well before pH):

1. Calibration, then **Calibrate…** on the conductivity probe, then Start.
2. **Dry.** Dry the probe completely, between the plates too, and hold it
   in the air. It should read at or near zero. Save.
3. **12,880 µS/cm.** Stand the probe in the solution, sensing area
   covered, and tap out bubbles. Wait for steady, not for the right
   number: an uncalibrated probe can read some way off, and the reading
   won't change after this step either. Save.
4. **80,000 µS/cm.** Rinse, dry, stand it in the solution, tap out
   bubbles. Save. The readings are now calibrated.

**Then pH:**

1. **Calibrate…** on the pH probe, then Start.
2. **pH 7.00.** Rinse the probe, stand it in the buffer with the tip
   covered, stir once and leave it still. A probe just out of its storage
   solution can take a few minutes. Save.
3. **pH 4.00.** Rinse well, so no 7.00 is carried over. Same again. If it
   keeps moving by a few hundredths after several minutes, use Save
   anyway….
4. **pH 10.00.** Rinse, same again. Use buffer poured fresh from a bottle
   that has been kept closed: this is the buffer that goes off.
5. Check the **Probe response** line. Both sides above 90 % is the aim.
6. Rinse the probe and return both to the tank. Keep the pH probe's tip
   wet whenever it is out of the water, in its soaker bottle.

Afterwards, clear the [stored readings](#stored-readings) so the charts
start on the calibrated scale, and download a
[backup](#backup) from Settings.

Don't recalibrate more often than needed: Atlas's advice for hydroponics
is once a year for a new pH probe, and a careless recalibration costs more
accuracy than a year's drift
([pH calibration protocol](https://github.com/seedypod/sensorpod/blob/dev/knowledge/calibration/ph.md)).

## Settings

### What you can change here

Three things, and nothing reaches the box until **Save to the box**:

- **Name**: what you call this box, shown beside the logo. Empty shows its
  address.
- **Reading interval**: 30 seconds, 1, 5 or 15 minutes. A reading counts
  as stale after three intervals, so this changes that too.
- **Target ranges**: where each reading should sit.

The box's config file stays as it was: the page's changes are kept beside
the history and laid over the file's values
([Configuration](configuration.md#settings-changed-from-the-page)). A
setting changed from the page says so, with the file's value and a link to
go back to it.

### Notifications

Where the box sends word when you aren't looking at it: a message when it
notices a top-off, another when the top-off has settled with what to do
about the water, and a summary of the last 24 hours each day.

Choose **Slack**, **Discord** or **Custom**, paste the webhook's address
(the card says where to find one in each), set the time for the daily
summary or clear it for none, and Save. **Send a test** posts one message
and says whether the other end took it. Delivery shows how the last
message fared.

The address is a secret: whoever has it can post to your channel. Once
saved, the box never shows it again, only the host it names; paste a new
one to replace it. It isn't in a backup.

### What you can only read here

Probes and their bus addresses, how many readings are kept, the clock,
where the page is served, publishers, and event sources. Publishers and
event sources each show their state:

| State | Meaning |
|---|---|
| ok | Delivering, or caught up |
| backing off | The last attempt failed; it is retried by itself |
| unauthorized | The other end doesn't accept the token. Fix the token in the config file |
| rejected | The other end turns down what is sent |
| failing (events) | The source didn't answer. The charts are drawn without shading |

They are set in the config file only: a publisher's address and token
aren't changed from a page anyone on the network can open.

### Backup

**Download backup** saves one file, `sensors-backup-<date>.json`: what
this page has changed, and each probe's calibration read off its circuit.
Making one changes nothing on the box; readings wait a few seconds while
the circuits are asked. The config file, the history and publisher tokens
aren't in it. Take one after every calibration.

**Restore from a file…** puts a backup back, asking which parts. The
calibration part carries the same warning as
[Earlier states](#earlier-states): writing a calibration to a real circuit
has not been verified yet.

### Software

The build the box runs, and the newest on its channel (`stable` follows
releases; `dev` follows the newest build of the dev branch). **Check now**
looks; **Install update** installs it. Readings pause for a few seconds
while `sensorsd` restarts, and if the new build doesn't answer, the box
goes back to the one it had. The channel, and whether updates install by
themselves, are in the [config file](configuration.md#update).

## API

A read-only browser for the box's own endpoints: pick one, see its live
answer refreshed every ten seconds, and copy the address, a `curl` line or
the JSON. It is the quickest way to see exactly what a script or Home
Assistant would be given. The whole API, with the routes that change
things, is in the [Local API](api.md) reference.
