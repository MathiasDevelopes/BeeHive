// Natro Macro's settings on the Macro tab, with the same controls as Fuzzy's (macro.js).
//
// Natro keeps its settings in one file and reads it when it starts, so they change while the macro
// is stopped. /static/macro/natro.json lists the settings people change most, with Natro's own
// defaults; every other setting keeps Natro's default. The hub checks each value it writes.
import { html, useState, useEffect, useCallback, useContext } from "/static/vendor/preact-htm.js";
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
  const groupsOf = (groups) => groups.map((g) => html`<${Group} key=${g.title} g=${g}>
    ${g.settings.map((s) => html`<${Option} key=${s.id} s=${s} value=${value(s)} onChange=${(v) => save(s, v)} />`)}<//>`);

  const category = layout.categories.find((c) => c.id === cat) || layout.categories[0];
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
        ${layout.categories.map((c) => html`<button type="button" class="macro-cat" aria-current=${String(!q && c.id === category.id)}
          onClick=${() => pick(c.id)}><${Icon} name=${c.icon} /><span>${c.label}</span></button>`)}
      </nav>
      <div class="macro-body">
        ${!q && html`<header class="macro-title"><h2>${category.label}</h2><p class="muted">${category.about}</p></header>`}
        ${!q && category.id === "config" && html`<${JoinServer} a=${a} />`}
        <fieldset class="plain-fieldset" disabled=${locked}>
          <div class="opt-groups">${q
            ? (hits.length ? groupsOf(hits.slice(0, 30)) : html`<div class="empty">No setting matches “${query.trim()}”.</div>`)
            : groupsOf(category.pages.flatMap((p) => p.groups))}</div>
        </fieldset>
        ${!q && html`<p class="muted">These are the settings people change most. The others keep Natro's defaults.</p>`}
      </div>
    </div>`;
}
