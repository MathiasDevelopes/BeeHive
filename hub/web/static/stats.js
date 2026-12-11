// Statistics: what the hub samples every minute (hub/src/history.rs), as charts.
// Hand-made SVG, no chart library. Every chart has a hover readout and a table view;
// colours come from the --viz tokens in app.css, text from the text tokens.
import { html, useState, useRef, useLayoutEffect } from "/static/vendor/preact-htm.js";
import { api, accountPath, useInterval, remember } from "/static/lib.js";

export const RANGES = [["1h", "Hour"], ["24h", "Day"], ["7d", "Week"], ["30d", "Month"]];
const RANGE_WORDS = { "1h": "hour", "24h": "24 hours", "7d": "7 days", "30d": "30 days" };

// Bee Swarm's numbers run to quadrillions: 1.25B, 3.4T, 12Qd.
export function fmtHoney(n) {
  if (n == null || Number.isNaN(n)) return "—";
  const units = [[1e18, "Qn"], [1e15, "Qd"], [1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]];
  for (const [size, unit] of units) {
    if (Math.abs(n) >= size) {
      const v = n / size;
      return `${v >= 100 ? Math.round(v) : v.toFixed(v >= 10 ? 1 : 2)}${unit}`;
    }
  }
  return String(Math.round(n));
}
const fmtCount = (n) => (n == null ? "—" : Math.round(n).toLocaleString());
const fmtPct = (x) => (x == null ? "—" : `${Math.round(x * 100)}%`);
function fmtHours(seconds) {
  if (!seconds) return "0m";
  const h = Math.floor(seconds / 3600), m = Math.round((seconds % 3600) / 60);
  return h ? `${h}h ${m}m` : `${m}m`;
}
function fmtWhen(t, step) {
  const d = new Date(t * 1000);
  if (step >= 3600) return d.toLocaleString([], { weekday: "short", day: "numeric", hour: step < 86400 ? "2-digit" : undefined });
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}
function fmtTick(t, step) {
  const d = new Date(t * 1000);
  if (step >= 3600) return d.toLocaleDateString([], { weekday: "short", day: "numeric" });
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

// ---------- data ----------
// One account's statistics, or the hive's (name null). Polls while the tab is visible.
export function useStats(name, range) {
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(false);
  const path = name ? `${accountPath(name, "history")}?range=${range}` : `/api/history?range=${range}`;
  useInterval(async () => {
    setLoading(true);
    const r = await api(path).catch(() => null);
    setLoading(false);
    if (r?.ok) setData(r);
  }, 60000, [path]);
  return { data, loading };
}

export function useRange() {
  const [range, set] = useState(remember.get("statsRange", "24h"));
  return [range, (r) => { remember.set("statsRange", r); set(r); }];
}

// Which steps get a time label: over days, the first step of each day, then thinned to fit `room` labels.
function tickIndexes(points, step, room) {
  let at = points.map((_, i) => i);
  const day = (i) => new Date(points[i].t * 1000).toDateString();
  if (step >= 3600) at = at.filter((i) => i > 0 && day(i) !== day(i - 1));
  const every = Math.max(1, Math.ceil(at.length / Math.max(2, room)));
  return new Set(at.filter((_, k) => k % every === 0));
}

// Where a tick label along the bottom anchors, so the first and last stay inside the chart.
const anchorAt = (x, width) => (x > width - 40 ? "end" : x < 60 ? "start" : "middle");

function useWidth() {
  const ref = useRef(null);
  const [width, setWidth] = useState(600);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return undefined;
    const ro = new ResizeObserver(([e]) => setWidth(Math.max(200, Math.floor(e.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, width];
}

// Clean axis steps: 1, 2 or 5 times a power of ten.
function niceMax(max) {
  if (!(max > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(max));
  return [1, 2, 5, 10].map((m) => m * p).find((v) => v >= max);
}

// ---------- pieces ----------
export function RangePicker({ range, setRange }) {
  return html`<div class="segmented" role="radiogroup" aria-label="Time range">${RANGES.map(([id, label]) => html`
    <button type="button" role="radio" key=${id} aria-checked=${String(id === range)} onClick=${() => setRange(id)}>${label}</button>`)}</div>`;
}

// A stat tile: label, value, and the change against the window before it.
export function Tile({ label, value, now, before, hero, lowerIsBetter }) {
  let delta = null;
  if (now != null && before != null && before > 0) {
    const change = (now - before) / before;
    if (Math.abs(change) >= 0.005) {
      const good = lowerIsBetter ? change < 0 : change > 0;
      delta = html`<span class="delta ${good ? "up" : "down"}">${change > 0 ? "▲" : "▼"} ${Math.abs(Math.round(change * 100))}%</span>`;
    }
  }
  return html`<div class="tile ${hero ? "hero" : ""}">
    <div class="tile-label">${label}</div>
    <div class="tile-value">${value}</div>
    ${delta}
  </div>`;
}

// ---------- the timeline ----------
// Everything on one clock: honey made, what the macro was doing, the honey counter, the backpack
// and each buff, stacked in lanes that share the time axis, one crosshair and one readout. So a dip
// in honey lines up with its cause (a long convert, a rejoin, Haste running out).
const GUTTER = 118;
const ACTIVITY = [["gather", "Gathering", "v1"], ["convert", "Converting", "v2"], ["other", "Other tasks", "v3"], ["idle", "Not playing", "v0"]];

// A step's time, in seconds, by what the macro did. `seats`: accounts in it (the hive adds them up).
function activityOf(p, seats) {
  const gather = Math.min(p.gather || 0, p.running * 60);
  const convert = Math.min(p.convert || 0, p.running * 60 - gather);
  const parts = { gather, convert, other: p.running * 60 - gather - convert, idle: Math.max(0, p.on - p.running) * 60 };
  const whole = Math.max(gather + convert + parts.other + parts.idle, p.minutes * 60 * seats);
  return { parts, whole };
}

// The path of a line through the known values, and the wash under it, in a lane `top`..`top + h`.
function linePaths(values, cx, top, h, lo, hi) {
  const y = (v) => top + h - ((v - lo) / (hi - lo || 1)) * h;
  const known = values.map((v, i) => [i, v]).filter(([, v]) => v != null);
  if (!known.length) return null;
  const d = known.map(([i, v], k) => `${k ? "L" : "M"}${cx(i)},${y(v)}`).join("");
  return { d, area: `${d}L${cx(known.at(-1)[0])},${top + h}L${cx(known[0][0])},${top + h}Z`, y };
}

const shortName = (name, room) => (name.length > room ? `${name.slice(0, room - 1)}…` : name);

export function Timeline({ points, step, seats = 1, label }) {
  const [ref, width] = useWidth();
  const [hover, setHover] = useState(null);
  const [allBuffs, setAllBuffs] = useState(false);
  const n = Math.max(1, points.length);
  const w = width - GUTTER - 8, slot = w / n;
  const x = (i) => GUTTER + i * slot;
  const cx = (i) => x(i) + slot / 2;
  const bar = slot >= 5 ? Math.min(24, slot - 2) : slot;

  const made = points.map((p) => p.gained);
  const madeTop = niceMax(Math.max(0, ...made));
  const honey = points.map((p) => p.honey);
  const known = honey.filter((v) => v != null);
  const backpack = points.map((p) => p.backpack);
  const hasBackpack = backpack.some((v) => v != null);
  const activity = points.map((p) => activityOf(p, seats));
  const buffs = [...new Set(points.flatMap((p) => Object.keys(p.buffs || {})))].map((k) => {
    const up = points.map((p) => p.buffs?.[k]).filter((v) => v != null);
    return { k, avg: up.reduce((a, b) => a + b, 0) / up.length };
  }).sort((a, b) => b.avg - a.avg);
  const shown = allBuffs ? buffs : buffs.slice(0, 6);

  // the lanes, top to bottom
  let next = 8;
  const lane = (h, gap) => { const top = next; next += h + gap; return top; };
  // the hive has no one honey counter, only each account's
  const showHoney = known.length > 0 || seats === 1;
  const at = { made: lane(140, 14), act: lane(22, 16) };
  if (showHoney) at.honey = lane(70, 16);
  if (hasBackpack) at.backpack = lane(44, 16);
  const cpu = points.map((p) => p.cpu);
  const cpuTop = niceMax(Math.max(0, ...cpu.filter((v) => v != null)));
  if (cpu.some((v) => v != null)) at.cpu = lane(36, 16);
  at.buffs = shown.map(() => lane(12, 5));
  const axis = next + (shown.length ? 4 : -8);
  const height = axis + 20;

  const madeY = (v) => at.made + 140 - (v / madeTop) * 140;
  const honeyLine = known.length ? linePaths(honey, cx, at.honey, 70, Math.min(...known), Math.max(...known)) : null;
  const bagLine = hasBackpack ? linePaths(backpack, cx, at.backpack, 44, 0, 100) : null;
  const cpuLine = at.cpu != null ? linePaths(cpu, cx, at.cpu, 36, 0, cpuTop) : null;
  const ticksAt = tickIndexes(points, step, Math.floor(w / 90));
  const pick = (e) => {
    const box = e.currentTarget.getBoundingClientRect();
    const i = Math.floor((e.clientX - box.left - GUTTER) / slot);
    setHover(i >= 0 && i < points.length ? i : null);
  };
  const name = (y, text, value) => html`<text class="lane-name" x="0" y=${y + 11}>${text}</text>
    ${value != null && html`<text class="tick" x=${GUTTER - 8} y=${y + 11} text-anchor="end">${value}</text>`}`;

  return html`<div class="chart timeline" ref=${ref}>
    <svg width=${width} height=${height} role="img" aria-label=${label} onPointerMove=${pick} onPointerLeave=${() => setHover(null)}>
      ${name(at.made, "Honey made", fmtHoney(madeTop))}
      <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.made} y2=${at.made} />
      <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.made + 70} y2=${at.made + 70} />
      <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.made + 140} y2=${at.made + 140} />
      ${points.map((p, i) => {
        const v = made[i];
        if (!v) return null;
        const left = x(i) + (slot - bar) / 2, yt = madeY(v), r = Math.min(4, bar / 2, at.made + 140 - yt);
        const d = `M${left},${at.made + 140}V${yt + r}q0,-${r} ${r},-${r}h${bar - 2 * r}q${r},0 ${r},${r}V${at.made + 140}Z`;
        return html`<path key=${p.t} class="col ${hover === i ? "on" : ""}" d=${d} />`;
      })}

      ${name(at.act, "Doing")}
      ${activity.map(({ parts, whole }, i) => {
        if (!whole) return null;
        let y = at.act + 22;
        return ACTIVITY.map(([key, , cls]) => {
          const h = (parts[key] / whole) * 22;
          if (h <= 0) return null;
          y -= h;
          return html`<rect key=${`${i}${key}`} class=${`seg ${cls}`} x=${x(i)} y=${y} width=${Math.max(0.5, slot - (slot >= 5 ? 1 : 0))} height=${h} />`;
        });
      })}

      ${showHoney && html`${name(at.honey, "Honey", known.length ? fmtHoney(Math.max(...known)) : null)}
        <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.honey + 70} y2=${at.honey + 70} />
        ${honeyLine ? html`<path class="area" d=${honeyLine.area} /><path class="line" d=${honeyLine.d} />`
          : html`<text class="tick" x=${GUTTER} y=${at.honey + 40}>No readings in this range yet.</text>`}`}

      ${bagLine && html`${name(at.backpack, "Backpack", "100%")}
        <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.backpack + 44} y2=${at.backpack + 44} />
        <path class="area" d=${bagLine.area} /><path class="line" d=${bagLine.d} />`}

      ${cpuLine && html`${name(at.cpu, "CPU", `${cpuTop} cores`)}
        <line class="grid" x1=${GUTTER} x2=${width - 8} y1=${at.cpu + 36} y2=${at.cpu + 36} />
        <path class="line thin" d=${cpuLine.d} />`}

      ${shown.map((b, r) => html`<g key=${b.k}>
        ${name(at.buffs[r] - 1, shortName(prettyName(b.k), 13), fmtPct(b.avg))}
        <rect class="buff-row" x=${GUTTER} y=${at.buffs[r]} width=${w} height="12" rx="3" />
        ${points.map((p, i) => {
          const up = p.buffs?.[b.k];
          return up > 0 && html`<rect key=${p.t} class="buff" x=${x(i)} y=${at.buffs[r]} width=${Math.max(0.5, slot - (slot >= 5 ? 1 : 0))} height="12"
            style=${{ opacity: 0.2 + 0.8 * up }} />`;
        })}</g>`)}

      ${hover != null && html`<line class="cross" x1=${cx(hover)} x2=${cx(hover)} y1=${at.made} y2=${axis} />
        ${honeyLine && honey[hover] != null && html`<circle class="dot" cx=${cx(hover)} cy=${honeyLine.y(honey[hover])} r="4" />`}
        ${bagLine && backpack[hover] != null && html`<circle class="dot" cx=${cx(hover)} cy=${bagLine.y(backpack[hover])} r="4" />`}
        ${cpuLine && cpu[hover] != null && html`<circle class="dot" cx=${cx(hover)} cy=${cpuLine.y(cpu[hover])} r="4" />`}`}
      ${points.map((p, i) => ticksAt.has(i) && html`<text key=${`x${p.t}`} class="tick" x=${cx(i)} y=${axis + 14} text-anchor=${anchorAt(cx(i), width)}>${fmtTick(p.t, step)}</text>`)}
    </svg>
    ${hover != null && html`<${Readout} p=${points[hover]} step=${step} act=${activity[hover]} buffs=${shown}
      side=${cx(hover) > width / 2 ? { right: `${width - cx(hover) + 12}px` } : { left: `${cx(hover) + 12}px` }} />`}
    ${buffs.length > 6 && html`<button type="button" class="btn btn-ghost btn-sm" onClick=${() => setAllBuffs(!allBuffs)}>
      ${allBuffs ? "Show the top 6 buffs" : `Show all ${buffs.length} buffs`}</button>`}
    <ul class="legend inline">${ACTIVITY.map(([, label, cls]) => html`<li key=${cls}><i class=${cls}></i>${label}</li>`)}
      ${buffs.length > 0 && html`<li><i class="buff-key"></i>Buff up (stronger colour: up more of the step)</li>`}</ul>
  </div>`;
}

// Everything at the hovered step, in one box.
function Readout({ p, step, act, buffs, side }) {
  const minutes = (s) => fmtHours(s);
  return html`<div class="tip readout" style=${side}>
    <span>${fmtWhen(p.t, step)}</span>
    <div class="readout-row"><span>Honey made</span><b>${fmtHoney(p.gained)}</b></div>
    ${p.honey != null && html`<div class="readout-row"><span>Honey</span><b>${fmtHoney(p.honey)}</b></div>`}
    ${ACTIVITY.filter(([key]) => act.parts[key] > 0).map(([key, label, cls]) => html`<div class="readout-row" key=${key}>
      <span><i class=${cls}></i>${label}</span><b>${minutes(act.parts[key])}</b></div>`)}
    ${p.backpack != null && html`<div class="readout-row"><span>Backpack</span><b>${Math.round(p.backpack)}%</b></div>`}
    ${p.cpu != null && html`<div class="readout-row"><span>CPU</span><b>${p.cpu.toFixed(1)} cores</b></div>`}
    ${buffs.filter((b) => p.buffs?.[b.k] != null).map((b) => html`<div class="readout-row" key=${b.k}>
      <span>${prettyName(b.k)}</span><b>${fmtPct(p.buffs[b.k])}</b></div>`)}
  </div>`;
}

// The macro's counts, each with how many more (or fewer) than the range before.
function StatList({ now, before }) {
  const shown = TOTAL_NAMES.filter(([k]) => now.totals?.[k] != null || before?.totals?.[k] != null);
  if (!shown.length) return html`<p class="muted">The macro has not reported any kills or quests in this range.</p>`;
  return html`<ul class="stat-list">${shown.map(([k, label]) => {
    const v = now.totals?.[k] || 0, d = before ? v - (before.totals?.[k] || 0) : null;
    const bad = k === "disconnects" ? d > 0 : d < 0;
    return html`<li key=${k}><span>${label}</span><b>${fmtCount(v)}</b>
      ${d == null || d === 0 ? html`<small class="muted">±0</small>`
        : html`<small class=${`delta ${bad ? "down" : "up"}`}>${d > 0 ? "▲" : "▼"} ${fmtCount(Math.abs(d))}</small>`}</li>`;
  })}</ul>`;
}

// Tiny columns for a card: the honey of each of the last 24 hours.
export function Spark({ values, label }) {
  const max = Math.max(1, ...values);
  const n = values.length || 1;
  return html`<svg class="spark" viewBox=${`0 0 ${n * 4} 24`} preserveAspectRatio="none" role="img" aria-label=${label}>
    ${values.map((v, i) => v > 0 && html`<rect key=${i} x=${i * 4 + 0.5} width="3" y=${24 - Math.max(1.5, (v / max) * 24)} height=${Math.max(1.5, (v / max) * 24)} rx="0.8" />`)}
  </svg>`;
}

// One whole split into parts, printed in each part that has room, named in the legend.
function SplitBar({ parts, label }) {
  const total = parts.reduce((n, p) => n + p.value, 0);
  if (!total) return html`<p class="muted">Nothing played in this range yet.</p>`;
  return html`<div class="split" role="img" aria-label=${`${label}: ${parts.map((p) => `${p.name} ${fmtPct(p.value / total)}`).join(", ")}`}>
      ${parts.filter((p) => p.value > 0).map((p) => html`<div key=${p.name} class=${`part ${p.cls}`} style=${{ flexGrow: p.value }}
        title=${`${p.name}: ${fmtHours(p.value)} (${fmtPct(p.value / total)})`}>${p.value / total >= 0.12 ? fmtPct(p.value / total) : ""}</div>`)}
    </div>
    <ul class="legend">${parts.map((p) => html`<li key=${p.name}><i class=${p.cls}></i>${p.name}<b>${fmtHours(p.value)}</b></li>`)}</ul>`;
}

// The same numbers as rows, for anyone who'd rather read than look.
function TableView({ points, step, columns }) {
  return html`<details class="table-view"><summary>Show as a table</summary>
    <div class="table-scroll"><table class="res-table">
      <tr><th>When</th>${columns.map(([name]) => html`<th>${name}</th>`)}</tr>
      ${points.slice().reverse().filter((p) => p.minutes).map((p) => html`<tr key=${p.t}><td>${fmtWhen(p.t, step)}</td>
        ${columns.map(([, get, fmt]) => html`<td>${fmt(get(p))}</td>`)}</tr>`)}
    </table></div></details>`;
}

const TOTAL_NAMES = [["quests", "Quests done"], ["bosses", "Bosses defeated"], ["vicious", "Vicious Bees"],
  ["bugs", "Bugs killed"], ["planters", "Planters collected"], ["disconnects", "Disconnects"]];


// Where the playing time went: gathering and converting as the macro counts them, the rest of
// the time the macro played, and the time the account should have played but didn't.
function timeParts(t) {
  const running = (t.running_minutes || 0) * 60;
  const gather = Math.min(running, t.totals?.gather_seconds || 0);
  const convert = Math.min(running - gather, t.totals?.convert_seconds || 0);
  return [
    { name: "Gathering", value: gather, cls: "v1" },
    { name: "Converting", value: convert, cls: "v2" },
    { name: "Other tasks", value: running - gather - convert, cls: "v3" },
    { name: "Not playing", value: Math.max(0, (t.on_minutes || 0) - (t.running_minutes || 0)) * 60, cls: "v0" },
  ];
}

// ---------- one account ----------
// ---------- the game: things done, loot, buffs, planters, quests ----------

// Names as the macros write them (royal_jelly_dispenser, PlasticPlanter, Pine Tree), for people.
const NAMES = { wealth_clock: "Wealth Clock", reindeerfetch: "Reindeer Fetch", jb_share: "Jelly Bean share",
  bomb_combo: "Bomb combo", balloon_aura: "Balloon aura", baby_love: "Baby Love", ant_pass_dispenser: "Ant Pass",
  robo_pass_dispenser: "Robo Pass", mondo: "Mondo Chick", commando_chick: "Commando Chick", bear: "Bear morph" };
export function prettyName(key) {
  if (NAMES[key]) return NAMES[key];
  const words = String(key).replace(/([a-z])([A-Z])/g, "$1 $2").replace(/_/g, " ").replace(/ dispenser$/i, "").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}
const BOSSES = new Set(["king_beetle", "tunnel_bear", "stump_snail", "coconut_crab", "commando_chick", "mondo",
  "werewolf", "spider", "mantis", "scorpions", "ladybugs", "rhino_beetles"]);
function fmtSpan(seconds) {
  const m = Math.round(Math.abs(seconds) / 60);
  if (m < 1) return "under a minute";
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  return h < 48 ? `${h}h ${m % 60 ? `${m % 60}m` : ""}`.trim() : `${Math.round(h / 24)} days`;
}
const nowSeconds = () => Date.now() / 1000;

// Horizontal bars, longest first: one magnitude per row, its value printed beside it.
function Bars({ rows, fmt, max, empty }) {
  if (!rows.length) return html`<p class="muted">${empty}</p>`;
  const top = max ?? Math.max(1, ...rows.map((r) => r.value));
  return html`<ul class="bars">${rows.map((r) => html`<li key=${r.key}>
    <span class="bar-name">${prettyName(r.key)}</span>
    <span class="rank-bar"><i style=${{ width: `${Math.min(1, r.value / top) * 100}%` }}></i></span>
    <b>${fmt(r.value)}</b></li>`)}</ul>`;
}
const sortedRows = (map) => Object.entries(map || {}).map(([key, value]) => ({ key, value })).sort((x, y) => y.value - x.value);

// How often each timed thing was done in the range, and when it was last done.
function Done({ counts, last, word }) {
  const keys = [...new Set([...Object.keys(counts || {}), ...Object.keys(last || {})])];
  if (!keys.length) return html`<p class="muted">The macro has not collected anything or fought a boss yet. Turn on dispensers, the Wealth Clock or bosses in the macro's settings.</p>`;
  const row = (k) => ({ k, n: counts?.[k] || 0, at: last?.[k] });
  const order = (x, y) => y.n - x.n || (y.at || 0) - (x.at || 0);
  const group = (name, rows) => rows.length > 0 && html`<div class="done-group"><h4>${name}</h4><ul class="done">${rows.map((r) => html`
    <li key=${r.k} class=${r.n ? "" : "none"}><span>${prettyName(r.k)}</span><b>${r.n ? `×${r.n}` : "—"}</b>
      <small class="muted">${r.at ? `last ${fmtSpan(nowSeconds() - r.at)} ago` : r.n ? "" : `not in the ${word}`}</small></li>`)}</ul></div>`;
  const rows = keys.map(row).sort(order);
  return html`${group("Bosses and bugs", rows.filter((r) => BOSSES.has(r.k)))}${group("Collected", rows.filter((r) => !BOSSES.has(r.k)))}`;
}

function Planters({ planters }) {
  if (!planters?.length) return html`<p class="muted">No planters in the ground. The macro reports them once it plants some.</p>`;
  return html`<ul class="planters">${planters.map((p, i) => {
    const left = p.ready_at == null ? null : p.ready_at - nowSeconds();
    const ready = left != null && left <= 0;
    return html`<li key=${i} class=${ready ? "ready" : ""}>
      <div><b>${prettyName(p.name)}</b><span class="muted">${prettyName(p.field)}${p.account ? ` · ${p.account}` : ""}</span></div>
      <span class="planter-time">${left == null ? "—" : ready ? "Ready" : `in ${fmtSpan(left)}`}</span></li>`;
  })}</ul>`;
}

function Quests({ quests }) {
  return html`<div class="quests">${quests.map((q) => html`<div key=${q.giver} class="quest">
    <h4>${q.giver}</h4><b>${q.lines[0]}</b>
    <ul>${q.lines.slice(1).map((line, i) => {
      const done = /complete$/i.test(line) && !/incomplete$/i.test(line);
      return html`<li key=${i} class=${done ? "complete" : ""}>${line}</li>`;
    })}</ul></div>`)}</div>`;
}

// Planters for one account, or the whole hive's, soonest ready first.
function hivePlanters(accounts) {
  return (accounts || []).flatMap((x) => (x.now?.planters || []).map((p) => ({ ...p, account: x.name })))
    .sort((x, y) => (x.ready_at ?? Infinity) - (y.ready_at ?? Infinity));
}
function lastDone(nows) {
  const last = {};
  for (const done of nows) for (const [k, at] of Object.entries(done || {})) last[k] = Math.max(last[k] || 0, at);
  return last;
}
const LOOT_EMPTY = "Fuzzy Macro's item monitor counts the loot it sees, such as Royal Jelly and Treats. Natro Macro does not keep a count.";
const panel = (title, body) => html`<div class="panel panel-pad"><h3>${title}</h3>${body}</div>`;

export function StatsTab({ a }) {
  const [range, setRange] = useRange();
  const { data, loading } = useStats(a.name, range);
  const s = data?.summary, t = s?.totals, b = data?.before, now = data?.now || {};
  const word = RANGE_WORDS[range];
  const natro = a.macro?.kind === "natro";
  return html`<div class="stats ${loading && data ? "refreshing" : ""}">
    <div class="toolbar"><${RangePicker} range=${range} setRange=${setRange} />
      <span class="muted">compared with the ${word} before</span></div>
    ${!s ? html`<div class="panel panel-pad muted">Loading…</div>` : html`
      <div class="tiles">
        <${Tile} hero label="Honey per hour" value=${fmtHoney(t.honey_per_hour)} now=${t.honey_per_hour} before=${b?.honey_per_hour} />
        <${Tile} label=${`Honey made, last ${word}`} value=${fmtHoney(t.honey_gained)} now=${t.honey_gained} before=${b?.honey_gained} />
        <${Tile} label="Honey now" value=${fmtHoney(s.points.findLast((p) => p.honey != null)?.honey ?? a.honey?.honey)} />
        <${Tile} label="Playing" value=${fmtPct(t.uptime)} now=${t.uptime} before=${b?.uptime} />
        <${Tile} label="Game restarts" value=${fmtCount(t.restarts)} now=${t.restarts} before=${b?.restarts} lowerIsBetter />
      </div>
      ${t.honey_gained === 0 && !s.points.some((p) => p.honey != null) && html`<div class="notice">
        BeeHive reads the honey off the game once a minute while the macro plays. Start the macro, and the charts fill in from here.</div>`}
      <div class="board">
        <div class="panel panel-pad"><h3>Timeline</h3>
          <${Timeline} points=${s.points} step=${s.step} label="Honey made, what the macro did, honey, backpack and buffs over time" />
          <${TableView} points=${s.points} step=${s.step} columns=${[["Honey made", (p) => p.gained, fmtHoney], ["Honey", (p) => p.honey, fmtHoney],
            ["Gathering", (p) => p.gather, fmtHours], ["Converting", (p) => p.convert, fmtHours], ["Playing", (p) => p.minutes ? p.running / p.minutes : null, fmtPct]]} /></div>
        <aside class="board-side">
          ${panel("Where the time went", html`<${SplitBar} parts=${timeParts(t)} label="Time" />`)}
          ${panel("The macro counted", html`<${StatList} now=${t} before=${b} />`)}
          ${panel("Planters", html`<${Planters} planters=${now.planters} />`)}
        </aside>
      </div>
      ${(natro || now.quests?.length > 0) && panel("Quests", now.quests?.length ? html`<${Quests} quests=${now.quests} />`
        : html`<p class="muted">Natro Macro shows its quests here once it has read them in the game.</p>`)}
      ${panel("Collected and defeated", html`<${Done} counts=${t.done} last=${now.done} word=${word} />`)}
      ${!natro && panel("Loot", html`<${Bars} rows=${sortedRows(t.items)} fmt=${fmtCount} empty=${LOOT_EMPTY} />`)}`}
  </div>`;
}
export function HiveBanner({ accounts }) {
  const sum = (k) => accounts.reduce((n, a) => n + (a.honey?.[k] || 0), 0);
  const playing = accounts.filter((a) => a.activity?.key === "running").length;
  return html`<a class="hive-banner panel" href="#/stats">
    <${Tile} hero label="Hive honey per hour" value=${fmtHoney(sum("per_hour"))} />
    <${Tile} label="Made in the last 24 hours" value=${fmtHoney(sum("day"))} />
    <${Tile} label="Accounts playing" value=${`${playing} of ${accounts.length}`} />
    <span class="banner-more">Statistics →</span>
  </a>`;
}

export function HiveStats({ hive }) {
  const [range, setRange] = useRange();
  const { data, loading } = useStats(null, range);
  const s = data?.summary, t = s?.totals, b = data?.before;
  const word = RANGE_WORDS[range];
  const accounts = data?.accounts || [];
  const ranked = accounts.slice().sort((x, y) => (y.totals.honey_gained || 0) - (x.totals.honey_gained || 0));
  const top = Math.max(1, ...ranked.map((x) => x.totals.honey_gained || 0));
  return html`<div class="stats ${loading && data ? "refreshing" : ""}">
    <div class="detail-head"><a class="btn btn-ghost btn-icon" href="#/" aria-label="Back to the hive">←</a><h1>Hive statistics</h1></div>
    <div class="toolbar"><${RangePicker} range=${range} setRange=${setRange} />
      <span class="muted">all ${hive.accounts.length} accounts, compared with the ${word} before</span></div>
    ${!s ? html`<div class="panel panel-pad muted">Loading…</div>` : html`
      <div class="tiles">
        <${Tile} hero label="Honey per hour" value=${fmtHoney(t.honey_per_hour)} now=${t.honey_per_hour} before=${b?.honey_per_hour} />
        <${Tile} label=${`Honey made, last ${word}`} value=${fmtHoney(t.honey_gained)} now=${t.honey_gained} before=${b?.honey_gained} />
        <${Tile} label="Playing" value=${fmtPct(t.uptime)} now=${t.uptime} before=${b?.uptime} />
        <${Tile} label="Quests done" value=${fmtCount(t.totals?.quests || 0)} now=${t.totals?.quests} before=${b?.totals?.quests} />
        <${Tile} label="Game restarts" value=${fmtCount(t.restarts)} now=${t.restarts} before=${b?.restarts} lowerIsBetter />
      </div>
      <div class="board">
        <div class="panel panel-pad"><h3>The hive's timeline</h3>
          <${Timeline} points=${s.points} step=${s.step} seats=${Math.max(1, accounts.length)} label="The hive's honey made, what the macros did, and buffs over time" />
          <${TableView} points=${s.points} step=${s.step} columns=${[["Honey made", (p) => p.gained, fmtHoney],
            ["Accounts playing", (p) => p.minutes ? p.running / p.minutes : null, (v) => v == null ? "—" : v.toFixed(1)]]} /></div>
        <aside class="board-side">
          ${panel("Accounts by honey made", html`<ol class="ranking">${ranked.map((x) => html`<li key=${x.name}>
            <a href=${`#/a/${encodeURIComponent(x.name)}/stats`}>${x.name}</a>
            <span class="rank-bar"><i style=${{ width: `${((x.totals.honey_gained || 0) / top) * 100}%` }}></i></span>
            <b>${fmtHoney(x.totals.honey_gained)}</b>
            <span class="muted">${fmtHoney(x.totals.honey_per_hour)}/h · ${fmtPct(x.totals.uptime)}</span></li>`)}</ol>`)}
          ${panel("Where the time went", html`<${SplitBar} parts=${timeParts(t)} label="Time" />`)}
          ${panel("The macros counted", html`<${StatList} now=${t} before=${b} />`)}
          ${panel("Planters", html`<${Planters} planters=${hivePlanters(accounts)} />`)}
        </aside>
      </div>
      ${panel("Collected and defeated", html`<${Done} counts=${t.done} last=${lastDone(accounts.map((x) => x.now?.done))} word=${word} />`)}
      ${panel("Loot", html`<${Bars} rows=${sortedRows(t.items)} fmt=${fmtCount} empty=${LOOT_EMPTY} />`)}`}
  </div>`;
}
