// The demo's box: answers the page's requests to /api/ from a made-up tank, in the
// browser. Nothing here is the product. The page in crates/sensorsd/assets is served
// as it is; this stands where sensorsd would, with the shapes docs/api.md gives.
//
// The tank is a function of time, so a month of history costs nothing to keep: the
// plants drink, conductivity and pH creep up, and every three days someone tops it
// off. What a visitor changes (settings, calibration, the webhook's kind) lives in
// memory and is gone on reload. No request ever leaves the page.

const S = 1000, MIN = 60 * S, HOUR = 60 * MIN, DAY = 24 * HOUR;

const UNIT = { ph: "pH", ec: "mS/cm", water_temp: "°C" };
const SENSORS = ["ph", "ec", "water_temp"];
const ADDRESS = { ph: 99, ec: 100, water_temp: 102 };
const CIRCUIT = { ph: ["pH", "2.14"], ec: ["EC", "2.16"] };
const POINTS = { ph: ["mid", "low", "high"], ec: ["dry", "low", "high"] };
// The usual solution for each point, and the references the box accepts: [default, above, at most].
const REFERENCE = {
  ph: { mid: [7, 6, 8], low: [4, 1, 6], high: [10, 8, 13] },
  ec: { dry: null, low: [12.88, 0, 200], high: [80, 0, 200] },
};
const LIMITS = {
  name_max_chars: 40, interval_choices: [30, 60, 300, 900], interval_min_s: 4,
  targets: { ec: { low: 0, high: 200 }, ph: { low: 0, high: 14 }, water_temp: { low: 0, high: 50 } },
};
const FILE = {
  name: null, interval_s: 60,
  targets: { ph: { low: 5.5, high: 6.5 }, ec: { low: 1.2, high: 2 }, water_temp: { low: 18, high: 24 } },
};

// The tank's cycle: a top-off every three days, the last one five hours before the page opened.
const CYCLE = 3 * DAY, SINCE_TOP_OFF = 5 * HOUR, SETTLE = 14 * MIN, KEPT = 45 * DAY;
const BOOST_S = 10, SESSION = 2 * MIN, WATCH_LAPSE = 5 * S, SNAPSHOTS_KEPT = 50;

const iso = (ms) => new Date(ms).toISOString();
const round = (value, digits) => Number(value.toFixed(digits));
const copy = (value) => JSON.parse(JSON.stringify(value));

// A number in [-1, 1) that is always the same for the same two whole numbers.
function jitter(a, b) {
  let x = Math.imul(a ^ 0x9e3779b9, 0x85ebca6b) ^ Math.imul(b + 0x7f4a7c15, 0xc2b2ae35);
  x ^= x >>> 15; x = Math.imul(x, 0x2c1b3c6d); x ^= x >>> 12; x = Math.imul(x, 0x297a2d39); x ^= x >>> 15;
  return (x >>> 0) / 2147483648 - 1;
}

class Refused extends Error {
  constructor(status, error, message, more) {
    super(message);
    this.status = status;
    this.body = { error, message, ...more };
  }
}
const bad = (message) => new Refused(400, "bad_request", message);
// An answer that isn't a plain 200.
class Answer {
  constructor(status, body) { this.status = status; this.body = body; }
}

export function createSim({ now = Date.now, build = {} } = {}) {
  const started = now();
  const anchor = Math.floor((started - SINCE_TOP_OFF) / MIN) * MIN;
  const version = build.version || "0.1.0", commit = build.commit || "0".repeat(40);
  const running = { version, commit, build: version + "+" + commit.slice(0, 7) };

  const box = {
    saved: { name: "Demo tank", targets: {} },
    revision: 1,
    // How far apart readings were taken, oldest first; a change adds one.
    paces: [{ from: started - KEPT, every_s: FILE.interval_s }],
    intervals: [{ from: started - KEPT, interval_s: FILE.interval_s }],
    boosts: [],
    cleared: {},
    handled: { ph: [], ec: [], water_temp: [] },
    watch: null,
    calibration: {},
    snapshots: { ph: [], ec: [] },
    nextSnapshot: 1,
    notify: { kind: null, host: null, daily: null, from_page: false, state: "off", last_success: null, last_error: null, tested: 0, summarised: 0 },
    update: { latest: null, checkAt: null, checking: null, run: null, last: null },
  };

  // ---- the water ------------------------------------------------------------------

  const local = (t) => t - new Date(t).getTimezoneOffset() * MIN;
  // The water at `t`, before any noise: where it is in the cycle since the last top-off.
  function water(sensor, t) {
    const since = (((t - anchor) % CYCLE) + CYCLE) % CYCLE, part = since / CYCLE;
    const daily = Math.sin(((local(t) % DAY) / DAY - 0.375) * 2 * Math.PI);
    if (sensor === "ec") return 1.46 + 0.42 * part + 0.42 * Math.exp(-since / (2.5 * MIN));
    if (sensor === "ph") return 5.92 + 0.4 * Math.pow(part, 0.8) + 0.4 * Math.exp(-since / (5 * MIN)) + 0.025 * daily;
    return 21.3 + 1.2 * daily;
  }
  const NOISE = { ph: 0.008, ec: 0.006, water_temp: 0.04 };
  const DIGITS = { ph: 2, ec: 2, water_temp: 1 };
  function reading(sensor, t) {
    const k = Math.round(t / (10 * S)), slow = jitter(SENSORS.indexOf(sensor) + 7, Math.round(t / (20 * MIN)));
    return round(water(sensor, t) + NOISE[sensor] * (jitter(SENSORS.indexOf(sensor), k) + slow), DIGITS[sensor]);
  }
  const lastTopOff = (t) => anchor + Math.floor((t - anchor) / CYCLE) * CYCLE;
  const settling = (t) => t - lastTopOff(t) < SETTLE;

  // ---- when readings were taken ----------------------------------------------------

  // A boost that has run out hands the pace back, noted the next time anyone asks.
  function settle(t) {
    const held = box.boosts.length;
    box.boosts = box.boosts.filter((b) => b.until > t);
    if (held && !box.boosts.length) pace(Math.min(t, box.boostEnds), settings().interval_s);
    if (box.watch && t - box.watch.asked > WATCH_LAPSE) box.watch = null;
    const u = box.update;
    if (u.checking != null && t - u.checking >= 2 * S) {
      u.latest = { ...running, built: iso(started - 6 * HOUR), checked: iso(t) };
      u.checkAt = t; u.checking = null;
    }
    if (u.run != null && t - u.run >= 6 * S) {
      u.last = { state: "refused", at: iso(t), channel: "dev", from: { version, commit: commit.slice(0, 7) }, to: { version, commit },
        code: "up_to_date", message: "the box is already on the newest dev build" };
      u.latest = { ...running, built: iso(started - 6 * HOUR), checked: iso(t) };
      u.checkAt = t; u.run = null;
    }
  }
  function pace(from, every_s) {
    const last = box.paces[box.paces.length - 1];
    if (last.every_s === every_s) return;
    if (last.from >= from) last.every_s = every_s; else box.paces.push({ from, every_s });
  }
  // The times a reading was taken in [from, to), oldest first.
  function* times(sensor, from, to) {
    from = Math.max(from, started - KEPT, box.cleared[sensor] || 0);
    const offset = SENSORS.indexOf(sensor) * 900;
    for (let i = 0; i < box.paces.length; i++) {
      const every = box.paces[i].every_s * S, a = Math.max(from, box.paces[i].from), b = Math.min(to, i + 1 < box.paces.length ? box.paces[i + 1].from : Infinity);
      for (let t = Math.ceil((a - offset) / every) * every + offset; t < b; t += every) yield t;
    }
  }
  const doubted = (sensor, t) => box.handled[sensor].some((h) => t >= h.from && t < h.to);
  function touch(sensor, t) {
    const spans = box.handled[sensor], open = spans[spans.length - 1];
    if (open && open.to >= t) open.to = t + SESSION; else spans.push({ from: t, to: t + SESSION });
  }
  function newest(sensor, t) {
    // Far enough back to find the last reading of the pace before this one, just after a change.
    const back = Math.max(...box.paces.slice(-2).map((p) => p.every_s)) * S;
    let found = null;
    for (const ts of times(sensor, t - back - 2 * S, t + 1)) found = ts;
    return found;
  }

  // ---- settings ----------------------------------------------------------------------

  function settings() {
    const s = box.saved;
    return {
      name: s.name === undefined ? FILE.name : s.name,
      interval_s: s.interval_s === undefined ? FILE.interval_s : s.interval_s,
      targets: Object.fromEntries(SENSORS.map((k) => [k, { ...(s.targets[k] || FILE.targets[k]) }])),
    };
  }
  const settingsVersion = () => (0x5eed0000 + box.revision).toString(16).padStart(16, "0");
  function settingsView() {
    const s = box.saved;
    return {
      version: settingsVersion(), ...settings(),
      from_page: [...["name", "interval_s"].filter((k) => s[k] !== undefined), ...SENSORS.filter((k) => s.targets[k]).map((k) => "targets." + k)],
      file: copy(FILE), limits: copy(LIMITS), restart_pending: false,
      file_only: {
        path: "/etc/sensorsd/config.toml", listen: "0.0.0.0:80", usage: "hydroponics",
        probes: SENSORS.map((sensor) => ({ sensor, address: ADDRESS[sensor] })),
        history: { retention_days: 365 },
        publishers: [{ name: "seedypod", kind: "seedypod", url: "http://tower.example:3000" }],
        events: [{ name: "seedypod", url: "http://tower.example:3000", kinds: null }],
      },
    };
  }
  // What a change would leave saved, or the fields that can't be used.
  function checked(change, onto) {
    const next = { ...onto, targets: { ...onto.targets } }, fields = {};
    for (const key of Object.keys(change)) {
      if (!["name", "interval_s", "targets"].includes(key)) throw bad("unknown field `" + key + "`");
    }
    if ("name" in change) {
      const name = change.name;
      if (name === null) delete next.name;
      else if (typeof name !== "string" || !name.trim()) fields.name = "The name can't be empty.";
      else if ([...name].length > LIMITS.name_max_chars) fields.name = "The name can be at most 40 characters.";
      else next.name = name.trim();
    }
    if ("interval_s" in change) {
      if (change.interval_s === null) delete next.interval_s;
      else if (!LIMITS.interval_choices.includes(change.interval_s)) fields.interval_s = "The interval must be 30 seconds, 1, 5 or 15 minutes.";
      else next.interval_s = change.interval_s;
    }
    for (const [sensor, target] of Object.entries(change.targets || {})) {
      if (!SENSORS.includes(sensor)) throw bad("this box has no \"" + sensor + "\" probe");
      if (target === null) { delete next.targets[sensor]; continue; }
      const limit = LIMITS.targets[sensor], { low, high } = target || {};
      for (const [end, value] of [["low", low], ["high", high]]) {
        if (typeof value !== "number" || value < limit.low || value > limit.high) fields["targets." + sensor + "." + end] = "Must be between " + limit.low + " and " + limit.high + ".";
      }
      if (typeof low === "number" && typeof high === "number" && low >= high) fields["targets." + sensor + ".high"] = "The highest must be above the lowest.";
      next.targets[sensor] = { low, high };
    }
    if (Object.keys(fields).length) throw new Refused(422, "invalid_settings", "Nothing was saved: some values can't be used.", { fields });
    return next;
  }
  function keep(next, t) {
    const before = settings().interval_s;
    box.saved = next;
    box.revision++;
    const after = settings().interval_s;
    if (after !== before) {
      box.intervals.push({ from: t, interval_s: after });
      if (!box.boosts.length) pace(t, after);
    }
  }

  // ---- readings ----------------------------------------------------------------------

  function boostView(t) {
    const reasons = box.boosts.slice().sort((a, b) => a.until - b.until).map((b) => ({ reason: b.reason, until: iso(b.until) }));
    return { active: reasons.length > 0, interval_s: reasons.length ? BOOST_S : settings().interval_s,
      until: reasons.length ? reasons[reasons.length - 1].until : null, reasons };
  }
  function topOff(t) {
    const at = lastTopOff(t);
    if (t - at >= DAY || at < started - KEPT) return null;
    const done = t - at >= SETTLE, level = (when) => ({ ec: reading("ec", when), ph: reading("ph", when) });
    return { state: done ? "settled" : "settling", at: iso(at + MIN), settled_at: done ? iso(at + SETTLE) : null,
      before: level(at - 10 * MIN), after: done ? level(at + SETTLE) : null };
  }
  function span(target, unit) { return target.low + " to " + target.high + (unit === "pH" ? "" : " " + unit); }
  // The wording is crates/sensorsd/src/advice.rs's.
  function advice(t, entries) {
    if (settling(t)) return [{ about: "top_off", text: "Wait for the top-off to settle before adjusting anything: let the pump mix the tank, about 20 to 30 minutes." }];
    const stood = (sensor) => { const r = entries.find((e) => e.sensor === sensor); return r && r.status === "good" && r.calibrated ? r : null; };
    const said = [], ec = stood("ec"), ph = stood("ph");
    if (ec && ec.position !== "within") {
      said.push({ about: "ec", text: ec.position === "above"
        ? "EC is above target: add plain water, no nutrients, until it is within " + span(ec.target, "mS/cm") + ". If the tank is full, take some out first."
        : "EC is below target: add nutrients a little at a time, and let each addition mix before reading again, until it is within " + span(ec.target, "mS/cm") + "." });
    }
    if (ph && ph.position !== "within") {
      const lead = said.length ? "once EC is in range (changing it shifts pH too), add" : "add";
      said.push({ about: "ph", text: "pH is " + ph.position + " target: " + lead + " " + (ph.position === "above" ? "pH Down" : "pH Up")
        + " a few drops at a time. Wait 15 to 20 minutes and read again before adding more, until it is within " + span(ph.target, "pH") + "." });
    }
    return said;
  }
  function entry(sensor, t) {
    const ts = newest(sensor, t), target = settings().targets[sensor], suspect = ts != null && doubted(sensor, ts);
    const value = ts == null ? null : reading(sensor, ts);
    return {
      sensor, unit: UNIT[sensor], value, ts: ts == null ? null : iso(ts), quality: ts == null ? null : suspect ? "suspect" : "good",
      flag: suspect ? "calibration" : null, age_s: ts == null ? null : Math.round((t - ts) / S),
      status: ts == null ? "waiting" : suspect ? "suspect" : "good", error: null,
      calibrated: sensor === "water_temp" ? null : box.calibration[sensor].points > 0, target,
      position: value == null ? null : value < target.low ? "below" : value > target.high ? "above" : "within",
    };
  }
  function readings(t) {
    const entries = SENSORS.map((sensor) => entry(sensor, t)), boost = boostView(t), s = settings();
    return { now: iso(t), name: s.name, interval_s: boost.interval_s, stale_after_s: 3 * s.interval_s, clock_synchronized: true,
      boost: boost.active ? boost : null, top_off: topOff(t), advice: advice(t, entries), readings: entries };
  }

  // ---- history -----------------------------------------------------------------------

  function whole(query, key, fallback, low, high) {
    if (!query.has(key)) return fallback;
    const n = Number(query.get(key));
    if (!Number.isInteger(n) || n < low || n > high) throw bad("`" + key + "` must be a whole number from " + low + " to " + high);
    return n;
  }
  function bounds(query, t) {
    const at = (key) => {
      const ms = Date.parse(query.get(key));
      if (Number.isNaN(ms)) throw bad("`" + key + "` must be an RFC 3339 time, such as 2026-12-18T07:00:00Z");
      return ms;
    };
    if (query.has("from") && query.has("last")) throw bad("send `from` or `last`, not both");
    const to = query.has("to") ? at("to") : t;
    let from;
    if (query.has("from")) from = at("from");
    else {
      const last = /^([1-9]\d{0,5})([mhd])$/.exec(query.get("last") || "24h");
      if (!last) throw bad("`last` must be a whole number of minutes, hours or days, such as 90m, 24h or 7d");
      from = to - Number(last[1]) * { m: MIN, h: HOUR, d: DAY }[last[2]];
    }
    if (from >= to) throw bad("`from` must be before `to`");
    return { from, to };
  }
  function intervalsIn(from, to) {
    const out = [];
    for (const [i, change] of box.intervals.entries()) {
      const ends = i + 1 < box.intervals.length ? box.intervals[i + 1].from : Infinity;
      if (change.from < to && ends > from) out.push({ from: iso(change.from), interval_s: change.interval_s });
    }
    return out;
  }
  function stored(sensor, ts) {
    const suspect = doubted(sensor, ts);
    return { value: reading(sensor, ts), ts: iso(ts), quality: suspect ? "suspect" : "good", flag: suspect ? "calibration" : null };
  }
  function history(sensor, query, t) {
    const { from, to } = bounds(query, t), limit = whole(query, "limit", 1000, 1, 10000), rows = [];
    let truncated = false;
    for (const ts of times(sensor, from, to)) {
      if (rows.length === limit) { truncated = true; break; }
      rows.push(stored(sensor, ts));
    }
    return { sensor, unit: UNIT[sensor], from: iso(from), to: iso(to), limit, truncated,
      next_from: truncated ? iso(Date.parse(rows[rows.length - 1].ts) + 1) : null, intervals: intervalsIn(from, to), readings: rows };
  }
  function buckets(sensor, query, t) {
    const { from, to } = bounds(query, t), count = whole(query, "buckets", 240, 1, 2000), width = Math.ceil((to - from) / count), out = [];
    let open = null;
    const close = () => {
      if (!open) return;
      const all = open.values, good = open.good, mean = (list) => round(list.reduce((a, b) => a + b, 0) / list.length, 4);
      out.push({ start: iso(open.start), mean: mean(all), min: Math.min(...all), max: Math.max(...all), count: all.length, suspect: all.length - good.length,
        calibration: all.length - good.length, good_mean: good.length ? mean(good) : null, good_min: good.length ? Math.min(...good) : null, good_max: good.length ? Math.max(...good) : null });
    };
    for (const ts of times(sensor, from, to)) {
      const start = from + Math.floor((ts - from) / width) * width;
      if (!open || open.start !== start) { close(); open = { start, values: [], good: [] }; }
      const value = reading(sensor, ts);
      open.values.push(value);
      if (!doubted(sensor, ts)) open.good.push(value);
    }
    close();
    return { sensor, unit: UNIT[sensor], from: iso(from), to: iso(to), bucket_s: width / S, intervals: intervalsIn(from, to), buckets: out };
  }
  function count(sensor, t) {
    let n = 0;
    for (const ts of times(sensor, 0, t + 1)) if (ts) n++;
    return n;
  }
  function clear(sensors, t) {
    let cleared = 0;
    for (const sensor of sensors) { cleared += count(sensor, t); box.cleared[sensor] = t; }
    return cleared;
  }

  // ---- events --------------------------------------------------------------------------

  // What a tower would report: the light from 06:00 to 22:00 by the viewer's clock, the pump for five minutes every two hours.
  function events(query, t) {
    const { from, to } = bounds(query, t);
    if (to - from > 400 * DAY) throw bad("the span may be at most 400 days");
    const asked = (query.get("kinds") || "").split(",").filter(Boolean), wants = (kind) => !asked.length || asked.includes(kind);
    const out = [], shift = new Date(t).getTimezoneOffset() * MIN, until = Math.min(to, t);
    for (let day = Math.floor(local(from) / DAY) * DAY - DAY; day + shift < until; day += DAY) {
      const on = day + 6 * HOUR + shift, off = day + 22 * HOUR + shift;
      if (wants("light") && on < until && off > from) out.push({ kind: "light", start: iso(on), end: off > t ? null : iso(off), level: 0.8 });
    }
    for (let start = Math.floor(from / (2 * HOUR)) * 2 * HOUR; start < until; start += 2 * HOUR) {
      const end = start + 5 * MIN;
      if (wants("pump") && end > from) out.push({ kind: "pump", start: iso(start), end: end > t ? null : iso(end) });
    }
    out.sort((a, b) => (a.start < b.start ? -1 : a.start > b.start ? 1 : a.kind < b.kind ? -1 : 1));
    return { from: iso(from), to: iso(to), kinds: ["light", "pump"].filter(wants), events: out, truncated: false };
  }

  // ---- calibration -----------------------------------------------------------------------

  for (const [sensor, days] of [["ph", 41], ["ec", 41]]) {
    const at = started - days * DAY, was = { ph: [7.08, 4.11, 9.86], ec: [0, 12.61, 78.4] }[sensor];
    const record = POINTS[sensor].map((point, i) => ({ point, at: iso(at + i * 4 * MIN), reference: REFERENCE[sensor][point] ? REFERENCE[sensor][point][0] : null, reading: was[i] }));
    box.calibration[sensor] = { points: sensor === "ph" ? 3 : 2, record, log: record.slice().reverse(), earlier: [iso(at - 190 * DAY)] };
    record.forEach((entry, i) => {
      const points = sensor === "ph" ? i + 1 : i;
      if (points) box.snapshots[sensor].unshift({ id: box.nextSnapshot++, at: iso(Date.parse(entry.at) + 2 * S), why: "after:" + entry.point,
        points, circuit: CIRCUIT[sensor][0], firmware: CIRCUIT[sensor][1], record: copy(record.slice(0, i + 1)) });
    });
  }
  // An export is the circuit's own and opaque to the box; these are as made up as the tank.
  const strings = (sensor, points) => [sensor === "ph" ? "70483A" + (30 + points) + "3131" : "45433A" + (30 + points) + "3030", "303B"];
  function calibrated(sensor) { if (!POINTS[sensor]) throw new Refused(404, "not_found", "the " + sensor + " probe isn't calibrated here"); return box.calibration[sensor]; }
  function calibrationView(sensor, t) {
    const c = calibrated(sensor), first = c.record[0];
    return {
      sensor, points: c.points, max_points: sensor === "ph" ? 3 : 2,
      slope: sensor === "ph" ? { acid_pct: c.points > 1 ? 99.2 : 100, base_pct: c.points > 2 ? 98.7 : 100, zero_mv: c.points ? -1.42 : 0, health: c.points ? "good" : null } : null,
      last_calibrated: first ? c.record[c.record.length - 1].at : null,
      age_days: first ? Math.floor((t - Date.parse(c.record[c.record.length - 1].at)) / DAY) : null,
      recalibrate_after_days: sensor === "ph" ? 365 : null, error: null,
      log: c.log.slice(0, 20), record: c.record, earlier: c.earlier.slice(0, 10),
    };
  }
  function snapshot(sensor, why, t) {
    const c = box.calibration[sensor], [circuit, firmware] = CIRCUIT[sensor];
    if (!c.points) return;
    const list = box.snapshots[sensor], taken = { id: box.nextSnapshot, at: iso(t), why, points: c.points, circuit, firmware, record: copy(c.record) };
    if (list.length && JSON.stringify(list[0].record) === JSON.stringify(taken.record)) return;
    box.nextSnapshot++;
    list.unshift(taken);
    list.length = Math.min(list.length, SNAPSHOTS_KEPT);
  }
  // Where the probe would sit for the point the wizard does next: its cup, read a little off.
  const OFF = { ph: { mid: 7.09, low: 4.12, high: 9.87 }, ec: { dry: 0, low: 12.55, high: 78.6 } };
  function nextPoint(sensor) {
    const have = box.calibration[sensor].record.map((r) => r.point), next = POINTS[sensor].find((point) => !have.includes(point));
    return next || POINTS[sensor][0];
  }
  function live(sensor, t) {
    if (!box.watch || box.watch.sensor !== sensor) {
      const from = reading(sensor, t);
      box.watch = { sensor, began: t, from, to: POINTS[sensor] ? OFF[sensor][nextPoint(sensor)] : from, moved: t, samples: [] };
    }
    const w = box.watch;
    w.asked = t;
    touch(sensor, t);
    // One sample a second since the last, each a step nearer the cup's value.
    const last = w.samples.length ? Date.parse(w.samples[w.samples.length - 1].ts) : w.began - S;
    for (let ts = Math.max(last + S, t - 30 * S); ts <= t; ts += S) {
      const gone = Math.max(0, ts - w.moved) / S, rest = Math.exp(-gone / 2.5), k = Math.round(ts / S);
      const wobble = sensor === "ph" ? 0.003 : sensor === "ec" ? Math.max(0.001, w.to * 0.0015) : 0.02;
      const value = w.to + (w.from - w.to) * rest + wobble * jitter(11, k);
      w.samples.push({ value: round(Math.max(0, value), sensor === "ec" && w.to > 5 ? 2 : 3), ts: iso(ts) });
    }
    w.samples = w.samples.filter((sample) => Date.parse(sample.ts) > t - 30 * S);
    return { sensor, unit: UNIT[sensor], now: iso(t), window_s: 30, samples: copy(w.samples), error: null };
  }
  function store(sensor, point, body, t) {
    const c = calibrated(sensor), known = REFERENCE[sensor], warnings = [];
    for (const key of Object.keys(body || {})) if (key !== "reference") throw bad("unknown field `" + key + "`");
    const given = body && body.reference;
    if (point === "clear") {
      if (given != null) throw bad("clear takes no reference");
      snapshot(sensor, "before:clear", t);
      c.points = 0; c.record = [];
      c.log.unshift({ point: "clear", at: iso(t), reference: null, reading: null });
      touch(sensor, t);
      return { ...calibrationView(sensor, t), recorded: c.log[0], warnings };
    }
    if (!(point in known)) throw new Refused(404, "not_found", "the " + sensor + " probe has no \"" + point + "\" point; it has: " + POINTS[sensor].join(", ") + ", clear");
    let reference = null;
    if (known[point]) {
      const [usual, above, most] = known[point];
      reference = given == null ? usual : given;
      if (typeof reference !== "number" || reference < above || reference > most || (sensor === "ec" && reference <= 0)) {
        throw bad("the " + point + " reference must be between " + above + " and " + most + " " + UNIT[sensor]);
      }
    } else if (given != null) throw bad("the dry point takes no reference");
    const has = (name) => c.record.some((r) => r.point === name);
    if (sensor === "ph" && point !== "mid" && c.points < 1) throw new Refused(409, "out_of_order", "Store the mid point (pH 7.00) first: the circuit holds no calibration.");
    if (sensor === "ec" && point === "low" && !has("dry")) throw new Refused(409, "out_of_order", "Do the dry point first: the box has no record of one since the calibration was last cleared.");
    if (sensor === "ec" && point === "high" && !has("low")) throw new Refused(409, "out_of_order", "Do the low point first: the box has no record of one since the last dry point.");
    const first = point === POINTS[sensor][0];
    if (first && c.record.length) {
      snapshot(sensor, "before:" + point, t);
      c.earlier.unshift(c.record[0].at);
      if (sensor === "ph" && c.points > 1) warnings.push("The mid point cleared the low and high points: do them again.");
      c.record = [];
    }
    const w = box.watch && box.watch.sensor === sensor ? box.watch : null;
    const read = w && w.samples.length ? w.samples[w.samples.length - 1].value : null;
    const recorded = { point, at: iso(t), reference, reading: read };
    c.record = c.record.filter((r) => r.point !== point).concat(recorded).sort((a, b) => POINTS[sensor].indexOf(a.point) - POINTS[sensor].indexOf(b.point));
    c.points = sensor === "ph" ? c.record.length : c.record.filter((r) => r.point !== "dry").length;
    c.log.unshift(recorded);
    snapshot(sensor, "after:" + point, t);
    touch(sensor, t);
    // The probe goes to the next cup; the trace sets off from where it was.
    if (w) { w.from = read == null ? w.to : read; w.to = OFF[sensor][nextPoint(sensor)]; w.moved = t + 4 * S; }
    return { ...calibrationView(sensor, t), recorded, warnings };
  }
  function done(sensor, t) {
    const watching = !!box.watch && box.watch.sensor === sensor;
    if (watching) box.watch = null;
    for (const h of box.handled[sensor]) if (h.to > t) h.to = t;
    return { sensor, watching };
  }
  function listed(snap, withStrings) { return withStrings ? { ...snap, strings: strings(snap.circuit === "pH" ? "ph" : "ec", snap.points) } : snap; }
  function snapshotsView(sensor, query) {
    calibrated(sensor);
    const asked = query.get("strings");
    if (asked != null && asked !== "0" && asked !== "1") throw bad("`strings` must be 0 or 1");
    return { sensor, kept: SNAPSHOTS_KEPT, snapshots: box.snapshots[sensor].map((snap) => listed(snap, asked === "1")) };
  }
  function putBack(sensor, record, points, t) {
    const c = box.calibration[sensor];
    snapshot(sensor, "before:restore", t);
    c.record = copy(record); c.points = points;
    c.log.unshift({ point: "restore", at: iso(t), reference: null, reading: null });
    touch(sensor, t);
  }
  function restoreSnapshot(sensor, id, t) {
    calibrated(sensor);
    const snap = box.snapshots[sensor].find((s) => String(s.id) === id);
    if (!snap) throw new Refused(404, "not_found", "the box has no snapshot " + id + " of the " + sensor + " calibration");
    putBack(sensor, snap.record, snap.points, t);
    return { ...calibrationView(sensor, t), restored: snap, warnings: [] };
  }

  // ---- backup ------------------------------------------------------------------------------

  function backup(t) {
    return {
      format: 1, kind: "sensorsd-backup", made_at: iso(t), build: running.build, name: settings().name, settings: copy(box.saved),
      calibration: ["ph", "ec"].map((sensor) => ({ sensor, circuit: CIRCUIT[sensor][0], firmware: CIRCUIT[sensor][1], points: box.calibration[sensor].points,
        strings: strings(sensor, box.calibration[sensor].points), record: copy(box.calibration[sensor].record) })),
    };
  }
  function restoreBackup(doc, t) {
    const problems = [];
    if (!doc || doc.kind !== "sensorsd-backup" || doc.format !== 1) problems.push("This isn't a sensorsd backup of a format this build knows.");
    const entries = (doc && Array.isArray(doc.calibration) ? doc.calibration : []).filter((entry) => entry && entry.strings);
    let next = null;
    if (!problems.length && doc.settings) {
      try { next = checked(doc.settings, { targets: {} }); } catch (e) { problems.push("The settings can't be used: " + Object.values((e.body && e.body.fields) || { "": e.message }).join(" ")); }
    }
    for (const entry of entries) {
      if (!POINTS[entry.sensor]) problems.push("This box doesn't calibrate a \"" + entry.sensor + "\" probe.");
      else if (entry.circuit !== CIRCUIT[entry.sensor][0]) problems.push("The " + entry.sensor + " entry is from another kind of circuit.");
      else if ((entry.record || []).some((r) => !POINTS[entry.sensor].includes(r.point))) problems.push("The " + entry.sensor + " record has a point that probe doesn't have.");
    }
    if (!problems.length && !next && !entries.length) problems.push("There is nothing in this backup to restore.");
    if (problems.length) throw new Refused(422, "invalid_backup", "Nothing was changed: the backup can't be restored.", { problems });
    const parts = [];
    if (next) { keep(next, t); parts.push({ part: "settings", restored: true }); }
    for (const entry of entries) {
      putBack(entry.sensor, entry.record || [], entry.points || 0, t);
      parts.push({ part: "calibration." + entry.sensor, restored: true, points: entry.points || 0 });
    }
    return { parts };
  }

  // ---- messages --------------------------------------------------------------------------------

  function notifyView() {
    const { kind, host, daily, from_page, state, last_success, last_error } = box.notify;
    return { kind, host, daily, from_page, file: false, state, last_success, last_error };
  }
  // The webhook's address is read for its host and dropped: the demo has nothing to send to it with.
  function chooseNotify(body) {
    const fields = {}, kinds = ["slack", "discord", "custom", "off", "file"], n = box.notify;
    for (const key of Object.keys(body || {})) if (!["kind", "url", "daily"].includes(key)) throw bad("unknown field");
    if (!body || !kinds.includes(body.kind)) fields.kind = "Choose Slack, Discord, a custom webhook, or none.";
    let host = body && body.kind === n.kind ? n.host : null;
    if (body && body.url != null) {
      let url = null;
      try { url = new URL(body.url); } catch (e) { /* said below */ }
      if (!url || !(url.protocol === "https:" || (url.protocol === "http:" && body.kind === "custom"))) fields.url = "The address must start with https://.";
      else host = url.hostname;
    }
    const sends = body && ["slack", "discord", "custom"].includes(body.kind);
    if (sends && !host && !fields.url) fields.url = "Paste the webhook's address.";
    if (body && body.daily != null && !/^([01]\d|2[0-3]):[0-5]\d$/.test(body.daily)) fields.daily = "The time must be HH:MM, such as 08:00.";
    if (Object.keys(fields).length) throw new Refused(422, "invalid_settings", "Nothing was saved: some values can't be used.", { fields });
    Object.assign(n, sends ? { kind: body.kind, host, daily: body.daily || null, from_page: true, state: "idle" }
      : { kind: null, host: null, daily: null, from_page: body.kind === "off", state: "off" }, { last_success: null, last_error: null });
    return notifyView();
  }
  function pretend(what, wait, t) {
    const n = box.notify;
    if (!n.kind) throw new Refused(404, "not_found", "no webhook is set: choose where messages go first");
    if (t - n[what] < wait) throw new Refused(429, "too_soon", "one was sent a moment ago; wait a little");
    n[what] = t; n.state = "ok"; n.last_success = iso(t);
    return { sent: true };
  }
  function summary(t) {
    const s = settings(), lines = [(s.name || "sensorpod") + " · the last 24 hours"], entries = SENSORS.map((sensor) => entry(sensor, t));
    const steady = { ph: 0.05, ec: 0.025, water_temp: 0.5 }, label = { ph: "pH", ec: "EC", water_temp: "Water" };
    for (const e of entries) {
      const values = [...times(e.sensor, t - DAY, t + 1)].map((ts) => reading(e.sensor, ts));
      if (e.value == null || !values.length) { lines.push("• " + label[e.sensor] + " no reading"); continue; }
      const digits = e.sensor === "water_temp" ? 1 : 2, unit = e.sensor === "ph" ? "" : " " + e.unit, f = (v) => v.toFixed(digits);
      const hour = values.slice(0, Math.max(1, Math.round(HOUR / (s.interval_s * S)))), change = e.value - hour.reduce((a, b) => a + b, 0) / hour.length;
      const moved = Math.abs(change) < steady[e.sensor] ? "steady" : (change > 0 ? "up " : "down ") + f(Math.abs(change));
      const where = e.position === "within" ? "inside" : e.position;
      lines.push("• " + label[e.sensor] + " " + f(e.value) + unit + " · " + moved + " · low " + f(Math.min(...values)) + ", high " + f(Math.max(...values))
        + " · " + where + " its target of " + span(e.target, e.unit));
    }
    const at = lastTopOff(t);
    if (t - at < DAY) lines.push("• 1 top-off at " + iso(at + MIN).slice(11, 16) + " UTC");
    const todo = advice(t, entries);
    lines.push(todo.length ? "What to do\n" + todo.map((a) => "• " + a.text).join("\n") : "Nothing to do: the water is inside its targets.");
    return { to: iso(t), text: lines.join("\n") };
  }

  // ---- health and the build ----------------------------------------------------------------------

  function health(t) {
    const s = settings(), rows = SENSORS.reduce((n, sensor) => n + count(sensor, t), 0);
    const oldest = Math.min(...SENSORS.map((sensor) => times(sensor, 0, t + 1).next().value || t));
    return {
      status: "ok", version, name: s.name, now: iso(t), uptime_s: Math.round((t - started) / S) + 6 * 3600 + 1320, clock_synchronized: true,
      interval_s: s.interval_s, boost: boostView(t),
      probes: SENSORS.map((sensor) => ({ sensor, address: ADDRESS[sensor], ok: true, error: null })),
      history: { rows, oldest: rows ? iso(oldest) : null, newest: rows ? iso(Math.max(...SENSORS.map((sensor) => newest(sensor, t) || 0))) : null,
        last_id: 194400 + Math.round((t - started) / (20 * S)), size_bytes: 24576 + rows * 58 },
      publishers: [{ name: "seedypod", kind: "seedypod", state: "ok", last_success: iso(t - 40 * S), last_error: null, last_refusal: null, lag: 0,
        delivered: 792 + Math.round((t - started) / (20 * S)), refused: 0, dropped: 0, lost: 0 }],
      events: [{ name: "seedypod", state: "ok", last_success: iso(t - 30 * S), last_error: null }],
      notify: notifyView(),
    };
  }
  function updateView(t) {
    const u = box.update;
    const state = u.run == null ? "idle" : t - u.run < 2 * S ? "queued" : "downloading";
    return {
      available: true, current: { ...running }, channel: "dev", auto: false, check_interval_h: 24, latest: u.latest, update_available: false,
      check: { running: u.checking != null, at: u.checkAt == null ? null : iso(u.checkAt), error: null },
      state, running: state !== "idle",
      last: u.run != null && state !== "queued" ? { state, at: iso(t), channel: "dev", from: { version, commit: commit.slice(0, 7) }, to: { version, commit }, code: null, message: null } : u.last,
      problem: null,
    };
  }
  box.update.latest = { ...running, built: iso(started - 6 * HOUR), checked: iso(started - 3 * HOUR) };
  box.update.checkAt = started - 3 * HOUR;

  // ---- the routes ------------------------------------------------------------------------------------

  function probe(sensor) {
    if (!SENSORS.includes(sensor)) throw new Refused(404, "not_found", "this box has no \"" + sensor + "\" probe; it has: " + SENSORS.join(", "));
    return sensor;
  }
  function boost(body, t) {
    const reason = body && body.reason != null ? body.reason : "manual", for_s = body && body.for_s != null ? body.for_s : 600;
    if (typeof reason !== "string" || !/^[a-z0-9_-]{1,32}$/.test(reason)) throw bad("`reason` must be a short name in lower-case letters, digits, - and _");
    if (!Number.isInteger(for_s) || for_s < 0 || for_s > 3600) throw bad("`for_s` must be a whole number of seconds from 0 to 3600");
    const others = box.boosts.filter((b) => b.reason !== reason);
    if (for_s > 0 && others.length >= 8) throw new Refused(409, "busy", "eight reasons are held already");
    if (for_s > 0 && !box.boosts.length) pace(t, BOOST_S);
    box.boosts = for_s > 0 ? others.concat({ reason, until: t + for_s * S }) : others;
    if (box.boosts.length) box.boostEnds = Math.max(...box.boosts.map((b) => b.until)); else pace(t, settings().interval_s);
    return boostView(t);
  }
  function route(method, parts, query, body, t) {
    const [a, b, c, d, e] = parts, n = parts.length, get = method === "GET", post = method === "POST";
    if (a === "readings") {
      if (get && n === 1) return readings(t);
      if (get && n === 2) return entry(probe(b), t);
      if (post && n === 3 && c === "read") { const ts = t; return { sensor: probe(b), unit: UNIT[b], value: reading(b, ts), ts: iso(ts), quality: "good" }; }
      if (post && n === 3 && c === "live") return live(probe(b), t);
    }
    if (a === "history") {
      if (post && n === 2 && b === "clear") return { sensor: null, cleared: clear(SENSORS, t) };
      if (get && n === 2) return history(probe(b), query, t);
      if (get && n === 3 && c === "buckets") return buckets(probe(b), query, t);
      if (post && n === 3 && c === "clear") return { sensor: probe(b), cleared: clear([b], t) };
    }
    if (a === "calibration") {
      if (get && n === 1) return { now: iso(t), sensors: ["ph", "ec"].map((sensor) => calibrationView(sensor, t)) };
      if (get && n === 2) return calibrationView(probe(b), t);
      if (get && n === 3 && c === "snapshots") return snapshotsView(probe(b), query);
      if (post && n === 5 && c === "snapshots" && e === "restore") return restoreSnapshot(probe(b), d, t);
      if (post && n === 3 && c === "done") return done(probe(b), t);
      if (post && n === 3) return store(probe(b), c, body, t);
    }
    if (a === "backup") {
      if (get && n === 1) return backup(t);
      if (post && n === 2 && b === "restore") return restoreBackup(body, t);
    }
    if (a === "events" && get && n === 1) return events(query, t);
    if (a === "boost" && n === 1) { if (get) return boostView(t); if (post) return boost(body, t); }
    if (a === "notify") {
      if (get && n === 1) return notifyView();
      if (method === "PUT" && n === 1) return chooseNotify(body);
      if (post && n === 2 && b === "test") return pretend("tested", 5 * S, t);
    }
    if (a === "summary") {
      if (get && n === 1) return summary(t);
      if (post && n === 2 && b === "send") return pretend("summarised", MIN, t);
    }
    if (a === "settings" && n === 1) {
      if (get) return settingsView();
      if (method === "PUT") {
        const { version: sent, ...change } = body || {};
        if (sent !== settingsVersion()) throw new Refused(409, "stale", "The settings were changed since this page read them; nothing was saved.", { settings: settingsView() });
        keep(checked(change, box.saved), t);
        return settingsView();
      }
    }
    if (a === "health" && get && n === 1) return health(t);
    if (a === "update") {
      const u = box.update;
      if (get && n === 1) return updateView(t);
      if (post && n === 2 && (b === "check" || b === "start")) {
        if (u.run != null) throw new Refused(409, "busy", "an update is already queued or running");
        if (b === "check") u.checking = t; else u.run = t;
        return new Answer(202, updateView(t));
      }
    }
    throw new Refused(404, "not_found", "no such endpoint: " + method + " /api/" + parts.join("/"));
  }

  // `path` is as the page asks it, query and all; `body` is what it sent, parsed.
  function handle(method, path, body) {
    const t = now(), url = new URL(path, "http://box");
    try {
      if (!url.pathname.startsWith("/api/")) throw new Refused(404, "not_found", "no such endpoint");
      settle(t);
      const answer = route(method.toUpperCase(), url.pathname.slice(5).split("/").filter(Boolean).map(decodeURIComponent), url.searchParams, body, t);
      return answer instanceof Answer ? { status: answer.status, body: answer.body } : { status: 200, body: answer };
    } catch (e) {
      if (e instanceof Refused) return { status: e.status, body: e.body };
      throw e;
    }
  }
  return { handle };
}
