// Natro Macro's settings on the Macro tab, with the same controls as Fuzzy's (macro.js).
//
// Natro keeps its settings in one file and reads it when it starts, so they change while the macro
// is stopped. /static/macro/natro.json lists every setting a person sets in Natro, with Natro's own
// defaults (not its window, hotkeys, updates or what it records). The hub checks each value it writes.
// "Patterns & paths" uploads .ahk files for every Natro account; they join Natro when it next starts.
import { html, useState, useEffect, useCallback, useContext, useRef } from "/static/vendor/preact-htm.js";
import { MACROS, api, accountPath, Toasts, Icon, remember } from "/static/lib.js";
import { Option, Group, JoinServer, plain } from "/static/macro.js";

let layoutLoad = null;
function useLayout() {
  const [layout, setLayout] = useState(null);
  useEffect(() => {
    layoutLoad ??= fetch("/static/macro/natro.json").then((r) => (r.ok ? r.json() : null)).catch(() => null);
    layoutLoad.then(setLayout);
  }, []);
  return layout;
}

function useSettings(name) {
  const [data, setData] = useState(null);
  const load = useCallback(async () => {
    setData(await api(accountPath(name, "macro/settings")).catch(() => ({ ok: false })));
  }, [name]);
  useEffect(() => { load(); }, [load]);
  return [data, load];
}

export function NatroSettings({ a }) {
  const toast = useContext(Toasts);
  const layout = useLayout();
  const [data, reload] = useSettings(a.name);
  const [cat, setCat] = useState(() => remember.get("beehive.natro.category", "gather"));
  const [query, setQuery] = useState("");
  // the file changes when the macro stops (Natro writes its stats): read it again then
  useEffect(() => { reload(); }, [a.macro_on]);
  const locked = a.macro_on || data?.locked;
  const pick = (id) => { setCat(id); setQuery(""); remember.set("beehive.natro.category", id); };

  const head = html`<div class="toolbar macro-head">
    <span class="muted">Settings of <a href=${MACROS.natro.url} target="_blank" rel="noopener noreferrer">${MACROS.natro.name}</a></span>
  </div>`;
  if (!data || !layout) return html`${head}<div class="notice">Loading Natro's settings…</div>`;
  if (!data.ok) return html`${head}<div class="notice">${data.error || "Natro's settings could not be read."}</div>`;

  const value = (s) => data.settings[s.id] ?? s.default;
  const save = async (s, v) => {
    const body = { key: s.id, value: typeof v === "boolean" ? (v ? 1 : 0) : v };
    const r = await api(accountPath(a.name, "macro/setting"), { method: "POST", body }).catch(() => ({ ok: false }));
    if (r.ok === false) toast(r.error || "That did not work", true);
    await reload();
  };
  // a field's pattern can also be one the user uploaded
  const uploaded = (data.patterns || []).map((p) => ({ value: p, label: p }));
  const optionsOf = (s) => (/^FieldPattern\d$/.test(s.id) && uploaded.length
    ? [...s.options.filter((o) => !uploaded.some((u) => u.value.toLowerCase() === o.value.toLowerCase())), ...uploaded]
    : undefined);
  const groupsOf = (groups) => groups.map((g) => html`<${Group} key=${g.title} g=${g}>
    ${g.settings.map((s) => html`<${Option} key=${s.id} s=${s} value=${value(s)} options=${optionsOf(s)}
      onChange=${(v) => save(s, v)} />`)}<//>`);

  const categories = [...layout.categories, LIBRARY];
  const category = categories.find((c) => c.id === cat) || categories[0];
  const q = query.trim().toLowerCase();
  const hits = q && layout.categories.flatMap((c) => c.pages.flatMap((p) => p.groups.map((g) => ({
    ...g, title: `${c.label} › ${plain(g.title)}`,
    settings: g.settings.filter((s) => `${s.title} ${s.desc} ${s.id}`.toLowerCase().includes(q)),
  })))).filter((g) => g.settings.length);
  return html`${head}
    ${locked && html`<div class="notice">Natro reads its settings when it starts. Stop the macro to change them.</div>`}
    <div class="macro">
      <nav class="macro-nav" aria-label="Macro sections">
        <label class="search"><${Icon} name="search" />
          <input type="search" placeholder="Find a setting" aria-label="Find a setting" value=${query}
            onInput=${(e) => setQuery(e.target.value)} /></label>
        ${categories.map((c) => html`<button type="button" class="macro-cat" aria-current=${String(!q && c.id === category.id)}
          onClick=${() => pick(c.id)}><${Icon} name=${c.icon} /><span>${c.label}</span></button>`)}
      </nav>
      <div class="macro-body">
        ${!q && html`<header class="macro-title"><h2>${category.label}</h2><p class="muted">${category.about}</p></header>`}
        ${!q && category.id === "config" && html`<${JoinServer} a=${a} />`}
        ${!q && category === LIBRARY ? html`<${NatroLibrary} onChange=${reload} />` : html`
        <fieldset class="plain-fieldset" disabled=${locked}>
          <div class="opt-groups">${q
            ? (hits.length ? groupsOf(hits.slice(0, 30)) : html`<div class="empty">No setting matches “${query.trim()}”.</div>`)
            : groupsOf(category.pages.flatMap((p) => p.groups))}</div>
        </fieldset>
        ${!q && html`<p class="muted">Every Natro setting is here, except its window, hotkeys and updates, which BeeHive handles.</p>`}`}
      </div>
    </div>`;
}

// ---------- patterns and paths, shared by every Natro account ----------
const LIBRARY = {
  id: "library", label: "Patterns & paths", icon: "c-files",
  about: "Your own patterns and paths, for every account that plays with Natro. They join Natro when it next starts.",
};
const KINDS = [
  { id: "patterns", title: "Patterns", what: "A pattern is a new way to walk a field. Pick it under Gather once it is here." },
  { id: "paths", title: "Paths", what: "A path replaces one of Natro's own walks and keeps its name, such as gtf-pinetree.ahk." },
];

function NatroLibrary({ onChange }) {
  const toast = useContext(Toasts);
  const [lib, setLib] = useState(null);
  const load = useCallback(async () => {
    const r = await api("/api/natro/library").catch(() => ({ ok: false }));
    setLib(r.ok ? r.library : { error: r.error || "The list could not be read." });
  }, []);
  useEffect(() => { load(); }, [load]);
  const changed = async () => { await load(); onChange(); };

  const upload = async (kind, files) => {
    for (const file of files) {
      const text = await file.text().catch(() => "");
      const r = await api(`/api/natro/library/${kind}`, { method: "POST", body: { name: file.name, text } })
        .catch(() => ({ ok: false }));
      toast(r.ok ? `Added ${r.name}` : `${file.name}: ${r.error || "that did not work"}`, !r.ok);
    }
    await changed();
  };
  const remove = async (kind, name) => {
    const r = await api(`/api/natro/library/${kind}/${encodeURIComponent(name)}`, { method: "DELETE" })
      .catch(() => ({ ok: false }));
    if (!r.ok) toast(r.error || "That did not work", true);
    await changed();
  };

  if (!lib) return html`<div class="notice">Loading…</div>`;
  if (lib.error) return html`<div class="notice">${lib.error}</div>`;
  return html`
    <div class="notice warn">Patterns and paths are code that Natro runs. Only add files from people you trust,
      such as <a href="https://github.com/NatroTeam/Paths-Patterns" target="_blank" rel="noopener noreferrer">Natro's own collection</a>.</div>
    <div class="opt-groups">${KINDS.map((k) => html`<section class="opt-group" key=${k.id}>
      <header><h3>${k.title}</h3><p>${k.what}</p></header>
      <div class="opt-list">
        ${lib[k.id].length === 0 && html`<div class="opt"><span class="muted">None added yet.</span></div>`}
        ${lib[k.id].map((name) => html`<div class="opt" key=${name}>
          <div class="opt-text"><div class="opt-title">${name}</div>
            ${lib.builtin[k.id].some((b) => b.toLowerCase() === name.toLowerCase()) && html`<div class="muted">Replaces Natro's own</div>`}</div>
          <div class="opt-control"><button type="button" class="btn btn-sm btn-danger" onClick=${() => remove(k.id, name)}>Remove</button></div>
        </div>`)}
        <div class="opt"><${UploadButton} label=${`Add ${k.id === "patterns" ? "patterns" : "paths"}`} onFiles=${(f) => upload(k.id, f)} /></div>
      </div>
    </section>`)}</div>`;
}

function UploadButton({ label, onFiles }) {
  const input = useRef(null);
  const picked = (e) => { const files = [...e.target.files]; e.target.value = ""; if (files.length) onFiles(files); };
  return html`<span>
    <button type="button" class="btn btn-sm" onClick=${() => input.current?.click()}>${label} (.ahk)</button>
    <input ref=${input} type="file" accept=".ahk" multiple hidden onChange=${picked} />
  </span>`;
}
