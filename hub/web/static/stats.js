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

// Columns from one baseline, one per step: 4px rounded tops, at most 24px wide, hover readout.
export function Columns({ points, value, fmt, step, label, height = 180 }) {
  const [ref, width] = useWidth();
  const [hover, setHover] = useState(null);
  const pad = { l: 44, r: 8, t: 10, b: 22 };
  const w = width - pad.l - pad.r, h = height - pad.t - pad.b;
  const values = points.map(value);
  const top = niceMax(Math.max(0, ...values.filter((v) => v != null)));
  const slot = w / Math.max(1, points.length);
  // a 2px gap between columns, unless they are so many that the gaps would be all you see
  const bar = slot >= 5 ? Math.min(24, slot - 2) : slot;
  const y = (v) => pad.t + h - (v / top) * h;
  const ticks = [0, top / 2, top];
  const ticksAt = tickIndexes(points, step, Math.floor(w / 90));
  const pick = (e) => {
    const box = e.currentTarget.getBoundingClientRect();
    const i = Math.floor((e.clientX - box.left - pad.l) / slot);
    setHover(i >= 0 && i < points.length ? i : null);
  };
  return html`<div class="chart" ref=${ref}>
    <svg width=${width} height=${height} role="img" aria-label=${label}
      onPointerMove=${pick} onPointerLeave=${() => setHover(null)}>
      ${ticks.map((t) => html`<g key=${t}><line class="grid" x1=${pad.l} x2=${width - pad.r} y1=${y(t)} y2=${y(t)} />
        <text class="tick" x=${pad.l - 6} y=${y(t) + 4} text-anchor="end">${fmt(t)}</text></g>`)}
      ${points.map((p, i) => {
        const v = values[i];
        if (!v) return null;
        const x = pad.l + i * slot + (slot - bar) / 2, yt = y(v), r = Math.min(4, bar / 2, pad.t + h - yt);
        const d = `M${x},${pad.t + h}V${yt + r}q0,-${r} ${r},-${r}h${bar - 2 * r}q${r},0 ${r},${r}V${pad.t + h}Z`;
        return html`<path key=${p.t} class="col ${hover === i ? "on" : ""}" d=${d} />`;
      })}
      ${points.map((p, i) => ticksAt.has(i) && html`<text key=${`x${p.t}`} class="tick" x=${pad.l + i * slot + slot / 2} y=${height - 6} text-anchor=${anchorAt(pad.l + i * slot + slot / 2, width)}>${fmtTick(p.t, step)}</text>`)}
    </svg>
    ${hover != null && html`<div class="tip" style=${{ left: `${Math.min(width - 150, pad.l + hover * slot + slot / 2 + 8)}px` }}>
      <b>${fmt(values[hover] || 0)}</b><span>${fmtWhen(points[hover].t, step)}</span></div>`}
  </div>`;
}

// A 2px line with a light wash under it and a crosshair readout.
export function Line({ points, value, fmt, step, label, height = 140, from0 = false }) {
  const [ref, width] = useWidth();
  const [hover, setHover] = useState(null);
  const pad = { l: 44, r: 8, t: 10, b: 22 };
  const w = width - pad.l - pad.r, h = height - pad.t - pad.b;
  const known = points.map((p, i) => [i, value(p)]).filter(([, v]) => v != null);
  if (!known.length) return html`<div class="chart empty-chart" ref=${ref}>No readings in this range yet.</div>`;
  const vs = known.map(([, v]) => v);
  const lo = from0 ? 0 : Math.min(...vs), hi = Math.max(...vs, lo + 1);
  const top = from0 ? niceMax(hi) : hi;
  const slot = w / Math.max(1, points.length - 1);
  const x = (i) => pad.l + i * slot;
  const y = (v) => pad.t + h - ((v - lo) / (top - lo)) * h;
  const d = known.map(([i, v], k) => `${k ? "L" : "M"}${x(i)},${y(v)}`).join("");
  const area = `${d}L${x(known.at(-1)[0])},${pad.t + h}L${x(known[0][0])},${pad.t + h}Z`;
  const ticksAt = tickIndexes(points, step, Math.floor(w / 90));
  const pick = (e) => {
    const box = e.currentTarget.getBoundingClientRect();
    const i = Math.round((e.clientX - box.left - pad.l) / slot);
    setHover(i >= 0 && i < points.length && value(points[i]) != null ? i : null);
  };
  return html`<div class="chart" ref=${ref}>
    <svg width=${width} height=${height} role="img" aria-label=${label}
      onPointerMove=${pick} onPointerLeave=${() => setHover(null)}>
      ${[lo, top].map((t) => html`<g key=${t}><line class="grid" x1=${pad.l} x2=${width - pad.r} y1=${y(t)} y2=${y(t)} />
        <text class="tick" x=${pad.l - 6} y=${y(t) + 4} text-anchor="end">${fmt(t)}</text></g>`)}
      <path class="area" d=${area} /><path class="line" d=${d} />
      ${hover != null && html`<line class="cross" x1=${x(hover)} x2=${x(hover)} y1=${pad.t} y2=${pad.t + h} />
        <circle class="dot" cx=${x(hover)} cy=${y(value(points[hover]))} r="4" />`}
      ${points.map((p, i) => ticksAt.has(i) && html`<text key=${`x${p.t}`} class="tick" x=${x(i)} y=${height - 6} text-anchor=${anchorAt(x(i), width)}>${fmtTick(p.t, step)}</text>`)}
    </svg>
    ${hover != null && html`<div class="tip" style=${{ left: `${Math.min(width - 150, x(hover) + 8)}px` }}>
      <b>${fmt(value(points[hover]))}</b><span>${fmtWhen(points[hover].t, step)}</span></div>`}
  </div>`;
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

function Counters({ now, before }) {
  const shown = TOTAL_NAMES.filter(([k]) => now.totals?.[k] != null || before?.totals?.[k] != null);
  if (!shown.length) return html`<p class="muted">The macro has not reported any kills or quests in this range.</p>`;
  return html`<div class="tiles small">${shown.map(([k, name]) => html`<${Tile} key=${k} label=${name}
    value=${fmtCount(now.totals?.[k] || 0)} now=${now.totals?.[k] || 0} before=${before?.totals?.[k]} lowerIsBetter=${k === "disconnects"} />`)}</div>`;
}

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

// The game panels, for one account (now = what it is up to) or the hive (accounts' nows).
function GamePanels({ t, word, now, nows, natro }) {
  const planters = now ? now.planters || [] : (nows || []).flatMap((x) => (x.now?.planters || []).map((p) => ({ ...p, account: x.name })))
    .sort((x, y) => (x.ready_at ?? Infinity) - (y.ready_at ?? Infinity));
  const quests = now?.quests || [];
  const last = { ...now?.done };
  for (const x of nows || []) for (const [k, at] of Object.entries(x.now?.done || {})) last[k] = Math.max(last[k] || 0, at);
  // Natro Macro keeps no loot count and no buff uptime: its account shows its quests there instead
  const loot = html`<div class="panel panel-pad"><h3>Loot</h3>
    <${Bars} rows=${sortedRows(t.items)} fmt=${fmtCount} empty="Fuzzy Macro's item monitor counts the loot it sees, such as Royal Jelly and Treats. Natro Macro does not keep a count." /></div>`;
  const questPanel = html`<div class="panel panel-pad"><h3>Quests</h3>${quests.length ? html`<${Quests} quests=${quests} />`
    : html`<p class="muted">Natro Macro shows its quests here once it has read them in the game.</p>`}</div>`;
  return html`
    <div class="two-col even">
      <div class="panel panel-pad"><h3>Planters</h3><${Planters} planters=${planters} /></div>
      ${natro ? questPanel : loot}
    </div>
    ${!natro && quests.length > 0 && questPanel}
    <div class="panel panel-pad"><h3>Collected and defeated</h3><${Done} counts=${t.done} last=${last} word=${word} /></div>
    ${!natro && html`<div class="panel panel-pad"><h3>Buff uptime</h3>
      <${Bars} rows=${sortedRows(t.buffs)} fmt=${fmtPct} max=${1}
        empty="Fuzzy Macro watches the buffs you pick in its hourly report settings, and BeeHive shows how much of the time each was up. Natro Macro does not report buffs." /></div>`}`;
}

export function StatsTab({ a }) {
  const [range, setRange] = useRange();
  const { data, loading } = useStats(a.name, range);
  const s = data?.summary, t = s?.totals, b = data?.before;
  const word = RANGE_WORDS[range];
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
      <div class="panel panel-pad"><h3>Honey made</h3>
        <${Columns} points=${s.points} value=${(p) => p.gained} fmt=${fmtHoney} step=${s.step} label="Honey made per step" />
        <${TableView} points=${s.points} step=${s.step} columns=${[["Honey made", (p) => p.gained, fmtHoney], ["Honey", (p) => p.honey, fmtHoney], ["Playing", (p) => p.minutes ? p.running / p.minutes : null, fmtPct]]} /></div>
      <div class="two-col even">
        <div class="panel panel-pad"><h3>Honey</h3>
          <${Line} points=${s.points} value=${(p) => p.honey} fmt=${fmtHoney} step=${s.step} label="Honey on the counter" /></div>
        <div class="panel panel-pad"><h3>Where the time went</h3><${SplitBar} parts=${timeParts(t)} label="Time" /></div>
      </div>
      <div class="panel panel-pad"><h3>The macro counted</h3><${Counters} now=${t} before=${b} /></div>
      <${GamePanels} t=${t} word=${word} now=${data.now || {}} natro=${a.macro?.kind === "natro"} />
      <div class="two-col even">
        <div class="panel panel-pad"><h3>Backpack</h3>
          <${Line} points=${s.points} value=${(p) => p.backpack} fmt=${(v) => `${Math.round(v)}%`} step=${s.step} label="Backpack fill" from0 /></div>
        <div class="panel panel-pad"><h3>CPU</h3>
          <${Line} points=${s.points} value=${(p) => p.cpu} fmt=${(v) => `${v.toFixed(1)} cores`} step=${s.step} label="CPU cores used" from0 /></div>
      </div>`}
  </div>`;
}

// ---------- the hive ----------
// The banner over the cards: live, from the snapshot (no request).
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
  const ranked = (data?.accounts || []).slice().sort((x, y) => (y.totals.honey_gained || 0) - (x.totals.honey_gained || 0));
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
      <div class="panel panel-pad"><h3>Honey made by the hive</h3>
        <${Columns} points=${s.points} value=${(p) => p.gained} fmt=${fmtHoney} step=${s.step} label="Hive honey made per step" />
        <${TableView} points=${s.points} step=${s.step} columns=${[["Honey made", (p) => p.gained, fmtHoney], ["Accounts playing", (p) => p.minutes ? p.running / p.minutes : null, (v) => v == null ? "—" : v.toFixed(1)]]} /></div>
      <div class="two-col even">
        <div class="panel panel-pad"><h3>Accounts by honey made</h3>
          <ol class="ranking">${ranked.map((x) => html`<li key=${x.name}>
            <a href=${`#/a/${encodeURIComponent(x.name)}/stats`}>${x.name}</a>
            <span class="rank-bar"><i style=${{ width: `${((x.totals.honey_gained || 0) / top) * 100}%` }}></i></span>
            <b>${fmtHoney(x.totals.honey_gained)}</b>
            <span class="muted">${fmtHoney(x.totals.honey_per_hour)}/h · ${fmtPct(x.totals.uptime)}</span></li>`)}</ol></div>
        <div class="panel panel-pad"><h3>Where the time went</h3><${SplitBar} parts=${timeParts(t)} label="Time" /></div>
      </div>
      <div class="panel panel-pad"><h3>The macros counted</h3><${Counters} now=${t} before=${b} /></div>
      <${GamePanels} t=${t} word=${word} nows=${data.accounts} />`}
  </div>`;
}
