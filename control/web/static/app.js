// beehive dashboard: Preact components written with htm tagged templates.
// No build step. Live fleet data arrives over Server-Sent Events (/api/stream);
// everything else is plain fetch. Text from workers is always rendered as text.
import { html, render, useState, useEffect, useRef, useCallback, createContext, useContext }
  from "/static/vendor/preact-htm.js";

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
const workerPath = (name, rest) => `/api/workers/${encodeURIComponent(name)}/${rest}`;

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
  const m = hash.match(/^#\/w\/([^/]+)(?:\/([a-z]+))?/);
  return m ? { view: "worker", name: decodeURIComponent(m[1]), tab: m[2] || "overview" } : { view: "fleet" };
}

// The fleet, live. One EventSource per tab; the server polls workers once for everyone.
function useFleet(onLoggedOut) {
  const [fleet, setFleet] = useState({ workers: [], time: 0 });
  const [live, setLive] = useState(false);
  useEffect(() => {
    const es = new EventSource("/api/stream");
    es.addEventListener("fleet", (e) => { setFleet(JSON.parse(e.data)); setLive(true); });
    es.onerror = async () => {
      setLive(false);
      try { await api("/api/me"); } catch (err) { if (err instanceof LoginRequired) { es.close(); onLoggedOut(); } }
    };
    return () => es.close();
  }, []);
  return { ...fleet, live };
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

// A button that runs a worker command and shows it's busy meanwhile.
function Action({ worker, path, body, label, icon, kind = "", disabled, small }) {
  const toast = useContext(Toasts);
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      const r = await api(workerPath(worker, path), { method: "POST", body: body ?? {} });
      if (r.ok === false) toast(`${label}: ${r.error || r.message || "failed"}`, true);
      else toast(`${label}: done`);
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

function stateOf(w) {
  if (!w.reachable) return { key: "offline", label: "Offline" };
  if (w.client?.mode === "setup") return { key: "setup", label: "Setup" };
  const run = w.macro?.run_state_name;
  if (run === "running") return { key: "running", label: "Macro running" };
  if (run === "paused") return { key: "paused", label: "Paused" };
  if (run === "starting") return { key: "starting", label: "Starting" };
  if (run === "disconnected") return { key: "error", label: "Disconnected" };
  if (w.client?.cordial?.halted) return { key: "error", label: "Needs setup" };
  if (!w.client?.cordial?.running) return { key: "stopped", label: "Client stopped" };
  return { key: "stopped", label: "Idle" };
}

function subtitle(w) {
  if (!w.reachable) return w.error || "worker unreachable";
  if (w.client?.cordial?.halted) return w.client.cordial.halted;
  const parts = [];
  if (w.macro?.status && w.macro.status !== "none") parts.push(words(w.macro.status));
  if (w.macro?.fields?.length) parts.push(w.macro.fields.join(", "));
  if (w.client?.game?.in_game) parts.push("in game");
  else if (w.client?.cordial?.running) parts.push("client running");
  return parts.join(" · ") || "ready";
}

const Pill = ({ state }) => html`<span class="pill s-${state.key}"><span class="dot"></span>${state.label}</span>`;

function Meter({ label, value, max, text }) {
  const pct = max ? Math.min(100, (value / max) * 100) : 0;
  return html`<div class="meter">
    <div class="meter-top"><span>${label}</span><b>${text}</b></div>
    <div class="bar ${pct > 85 ? "hot" : ""}"><i style=${{ width: `${pct}%` }}></i></div>
  </div>`;
}

// A JPEG of the game display that refreshes itself; keeps the last good frame while the next loads.
function LiveImage({ worker, width, every, alt }) {
  const [src, setSrc] = useState(null);
  useInterval(() => {
    const url = `${workerPath(worker, "screenshot.jpg")}?w=${width}&t=${Date.now()}`;
    const img = new Image();
    img.onload = () => setSrc(url);
    img.src = url;
  }, every, [worker, width]);
  return src ? html`<img src=${src} alt=${alt} />` : html`<div class="placeholder">waiting for a picture…</div>`;
}

// ---------- login ----------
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
      <div class="brand brand-lg"><${Icon} name="hex" cls="brand-mark" /><span>beehive</span></div>
      <p class="muted">Sign in to your hive.</p>
      <label class="field"><span>Password</span>
        <input type="password" name="password" autocomplete="current-password" required autofocus /></label>
      ${error && html`<p class="form-error">${error}</p>`}
      <button class="btn btn-primary btn-block ${busy ? "busy" : ""}" disabled=${busy}>Sign in</button>
    </form>
  </main>`;
}

// ---------- shell ----------
function Topbar({ fleet, onLogout }) {
  const ws = fleet.workers;
  const online = ws.filter((w) => w.reachable).length;
  const running = ws.filter((w) => w.macro?.run_state_name === "running").length;
  const cpu = ws.reduce((n, w) => n + (w.resources?.container?.cpu_cores_used || 0), 0);
  const mem = ws.reduce((n, w) => n + (w.resources?.container?.memory_bytes || 0), 0);
  return html`<header class="topbar">
    <a href="#/" class="brand" aria-label="beehive home"><${Icon} name="hex" cls="brand-mark" /><span>beehive</span></a>
    <div class="chips">
      <span class="chip" title=${fleet.live ? "live" : "reconnecting"}>
        <span class="dot s-${fleet.live && online === ws.length ? "running" : "error"}"></span><b>${online}/${ws.length}</b> online</span>
      <span class="chip"><${Icon} name="play" /><b>${running}</b> running</span>
      <span class="chip"><${Icon} name="cpu" /><b>${cpu.toFixed(1)}</b> cores</span>
      <span class="chip"><${Icon} name="mem" /><b>${fmtBytes(mem)}</b></span>
    </div>
    <div class="spacer"></div>
    <button class="btn btn-ghost btn-sm" onClick=${onLogout}><${Icon} name="logout" />Sign out</button>
  </header>`;
}

// ---------- fleet ----------
function Fleet({ fleet }) {
  if (!fleet.time) return html`<div class="grid">${[1, 2, 3].map(() => html`<div class="card skeleton"></div>`)}</div>`;
  return html`
    <div class="section-title"><h1>Hive</h1><span class="muted">one card per account</span></div>
    <div class="grid">${fleet.workers.map((w) => html`<${WorkerCard} key=${w.name} w=${w} />`)}</div>`;
}

function MacroButtons({ w, small }) {
  const run = w.macro?.run_state_name;
  // the macro needs the game: a running client in run mode
  const usable = w.reachable && w.client?.mode === "run" && !!w.client?.cordial?.running;
  const common = { worker: w.name, small, disabled: !usable };
  return html`<div class="btn-group">
    ${run === "running"
      ? html`<${Action} ...${common} path="macro/pause" label="Pause" icon="pause" />`
      : run === "paused"
        ? html`<${Action} ...${common} path="macro/resume" label="Resume" icon="play" kind="btn-primary" />`
        : html`<${Action} ...${common} path="macro/start" label="Start" icon="play" kind="btn-primary" />`}
    <${Action} ...${common} path="macro/stop" label="Stop" icon="stop" kind="btn-danger"
      disabled=${!usable || !(run === "running" || run === "paused")} />
  </div>`;
}

function WorkerCard({ w }) {
  const res = w.resources?.container || {};
  const cpuMax = res.cpu_limit_cores || 4;
  const memMax = res.memory_limit_bytes || 4 * 2 ** 30;
  const needsSetup = w.client?.cordial?.halted || w.client?.mode === "setup";
  const href = `#/w/${encodeURIComponent(w.name)}${needsSetup ? "/setup" : ""}`;
  const picture = w.reachable && w.client?.mode === "run";
  return html`<article class="card">
    <a class="thumb" href=${href} aria-label=${`Open ${w.name}`}>
      ${picture ? html`<${LiveImage} worker=${w.name} width=${480} every=${4000} alt=${`${w.name} screen`} />`
                : html`<div class="placeholder">${w.reachable ? "setup mode" : "offline"}</div>`}
      <div class="overlay"><${Pill} state=${stateOf(w)} /></div>
    </a>
    <div class="card-body">
      <div class="card-head"><h2>${w.name}</h2>
        <span class="muted mono">${w.reachable ? `up ${fmtDuration(w.uptime_seconds)}` : ""}</span></div>
      <div class="sub" title=${subtitle(w)}>${subtitle(w)}</div>
      <div class="meters">
        <${Meter} label="CPU" value=${res.cpu_cores_used || 0} max=${cpuMax} text=${`${fmtCores(res.cpu_cores_used)} / ${cpuMax}`} />
        <${Meter} label="Memory" value=${res.memory_bytes || 0} max=${memMax} text=${fmtBytes(res.memory_bytes)} />
      </div>
      <div class="card-actions"><${MacroButtons} w=${w} small /><a class="btn btn-sm ${needsSetup ? "btn-primary" : "btn-ghost"}" href=${href}>${needsSetup ? "Set up" : "Open"}</a></div>
    </div>
  </article>`;
}

// ---------- worker detail ----------
const TABS = [["overview", "Overview"], ["macro", "Macro"], ["screen", "Screen"], ["logs", "Logs"], ["events", "Events"], ["setup", "Setup"]];

function Detail({ fleet, route }) {
  const w = fleet.workers.find((x) => x.name === route.name);
  if (!w) return html`<div class="empty">${fleet.time ? `No worker named ${route.name}.` : "Loading…"}</div>`;
  const client = w.client?.cordial?.running;
  const Tab = { macro: MacroTab, screen: ScreenTab, logs: LogsTab, events: EventsTab, setup: SetupTab }[route.tab] || Overview;
  return html`
    <div class="detail-head">
      <a class="btn btn-ghost btn-icon" href="#/" aria-label="Back to hive"><${Icon} name="back" /></a>
      <h1>${w.name}</h1><${Pill} state=${stateOf(w)} />
      <div class="spacer"></div>
      ${w.client?.mode === "run" && html`<${MacroButtons} w=${w} />`}
      <${Action} worker=${w.name} path=${client ? "client/restart" : "client/start"} label=${client ? "Restart client" : "Start client"}
        icon="restart" disabled=${!w.reachable} />
    </div>
    <nav class="tabs" role="tablist">${TABS.map(([id, label]) => html`
      <a class="tab" role="tab" aria-selected=${String(route.tab === id)} href=${`#/w/${encodeURIComponent(w.name)}/${id}`}>${label}</a>`)}
    </nav>
    <section class="tab-body"><${Tab} key=${w.name} w=${w} /></section>`;
}

function Overview({ w }) {
  const g = w.client?.game || {};
  const rows = [
    ["Mode", w.client?.mode],
    ["Macro", w.macro?.run_state_name || (w.macro?.process?.running ? "loading" : "not running")],
    ["Activity", words(w.macro?.status) || "—"],
    ["Fields", (w.macro?.fields || []).join(", ") || "—"],
    ["In game", g.in_game ? "yes" : "no"],
    ["Place", g.place_id ?? "—"],
    ["Server", g.job_id ? `${String(g.job_id).slice(0, 13)}…` : "—"],
    ["Signed in", g.signed_in == null ? (w.client?.setup?.session_saved ? "session saved" : "unknown") : g.signed_in ? `yes (${g.user_id ?? "?"})` : "no"],
    ["Roblox build", g.engine_version || g.client_version || (w.client?.setup?.build_present ? "present" : "not downloaded")],
    ["Display", `${w.client?.resolution || "—"} · ${w.client?.display_backend || "—"} · ${w.client?.fps_cap || "—"} fps cap · ${w.client?.graphics || "—"}`],
    ["Client restarts", w.client?.cordial?.restarts ?? 0],
  ];
  const r = w.resources || {};
  const line = (name, x) => html`<tr><td>${name}</td><td>${fmtCores(x?.cpu_cores_used)}</td><td>${fmtBytes(x?.rss_bytes ?? x?.memory_bytes)}</td></tr>`;
  return html`<div class="two-col">
    <div class="live">${w.client?.mode === "run"
      ? html`<${LiveImage} worker=${w.name} width=${1280} every=${1500} alt=${`${w.name} live screen`} />`
      : html`<div class="placeholder">setup mode: use the Screen tab</div>`}</div>
    <div class="stack">
      <div class="panel panel-pad"><h3>Game</h3>
        <dl class="kv">${rows.map(([k, v]) => html`<dt>${k}</dt><dd title=${String(v ?? "")}>${String(v ?? "—")}</dd>`)}</dl></div>
      <div class="panel panel-pad"><h3>Resources</h3>
        <table class="res-table"><tr><th></th><th>CPU cores</th><th>Memory</th></tr>
          ${line("Container", r.container)}${line("Roblox (Cordial)", r.cordial)}${line("Macro (Fuzzy)", r.fuzzy)}${line("Display", r.display)}${r.xwayland && line("Xwayland", r.xwayland)}
        </table></div>
    </div>
  </div>`;
}

function MacroTab({ w }) {
  if (w.client?.mode !== "run")
    return html`<div class="notice warn">The macro runs in run mode. Finish setup, then switch back to run mode.</div>`;
  return html`<iframe class="frame" src=${`/w/${encodeURIComponent(w.name)}/fuzzy/index.html`} title=${`${w.name} macro settings`}></iframe>`;
}

function ScreenTab({ w }) {
  const screen = useRef(null);
  const rfb = useRef(null);
  const [status, setStatus] = useState("connecting…");
  const [viewOnly, setViewOnly] = useState(w.client?.mode !== "setup");
  useEffect(() => {
    let closed = false;
    import("/static/novnc/core/rfb.js").then(({ default: RFB }) => {
      if (closed) return;
      const proto = location.protocol === "https:" ? "wss" : "ws";
      const conn = new RFB(screen.current, `${proto}://${location.host}${workerPath(w.name, "vnc")}`, { wsProtocols: ["binary"] });
      conn.scaleViewport = true;
      conn.addEventListener("connect", () => setStatus("connected"));
      conn.addEventListener("disconnect", () => setStatus("disconnected"));
      rfb.current = conn;
    }).catch(() => setStatus("viewer failed to load"));
    return () => { closed = true; try { rfb.current?.disconnect(); } catch { /* closed already */ } };
  }, [w.name, w.client?.mode]);
  // setup mode is for clicking around in Cordial; run mode is for watching the macro
  useEffect(() => setViewOnly(w.client?.mode !== "setup"), [w.client?.mode]);
  useEffect(() => { if (rfb.current) rfb.current.viewOnly = viewOnly; }, [viewOnly, status]);
  return html`
    <div class="toolbar">
      <label class="toggle"><input type="checkbox" checked=${viewOnly} onChange=${(e) => setViewOnly(e.target.checked)} /> View only</label>
      ${viewOnly && w.client?.mode === "setup" && html`<span class="pill s-paused">clicks are ignored while View only is on</span>`}
      <span class="muted">${status}</span><div class="spacer"></div>
      <span class="muted">${w.client?.mode === "setup" ? "Setup mode: download Roblox and sign in here." : "Live view of the game display."}</span>
    </div>
    <div class="vnc-wrap"><div class="vnc-screen" ref=${screen}></div></div>`;
}

function LogsTab({ w }) {
  const [source, setSource] = useState("cordial");
  const [follow, setFollow] = useState(true);
  const [lines, setLines] = useState(null);
  const box = useRef(null);
  useInterval(async () => {
    const data = await api(`${workerPath(w.name, "logs")}?source=${source}&limit=400`).catch(() => ({}));
    setLines(data.lines || [data.error ? `(${data.error})` : "(no output yet)"]);
  }, 3000, [w.name, source]);
  useEffect(() => { if (follow && box.current) box.current.scrollTop = box.current.scrollHeight; }, [lines, follow]);
  return html`
    <div class="toolbar">
      <select class="select" value=${source} onChange=${(e) => setSource(e.target.value)}>
        ${["cordial", "fuzzy", "display", "xwayland", "vnc"].map((s) => html`<option value=${s}>${s}</option>`)}</select>
      <label class="toggle"><input type="checkbox" checked=${follow} onChange=${(e) => setFollow(e.target.checked)} /> Follow</label>
    </div>
    <pre class="logbox" ref=${box} tabindex="0">${lines ? lines.join("\n") : "loading…"}</pre>`;
}

function EventsTab({ w }) {
  const [items, setItems] = useState([]);
  const after = useRef(0);
  useInterval(async () => {
    const data = await api(`${workerPath(w.name, "events")}?after=${after.current}`).catch(() => ({}));
    const fresh = (data.events || []).filter((e) => e.seq > after.current);
    if (!fresh.length) return;
    after.current = Math.max(...fresh.map((e) => e.seq));
    setItems((xs) => [...fresh.reverse(), ...xs].slice(0, 300));
  }, 3000, [w.name]);
  const describe = ({ seq, time, kind, ...rest }) =>
    rest.text ? `${rest.title ? `${rest.title}: ` : ""}${rest.text}` : Object.entries(rest).map(([k, v]) => `${k}=${v}`).join("  ");
  return html`<div class="panel panel-pad">${items.length ? html`<ol class="timeline">${items.map((e) => html`
    <li key=${e.seq}><time>${fmtTime(e.time)}</time><span class="kind">${e.kind}</span><span class="data">${describe(e)}</span></li>`)}</ol>`
    : html`<p class="muted">Nothing yet.</p>`}</div>`;
}

const Step = ({ done, title, children }) => html`<li class=${done ? "done" : ""}><div><h4>${title}</h4>${children}</div></li>`;

function SetupTab({ w }) {
  const s = w.client?.setup || {};
  const setup = w.client?.mode === "setup";
  return html`<div class="two-col">
    <div class="panel panel-pad"><h3>First-time setup</h3>
      <ol class="steps">
        <${Step} done=${setup} title="Switch to setup mode">
          <p>Setup runs Cordial's own window on a small Wayland desktop, because signing in needs a web view that the
             run-mode display doesn't have. The macro stops while you're here.</p>
          <${Action} worker=${w.name} path="mode" body=${{ mode: "setup" }} label="Enter setup mode" icon="wrench" kind="btn-primary" small disabled=${setup} />
        <//>
        <${Step} done=${s.build_present} title="Download Roblox">
          <p>Open the Screen tab and press the big Roblox button in Cordial. With no build yet it opens "Set up Roblox":
             press Download Roblox. It checks Roblox's own signature before keeping the build. (Updates later: ☰ menu →
             Preferences → Roblox; Cordial won't update in the background inside a container.)</p>
        <//>
        <${Step} done=${s.session_saved} title="Sign in">
          <p>When the download finishes, press Roblox again: the game opens in this setup desktop. Sign in to the
             account this worker plays, then close the game. The session stays in this worker's data volume.</p>
        <//>
        <${Step} done=${!setup && s.session_saved} title="Back to run mode">
          <p>Roblox starts fullscreen and joins Bee Swarm Simulator. Then pick fields and patterns in the Macro tab.</p>
          <${Action} worker=${w.name} path="mode" body=${{ mode: "run" }} label="Switch to run mode" icon="play" small disabled=${!setup} />
        <//>
      </ol>
    </div>
    <div class="stack">
      <div class="panel panel-pad"><h3>This worker</h3>
        <dl class="kv">
          <dt>Cordial profile</dt><dd>${s.profile || "—"}</dd>
          <dt>Roblox build</dt><dd>${s.build_present ? "downloaded" : "missing"}</dd>
          <dt>Saved session</dt><dd>${s.session_saved ? "yes" : "no"}</dd>
          <dt>Graphics</dt><dd>${w.client?.graphics || "—"}</dd>
        </dl></div>
      <div class="notice">Use an account you can afford to lose. Bee Swarm Simulator's developer has tolerated
        input-only macros, but Roblox's own terms still apply.</div>
    </div>
  </div>`;
}

// ---------- app ----------
function Hive({ onLoggedOut }) {
  const fleet = useFleet(onLoggedOut);
  const route = useHash();
  const logout = async () => { await api("/api/logout", { method: "POST" }).catch(() => {}); onLoggedOut(); };
  return html`<${Topbar} fleet=${fleet} onLogout=${logout} />
    <main class="content">${route.view === "worker" ? html`<${Detail} fleet=${fleet} route=${route} />` : html`<${Fleet} fleet=${fleet} />`}</main>`;
}

function App() {
  const [auth, setAuth] = useState("checking");
  useEffect(() => {
    api("/api/me").then(() => setAuth("in")).catch(() => setAuth("out"));
  }, []);
  if (auth === "checking") return html`<div class="boot"><div class="hex-spinner"></div></div>`;
  return html`<${ToastHost}>${auth === "in" ? html`<${Hive} onLoggedOut=${() => setAuth("out")} />` : html`<${Login} onDone=${() => setAuth("in")} />`}<//>`;
}

render(html`<${App} />`, document.getElementById("app"));
