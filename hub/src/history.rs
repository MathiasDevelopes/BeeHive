//! Statistics: one sample a minute per account, kept on disk and summed up for the dashboard.
//!
//! The hub takes every sample itself (`Hub::record`): what the account is doing, the honey
//! the hub reads off the game (`honey.rs`), the running totals the macro reports (kills,
//! quests, gathering time, ...), and the account's CPU and memory. So the numbers mean the
//! same for every macro, and they outlive the macro's own session.
//!
//! Samples are kept in `<account>/stats/<UTC date>.jsonl`, one JSON object a line, for
//! `KEEP_DAYS`. The last day is also kept in memory, for the hive's cards.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::Doing;
use crate::util::{blocking, lock};

pub const KEEP_DAYS: u64 = 60;
const DAY: u64 = 86_400;
const HOUR: u64 = 3_600;

/// One minute of an account.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Unix seconds, on the minute.
    pub t: u64,
    /// What the account was doing: its activity key (running, paused, joining, ready, stopped, ...).
    pub state: String,
    /// The user's Start was on: time the account should have been playing.
    #[serde(default)]
    pub on: bool,
    /// Honey on the game's counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub honey: Option<u64>,
    /// How full the backpack is, in percent, when the macro says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backpack: Option<u8>,
    /// The macro's running totals for its session; they start over when the macro does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub totals: BTreeMap<String, u64>,
    /// CPU cores the account used over the minute, and its memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rss: Option<u64>,
    /// Roblox restarts since the hub started.
    #[serde(default)]
    pub restarts: u64,
    /// The timed things the macro did this minute: a dispenser, a boss (the keys of `Report::done`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    /// The loot the macro saw in its session, by item; starts over with the macro, like `totals`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items: BTreeMap<String, u64>,
    /// How much of the minute each buff the macro watches was up, in percent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buffs: BTreeMap<String, u8>,
}

/// The macro's totals the dashboard knows how to name. A macro reports what it has, by these names.
pub const TOTALS: [&str; 8] =
    ["bosses", "vicious", "bugs", "quests", "planters", "disconnects", "gather_seconds", "convert_seconds"];

/// What a macro tells the statistics about its game: Fuzzy over hub.sock, Natro in its settings file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub totals: BTreeMap<String, u64>,
    pub backpack: Option<u8>,
    /// When the macro last did each timed thing (`wealth_clock`, `king_beetle`, ...), Unix seconds.
    pub done: BTreeMap<String, u64>,
    pub items: BTreeMap<String, u64>,
    pub buffs: BTreeMap<String, u8>,
    pub planters: Vec<Planter>,
    pub quests: Vec<Quest>,
}

/// A planter in the ground, and when it is ready (Unix seconds), as the macro planned it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Planter {
    pub name: String,
    pub field: String,
    pub ready_at: Option<u64>,
}

/// A bear's quest: its name, then one line per task with how far along it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Quest {
    pub giver: String,
    pub lines: Vec<String>,
}

impl Report {
    /// The parts of a macro's report that make sense: known totals as whole numbers, a backpack
    /// in percent, short lowercase names, a few planters. Anything else is dropped.
    pub fn from_json(body: &Value) -> Report {
        let totals = TOTALS
            .iter()
            .filter_map(|key| Some((key.to_string(), body["totals"][key].as_u64().filter(|n| *n < 1 << 50)?)))
            .collect();
        let backpack = body["backpack"].as_u64().filter(|b| *b <= 100).and_then(|b| u8::try_from(b).ok());
        let mut done = named_numbers(&body["done"], 1 << 40);
        done.retain(|_, t| *t > EPOCH_2001);
        let buffs =
            named_numbers(&body["buffs"], 100).into_iter().filter_map(|(k, v)| Some((k, u8::try_from(v).ok()?)));
        let planters = body["planters"].as_array().map_or_default(Vec::as_slice);
        let planters = planters
            .iter()
            .take(MAX_PLANTERS)
            .filter_map(|p| {
                let ready_at = p["ready_at"].as_u64().filter(|t| *t > EPOCH_2001 && *t < 1 << 40);
                Some(Planter { name: short_text(&p["name"])?, field: short_text(&p["field"])?, ready_at })
            })
            .collect();
        Report {
            totals,
            backpack,
            done,
            items: named_numbers(&body["items"], 1 << 50),
            buffs: buffs.collect(),
            planters,
            quests: Vec::new(),
        }
    }

    /// What the account's game is up to right now, for the dashboard.
    pub fn now(&self) -> Value {
        json!({ "done": self.done, "planters": self.planters, "quests": self.quests })
    }
}

const EPOCH_2001: u64 = 1_000_000_000;
const MAX_PLANTERS: usize = 5;
const MAX_NAMES: usize = 64;

/// `{name: number}` with names the dashboard can show (`royal_jelly`) and numbers up to `max`.
fn named_numbers(value: &Value, max: u64) -> BTreeMap<String, u64> {
    let Some(map) = value.as_object() else { return BTreeMap::new() };
    map.iter()
        .filter(|(name, _)| is_name(name))
        .filter_map(|(name, n)| Some((name.clone(), n.as_u64().filter(|n| *n <= max)?)))
        .take(MAX_NAMES)
        .collect()
}

/// A short lowercase name: letters, digits and `_`.
pub fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A line of text from the game, without control characters, at most 60 characters.
pub fn short_text(value: &Value) -> Option<String> {
    let text: String = value.as_str()?.chars().filter(|c| !c.is_control()).take(60).collect();
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

/// One account's samples: the files, and the last day in memory.
pub struct History {
    dir: PathBuf,
    recent: Mutex<VecDeque<Sample>>,
    /// What the hive's card shows, worked out once a minute.
    glance: Mutex<Value>,
}

impl History {
    pub fn new(dir: PathBuf) -> History {
        History { dir, recent: Mutex::default(), glance: Mutex::new(Value::Null) }
    }

    /// Read the last day back after a restart.
    pub async fn load(&self, now: u64) {
        let dir = self.dir.clone();
        let samples = blocking(move || read_range(&dir, now.saturating_sub(DAY), now)).await;
        *lock(&self.recent) = samples.into();
        self.update_glance(now);
    }

    /// Keep a sample: on disk, in memory, and in the card's numbers.
    pub async fn record(&self, sample: Sample) {
        let now = sample.t;
        {
            let mut recent = lock(&self.recent);
            recent.push_back(sample.clone());
            while recent.front().is_some_and(|s| s.t + DAY < now) {
                recent.pop_front();
            }
        }
        self.update_glance(now);
        let dir = self.dir.clone();
        if let Err(e) = blocking(move || append(&dir, &sample)).await {
            tracing::warn!("cannot keep statistics in {}: {e}", self.dir.display());
        }
    }

    /// Samples from `from` up to `to`: from memory when it has them, else from the files.
    pub async fn range(&self, from: u64, to: u64) -> Vec<Sample> {
        {
            let recent = lock(&self.recent);
            if recent.front().is_some_and(|s| s.t <= from) {
                return recent.iter().filter(|s| s.t >= from && s.t < to).cloned().collect();
            }
        }
        let dir = self.dir.clone();
        blocking(move || read_range(&dir, from, to)).await
    }

    /// The range's summary, and the totals of the same span just before it, to compare with.
    pub async fn report(&self, from: u64, to: u64, step: u64) -> (Summary, Totals) {
        let span = to - from;
        let samples = self.range(from.saturating_sub(span), to).await;
        let before = summarize(&samples, from.saturating_sub(span), from, span).totals;
        (summarize(&samples, from, to, step), before)
    }

    pub fn glance(&self) -> Value {
        lock(&self.glance).clone()
    }

    fn update_glance(&self, now: u64) {
        let day: Vec<Sample> = lock(&self.recent).iter().cloned().collect();
        let hours = summarize(&day, now.saturating_sub(DAY) / HOUR * HOUR + HOUR, now + 1, HOUR);
        let last_hour = summarize(&day, now.saturating_sub(HOUR), now + 1, HOUR);
        let glance = json!({
            "honey": day.iter().rev().find_map(|s| s.honey),
            "last_hour": last_hour.totals.honey_gained,
            "day": hours.totals.honey_gained,
            "per_hour": hours.totals.honey_per_hour,
            "uptime": hours.totals.uptime,
            "spark": hours.points.iter().map(|p| p.gained).collect::<Vec<_>>(),
        });
        *lock(&self.glance) = glance;
    }
}

// ---- files ----

fn file_for(dir: &Path, t: u64) -> PathBuf {
    let (y, m, d) = civil_date(t / DAY);
    dir.join(format!("{y:04}-{m:02}-{d:02}.jsonl"))
}

fn append(dir: &Path, sample: &Sample) -> std::io::Result<()> {
    let path = file_for(dir, sample.t);
    if !path.exists() {
        fs::create_dir_all(dir)?;
        prune(dir, sample.t);
    }
    let mut line = serde_json::to_vec(sample)?;
    line.push(b'\n');
    OpenOptions::new().create(true).append(true).open(path)?.write_all(&line)
}

/// Delete the days older than `KEEP_DAYS`. The names sort by date, so a string compare does.
fn prune(dir: &Path, now: u64) {
    let oldest = file_for(dir, now.saturating_sub(KEEP_DAYS * DAY));
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") && path < oldest {
            let _ = fs::remove_file(path);
        }
    }
}

fn read_range(dir: &Path, from: u64, to: u64) -> Vec<Sample> {
    let mut samples = Vec::new();
    for day in from / DAY..=to.saturating_sub(1) / DAY {
        let Ok(text) = fs::read_to_string(file_for(dir, day * DAY)) else { continue };
        samples.extend(
            text.lines()
                .filter_map(|line| serde_json::from_str::<Sample>(line).ok())
                .filter(|s| s.t >= from && s.t < to),
        );
    }
    samples.sort_by_key(|s| s.t);
    samples
}

/// Year, month and day of a day count since 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil_date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}

// ---- summing up ----

/// One step of a chart.
#[derive(Debug, Default, Serialize)]
pub struct Point {
    pub t: u64,
    /// The counter at the end of the step, and what it gained in the step.
    pub honey: Option<u64>,
    pub gained: u64,
    /// Minutes sampled, minutes the macro played, minutes the account should have been playing.
    pub minutes: u32,
    pub running: u32,
    pub on: u32,
    pub backpack: Option<f64>,
    pub cpu: Option<f64>,
    pub rss: Option<u64>,
    /// Seconds of the step the macro spent gathering and converting, by its own totals.
    pub gather: u64,
    pub convert: u64,
    /// Each watched buff's share of the step it was up (0 to 1).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub buffs: BTreeMap<String, f64>,
}

#[derive(Debug, Default, Serialize)]
pub struct Totals {
    pub honey_gained: u64,
    /// Honey gained per hour the macro played.
    pub honey_per_hour: Option<f64>,
    pub running_minutes: u64,
    pub on_minutes: u64,
    /// Share of the time the account should have played that the macro did play.
    pub uptime: Option<f64>,
    pub restarts: u64,
    pub totals: BTreeMap<String, u64>,
    pub cpu: Option<f64>,
    /// How often the macro did each timed thing, the loot it saw, and each buff's share of the time.
    pub done: BTreeMap<String, u64>,
    pub items: BTreeMap<String, u64>,
    pub buffs: BTreeMap<String, f64>,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub from: u64,
    pub to: u64,
    pub step: u64,
    pub points: Vec<Point>,
    pub totals: Totals,
}

/// The dashboard's ranges: (from, to, step) of the charts, the last step ending after `now`.
pub fn window(range: &str, now: u64) -> Option<(u64, u64, u64)> {
    let (span, step) = match range {
        "1h" => (HOUR, 60),
        "24h" => (DAY, 600),
        "7d" => (7 * DAY, HOUR),
        "30d" => (30 * DAY, 4 * HOUR),
        _ => return None,
    };
    let to = (now / step + 1) * step;
    Some((to - span, to, step))
}

/// The whole hive: the accounts' summaries of one window added up. Its honey per hour is what
/// the accounts make together, so the sum of theirs.
pub fn combine(summaries: &[Summary]) -> Summary {
    let Some(first) = summaries.first() else { return Summary::default() };
    let mut hive = Summary { from: first.from, to: first.to, step: first.step, ..Summary::default() };
    hive.points = first.points.iter().map(|p| Point { t: p.t, ..Point::default() }).collect();
    let mut buffs: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let add = |a: Option<f64>, b: Option<f64>| {
        if a.is_none() && b.is_none() { None } else { Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)) }
    };
    for s in summaries {
        for (h, p) in hive.points.iter_mut().zip(&s.points) {
            h.gained += p.gained;
            h.minutes = h.minutes.max(p.minutes);
            h.running += p.running;
            h.on += p.on;
            h.cpu = add(h.cpu, p.cpu);
            h.rss =
                if h.rss.is_none() && p.rss.is_none() { None } else { Some(h.rss.unwrap_or(0) + p.rss.unwrap_or(0)) };
            h.gather += p.gather;
            h.convert += p.convert;
            for (k, v) in &p.buffs {
                // summed here, made an average of the accounts that watch the buff below
                *h.buffs.entry(k.clone()).or_default() += v;
            }
        }
        let (h, t) = (&mut hive.totals, &s.totals);
        h.honey_gained += t.honey_gained;
        h.honey_per_hour = add(h.honey_per_hour, t.honey_per_hour);
        h.running_minutes += t.running_minutes;
        h.on_minutes += t.on_minutes;
        h.restarts += t.restarts;
        h.cpu = add(h.cpu, t.cpu);
        for (k, v) in &t.totals {
            *h.totals.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &t.done {
            *h.done.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &t.items {
            *h.items.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &t.buffs {
            let (sum, n) = buffs.entry(k.clone()).or_insert((0.0, 0.0));
            *sum += v;
            *n += 1.0;
        }
    }
    for p in &mut hive.points {
        for (k, v) in &mut p.buffs {
            *v /= buffs.get(k).map_or(1.0, |(_, n)| *n).max(1.0);
        }
    }
    let h = &mut hive.totals;
    // a buff's share for the hive is the accounts' average
    h.buffs = buffs.into_iter().map(|(k, (sum, n))| (k, sum / n)).collect();
    h.uptime = (h.on_minutes > 0).then(|| h.running_minutes as f64 / h.on_minutes as f64);
    hive
}

/// Steps of `step` seconds from `from` to `to`, and the totals of the whole range.
#[expect(clippy::cast_possible_truncation, reason = "the hub runs on 64-bit Linux, where usize holds any u64")]
pub fn summarize(samples: &[Sample], from: u64, to: u64, step: u64) -> Summary {
    let step = step.max(60);
    let mut points: Vec<Point> = (from..to).step_by(step as usize).map(|t| Point { t, ..Point::default() }).collect();
    let inside: Vec<&Sample> = samples.iter().filter(|s| s.t >= from && s.t < to).collect();
    let at = |t: u64| ((t - from) / step) as usize;
    let mut sums: Vec<(f64, u32, f64, u32, u64)> = vec![(0.0, 0, 0.0, 0, 0); points.len()];
    for s in &inside {
        let (p, sum) = (&mut points[at(s.t)], &mut sums[at(s.t)]);
        p.minutes += 1;
        p.running += u32::from(s.state == Doing::Running.as_str());
        p.on += u32::from(s.on);
        if let Some(b) = s.backpack {
            sum.0 += f64::from(b);
            sum.1 += 1;
        }
        if let Some(c) = s.cpu {
            sum.2 += c;
            sum.3 += 1;
        }
        sum.4 = sum.4.max(s.rss.unwrap_or(0));
    }
    for (p, (backpack, nb, cpu, nc, rss)) in points.iter_mut().zip(sums) {
        p.backpack = (nb > 0).then(|| backpack / f64::from(nb));
        p.cpu = (nc > 0).then(|| cpu / f64::from(nc));
        p.rss = (rss > 0).then_some(rss);
    }
    let total_of = |key: &'static str| inside.iter().filter_map(move |s| Some((s.t, *s.totals.get(key)?)));
    for (t, seconds) in increases(total_of("gather_seconds")) {
        points[at(t)].gather += seconds;
    }
    for (t, seconds) in increases(total_of("convert_seconds")) {
        points[at(t)].convert += seconds;
    }
    let mut buff_sums: Vec<BTreeMap<&str, (f64, f64)>> = vec![BTreeMap::new(); points.len()];
    for s in &inside {
        for (k, up) in &s.buffs {
            let (sum, n) = buff_sums[at(s.t)].entry(k.as_str()).or_default();
            *sum += f64::from(*up) / 100.0;
            *n += 1.0;
        }
    }
    for (p, sums) in points.iter_mut().zip(buff_sums) {
        p.buffs = sums.into_iter().map(|(k, (sum, n))| (k.to_owned(), sum / n)).collect();
    }
    let mut totals = Totals::default();
    for (t, before, after) in honey_steps(&inside) {
        let gained = after.saturating_sub(before);
        points[at(t)].gained += gained;
        totals.honey_gained += gained;
    }
    for (t, honey) in smoothed_honey(&inside) {
        points[at(t)].honey = Some(honey);
    }
    totals.running_minutes = points.iter().map(|p| u64::from(p.running)).sum();
    totals.on_minutes = points.iter().map(|p| u64::from(p.on)).sum();
    totals.honey_per_hour =
        (totals.running_minutes >= 10).then(|| totals.honey_gained as f64 * 60.0 / totals.running_minutes as f64);
    totals.uptime = (totals.on_minutes > 0).then(|| totals.running_minutes as f64 / totals.on_minutes as f64);
    totals.restarts = counted(inside.iter().map(|s| s.restarts));
    for key in TOTALS {
        let n = counted(inside.iter().filter_map(|s| s.totals.get(key).copied()));
        if n > 0 {
            totals.totals.insert(key.to_owned(), n);
        }
    }
    let cpu: Vec<f64> = inside.iter().filter_map(|s| s.cpu).collect();
    totals.cpu = (!cpu.is_empty()).then(|| cpu.iter().sum::<f64>() / cpu.len() as f64);
    for s in &inside {
        for key in &s.done {
            *totals.done.entry(key.clone()).or_default() += 1;
        }
    }
    // an item the macro has not seen yet in its session is 0 of it
    let with_items: Vec<&&Sample> = inside.iter().filter(|s| !s.items.is_empty()).collect();
    for key in with_items.iter().flat_map(|s| s.items.keys()).collect::<BTreeSet<_>>() {
        let n = counted(with_items.iter().map(|s| s.items.get(key).copied().unwrap_or(0)));
        if n > 0 {
            totals.items.insert(key.clone(), n);
        }
    }
    for key in inside.iter().flat_map(|s| s.buffs.keys()).collect::<BTreeSet<_>>() {
        let up: Vec<f64> = inside.iter().filter_map(|s| s.buffs.get(key)).map(|p| f64::from(*p) / 100.0).collect();
        totals.buffs.insert(key.clone(), up.iter().sum::<f64>() / up.len() as f64);
    }
    Summary { from, to, step, points, totals }
}

/// The honey readings, with a misread (a digit dropped or added: ten times off) replaced by the
/// median of the readings around it, two each side, so a bad read or two can't add or take away
/// a fortune. A real change, such as spending, is kept: the readings after it agree with it.
fn smoothed_honey(samples: &[&Sample]) -> Vec<(u64, u64)> {
    let read: Vec<(u64, u64)> = samples.iter().filter_map(|s| s.honey.map(|h| (s.t, h))).collect();
    (0..read.len())
        .map(|i| {
            let mut around: Vec<u64> = read[i.saturating_sub(2)..(i + 3).min(read.len())].iter().map(|r| r.1).collect();
            around.sort_unstable();
            let (raw, near) = (read[i].1, around[around.len() / 2]);
            let misread = raw > near.saturating_mul(2) || raw.saturating_mul(2) < near;
            (read[i].0, if misread { near } else { raw })
        })
        .collect()
}

/// (when, before, after) for each pair of honey readings; spending honey is not a loss of earnings.
/// A reading over ten times the one before is not honey made in a minute but a new start of the
/// readings (a run of misreads ended, or the reader was fixed): it counts from there.
fn honey_steps(samples: &[&Sample]) -> Vec<(u64, u64, u64)> {
    let jump = |before: u64, after: u64| after > before.saturating_mul(10);
    smoothed_honey(samples)
        .windows(2)
        .map(|w| (w[1].0, if jump(w[0].1, w[1].1) { w[1].1 } else { w[0].1 }, w[1].1))
        .collect()
}

/// What a running total added up over the range. It goes back to 0 when the macro starts over,
/// so a drop starts a new run rather than taking anything away.
fn counted(values: impl Iterator<Item = u64>) -> u64 {
    increases(values.map(|v| (0, v))).map(|(_, n)| n).sum()
}

/// (when, how much) a running total went up at each reading after the first; after a drop (the
/// macro started over) the new value is all new.
fn increases(values: impl Iterator<Item = (u64, u64)>) -> impl Iterator<Item = (u64, u64)> {
    let mut last: Option<u64> = None;
    values.filter_map(move |(t, v)| {
        let up = match last {
            Some(before) if v >= before => v - before,
            Some(_) => v,
            None => 0,
        };
        let first = last.is_none();
        last = Some(v);
        (!first && up > 0).then_some((t, up))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(minute: u64, honey: Option<u64>) -> Sample {
        Sample { t: 1_000_000 * 60 + minute * 60, state: "running".into(), on: true, honey, ..Sample::default() }
    }

    #[test]
    fn a_run_of_misreads_ending_adds_no_fortune() {
        // the counter read as "4" for a while, then right
        let mut samples: Vec<Sample> = (0..6).map(|m| sample(m, Some(4))).collect();
        samples.extend((6..12).map(|m| sample(m, Some(405_000_000_000 + m * 1_000_000))));
        let refs: Vec<&Sample> = samples.iter().collect();
        let gained: u64 = honey_steps(&refs).iter().map(|(_, before, after)| after.saturating_sub(*before)).sum();
        assert_eq!(gained, 5_000_000);
    }

    #[test]
    fn dates_are_utc_days() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(20_433), (2025, 12, 11));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
    }

    #[test]
    fn honey_survives_a_misread_and_spending() {
        // 1000 a minute; minute 0, and 4 and 5 together, are misread with a digit too many; at minute 7 the player spends 2500
        let readings = [10000, 2000, 3000, 4000, 50000, 60000, 7000, 5500, 6500, 7500];
        let samples: Vec<Sample> = readings.iter().enumerate().map(|(i, h)| sample(i as u64, Some(*h))).collect();
        let s = summarize(&samples, samples[0].t, samples[0].t + 600, 600);
        // truly 8000; the misread first minute can only be guessed (as 3000), which costs the first 1000
        assert_eq!(s.totals.honey_gained, 7000);
        assert_eq!(s.points[0].honey, Some(7500));
    }

    #[test]
    fn a_report_keeps_what_it_knows() {
        let r =
            Report::from_json(&json!({"totals": {"bugs": 3, "quests": -1, "evil": 9, "bosses": "2"}, "backpack": 140}));
        assert_eq!(r, Report { totals: BTreeMap::from([("bugs".into(), 3)]), ..Report::default() });
        assert_eq!(Report::from_json(&json!({"backpack": 55})).backpack, Some(55));

        let r = Report::from_json(&json!({
            "done": {"wealth_clock": 1_765_000_000, "never": 0, "Bad Name": 1_765_000_000},
            "items": {"royal_jelly": 4, "<b>": 1, "treat": -2},
            "buffs": {"haste": 70, "focus": 101},
            "planters": [{"name": "plastic", "field": "sunflower", "ready_at": 1_765_003_600},
                         {"name": "", "field": "pine_tree"}, {"name": "tacky", "field": "\u{7}clover"}],
        }));
        assert_eq!(r.done, BTreeMap::from([("wealth_clock".into(), 1_765_000_000)]));
        assert_eq!(r.items, BTreeMap::from([("royal_jelly".into(), 4)]));
        assert_eq!(r.buffs, BTreeMap::from([("haste".into(), 70)]));
        let planters = [("plastic", "sunflower", Some(1_765_003_600)), ("tacky", "clover", None)]
            .map(|(name, field, ready_at)| Planter { name: name.into(), field: field.into(), ready_at });
        assert_eq!(r.planters, planters);
    }

    #[test]
    fn things_done_loot_and_buffs_add_up() {
        let mut samples: Vec<Sample> = (0..4).map(|m| sample(m, None)).collect();
        samples[1].done = vec!["wealth_clock".into(), "king_beetle".into()];
        samples[3].done = vec!["wealth_clock".into()];
        // the macro had 3 jellies, saw a treat, then started over and saw two jellies
        let items =
            [vec![("royal_jelly", 3)], vec![("royal_jelly", 3), ("treat", 1)], vec![], vec![("royal_jelly", 2)]];
        for (s, items) in samples.iter_mut().zip(items) {
            s.items = items.into_iter().map(|(k, n)| (k.to_owned(), n)).collect();
        }
        samples[0].buffs = BTreeMap::from([("haste".into(), 100)]);
        samples[1].buffs = BTreeMap::from([("haste".into(), 50), ("focus".into(), 20)]);
        let from = samples[0].t;
        let t = summarize(&samples, from, from + 240, 60).totals;
        assert_eq!(t.done, BTreeMap::from([("king_beetle".into(), 1), ("wealth_clock".into(), 2)]));
        assert_eq!(t.items, BTreeMap::from([("royal_jelly".into(), 2), ("treat".into(), 1)]));
        assert_eq!(t.buffs, BTreeMap::from([("focus".into(), 0.2), ("haste".into(), 0.75)]));
        // per step too: two minutes a step
        let s = summarize(&samples, from, from + 240, 120);
        assert_eq!(s.points[0].buffs, BTreeMap::from([("focus".into(), 0.2), ("haste".into(), 0.75)]));
        assert!(s.points[1].buffs.is_empty());

        let other = summarize(&samples[..2], from, from + 240, 60);
        let hive = combine(&[summarize(&samples, from, from + 240, 60), other]).totals;
        assert_eq!(hive.done["wealth_clock"], 3);
        assert_eq!(hive.buffs["haste"], 0.75);
    }

    #[test]
    fn totals_start_over_with_the_macro() {
        assert_eq!(counted([2, 3, 5, 1, 2].into_iter()), 3 + 1 + 1);
        assert_eq!(counted(std::iter::empty()), 0);
    }

    #[test]
    fn steps_uptime_and_rate() {
        let mut samples: Vec<Sample> = (0..120).map(|m| sample(m, Some(1000 + m * 100))).collect();
        for (m, s) in samples.iter_mut().enumerate() {
            // gathering three minutes in four; the macro starts over at minute 100
            let m = m as u64 % 100;
            s.totals.insert("gather_seconds".into(), (m - m / 4) * 60);
            s.totals.insert("convert_seconds".into(), m / 4 * 60);
        }
        for s in &mut samples[60..90] {
            s.state = "joining".into(); // half an hour lost to rejoins
        }
        let from = samples[0].t;
        let s = summarize(&samples, from, from + 2 * HOUR, HOUR);
        assert_eq!(s.points.len(), 2);
        assert_eq!((s.points[0].running, s.points[1].running, s.points[1].on), (60, 30, 60));
        assert_eq!(s.totals.honey_gained, 11_900);
        assert_eq!(s.totals.uptime, Some(0.75));
        assert_eq!((s.points[0].gather, s.points[0].convert), (45 * 60, 14 * 60));
        // the minute the macro started over, at 0 seconds, adds nothing
        assert_eq!((s.points[1].gather, s.points[1].convert), (45 * 60, 14 * 60));
        assert_eq!(s.totals.honey_per_hour.map(f64::round), Some((11_900.0_f64 * 60.0 / 90.0).round()));
    }

    #[test]
    fn windows_end_after_now_and_the_hive_adds_up() {
        assert_eq!(window("24h", 1_000_000), Some((1_000_200 - DAY, 1_000_200, 600)));
        assert_eq!(window("1y", 1_000_000), None);
        let a: Vec<Sample> = (0..60).map(|m| sample(m, Some(1000 + m * 10))).collect();
        let mut b: Vec<Sample> = (0..60).map(|m| sample(m, Some(1000 + m * 20))).collect();
        b[0].totals.insert("bugs".into(), 1);
        b[59].totals.insert("bugs".into(), 3);
        let from = a[0].t;
        let hive = combine(&[summarize(&a, from, from + HOUR, 600), summarize(&b, from, from + HOUR, 600)]);
        assert_eq!(hive.points.len(), 6);
        assert_eq!(hive.totals.honey_gained, 590 + 1180);
        assert_eq!(hive.totals.honey_per_hour.map(f64::round), Some(1770.0));
        assert_eq!(hive.totals.totals["bugs"], 2);
        assert_eq!(hive.totals.uptime, Some(1.0));
        assert_eq!(combine(&[]).points.len(), 0);
    }

    #[tokio::test]
    async fn kept_on_disk_by_day_and_read_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("stats");
        let history = History::new(dir.clone());
        let start = 20_433 * DAY + DAY - 120; // two minutes before midnight UTC
        for m in 0..4 {
            let mut s = sample(0, Some(m * 10));
            s.t = start + m * 60;
            s.totals.insert("quests".into(), m);
            history.record(s).await;
        }
        assert!(dir.join("2025-12-11.jsonl").exists() && dir.join("2025-12-12.jsonl").exists());
        let again = History::new(dir.clone());
        again.load(start + 240).await;
        let samples = again.range(start, start + 240).await;
        assert_eq!(samples.len(), 4);
        assert_eq!(summarize(&samples, start, start + 240, 60).totals.totals["quests"], 3);
        assert_eq!(again.glance()["honey"], 30);
        // a day older than KEEP_DAYS goes when a new day starts
        fs::write(dir.join("2025-01-01.jsonl"), "").unwrap();
        let mut later = sample(0, None);
        later.t = start + 2 * DAY;
        again.record(later).await;
        assert!(!dir.join("2025-01-01.jsonl").exists() && dir.join("2025-12-11.jsonl").exists());
    }
}
