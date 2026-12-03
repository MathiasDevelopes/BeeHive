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

// What an account is doing, in words for someone who doesn't know the tools behind it.
function stateOf(a) {
  switch (a.phase) {
    case "stopped": return { key: "stopped", label: "Stopped" };
    case "waiting": return { key: "starting", label: "Getting Roblox" };
    case "sign_in": return { key: "setup", label: "Sign in needed" };
    case "blocked": return { key: "error", label: "Needs an update" };
  }
  const run = a.macro?.run_state_name;
  if (run === "running") return { key: "running", label: "Macro running" };
  if (run === "paused") return { key: "paused", label: "Paused" };
  if (run === "disconnected") return { key: "error", label: "Disconnected" };
  if (!a.game?.in_game) return { key: "starting", label: "Joining the game" };
  return { key: "stopped", label: "Ready" };
}

function subtitle(a) {
  if (a.problem) return a.problem;
  if (a.phase === "waiting") return "Roblox is being downloaded. This happens once for all accounts.";
  if (a.phase === "sign_in") return "Open the account and sign in to Roblox on its screen.";
  if (a.phase === "stopped") return "Press Start to play.";
  const parts = [];
  if (a.macro?.status && a.macro.status !== "none") parts.push(words(a.macro.status));
  if (a.macro?.fields?.length) parts.push(a.macro.fields.join(", "));
  if (a.game?.in_game) parts.push("in Bee Swarm Simulator");
  return parts.join(" · ") || "ready";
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
  const running = as.filter((a) => a.macro?.run_state_name === "running").length;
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

function MacroButtons({ a, small }) {
  const run = a.macro?.run_state_name;
  const usable = a.phase === "playing" && !!a.macro?.ok;
  const common = { small, disabled: !usable };
  const p = (action) => accountPath(a.name, `macro/${action}`);
  return html`<div class="btn-group">
    ${run === "running"
      ? html`<${Action} ...${common} path=${p("pause")} label="Pause" icon="pause" />`
      : run === "paused"
        ? html`<${Action} ...${common} path=${p("resume")} label="Resume" icon="play" kind="btn-primary" />`
        : html`<${Action} ...${common} path=${p("start")} label="Start macro" icon="play" kind="btn-primary" />`}
    <${Action} ...${common} path=${p("stop")} label="Stop" icon="stop" kind="btn-danger"
      disabled=${!usable || !(run === "running" || run === "paused")} />
  </div>`;
}

function AccountCard({ a }) {
  const cpu = total(a.resources, "cpu_cores_used");
  const mem = total(a.resources, "rss_bytes");
  const signIn = a.phase === "sign_in";
  const href = `#/a/${encodeURIComponent(a.name)}${signIn ? "/screen" : ""}`;
  return html`<article class="card">
    <a class="thumb" href=${href} aria-label=${`Open ${a.name}`}>
      ${a.phase === "playing" ? html`<${LiveImage} name=${a.name} width=${480} every=${4000} alt=${`${a.name} screen`} />`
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
          ? html`<${Action} path=${accountPath(a.name, "start")} label="Start" icon="play" kind="btn-primary" small quiet />`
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
      ${a.phase === "playing" && html`<${MacroButtons} a=${a} />`}
      ${a.phase === "playing" && html`<${Action} path=${accountPath(a.name, "restart")} label="Restart Roblox" icon="restart" quiet />`}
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
    ["Macro", `${MACRO.name}${a.macro?.run_state_name ? ` · ${a.macro.run_state_name}` : ""}`],
    ["Fields", (a.macro?.fields || []).join(", ") || "—"],
    ["In game", g.in_game ? "yes" : "no"],
    ["Roblox user", g.user_id ?? "—"],
    ["Roblox version", g.engine_version || a.roblox?.pinned || roblox?.version || "—"],
    ["Roblox restarts", a.roblox?.restarts ?? 0],
  ];
  const r = a.resources || {};
  const line = (name, x) => x && html`<tr><td>${name}</td><td>${fmtCores(x.cpu_cores_used)}</td><td>${fmtBytes(x.rss_bytes)}</td></tr>`;
  return html`<div class="two-col">
    <div class="live">${a.phase === "playing"
      ? html`<${LiveImage} name=${a.name} width=${1280} every=${1500} alt=${`${a.name} live screen`} />`
      : html`<div class="placeholder">${subtitle(a)}</div>`}</div>
    <div class="stack">
      <div class="panel panel-pad"><h3>Game</h3>
        <dl class="kv">${rows.map(([k, v]) => html`<dt>${k}</dt><dd title=${String(v ?? "")}>${String(v ?? "—")}</dd>`)}</dl></div>
      <div class="panel panel-pad"><h3>Resources</h3>
        <table class="res-table"><tr><th></th><th>CPU cores</th><th>Memory</th></tr>
          ${line("Roblox", r.roblox)}${line("Macro", r.macro)}${line("Desktop", r.desktop)}${line("Game display", r.xwayland)}${line("Live screen", r.screen)}
        </table></div>
    </div>
  </div>`;
}

function MacroTab({ a }) {
  if (a.phase !== "playing")
    return html`<div class="notice">The macro's settings open once the account is signed in and playing.</div>`;
  return html`
    <div class="toolbar"><span class="muted">Macro: <a href=${MACRO.url} target="_blank" rel="noopener noreferrer">${MACRO.name}</a></span></div>
    <iframe class="frame" src=${`/a/${encodeURIComponent(a.name)}/macro/index.html`} title=${`${a.name} macro settings`}></iframe>`;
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
      Once you are signed in, Roblox closes this window and joins Bee Swarm Simulator by itself.</div>`}
    ${a.phase === "waiting" && html`<div class="notice">Roblox is still being downloaded. The sign-in screen appears here when it is done.</div>`}
    <div class="toolbar">
      <label class="toggle"><input type="checkbox" checked=${viewOnly} onChange=${(e) => setViewOnly(e.target.checked)} /> View only</label>
      <span class="muted">${status}</span><div class="spacer"></div>
    </div>
    <div class="vnc-wrap"><div class="vnc-screen" ref=${screen}></div></div>`;
}

function LogsTab({ a }) {
  const [source, setSource] = useState("roblox");
  const [follow, setFollow] = useState(true);
  const [lines, setLines] = useState(null);
  const box = useRef(null);
  useInterval(async () => {
    const data = await api(`${accountPath(a.name, "logs")}?source=${source}&limit=400`).catch(() => ({}));
    setLines(data.lines || [data.error ? `(${data.error})` : "(no output yet)"]);
  }, 3000, [a.name, source]);
  useEffect(() => { if (follow && box.current) box.current.scrollTop = box.current.scrollHeight; }, [lines, follow]);
  return html`
    <div class="toolbar">
      <select class="select" value=${source} onChange=${(e) => setSource(e.target.value)}>
        ${[["roblox", "Roblox"], ["macro", "Macro"], ["desktop", "Desktop"], ["xwayland", "Game display"], ["screen", "Live screen"]]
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
      <div class="panel panel-pad"><h3>Play</h3>
        <p class="muted">A stopped account keeps its sign-in and settings and uses no CPU.</p>
        ${a.phase === "stopped"
          ? html`<${Action} path=${path("start")} label="Start" icon="play" kind="btn-primary" small />`
          : html`<${Action} path=${path("stop")} label="Stop" icon="stop" small />`}
      </div>
      <div class="panel panel-pad"><h3>Roblox sign-in</h3>
        <p class="muted">Open the Roblox launcher on the Screen tab, for example to switch to another Roblox account.</p>
        ${a.phase === "sign_in"
          ? html`<${Action} path=${path("sign-in")} body=${{ open: false }} label="Done, play again" icon="play" small />`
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
