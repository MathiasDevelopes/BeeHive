// What every part of the dashboard shares: talking to the hub, toasts, small hooks and formatting.
import { html, useEffect, useRef, useState, createContext } from "/static/vendor/preact-htm.js";

// The macros an account can play with, one at a time. The hub says which one an account uses (a.macro.kind).
// What each macro is called and what the dashboard shows for it. `loot`: it counts the items it
// sees. `quests`: it always knows its quests. `resetAlso`: what "Start it over" deletes besides settings and logs.
export const MACROS = {
  fuzzy: { name: "Fuzzy Macro", url: "https://github.com/Fuzzy-Team/Fuzzy-Macro", loot: true,
    about: "Five fields, planters, quests and boosts. Its settings change while it plays." },
  natro: { name: "Natro Macro", url: "https://github.com/NatroTeam/NatroMacro", quests: true, resetAlso: "its Wine setup",
    about: "The long-standing Windows macro, run in BeeHive's own Wine. Three fields, quests and boosts. Its settings change while it is stopped." },
};
export const macroOf = (a) => MACROS[a?.macro?.kind] || MACROS.fuzzy;

// What draws an account's game (`Graphics` in the hub). `warn`: drawn on the CPU, and why it matters.
const CPU_COST = "This takes about 4 cores per account.";
export const GRAPHICS = {
  gpu: { name: "GPU" },
  directx: { name: "GPU (DirectX, Windows)" },
  cpu: { name: "CPU", warn: `The game is drawn on the CPU: no GPU is passed to BeeHive. ${CPU_COST} The README's GPU section says how to give it the card.` },
  cpu_fallback: { name: "CPU (the GPU did not start; see Events)", warn: `The game is drawn on the CPU because the GPU did not start (see Events). ${CPU_COST}` },
};
// The game runs and shows Bee Swarm: what the live picture is worth showing for.
export const inGame = (a) => a.phase === "playing" && !!a.roblox?.running;
// Playing, and drawn on the CPU: the dashboard warns.
export const cpuWarning = (a) => (a.phase === "playing" && GRAPHICS[a.graphics]?.warn) || null;

// ---------- api ----------
export class LoginRequired extends Error {}

export async function api(path, { method = "GET", body } = {}) {
  const init = { method, credentials: "same-origin", headers: { "X-Beehive": "1" } };
  if (body !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(path, init);
  if (resp.status === 401) throw new LoginRequired();
  const data = await resp.json().catch(() => ({}));
  return resp.ok || data.ok === false ? data : { ok: false, error: `HTTP ${resp.status}` };
}
export const accountPath = (name, rest) => `/api/accounts/${encodeURIComponent(name)}/${rest}`;

// ---------- small hooks ----------
// Runs fn now and every ms, but not while the browser tab is hidden.
export function useInterval(fn, ms, deps = []) {
  const saved = useRef(fn);
  saved.current = fn;
  useEffect(() => {
    const tick = () => { if (!document.hidden) saved.current(); };
    tick();
    const id = setInterval(tick, ms);
    return () => clearInterval(id);
  }, [ms, ...deps]);
}

// A file the image ships under /static (a macro's settings layout), loaded once per page; null if it is missing.
const staticJson = new Map();
export function useStaticJson(path) {
  const [value, setValue] = useState(null);
  useEffect(() => {
    if (!staticJson.has(path)) staticJson.set(path, fetch(path).then((r) => (r.ok ? r.json() : null)).catch(() => null));
    staticJson.get(path).then(setValue);
  }, [path]);
  return value;
}

// A per-browser convenience (the open tab, a remembered choice). Never required: storage may be off.
export const remember = {
  get(key, fallback) { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } },
  set(key, value) { try { localStorage.setItem(key, value); } catch { /* private window */ } },
};

// ---------- toasts ----------
export const Toasts = createContext(() => {});

// ---------- formatting ----------
// Every number, size, time and duration the dashboard shows. "—" means not known.
export const words = (s) => (s ?? "").toString().replaceAll("_", " ");

export const fmtBytes = (b) => b == null ? "—" : b >= 2 ** 30 ? `${(b / 2 ** 30).toFixed(2)} GB` : `${Math.round(b / 2 ** 20)} MB`;
export const fmtCores = (c) => c == null ? "—" : c.toFixed(2);
export const fmtCount = (n) => (n == null ? "—" : Math.round(n).toLocaleString());
export const fmtPct = (x) => (x == null ? "—" : `${Math.round(x * 100)}%`);
export const fmtTime = (t) => new Date(t * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });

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

// Durations, three ways: an uptime on a card (3.2h), time spent (2h 5m), how long ago (5 min, 3 days).
export function fmtUptime(s) {
  if (!s) return "—";
  if (s < 60) return `${Math.round(s)}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  if (s < 86400) return `${(s / 3600).toFixed(1)}h`;
  return `${(s / 86400).toFixed(1)}d`;
}
export function fmtHours(seconds) {
  if (!seconds) return "0m";
  const h = Math.floor(seconds / 3600), m = Math.round((seconds % 3600) / 60);
  return h ? `${h}h ${m}m` : `${m}m`;
}
export function fmtSpan(seconds) {
  const m = Math.round(Math.abs(seconds) / 60);
  if (m < 1) return "under a minute";
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  return h < 48 ? `${h}h ${m % 60 ? `${m % 60}m` : ""}`.trim() : `${Math.round(h / 24)} days`;
}

export const Icon = ({ name, cls = "" }) =>
  html`<svg class=${cls} aria-hidden="true"><use href=${`/static/icons.svg#${name}`} /></svg>`;
