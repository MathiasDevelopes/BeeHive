// What every part of the dashboard shares: talking to the hub, toasts, small hooks and formatting.
import { html, useEffect, useRef, createContext } from "/static/vendor/preact-htm.js";

// The macros an account can play with, one at a time. The hub says which one an account uses (a.macro.kind).
export const MACROS = {
  fuzzy: { name: "Fuzzy Macro", url: "https://github.com/Fuzzy-Team/Fuzzy-Macro",
    about: "Five fields, planters, quests and boosts. Its settings change while it plays." },
  natro: { name: "Natro Macro", url: "https://github.com/NatroTeam/NatroMacro",
    about: "The long-standing Windows macro, run in BeeHive's own Wine. Three fields, quests and boosts. Its settings change while it is stopped." },
};
export const macroOf = (a) => MACROS[a?.macro?.kind] || MACROS.fuzzy;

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

// A per-browser convenience (the open tab, a remembered choice). Never required: storage may be off.
export const remember = {
  get(key, fallback) { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } },
  set(key, value) { try { localStorage.setItem(key, value); } catch { /* private window */ } },
};

// ---------- toasts ----------
export const Toasts = createContext(() => {});

// ---------- formatting ----------
export const words = (s) => (s ?? "").toString().replaceAll("_", " ");

export const Icon = ({ name, cls = "" }) =>
  html`<svg class=${cls} aria-hidden="true"><use href=${`/static/icons.svg#${name}`} /></svg>`;
