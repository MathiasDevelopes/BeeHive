// beehive control plane UI. No framework, no build step; every DOM node is built
// with h(), never from HTML strings, so nothing a worker or macro reports can inject markup.

const $app = document.getElementById("app");
const POLL_MS = 2500;
const THUMB_MS = 4000;

// ---------- tiny DOM helper ----------
function h(tag, attrs = {}, ...children) {
  const el = document.createElementNS(tag === "svg" || tag === "use" ? "http://www.w3.org/2000/svg" : "http://www.w3.org/1999/xhtml", tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === false || v == null) continue;
    if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v);
    else if (k === "class") el.setAttribute("class", v);
    else if (k === "href" && tag === "use") el.setAttribute("href", v);
    else el.setAttribute(k, v === true ? "" : String(v));
  }
  for (const c of children.flat()) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}
const icon = (name, cls = "") => h("svg", { class: cls, "aria-hidden": "true" }, h("use", { href: `/static/icons.svg#${name}` }));

// ---------- API ----------
async function api(path, { method = "GET", body } = {}) {
  const opts = { method, headers: { "X-Beehive": "1" }, credentials: "same-origin" };
  if (body !== undefined) { opts.headers["Content-Type"] = "application/json"; opts.body = JSON.stringify(body); }
  const resp = await fetch(path, opts);
  if (resp.status === 401) { showLogin(); throw new Error("login required"); }
  let data = {};
  try { data = await resp.json(); } catch { /* empty body */ }
  if (!resp.ok && data.ok !== false) data = { ok: false, error: `HTTP ${resp.status}` };
  return data;
}

function toast(message, bad = false) {
  const el = h("div", { class: `toast${bad ? " bad" : ""}`, role: "status" }, message);
  document.body.append(el);
  requestAnimationFrame(() => el.classList.add("show"));
  setTimeout(() => { el.classList.remove("show"); setTimeout(() => el.remove(), 250); }, 3200);
}

async function command(worker, path, body, label) {
  const data = await api(`/api/workers/${encodeURIComponent(worker)}/${path}`, { method: "POST", body: body ?? {} });
  if (data.ok === false) toast(`${label || path}: ${data.error || data.message || "failed"}`, true);
  else toast(`${label || path}: done`);
  refreshSoon();
  return data;
}

// ---------- formatting ----------
const fmtBytes = (b) => b == null ? "—" : b >= 1 << 30 ? `${(b / (1 << 30)).toFixed(2)} GB` : `${Math.round(b / (1 << 20))} MB`;
const fmtCores = (c) => c == null ? "—" : `${c.toFixed(2)}`;
function fmtAgo(t) {
  if (!t) return "—";
  const s = Math.max(0, Date.now() / 1000 - t);
  if (s < 60) return `${Math.round(s)}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  if (s < 86400) return `${(s / 3600).toFixed(1)}h`;
  return `${(s / 86400).toFixed(1)}d`;
}
const fmtTime = (t) => new Date(t * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });

function workerState(w) {
  if (!w.reachable) return { key: "offline", label: "Offline" };
  const mode = w.client?.mode;
  if (mode === "setup") return { key: "setup", label: "Setup" };
  const run = w.macro?.run_state_name;
  if (run === "running") return { key: "running", label: "Macro running" };
  if (run === "paused") return { key: "paused", label: "Paused" };
  if (run === "starting") return { key: "starting", label: "Starting" };
  if (run === "disconnected") return { key: "error", label: "Disconnected" };
  if (!w.client?.cordial?.running) return { key: "stopped", label: "Client stopped" };
  return { key: "stopped", label: "Idle" };
}
const pill = (st) => h("span", { class: `pill s-${st.key}` }, h("span", { class: "dot" }), st.label);

function subtitle(w) {
  if (!w.reachable) return w.error || "worker unreachable";
  const g = w.client?.game || {};
  const parts = [];
  if (w.macro?.status && w.macro.status !== "none") parts.push(String(w.macro.status).replaceAll("_", " "));
  if (w.macro?.fields?.length) parts.push(w.macro.fields.join(", "));
  if (g.in_game) parts.push("in game");
  else if (w.client?.cordial?.running) parts.push("client running");
  return parts.join(" · ") || "ready";
}

function meter(label, value, max, text) {
  const pct = max ? Math.min(100, (value / max) * 100) : 0;
  const bar = h("i");
  bar.style.width = `${pct}%`;
  return h("div", { class: "meter" },
    h("div", { class: "meter-top" }, h("span", {}, label), h("b", {}, text)),
    h("div", { class: `bar${pct > 85 ? " hot" : ""}` }, bar));
}

// ---------- state ----------
let state = { workers: [], fetchedAt: 0 };
let pollTimer = null;
let route = parseRoute();
let detailCleanup = null;

function parseRoute() {
  const m = location.hash.match(/^#\/w\/([^/]+)(?:\/([a-z]+))?/);
  return m ? { view: "worker", name: decodeURIComponent(m[1]), tab: m[2] || "overview" } : { view: "fleet" };
}
window.addEventListener("hashchange", () => { route = parseRoute(); render(true); });

async function refresh() {
  try {
    const data = await api("/api/workers");
    if (data.ok) { state.workers = data.workers; state.fetchedAt = Date.now(); render(false); }
  } catch { /* login screen shown */ }
}
let soon = null;
function refreshSoon() { clearTimeout(soon); soon = setTimeout(refresh, 600); }
function startPolling() { clearInterval(pollTimer); pollTimer = setInterval(refresh, POLL_MS); refresh(); }

// ---------- login ----------
function showLogin() {
  clearInterval(pollTimer);
  const tpl = document.getElementById("tpl-login").content.cloneNode(true);
  $app.replaceChildren(tpl);
  const form = document.getElementById("login-form");
  const err = document.getElementById("login-error");
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    err.hidden = true;
    const resp = await fetch("/api/login", {
      method: "POST", headers: { "Content-Type": "application/json", "X-Beehive": "1" },
      body: JSON.stringify({ password: new FormData(form).get("password") }),
    });
    const data = await resp.json().catch(() => ({}));
    if (data.ok) { shell(); startPolling(); }
    else { err.textContent = data.error || "Sign-in failed"; err.hidden = false; }
  });
}

// ---------- shell ----------
let $content, $chips;
function shell() {
  $chips = h("div", { class: "chips" });
  $content = h("main", { class: "content" });
  const top = h("header", { class: "topbar" },
    h("a", { href: "#/", class: "brand", "aria-label": "beehive home" }, icon("hex", "brand-mark"), h("span", {}, "beehive")),
    $chips, h("div", { class: "spacer" }),
    h("button", { class: "btn btn-ghost btn-sm", onclick: async () => { await api("/api/logout", { method: "POST" }); showLogin(); } },
      icon("logout"), "Sign out"));
  $app.replaceChildren(top, $content);
  render(true);
}

function renderChips() {
  const ws = state.workers;
  const online = ws.filter((w) => w.reachable).length;
  const running = ws.filter((w) => w.macro?.run_state_name === "running").length;
  let cpu = 0, mem = 0;
  for (const w of ws) { cpu += w.resources?.container?.cpu_cores_used || 0; mem += w.resources?.container?.memory_bytes || 0; }
  $chips.replaceChildren(
    h("span", { class: "chip" }, h("span", { class: `dot s-${online === ws.length ? "running" : "error"}` }), h("b", {}, `${online}/${ws.length}`), "online"),
    h("span", { class: "chip" }, icon("play"), h("b", {}, running), "macros running"),
    h("span", { class: "chip" }, icon("cpu"), h("b", {}, cpu.toFixed(1)), "cores"),
    h("span", { class: "chip" }, icon("mem"), h("b", {}, fmtBytes(mem))));
}

function render(full) {
  if (!$content) return;
  renderChips();
  if (route.view === "fleet") renderFleet(full);
  else renderWorker(full);
}

// ---------- fleet ----------
const thumbs = new Map(); // name -> {img, timer}
function renderFleet(full) {
  if (detailCleanup) { detailCleanup(); detailCleanup = null; }
  let grid = $content.querySelector(".grid");
  if (full || !grid) {
    grid = h("div", { class: "grid" });
    $content.replaceChildren(
      h("div", { class: "section-title" }, h("h1", {}, "Hive"), h("span", { class: "muted" }, "one card per account")),
      grid);
  }
  if (!state.workers.length) {
    grid.replaceChildren(h("div", { class: "empty" }, state.fetchedAt ? "No workers configured. Add some to BEEHIVE_WORKERS." : "Loading…"));
    return;
  }
  const seen = new Set();
  for (const w of state.workers) {
    seen.add(w.name);
    let card = grid.querySelector(`[data-worker="${CSS.escape(w.name)}"]`);
    const next = workerCard(w, card);
    if (!card) grid.append(next);
  }
  for (const el of grid.querySelectorAll("[data-worker]")) if (!seen.has(el.dataset.worker)) el.remove();
}

function workerCard(w, existing) {
  const st = workerState(w);
  const card = existing || h("article", { class: "card", "data-worker": w.name });
  const res = w.resources?.container || {};
  const cpuMax = res.cpu_limit_cores || 4;
  const memMax = res.memory_limit_bytes || 4 * (1 << 30);
  const open = () => { location.hash = `#/w/${encodeURIComponent(w.name)}`; };
  const running = w.macro?.run_state_name === "running";
  const paused = w.macro?.run_state_name === "paused";
  const canMacro = w.reachable && w.client?.mode === "run";

  let thumb = card.querySelector(".thumb");
  if (!thumb) {
    thumb = h("button", { class: "thumb", onclick: open, "aria-label": `Open ${w.name}` },
      h("div", { class: "placeholder" }, "no picture yet"), h("div", { class: "overlay" }));
    startThumb(w.name, thumb);
  }
  thumb.querySelector(".overlay").replaceChildren(pill(st));

  const body = h("div", { class: "card-body" },
    h("div", { class: "card-head" }, h("h2", {}, w.name),
      h("span", { class: "muted mono" }, w.reachable ? `up ${fmtAgo(Date.now() / 1000 - (w.uptime_seconds || 0))}` : "")),
    h("div", { class: "sub", title: subtitle(w) }, subtitle(w)),
    h("div", { class: "meters" },
      meter("CPU", res.cpu_cores_used || 0, cpuMax, `${fmtCores(res.cpu_cores_used)} / ${cpuMax}`),
      meter("Memory", res.memory_bytes || 0, memMax, `${fmtBytes(res.memory_bytes)}`)),
    h("div", { class: "card-actions" },
      h("div", { class: "btn-group" },
        running
          ? h("button", { class: "btn btn-sm", disabled: !canMacro, onclick: () => command(w.name, "macro/pause", {}, "Pause") }, icon("pause"), "Pause")
          : paused
            ? h("button", { class: "btn btn-sm btn-primary", disabled: !canMacro, onclick: () => command(w.name, "macro/resume", {}, "Resume") }, icon("play"), "Resume")
            : h("button", { class: "btn btn-sm btn-primary", disabled: !canMacro, onclick: () => command(w.name, "macro/start", {}, "Start macro") }, icon("play"), "Start"),
        h("button", { class: "btn btn-sm btn-danger", disabled: !canMacro || !(running || paused), onclick: () => command(w.name, "macro/stop", {}, "Stop macro") }, icon("stop"), "Stop")),
      h("button", { class: "btn btn-sm btn-ghost", onclick: open }, "Open")));

  const oldBody = card.querySelector(".card-body");
  if (oldBody) oldBody.replaceWith(body); else card.append(thumb, body);
  return card;
}

function startThumb(name, el) {
  const existing = thumbs.get(name);
  if (existing) clearInterval(existing.timer);
  const load = () => {
    if (!document.body.contains(el)) { clearInterval(thumbs.get(name)?.timer); thumbs.delete(name); return; }
    const w = state.workers.find((x) => x.name === name);
    if (!w?.reachable || w.client?.mode !== "run" || document.hidden) return;
    const img = new Image();
    img.alt = `${name} screen`;
    img.onload = () => { el.querySelector("img")?.remove(); el.querySelector(".placeholder")?.remove(); el.prepend(img); };
    img.src = `/api/workers/${encodeURIComponent(name)}/screenshot.jpg?w=480&t=${Date.now()}`;
  };
  thumbs.set(name, { timer: setInterval(load, THUMB_MS) });
  setTimeout(load, 300);
}

// ---------- worker detail ----------
const TABS = [["overview", "Overview"], ["macro", "Macro"], ["screen", "Screen"], ["logs", "Logs"], ["events", "Events"], ["setup", "Setup"]];

function renderWorker(full) {
  const w = state.workers.find((x) => x.name === route.name);
  if (!w) {
    $content.replaceChildren(h("div", { class: "empty" }, state.fetchedAt ? `No worker named ${route.name}.` : "Loading…"));
    return;
  }
  const st = workerState(w);
  const head = h("div", { class: "detail-head" },
    h("a", { class: "btn btn-ghost btn-icon", href: "#/", "aria-label": "Back to hive" }, icon("back")),
    h("h1", {}, w.name), pill(st), h("div", { class: "spacer" }), workerControls(w));
  if (full || !$content.querySelector(".tabs") || $content.dataset.worker !== w.name || $content.dataset.tab !== route.tab) {
    if (detailCleanup) { detailCleanup(); detailCleanup = null; }
    $content.dataset.worker = w.name;
    $content.dataset.tab = route.tab;
    const tabs = h("nav", { class: "tabs", role: "tablist" }, TABS.map(([id, label]) =>
      h("button", { class: "tab", role: "tab", "aria-selected": String(route.tab === id),
        onclick: () => { location.hash = `#/w/${encodeURIComponent(w.name)}/${id}`; } }, label)));
    const body = h("section", { class: "tab-body" });
    $content.replaceChildren(head, tabs, body);
    detailCleanup = mountTab(route.tab, w, body);
  } else {
    $content.querySelector(".detail-head").replaceWith(head);
    const body = $content.querySelector(".tab-body");
    body._update?.(w);
  }
}

function workerControls(w) {
  const run = w.macro?.run_state_name;
  const setup = w.client?.mode === "setup";
  const client = w.client?.cordial?.running;
  return h("div", { class: "btn-group" },
    !setup && (run === "running"
      ? h("button", { class: "btn", onclick: () => command(w.name, "macro/pause", {}, "Pause") }, icon("pause"), "Pause")
      : run === "paused"
        ? h("button", { class: "btn btn-primary", onclick: () => command(w.name, "macro/resume", {}, "Resume") }, icon("play"), "Resume")
        : h("button", { class: "btn btn-primary", disabled: !w.reachable, onclick: () => command(w.name, "macro/start", {}, "Start macro") }, icon("play"), "Start macro")),
    !setup && h("button", { class: "btn btn-danger", disabled: !(run === "running" || run === "paused"), onclick: () => command(w.name, "macro/stop", {}, "Stop macro") }, icon("stop"), "Stop"),
    h("button", { class: "btn", disabled: !w.reachable, onclick: () => command(w.name, client ? "client/restart" : "client/start", {}, client ? "Restart client" : "Start client") },
      icon("restart"), client ? "Restart client" : "Start client"));
}

function mountTab(tab, w, body) {
  switch (tab) {
    case "macro": return mountMacro(w, body);
    case "screen": return mountScreen(w, body);
    case "logs": return mountLogs(w, body);
    case "events": return mountEvents(w, body);
    case "setup": return mountSetup(w, body);
    default: return mountOverview(w, body);
  }
}

function mountOverview(w, body) {
  const live = h("div", { class: "live" }, h("div", { class: "placeholder" }, "waiting for a picture…"));
  const info = h("dl", { class: "kv" });
  const res = h("table", { class: "res-table" });
  body.append(h("div", { class: "two-col" },
    h("div", { class: "stack" }, live),
    h("div", { class: "stack" },
      h("div", { class: "panel panel-pad" }, h("h3", {}, "Game"), info),
      h("div", { class: "panel panel-pad" }, h("h3", {}, "Resources"), res))));
  const update = (w) => {
    const g = w.client?.game || {};
    const rows = [
      ["Mode", w.client?.mode || "—"],
      ["Macro", w.macro?.run_state_name || (w.macro?.process?.running ? "loading" : "not running")],
      ["Activity", (w.macro?.status || "—").toString().replaceAll("_", " ")],
      ["Fields", (w.macro?.fields || []).join(", ") || "—"],
      ["In game", g.in_game ? "yes" : "no"],
      ["Place", g.place_id ?? "—"],
      ["Server", g.job_id ? String(g.job_id).slice(0, 13) + "…" : "—"],
      ["Signed in", g.signed_in == null ? (w.client?.setup?.session_saved ? "session saved" : "unknown") : g.signed_in ? `yes (${g.user_id ?? "?"})` : "no"],
      ["Roblox build", g.engine_version || g.client_version || (w.client?.setup?.build_present ? "present" : "not downloaded")],
      ["Display", `${w.client?.resolution || "—"} @ ${w.client?.fps_cap || "—"} fps cap`],
      ["Client restarts", w.client?.cordial?.restarts ?? 0],
    ];
    info.replaceChildren(...rows.flatMap(([k, v]) => [h("dt", {}, k), h("dd", { title: String(v) }, String(v))]));
    const r = w.resources || {};
    const line = (name, x) => h("tr", {}, h("td", {}, name), h("td", {}, fmtCores(x?.cpu_cores_used)), h("td", {}, fmtBytes(x?.rss_bytes ?? x?.memory_bytes)));
    res.replaceChildren(h("tr", {}, h("th", {}, ""), h("th", {}, "CPU cores"), h("th", {}, "Memory")),
      line("Container", r.container), line("Roblox (Cordial)", r.cordial), line("Macro (Fuzzy)", r.fuzzy), line("Display", r.display));
  };
  update(w);
  body._update = update;
  const timer = setInterval(() => {
    if (document.hidden) return;
    const img = new Image();
    img.alt = `${w.name} live screen`;
    img.onload = () => live.replaceChildren(img);
    img.src = `/api/workers/${encodeURIComponent(w.name)}/screenshot.jpg?w=1280&t=${Date.now()}`;
  }, 1500);
  return () => clearInterval(timer);
}

function mountMacro(w, body) {
  if (w.client?.mode !== "run") {
    body.append(h("div", { class: "notice warn" }, "The macro runs in run mode. Finish setup, then switch the worker back to run mode."));
    return null;
  }
  body.append(h("iframe", { class: "frame", src: `/w/${encodeURIComponent(w.name)}/fuzzy/index.html`, title: `${w.name} macro settings` }));
  return null;
}

function mountScreen(w, body) {
  const screen = h("div", { class: "vnc-screen" });
  const status = h("span", { class: "muted" }, "connecting…");
  const viewOnly = h("input", { type: "checkbox", checked: true });
  body.append(
    h("div", { class: "vnc-bar" },
      h("label", { class: "toggle" }, viewOnly, "View only"), status, h("div", { class: "spacer" }),
      h("span", { class: "muted" }, w.client?.mode === "setup" ? "Setup mode: sign in to Roblox here." : "Live view of the game display.")),
    h("div", { class: "vnc-wrap" }, screen));
  let rfb = null;
  let closed = false;
  import("/static/novnc/core/rfb.js").then(({ default: RFB }) => {
    if (closed) return;
    const proto = location.protocol === "https:" ? "wss" : "ws";
    rfb = new RFB(screen, `${proto}://${location.host}/api/workers/${encodeURIComponent(w.name)}/vnc`, { wsProtocols: ["binary"] });
    rfb.scaleViewport = true;
    rfb.viewOnly = viewOnly.checked;
    rfb.addEventListener("connect", () => { status.textContent = "connected"; });
    rfb.addEventListener("disconnect", () => { status.textContent = "disconnected"; });
    viewOnly.addEventListener("change", () => { rfb.viewOnly = viewOnly.checked; });
  }).catch(() => { status.textContent = "viewer failed to load"; });
  return () => { closed = true; try { rfb?.disconnect(); } catch { /* already closed */ } };
}

function mountLogs(w, body) {
  const pre = h("pre", { class: "logbox", tabindex: "0" });
  const select = h("select", { class: "select" }, ["cordial", "fuzzy", "display", "vnc"].map((s) => h("option", { value: s }, s)));
  const follow = h("input", { type: "checkbox", checked: true });
  body.append(h("div", { class: "vnc-bar" }, select, h("label", { class: "toggle" }, follow, "Follow")), pre);
  const load = async () => {
    const data = await api(`/api/workers/${encodeURIComponent(w.name)}/logs?source=${select.value}&limit=400`);
    pre.textContent = (data.lines || []).join("\n") || (data.error ? `(${data.error})` : "(no output yet)");
    if (follow.checked) pre.scrollTop = pre.scrollHeight;
  };
  select.addEventListener("change", load);
  load();
  const timer = setInterval(() => { if (!document.hidden) load(); }, 3000);
  return () => clearInterval(timer);
}

function mountEvents(w, body) {
  const list = h("ol", { class: "timeline" });
  body.append(h("div", { class: "panel panel-pad" }, list));
  let after = 0;
  const items = [];
  const load = async () => {
    const data = await api(`/api/workers/${encodeURIComponent(w.name)}/events?after=${after}`);
    for (const e of data.events || []) {
      after = Math.max(after, e.seq);
      const { seq, time, kind, ...rest } = e;
      const text = rest.text ? `${rest.title ? rest.title + ": " : ""}${rest.text}` : Object.entries(rest).map(([k, v]) => `${k}=${v}`).join("  ");
      items.unshift(h("li", {}, h("time", {}, fmtTime(time)), h("span", { class: "kind" }, kind), h("span", { class: "data" }, text)));
    }
    list.replaceChildren(...items.slice(0, 300));
  };
  load();
  const timer = setInterval(() => { if (!document.hidden) load(); }, 3000);
  return () => clearInterval(timer);
}

function mountSetup(w, body) {
  const s = w.client?.setup || {};
  const setup = w.client?.mode === "setup";
  const step = (done, title, text, ...extra) => h("li", { class: done ? "done" : "" }, h("div", {}, h("h4", {}, title), h("p", {}, text), ...extra));
  body.append(h("div", { class: "two-col" },
    h("div", { class: "panel panel-pad" },
      h("h3", {}, "First-time setup"),
      h("ol", { class: "steps" },
        step(setup, "Switch to setup mode",
          "Setup runs Cordial's own window on a small Wayland desktop, because signing in needs a web view that the cheap run-mode display does not have. The macro is stopped while you're here.",
          h("div", { class: "btn-group" },
            h("button", { class: "btn btn-sm btn-primary", disabled: setup, onclick: () => command(w.name, "mode", { mode: "setup" }, "Setup mode") }, icon("wrench"), "Enter setup mode"))),
        step(s.build_present, "Download Roblox",
          "Open the Screen tab, untick View only, and press Download Roblox in Cordial. It checks Roblox's own signature before keeping the build."),
        step(s.session_saved, "Sign in",
          "Still on the Screen tab, sign in to the account this worker should play. Cordial saves the session in this worker's data volume (a 0600 file, never sent anywhere)."),
        step(!setup && s.session_saved, "Back to run mode",
          "Run mode starts Roblox fullscreen on the game display and joins Bee Swarm Simulator. Then open the Macro tab to pick fields and patterns.",
          h("div", { class: "btn-group" },
            h("button", { class: "btn btn-sm", disabled: !setup, onclick: () => command(w.name, "mode", { mode: "run" }, "Run mode") }, icon("play"), "Switch to run mode"))))),
    h("div", { class: "stack" },
      h("div", { class: "panel panel-pad" }, h("h3", {}, "This worker"),
        h("dl", { class: "kv" },
          h("dt", {}, "Cordial profile"), h("dd", {}, s.profile || "—"),
          h("dt", {}, "Roblox build"), h("dd", {}, s.build_present ? "downloaded" : "missing"),
          h("dt", {}, "Saved session"), h("dd", {}, s.session_saved ? "yes" : "no"),
          h("dt", {}, "Graphics"), h("dd", {}, w.client?.graphics || "—"))),
      h("div", { class: "notice" },
        "Use an account you can afford to lose. Bee Swarm Simulator's developer has tolerated input-only macros, but Roblox's own terms still apply."))));
  body._update = (nw) => {
    const changed = JSON.stringify(nw.client?.setup) !== JSON.stringify(w.client?.setup) || nw.client?.mode !== w.client?.mode;
    if (changed) render(true);
  };
  return null;
}

// ---------- boot ----------
(async () => {
  try {
    const me = await api("/api/me");
    if (me.ok) { shell(); startPolling(); }
  } catch { /* showLogin already ran */ }
})();
document.addEventListener("visibilitychange", () => { if (!document.hidden) refresh(); });
