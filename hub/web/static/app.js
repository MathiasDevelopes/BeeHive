// BeeHive dashboard: Preact components written with htm tagged templates.
// No build step. Live data arrives over Server-Sent Events (/api/stream);
// everything else is plain fetch. Text from the game or the macro is always
// rendered as text, never as HTML.
import { html, render, useState, useEffect, useRef, useCallback, createContext, useContext }
  from "/static/vendor/preact-htm.js";

const MACRO = { name: "Fuzzy Macro", url: "https://github.com/Fuzzy-Team/Fuzzy-Macro" };

// ---------- api ----------
class LoginRequired extends Error {}

async function api(path, { method = "GET", body } = {}) {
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
const accountPath = (name, rest) => `/api/accounts/${encodeURIComponent(name)}/${rest}`;

// ---------- small hooks ----------
function useInterval(fn, ms, deps = []) {
  const saved = useRef(fn);
  saved.current = fn;
  useEffect(() => {
    const tick = () => { if (!document.hidden) saved.current(); };
    tick();
    const id = setInterval(tick, ms);
    return () => clearInterval(id);
  }, [ms, ...deps]);
}

function useHash() {
  const [hash, setHash] = useState(location.hash);
  useEffect(() => {
    const on = () => setHash(location.hash);
    addEventListener("hashchange", on);
    return () => removeEventListener("hashchange", on);
  }, []);
  const m = hash.match(/^#\/a\/([^/]+)(?:\/([a-z]+))?/);
  return m ? { view: "account", name: decodeURIComponent(m[1]), tab: m[2] } : { view: "hive" };
}

// The hive, live. One EventSource per tab; the hub builds one snapshot for everyone.
function useHive(onLoggedOut) {
  const [hive, setHive] = useState({ accounts: [], roblox: {}, time: 0 });
  const [live, setLive] = useState(false);
  useEffect(() => {
    const es = new EventSource("/api/stream");
    es.addEventListener("hive", (e) => { setHive(JSON.parse(e.data)); setLive(true); });
    es.onerror = async () => {
      setLive(false);
      try { await api("/api/hive"); } catch (err) { if (err instanceof LoginRequired) { es.close(); onLoggedOut(); } }
    };
    return () => es.close();
  }, []);
  return { ...hive, live };
}

// ---------- toasts ----------
const Toasts = createContext(() => {});
function ToastHost({ children }) {
  const [items, setItems] = useState([]);
  const push = useCallback((text, bad = false) => {
    const id = Math.random();
    setItems((xs) => [...xs, { id, text, bad }]);
    setTimeout(() => setItems((xs) => xs.filter((x) => x.id !== id)), 3500);
  }, []);
  return html`<${Toasts.Provider} value=${push}>${children}
    <div class="toasts" role="status">${items.map((t) => html`<div key=${t.id} class="toast show ${t.bad ? "bad" : ""}">${t.text}</div>`)}</div>
  </${Toasts.Provider}>`;
}

// A button that posts to the API and shows it's busy meanwhile.
function Action({ path, body, method = "POST", label, icon, kind = "", disabled, small, quiet, then }) {
  const toast = useContext(Toasts);
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      const r = await api(path, { method, body: body ?? {} });
      if (r.ok === false) toast(r.error || r.message || `${label} did not work`, true);
      else { if (!quiet) toast(`${label}: done`); then?.(r); }
    } catch (err) {
      if (!(err instanceof LoginRequired)) toast(`${label}: ${err.message}`, true);
    } finally { setBusy(false); }
  };
  return html`<button class="btn ${kind} ${small ? "btn-sm" : ""} ${busy ? "busy" : ""}" disabled=${disabled || busy} onClick=${run}>
    ${icon && html`<${Icon} name=${icon} />`}${label}</button>`;
}

const Icon = ({ name, cls = "" }) =>
  html`<svg class=${cls} aria-hidden="true"><use href=${`/static/icons.svg#${name}`} /></svg>`;

// ---------- formatting ----------
const fmtBytes = (b) => b == null ? "—" : b >= 2 ** 30 ? `${(b / 2 ** 30).toFixed(2)} GB` : `${Math.round(b / 2 ** 20)} MB`;
const fmtCores = (c) => c == null ? "—" : c.toFixed(2);
const fmtTime = (t) => new Date(t * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
function fmtDuration(s) {
  if (!s) return "—";
  if (s < 60) return `${Math.round(s)}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  if (s < 86400) return `${(s / 3600).toFixed(1)}h`;
  return `${(s / 86400).toFixed(1)}d`;
}
const words = (s) => (s ?? "").toString().replaceAll("_", " ");

// What an account is doing. The hub decides it (activity) and the dashboard only colours it,
// so every tab and card shows the same thing.
const PILL = {
  stopped: "stopped", ready: "stopped", blocked: "error", waiting: "starting", sign_in: "setup",
  opening: "starting", joining: "starting", rejoining: "starting", starting: "starting",
  running: "running", paused: "paused",
};
const stateOf = (a) => ({ key: PILL[a.activity?.key] || "stopped", label: a.activity?.label || words(a.phase) });

function subtitle(a) {
  if (a.problem) return a.problem;
  if (a.phase === "waiting") return "Roblox is being downloaded. This happens once for all accounts.";
  if (a.phase === "sign_in") return "Open the account and sign in to Roblox on its screen.";
  if (a.phase === "stopped") return "Switch the account on to use it.";
  if (a.phase === "ready") return "Signed in. Start the macro to open the game.";
  const parts = [];
  if (a.macro?.status && a.macro.status !== "none") parts.push(words(a.macro.status));
  if (a.macro?.profile) parts.push(`profile ${a.macro.profile}`);
  return parts.join(" · ") || a.activity?.label || "";
}

function robloxText(r) {
  if (!r) return "";
  if (r.state === "downloading") return `Downloading Roblox${r.progress != null ? ` ${r.progress}%` : ""}`;
  if (r.state === "verifying") return "Checking the Roblox download";
  if (r.state === "checking") return "Looking for Roblox updates";
  if (r.state === "failed") return r.version ? `Roblox ${r.version} (update failed)` : "Roblox download failed";
  return r.version ? `Roblox ${r.version}` : "Roblox not downloaded yet";
}

const Pill = ({ state }) => html`<span class="pill s-${state.key}"><span class="dot"></span>${state.label}</span>`;

function Meter({ label, value, max, text }) {
  const pct = max ? Math.min(100, (value / max) * 100) : 0;
  return html`<div class="meter">
    <div class="meter-top"><span>${label}</span><b>${text}</b></div>
    <div class="bar ${pct > 85 ? "hot" : ""}"><i style=${{ width: `${pct}%` }}></i></div>
  </div>`;
}

const total = (res, key) => Object.values(res || {}).reduce((n, x) => n + (x?.[key] || 0), 0);

// A JPEG of the game that refreshes itself; keeps the last good frame while the next loads.
function LiveImage({ name, width, every, alt }) {
  const [src, setSrc] = useState(null);
  useInterval(() => {
    const url = `${accountPath(name, "screenshot.jpg")}?w=${width}&t=${Date.now()}`;
    const img = new Image();
    img.onload = () => setSrc(url);
    img.src = url;
  }, every, [name, width]);
  return src ? html`<img src=${src} alt=${alt} />` : html`<div class="placeholder">waiting for a picture…</div>`;
}

// ---------- first start and sign-in ----------
function Brand() {
  return html`<div class="brand brand-lg"><${Icon} name="hex" cls="brand-mark" /><span>BeeHive</span></div>`;
}

function FirstStart({ onDone }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async (e) => {
    e.preventDefault();
    const form = new FormData(e.target);
    if (form.get("password") !== form.get("again")) { setError("The two passwords are not the same."); return; }
    setBusy(true); setError("");
    const resp = await fetch("/api/setup", {
      method: "POST", headers: { "Content-Type": "application/json", "X-Beehive": "1" },
      body: JSON.stringify({ code: form.get("code"), password: form.get("password") }),
    });
    const data = await resp.json().catch(() => ({}));
    setBusy(false);
    if (data.ok) onDone(); else setError(data.error || "That did not work.");
  };
  return html`<main class="login">
    <form class="login-card" onSubmit=${submit}>
      <${Brand} />
      <p class="muted">Welcome. Choose the password for this BeeHive. The setup code is in BeeHive's log:
        <code>docker logs beehive</code></p>
      <label class="field"><span>Setup code</span>
        <input name="code" autocomplete="off" required autofocus placeholder="abcd-ef01-2345" /></label>
      <label class="field"><span>New password</span>
        <input type="password" name="password" autocomplete="new-password" minlength="10" required /></label>
      <label class="field"><span>Again</span>
        <input type="password" name="again" autocomplete="new-password" minlength="10" required /></label>
      ${error && html`<p class="form-error">${error}</p>`}
      <button class="btn btn-primary btn-block ${busy ? "busy" : ""}" disabled=${busy}>Save and continue</button>
    </form>
  </main>`;
}

function Login({ onDone }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async (e) => {
    e.preventDefault();
    setBusy(true); setError("");
    const resp = await fetch("/api/login", {
      method: "POST", headers: { "Content-Type": "application/json", "X-Beehive": "1" },
      body: JSON.stringify({ password: new FormData(e.target).get("password") }),
    });
    const data = await resp.json().catch(() => ({}));
    setBusy(false);
    if (data.ok) onDone(); else setError(data.error || "Sign-in failed");
  };
  return html`<main class="login">
    <form class="login-card" onSubmit=${submit}>
      <${Brand} />
      <p class="muted">Sign in to your hive.</p>
      <label class="field"><span>Password</span>
        <input type="password" name="password" autocomplete="current-password" required autofocus /></label>
      ${error && html`<p class="form-error">${error}</p>`}
      <button class="btn btn-primary btn-block ${busy ? "busy" : ""}" disabled=${busy}>Sign in</button>
    </form>
  </main>`;
}

// ---------- shell ----------
function Topbar({ hive, onLogout }) {
  const as = hive.accounts;
  const running = as.filter((a) => a.macro?.run_state === "running").length;
  const r = hive.roblox || {};
  return html`<header class="topbar">
    <a href="#/" class="brand" aria-label="BeeHive home"><${Icon} name="hex" cls="brand-mark" /><span>BeeHive</span></a>
    <div class="chips">
      <span class="chip" title=${hive.live ? "live" : "reconnecting"}>
        <span class="dot s-${hive.live ? "running" : "error"}"></span><b>${as.length}</b> accounts</span>
      <span class="chip"><${Icon} name="play" /><b>${running}</b> running</span>
      <span class="chip" title=${r.error || ""}><span class="dot s-${r.state === "failed" ? "error" : r.version ? "running" : "starting"}"></span>${robloxText(r)}</span>
      <span class="chip"><${Icon} name="cpu" /><b>${fmtCores(hive.resources?.cpu_cores_used)}</b> cores</span>
      <span class="chip"><${Icon} name="mem" /><b>${fmtBytes(hive.resources?.memory_bytes)}</b></span>
    </div>
    <div class="spacer"></div>
    <button class="btn btn-ghost btn-sm" onClick=${onLogout}><${Icon} name="logout" />Sign out</button>
  </header>`;
}

// ---------- the hive ----------
function Hive({ hive }) {
  if (!hive.time) return html`<div class="grid">${[1, 2].map(() => html`<div class="card skeleton"></div>`)}</div>`;
  const r = hive.roblox || {};
  return html`
    <div class="section-title"><h1>Hive</h1><span class="muted">one card per Roblox account</span></div>
    ${r.state === "failed" && html`<div class="notice warn">${r.error}
      <${Action} path="/api/roblox/check" label="Try again" small quiet /></div>`}
    <div class="grid">
      ${hive.accounts.map((a) => html`<${AccountCard} key=${a.name} a=${a} />`)}
      <${AddAccount} first=${!hive.accounts.length} />
    </div>`;
}

function AddAccount({ first }) {
  const toast = useContext(Toasts);
  const [busy, setBusy] = useState(false);
  const submit = async (e) => {
    e.preventDefault();
    const name = new FormData(e.target).get("name");
    setBusy(true);
    const r = await api("/api/accounts", { method: "POST", body: { name } }).catch(() => ({ ok: false }));
    setBusy(false);
    if (r.ok) location.hash = `#/a/${encodeURIComponent(r.name)}/screen`;
    else toast(r.error || "Could not add the account", true);
  };
  return html`<article class="card">
    <form class="card-body" onSubmit=${submit}>
      <h2>${first ? "Add your first account" : "Add an account"}</h2>
      <p class="muted">Give it a short name. You sign in to Roblox on the next screen.</p>
      <label class="field"><span>Name</span>
        <input name="name" required pattern="[a-z0-9][a-z0-9-]{0,23}" placeholder="main" autocomplete="off" /></label>
      <button class="btn btn-primary ${busy ? "busy" : ""}" disabled=${busy}>Add account</button>
    </form>
  </article>`;
}

// Start opens the game and runs the macro once it is in; Stop ends both. Pause leaves the game as it is.
function MacroButtons({ a, small }) {
  const run = a.macro?.run_state;
  const p = (action) => accountPath(a.name, `macro/${action}`);
  if (!a.macro_on) {
    return html`<${Action} small=${small} path=${p("start")} label="Start macro" icon="play" kind="btn-primary" quiet
      disabled=${a.phase !== "ready"} />`;
  }
  return html`<div class="btn-group">
    ${run === "paused"
      ? html`<${Action} small=${small} path=${p("resume")} label="Resume" icon="play" kind="btn-primary" quiet />`
      : html`<${Action} small=${small} path=${p("pause")} label="Pause" icon="pause" quiet disabled=${run !== "running"} />`}
    <${Action} small=${small} path=${p("stop")} label="Stop" icon="stop" kind="btn-danger" quiet />
  </div>`;
}

function AccountCard({ a }) {
  const cpu = total(a.resources, "cpu_cores_used");
  const mem = total(a.resources, "rss_bytes");
  const signIn = a.phase === "sign_in";
  const href = `#/a/${encodeURIComponent(a.name)}${signIn ? "/screen" : ""}`;
  return html`<article class="card">
    <a class="thumb" href=${href} aria-label=${`Open ${a.name}`}>
      ${a.phase === "playing" && a.roblox?.running ? html`<${LiveImage} name=${a.name} width=${480} every=${4000} alt=${`${a.name} screen`} />`
                              : html`<div class="placeholder">${stateOf(a).label}</div>`}
      <div class="overlay"><${Pill} state=${stateOf(a)} /></div>
    </a>
    <div class="card-body">
      <div class="card-head"><h2>${a.name}</h2><span class="muted mono">up ${fmtDuration(a.uptime_seconds)}</span></div>
      <div class="sub" title=${subtitle(a)}>${subtitle(a)}</div>
      <div class="meters">
        <${Meter} label="CPU" value=${cpu} max=${4} text=${`${fmtCores(cpu)} cores`} />
        <${Meter} label="Memory" value=${mem} max=${4 * 2 ** 30} text=${fmtBytes(mem)} />
      </div>
      <div class="card-actions">
        ${a.phase === "stopped"
          ? html`<${Action} path=${accountPath(a.name, "start")} label="Switch on" icon="play" kind="btn-primary" small quiet />`
          : html`<${MacroButtons} a=${a} small />`}
        <a class="btn btn-sm ${signIn ? "btn-primary" : "btn-ghost"}" href=${href}>${signIn ? "Sign in" : "Open"}</a>
      </div>
    </div>
  </article>`;
}

// ---------- one account ----------
const TABS = [["overview", "Overview"], ["macro", "Macro"], ["screen", "Screen"], ["logs", "Logs"], ["events", "Events"], ["account", "Account"]];

function Detail({ hive, route }) {
  const a = hive.accounts.find((x) => x.name === route.name);
  if (!a) return html`<div class="empty">${hive.time ? `No account named ${route.name}.` : "Loading…"}</div>`;
  const tab = route.tab || (a.phase === "sign_in" ? "screen" : "overview");
  const Tab = { macro: MacroTab, screen: ScreenTab, logs: LogsTab, events: EventsTab, account: AccountTab }[tab] || Overview;
  return html`
    <div class="detail-head">
      <a class="btn btn-ghost btn-icon" href="#/" aria-label="Back to the hive"><${Icon} name="back" /></a>
      <h1>${a.name}</h1><${Pill} state=${stateOf(a)} />
      <div class="spacer"></div>
      ${(a.phase === "ready" || a.phase === "playing") && html`<${MacroButtons} a=${a} />`}
      ${a.phase === "playing" && html`<${Action} path=${accountPath(a.name, "restart")} label="Restart game" icon="restart" quiet />`}
    </div>
    <nav class="tabs" role="tablist">${TABS.map(([id, label]) => html`
      <a class="tab" role="tab" aria-selected=${String(tab === id)} href=${`#/a/${encodeURIComponent(a.name)}/${id}`}>${label}</a>`)}
    </nav>
    <section class="tab-body"><${Tab} key=${a.name} a=${a} roblox=${hive.roblox} /></section>`;
}

function Overview({ a, roblox }) {
  const g = a.game || {};
  const rows = [
    ["Status", subtitle(a)],
    ["Macro", `${MACRO.name}${a.macro?.version ? ` ${a.macro.version}` : ""}${a.macro?.run_state ? ` · ${a.macro.run_state}` : ""}`],
    ["Macro profile", a.macro?.profile || "—"],
    ["In game", g.in_game ? "yes" : "no"],
    ["Roblox user", g.user_id ?? "—"],
    ["Roblox version", g.engine_version || a.roblox?.pinned || roblox?.version || "—"],
    ["Roblox restarts", a.roblox?.restarts ?? 0],
    ["Graphics", { gpu: "GPU", cpu: "CPU", cpu_fallback: "CPU (the GPU did not start; see Events)" }[a.graphics] || "—"],
  ];
  const r = a.resources || {};
  const line = (name, x) => x && html`<tr><td>${name}</td><td>${fmtCores(x.cpu_cores_used)}</td><td>${fmtBytes(x.rss_bytes)}</td></tr>`;
  return html`<div class="two-col">
    <div class="live">${a.phase === "playing" && a.roblox?.running
      ? html`<${LiveImage} name=${a.name} width=${1280} every=${1500} alt=${`${a.name} live screen`} />`
      : html`<div class="placeholder">${subtitle(a)}</div>`}</div>
    <div class="stack">
      <div class="panel panel-pad"><h3>Game</h3>
        <dl class="kv">${rows.map(([k, v]) => html`<dt>${k}</dt><dd title=${String(v ?? "")}>${String(v ?? "—")}</dd>`)}</dl></div>
      <div class="panel panel-pad"><h3>Resources</h3>
        <table class="res-table"><tr><th></th><th>CPU cores</th><th>Memory</th></tr>
          ${line("Roblox", r.roblox)}${line("Macro", r.macro)}${line("Desktop", r.desktop)}${line("Live screen", r.screen)}
        </table></div>
    </div>
  </div>`;
}

// ---------- the macro's settings, in the dashboard ----------
// The macro keeps its own settings store and checks every change; the dashboard
// shows them and sends one change at a time. A refusal comes back in its words.
const reasonOf = (e) => (e && typeof e === "object" ? `${words(e.setting)}: ${e.reason}` : e || "That did not work");
const EDITABLE = new Set(["boolean", "number", "string"]);

function useMacroSettings(name) {
  const [data, setData] = useState(null);
  const load = useCallback(async () => {
    setData(await api(accountPath(name, "macro/settings")).catch(() => ({ ok: false })));
  }, [name]);
  useEffect(() => { load(); }, [load]);
  // the macro may still be starting: keep asking until it answers
  useInterval(() => { if (data && !data.ok) load(); }, 3000, [data]);
  return [data, load];
}

function useSave(name, reload) {
  const toast = useContext(Toasts);
  return async (what, body) => {
    const r = await api(accountPath(name, `macro/${what}`), { method: "POST", body }).catch(() => ({ ok: false }));
    if (r.ok === false) toast(reasonOf(r.error || r.message), true);
    await reload();
    return r.ok !== false;
  };
}

// One input for one value, chosen by the type of its default. Saves when the user is done with it.
function SettingInput({ value, def, options, onSave, label }) {
  if (options) {
    return html`<select class="select" aria-label=${label} value=${value ?? ""} onChange=${(e) => onSave(e.target.value)}>
      ${options.map((o) => html`<option value=${o}>${words(o)}</option>`)}</select>`;
  }
  if (typeof def === "boolean")
    return html`<input type="checkbox" aria-label=${label} checked=${!!value} onChange=${(e) => onSave(e.target.checked)} />`;
  if (typeof def === "number") {
    return html`<input class="input" type="number" step="any" aria-label=${label} value=${value ?? def}
      onChange=${(e) => e.target.value !== "" && onSave(Number(e.target.value))} />`;
  }
  return html`<input class="input" aria-label=${label} value=${value ?? def} onChange=${(e) => onSave(e.target.value)} />`;
}

function MacroTab({ a }) {
  const [data, reload] = useMacroSettings(a.name);
  const save = useSave(a.name, reload);
  const head = html`<div class="toolbar">
    <span class="muted">Macro: <a href=${MACRO.url} target="_blank" rel="noopener noreferrer">${MACRO.name}</a>
      ${data?.ok && data.version ? ` ${data.version}` : ""}</span>
    <div class="spacer"></div>
    ${data?.ok && html`<label class="toggle">Profile
      <select class="select" value=${data.profile} onChange=${(e) => save("profile", { name: e.target.value })}>
        ${(data.profiles || []).map((p) => html`<option value=${p}>${p}</option>`)}</select></label>`}
  </div>`;
  if (a.phase !== "ready" && a.phase !== "playing")
    return html`${head}<div class="notice">The macro's settings open once the account is signed in to Roblox.</div>`;
  if (!data) return html`${head}<div class="notice">Loading the macro's settings…</div>`;
  if (!data.ok) return html`${head}<div class="notice">${data.error || "The macro is starting."} Its settings appear here in a moment.</div>`;
  return html`${head}
    <div class="two-col">
      <div class="stack">
        <${Fields} data=${data} save=${save} />
        <${AllSettings} data=${data} save=${save} />
      </div>
      <div class="stack"><${JoinServer} a=${a} /></div>
    </div>`;
}

// Five gather slots, as in the macro: on or off, which field, and that field's own settings.
function Fields({ data, save }) {
  const [open, setOpen] = useState(null);
  const s = data.settings;
  const enabled = s.fields_enabled || [];
  const fields = s.fields || [];
  const setAt = (list, i, v) => list.map((x, j) => (j === i ? v : x));
  return html`<div class="panel panel-pad"><h3>Fields</h3>
    <div class="setting-list">${fields.map((field, i) => html`
      <div class="setting-row" key=${i}>
        <label class="toggle"><input type="checkbox" checked=${!!enabled[i]}
          onChange=${(e) => save("setting", { scope: "profile", key: "fields_enabled", value: setAt(enabled, i, e.target.checked) })} />
          ${i + 1}</label>
        <select class="select" value=${field} aria-label=${`Field ${i + 1}`}
          onChange=${(e) => save("setting", { scope: "profile", key: "fields", value: setAt(fields, i, e.target.value) })}>
          ${data.field_names.map((f) => html`<option value=${f}>${words(f)}</option>`)}</select>
        <button class="btn btn-sm btn-ghost" onClick=${() => setOpen(open === i ? null : i)}>${open === i ? "Close" : "Settings"}</button>
      </div>
      ${open === i && html`<${FieldEditor} key=${field} field=${field} values=${data.fields[field] || {}}
        patterns=${data.patterns} save=${save} />`}`)}
    </div></div>`;
}

function FieldEditor({ field, values, patterns, save }) {
  const entries = Object.entries(values).filter(([, v]) => EDITABLE.has(typeof v));
  const change = (key, value) => save("field", { field, settings: { ...values, [key]: value } });
  return html`<div class="field-editor">
    ${entries.map(([key, v]) => html`<label class="setting-row" key=${key}><span>${words(key)}</span>
      <${SettingInput} label=${words(key)} value=${v} def=${v} options=${key === "pattern" ? patterns : null}
        onSave=${(value) => change(key, value)} /></label>`)}
  </div>`;
}

// Everything else, straight from the macro's defaults, so a setting the macro adds shows up here by itself.
function AllSettings({ data, save }) {
  const [query, setQuery] = useState("");
  const q = query.trim().toLowerCase().replaceAll(" ", "_");
  const rows = [
    ...Object.entries(data.profile_defaults).map(([k, d]) => ["profile", k, d]),
    ...Object.entries(data.general_defaults).map(([k, d]) => ["general", k, d]),
  ].filter(([, k, d]) => EDITABLE.has(typeof d) && (!q || k.includes(q)));
  const shown = rows.slice(0, 60);
  return html`<div class="panel panel-pad"><h3>All settings</h3>
    <input class="input input-block" type="search" placeholder="Search the macro's settings" aria-label="Search settings"
      value=${query} onInput=${(e) => setQuery(e.target.value)} />
    <div class="setting-list">${shown.map(([scope, key, def]) => html`
      <label class="setting-row" key=${key}><span title=${key}>${words(key)}</span>
        <${SettingInput} label=${words(key)} value=${data.settings[key]} def=${def}
          onSave=${(value) => save("setting", { scope, key, value })} /></label>`)}
    </div>
    ${rows.length > shown.length && html`<p class="muted">${rows.length - shown.length} more: search to narrow the list.</p>`}
  </div>`;
}

function JoinServer({ a }) {
  const toast = useContext(Toasts);
  const [busy, setBusy] = useState(false);
  const submit = async (e) => {
    e.preventDefault();
    const link = new FormData(e.target).get("link");
    setBusy(true);
    const r = await api(accountPath(a.name, "join"), { method: "POST", body: { link } }).catch(() => ({ ok: false }));
    setBusy(false);
    toast(r.ok === false ? r.error || "That link did not work" : a.phase === "playing" ? "Sent to the game" : "The game opens there next time", r.ok === false);
  };
  return html`<form class="panel panel-pad" onSubmit=${submit}><h3>Server</h3>
    <p class="muted">Paste a private server or share link from roblox.com. While the game runs it moves there;
      otherwise it opens there the next time the macro starts.</p>
    <label class="field"><span>Link</span>
      <input name="link" required placeholder="https://www.roblox.com/games/1537690962/…" autocomplete="off" /></label>
    <button class="btn btn-sm ${busy ? "busy" : ""}" disabled=${busy}>Go to this server</button>
    ${a.roblox?.join_link && html`<p class="muted mono">Now: ${a.roblox.join_link.replace(/linkCode=[^&]+/, "linkCode=…")}</p>`}
  </form>`;
}

// One line of the macro's own log. Its text may carry markup meant for its old page: shown as plain text.
function macroLogLine(item) {
  if (!item || typeof item !== "object") return item ? String(item) : "";
  const text = [item.title, item.desc ?? item.msg].filter(Boolean).join(": ").replace(/<br\s*\/?>/gi, " ").replace(/<[^>]*>/g, "");
  return `${item.time ? `${item.time}  ` : ""}${text}`;
}

function ScreenTab({ a }) {
  const screen = useRef(null);
  const rfb = useRef(null);
  const signIn = a.phase === "sign_in";
  const [status, setStatus] = useState("connecting…");
  const [viewOnly, setViewOnly] = useState(!signIn);
  useEffect(() => {
    let closed = false;
    import("/static/novnc/core/rfb.js").then(({ default: RFB }) => {
      if (closed) return;
      const proto = location.protocol === "https:" ? "wss" : "ws";
      const conn = new RFB(screen.current, `${proto}://${location.host}${accountPath(a.name, "screen")}`, { wsProtocols: ["binary"] });
      conn.scaleViewport = true;
      conn.addEventListener("connect", () => setStatus("connected"));
      conn.addEventListener("disconnect", () => setStatus("disconnected"));
      rfb.current = conn;
    }).catch(() => setStatus("the screen viewer failed to load"));
    return () => { closed = true; try { rfb.current?.disconnect(); } catch { /* closed already */ } };
  }, [a.name]);
  // signing in needs clicks and typing; while playing, watching is the safe default
  useEffect(() => setViewOnly(!signIn), [signIn]);
  useEffect(() => { if (rfb.current) rfb.current.viewOnly = viewOnly; }, [viewOnly, status]);
  return html`
    ${signIn && html`<div class="notice">Sign in to the Roblox account this BeeHive account should play, right here on its screen.
      Once you are signed in, this window closes. Start the macro to open Bee Swarm Simulator.</div>`}
    ${a.phase === "waiting" && html`<div class="notice">Roblox is still being downloaded. The sign-in screen appears here when it is done.</div>`}
    <div class="toolbar">
      <label class="toggle"><input type="checkbox" checked=${viewOnly} onChange=${(e) => setViewOnly(e.target.checked)} /> View only</label>
      <span class="muted">${status}</span><div class="spacer"></div>
    </div>
    <div class="vnc-wrap"><div class="vnc-screen" ref=${screen}></div></div>`;
}

function LogsTab({ a }) {
  const [source, setSource] = useState("macro-log");
  const [follow, setFollow] = useState(true);
  const [lines, setLines] = useState(null);
  const box = useRef(null);
  useInterval(async () => {
    if (source === "macro-log") {  // what the macro itself reports, as text
      const data = await api(accountPath(a.name, "macro/logs")).catch(() => ({}));
      setLines((data.logs || []).map(macroLogLine).filter(Boolean));
      if (!data.ok) setLines([`(${data.error || "the macro is not running"})`]);
      return;
    }
    const data = await api(`${accountPath(a.name, "logs")}?source=${source}&limit=400`).catch(() => ({}));
    setLines(data.lines || [data.error ? `(${data.error})` : "(no output yet)"]);
  }, 3000, [a.name, source]);
  useEffect(() => { if (follow && box.current) box.current.scrollTop = box.current.scrollHeight; }, [lines, follow]);
  return html`
    <div class="toolbar">
      <select class="select" value=${source} onChange=${(e) => setSource(e.target.value)}>
        ${[["macro-log", "Macro log"], ["game", "Game log"], ["roblox", "Roblox"], ["macro", "Macro output"], ["desktop", "Desktop"], ["audio", "Audio"], ["screen", "Live screen"]]
          .map(([v, label]) => html`<option value=${v}>${label}</option>`)}</select>
      <label class="toggle"><input type="checkbox" checked=${follow} onChange=${(e) => setFollow(e.target.checked)} /> Follow</label>
    </div>
    <pre class="logbox" ref=${box} tabindex="0">${lines ? lines.join("\n") : "loading…"}</pre>`;
}

function EventsTab({ a }) {
  const [items, setItems] = useState([]);
  const after = useRef(0);
  useInterval(async () => {
    const data = await api(`${accountPath(a.name, "events")}?after=${after.current}`).catch(() => ({}));
    const fresh = (data.events || []).filter((e) => e.seq > after.current);
    if (!fresh.length) return;
    after.current = Math.max(...fresh.map((e) => e.seq));
    setItems((xs) => [...fresh.reverse(), ...xs].slice(0, 300));
  }, 3000, [a.name]);
  const describe = ({ seq, time, kind, ...rest }) =>
    rest.text ? `${rest.title ? `${rest.title}: ` : ""}${rest.text}` : Object.entries(rest).map(([k, v]) => `${k}=${v}`).join("  ");
  return html`<div class="panel panel-pad">${items.length ? html`<ol class="timeline">${items.map((e) => html`
    <li key=${e.seq}><time>${fmtTime(e.time)}</time><span class="kind">${e.kind}</span><span class="data">${describe(e)}</span></li>`)}</ol>`
    : html`<p class="muted">Nothing yet.</p>`}</div>`;
}

function AccountTab({ a }) {
  const [confirm, setConfirm] = useState(false);
  const path = (rest) => accountPath(a.name, rest);
  return html`<div class="two-col">
    <div class="stack">
      <div class="panel panel-pad"><h3>On or off</h3>
        <p class="muted">An account that is off keeps its sign-in and settings and uses no CPU.</p>
        ${a.phase === "stopped"
          ? html`<${Action} path=${path("start")} label="Switch on" icon="play" kind="btn-primary" small />`
          : html`<${Action} path=${path("stop")} label="Switch off" icon="stop" small />`}
      </div>
      <div class="panel panel-pad"><h3>Roblox sign-in</h3>
        <p class="muted">Open the Roblox launcher on the Screen tab, for example to switch to another Roblox account.</p>
        ${a.phase === "sign_in"
          ? html`<${Action} path=${path("sign-in")} body=${{ open: false }} label="Done signing in" icon="play" small />`
          : html`<${Action} path=${path("sign-in")} body=${{ open: true }} label="Open sign-in" icon="wrench" small
              then=${() => { location.hash = `#/a/${encodeURIComponent(a.name)}/screen`; }} />`}
      </div>
    </div>
    <div class="stack">
      <div class="panel panel-pad"><h3>Remove</h3>
        <p class="muted">Deletes this account from BeeHive with its Roblox sign-in and macro settings. This cannot be undone.</p>
        ${confirm
          ? html`<div class="btn-group">
              <${Action} path=${`/api/accounts/${encodeURIComponent(a.name)}`} method="DELETE" label=${`Remove ${a.name}`} kind="btn-danger" small
                then=${() => { location.hash = "#/"; }} />
              <button class="btn btn-sm" onClick=${() => setConfirm(false)}>Keep it</button></div>`
          : html`<button class="btn btn-sm btn-danger" onClick=${() => setConfirm(true)}>Remove account…</button>`}
      </div>
      <div class="notice">Use a Roblox account you can afford to lose. Bee Swarm Simulator's developer has tolerated
        input-only macros, but Roblox's own terms still apply.</div>
    </div>
  </div>`;
}

// ---------- app ----------
function Home({ onLoggedOut }) {
  const hive = useHive(onLoggedOut);
  const route = useHash();
  const logout = async () => { await api("/api/logout", { method: "POST" }).catch(() => {}); onLoggedOut(); };
  return html`<${Topbar} hive=${hive} onLogout=${logout} />
    <main class="content">${route.view === "account" ? html`<${Detail} hive=${hive} route=${route} />` : html`<${Hive} hive=${hive} />`}</main>`;
}

function App() {
  const [auth, setAuth] = useState("checking");
  useEffect(() => {
    fetch("/api/state", { credentials: "same-origin" }).then((r) => r.json())
      .then((s) => setAuth(!s.password_set ? "first" : s.signed_in ? "in" : "out"))
      .catch(() => setAuth("out"));
  }, []);
  if (auth === "checking") return html`<div class="boot"><div class="hex-spinner"></div></div>`;
  const inside = () => setAuth("in");
  const page = auth === "in" ? html`<${Home} onLoggedOut=${() => setAuth("out")} />`
    : auth === "first" ? html`<${FirstStart} onDone=${inside} />` : html`<${Login} onDone=${inside} />`;
  return html`<${ToastHost}>${page}<//>`;
}

render(html`<${App} />`, document.getElementById("app"));
