// Fuzzy Macro's settings on the Macro tab, grouped the way the macro groups them, in BeeHive's look.
// The controls here (Option, Group, ...) are shared with Natro's settings (natro.js).
//
// Which settings exist and what each one is called comes from the macro: its defaults arrive with
// its settings, and /static/macro/layout.json (written by scripts/macro-layout.mjs from Fuzzy's own
// pages) says which category, page and group a setting belongs to. A setting the layout names but
// the macro does not know is not shown. Every change goes to the macro, which checks it; a refusal
// comes back in its words. Text from the macro is rendered as text.
import { html, useState, useEffect, useCallback, useContext } from "/static/vendor/preact-htm.js";
import { MACROS, api, accountPath, useInterval, Toasts, words, Icon, remember } from "/static/lib.js";

// ---------- data ----------
let layoutLoad = null;
function useLayout() {
  const [layout, setLayout] = useState(null);
  useEffect(() => {
    layoutLoad ??= fetch("/static/macro/layout.json").then((r) => (r.ok ? r.json() : null)).catch(() => null);
    layoutLoad.then(setLayout);
  }, []);
  return layout;
}

function useMacroSettings(name) {
  const [data, setData] = useState(null);
  const load = useCallback(async () => {
    setData(await api(accountPath(name, "macro/settings")).catch(() => ({ ok: false })));
  }, [name]);
  useEffect(() => { load(); }, [load]);
  // the macro may still be starting: keep asking until it answers
  useInterval(() => { if (data && !data.ok) load(); }, 3000, [data?.ok]);
  return [data, load];
}

const reasonOf = (e) => (e && typeof e === "object" ? `${words(e.setting)}: ${e.reason}` : e || "That did not work");

// save.setting(key, value) and save.field(field, settings): send one change, then reload what the macro has.
function useSave(name, data, reload) {
  const toast = useContext(Toasts);
  const post = async (what, body) => {
    const r = await api(accountPath(name, `macro/${what}`), { method: "POST", body }).catch(() => ({ ok: false }));
    if (r.ok === false) toast(reasonOf(r.error || r.message), true);
    await reload();
    return r.ok !== false;
  };
  return {
    setting: (key, value) => post("setting", { scope: scopeOf(data, key) || "profile", key, value }),
    field: (field, settings) => post("field", { field, settings }),
    profile: (profile) => post("profile", { name: profile }),
  };
}

// Where a setting lives, or null when this macro does not have it.
const scopeOf = (data, key) =>
  key in data.profile_defaults ? "profile" : key in data.general_defaults ? "general" : null;
const valueOf = (data, key) =>
  data.settings[key] ?? data.profile_defaults[key] ?? data.general_defaults[key];

// ---------- what we show ----------
// Our own names and pictures for the macro's sections. The layout's order of pages and groups is kept.
const CATEGORIES = [
  { id: "gather", label: "Gather", icon: "c-gather", about: "Up to five fields, gathered in turn." },
  { id: "collect", label: "Collect", icon: "c-collect", about: "Dispensers, activities, sprouts and badges." },
  { id: "kill", label: "Kill", icon: "c-kill", about: "Mobs and bosses." },
  { id: "boost", label: "Boost", icon: "c-boost", about: "Hotbar items, field boosts and buffs." },
  { id: "planters", label: "Planters", icon: "c-planter", about: "Plant, grow and harvest for nectar." },
  { id: "quests", label: "Quests", icon: "c-quest", about: "Which quest givers to work for, and how." },
  { id: "config", label: "Game", icon: "c-game", about: "Hive, converting, joining, task order and Discord." },
];
const PAGE_NAMES = { "App Settings": "Other", "Settings": "Quest settings" };
// Things BeeHive does itself, or that do not apply on a headless desktop.
const HIDDEN_GROUPS = new Set(["Display", "Detection Overlay", "Appearance", "Keybinds", "Updates", "Export Debug",
  "Stream", "AI Gathering", "Gather Settings"]);
const CONTROLS = new Set(["checkbox", "dropdown", "textbox", "multicheck"]);
export const plain = (s) => (s || "").replace(/[\p{Extended_Pictographic}\u{1F3FB}-\u{1F3FF}️‍]/gu, "").replace(/\s+/g, " ").trim();

// The groups of a page that this macro can show, with only the settings it has.
function visibleGroups(page, data) {
  return page.groups
    .filter((g) => !HIDDEN_GROUPS.has(plain(g.title)))
    .map((g) => ({ ...g, settings: g.settings.filter((s) => s.kind === "heading" || (CONTROLS.has(s.kind) && scopeOf(data, s.id))) }))
    .filter((g) => g.settings.some((s) => s.kind !== "heading"));
}

// ---------- fields ----------
// Our field tiles: the flower colour a field is known for, and a picture for its name.
const FIELDS = {
  "sunflower": ["🌻", "white"], "dandelion": ["🌼", "white"], "mushroom": ["🍄", "red"], "blue flower": ["💠", "blue"],
  "clover": ["🍀", "mixed"], "strawberry": ["🍓", "red"], "spider": ["🕷️", "white"], "bamboo": ["🎋", "blue"],
  "pineapple": ["🍍", "white"], "stump": ["🪵", "blue"], "cactus": ["🌵", "mixed"], "pumpkin": ["🎃", "white"],
  "pine tree": ["🌲", "blue"], "rose": ["🌹", "red"], "mountain top": ["🏔️", "mixed"], "pepper": ["🌶️", "red"],
  "coconut": ["🥥", "white"], "hive hub": ["🏠", "mixed"],
};
const ZONES = [
  ["Starter", ["sunflower", "dandelion", "mushroom", "blue flower", "clover"]],
  ["5 bees", ["strawberry", "spider", "bamboo"]],
  ["10 bees", ["pineapple", "stump"]],
  ["15 bees", ["cactus", "pumpkin", "pine tree", "rose"]],
  ["25 bees", ["mountain top"]],
  ["35 bees", ["pepper", "coconut"]],
];
const title = (s) => words(s).replace(/\b\w/g, (c) => c.toUpperCase());

const FieldIcon = ({ name, big }) => {
  const [emoji, tint] = FIELDS[name] || ["🌸", "mixed"];
  return html`<span class="field-icon tint-${tint} ${big ? "big" : ""}" aria-hidden="true">${emoji}</span>`;
};
const ItemIcon = ({ file, label }) => (file
  ? html`<img class="item-icon" src=${`/static/macro/icons/${encodeURIComponent(file)}`} alt="" loading="lazy" />`
  : html`<span class="item-icon item-letter" aria-hidden="true">${(label || "?").slice(0, 1)}</span>`);

// ---------- controls ----------
export function Switch({ checked, onChange, label }) {
  return html`<button type="button" role="switch" class="switch" aria-checked=${String(!!checked)} aria-label=${label}
    onClick=${() => onChange(!checked)}><i></i></button>`;
}

// A dropdown over [{value, label}]. Values keep their type; one the list lacks is still shown.
export function Select({ options, value, onChange, label, small }) {
  const list = options.some((o) => String(o.value) === String(value)) || value == null || value === ""
    ? options : [...options, { value, label: words(value) }];
  return html`<select class="select ${small ? "select-sm" : ""}" aria-label=${label} value=${String(value ?? "")}
    onChange=${(e) => onChange(list.find((o) => String(o.value) === e.target.value)?.value ?? e.target.value)}>
    ${list.map((o) => html`<option value=${String(o.value)}>${o.label}</option>`)}</select>`;
}

function Chips({ options, value, onChange, label }) {
  const on = new Set((value || []).map(String));
  const flip = (v) => onChange(on.has(String(v)) ? value.filter((x) => String(x) !== String(v)) : [...(value || []), v]);
  return html`<div class="chips-pick" role="group" aria-label=${label}>${options.map((o) => html`
    <button type="button" class="chip-pick" aria-pressed=${String(on.has(String(o.value)))} onClick=${() => flip(o.value)}>${o.label}</button>`)}
  </div>`;
}

export function TextInput({ value, number, step, onChange, label }) {
  const commit = (e) => {
    const raw = e.target.value.trim();
    if (!number) return onChange(raw);
    const n = step === 1 ? parseInt(raw, 10) : parseFloat(raw);
    if (Number.isNaN(n)) { e.target.value = value ?? ""; return; }
    onChange(n);
  };
  return html`<input class="input ${number ? "input-num" : ""}" type=${number ? "number" : "text"} step=${number ? step : undefined}
    inputmode=${number ? "decimal" : undefined} aria-label=${label} value=${value ?? ""} onChange=${commit}
    onKeyDown=${(e) => e.key === "Enter" && e.target.blur()} />`;
}

function Control({ s, value, onChange, options }) {
  const label = plain(s.title) || words(s.id);
  if (s.kind === "checkbox") return html`<${Switch} checked=${!!value} onChange=${onChange} label=${label} />`;
  if (s.kind === "multicheck" || (s.kind === "dropdown" && s.multiple))
    return html`<${Chips} options=${options || s.options} value=${Array.isArray(value) ? value : []} onChange=${onChange} label=${label} />`;
  if (s.kind === "dropdown") return html`<${Select} options=${options || s.options} value=${value} onChange=${onChange} label=${label} />`;
  const number = s.input === "int" || s.input === "float" || typeof value === "number";
  return html`<${TextInput} value=${value} number=${number} step=${s.input === "int" ? 1 : "any"} onChange=${onChange} label=${label} />`;
}

// Help text that can be long: two lines, and the rest on a tap.
function Help({ text }) {
  const [open, setOpen] = useState(false);
  if (!text) return null;
  const long = text.length > 140 || text.includes("\n");
  return html`<p class="opt-desc ${long && !open ? "clamp" : ""}">${text}
    ${long && html` <button type="button" class="linkish" onClick=${() => setOpen(!open)}>${open ? "less" : "more"}</button>`}</p>`;
}

// One setting: its name and help on the left, its control on the right (below, on a phone).
export function Option({ s, value, onChange, options }) {
  if (s.kind === "heading") return html`<div class="opt-heading">${plain(s.title)}</div>`;
  const wide = s.kind === "multicheck" || s.multiple;
  return html`<div class="opt ${wide ? "opt-wide" : ""}">
    <div class="opt-text"><div class="opt-title">${plain(s.title) || title(s.id)}</div><${Help} text=${s.desc} /></div>
    <div class="opt-control"><${Control} s=${s} value=${value} onChange=${onChange} options=${options} /></div>
  </div>`;
}

export function Group({ g, children }) {
  return html`<section class="opt-group">
    <header><h3>${plain(g.title)}</h3>${g.desc && html`<p>${g.desc}</p>`}</header>
    <div class="opt-list">${children}</div>
  </section>`;
}

// A page of groups straight from the layout.
function SettingsPage({ groups, data, save }) {
  return html`<div class="opt-groups">${groups.map((g) => html`<${Group} key=${g.title} g=${g}>
    ${g.settings.map((s, i) => html`<${Option} key=${s.id || i} s=${s} value=${valueOf(data, s.id)}
      onChange=${(v) => save.setting(s.id, v)} />`)}<//>`)}</div>`;
}

// ---------- Fuzzy's settings ----------
export function FuzzySettings({ a }) {
  const [data, reload] = useMacroSettings(a.name);
  const layout = useLayout();
  const save = useSave(a.name, data, reload);
  const [cat, setCat] = useState(() => remember.get("beehive.macro.category", "gather"));
  const [query, setQuery] = useState("");
  const pick = (id) => { setCat(id); setQuery(""); remember.set("beehive.macro.category", id); };

  const head = html`<div class="toolbar macro-head">
    <span class="muted">Settings of <a href=${MACROS.fuzzy.url} target="_blank" rel="noopener noreferrer">${MACROS.fuzzy.name}</a>
      ${data?.ok && data.version ? ` ${data.version}` : ""}</span>
    <div class="spacer"></div>
    ${data?.ok && html`<label class="toggle">Profile
      <${Select} small options=${(data.profiles || []).map((p) => ({ value: p, label: p }))} value=${data.profile}
        onChange=${(p) => save.profile(p)} label="Macro profile" /></label>`}
  </div>`;
  if (a.phase !== "ready" && a.phase !== "playing")
    return html`${head}<div class="notice">The macro's settings open once the account is signed in to Roblox.</div>`;
  if (!data || !layout) return html`${head}<div class="notice">Loading the macro's settings…</div>`;
  if (!data.ok) return html`${head}<div class="notice">${data.error || "The macro is starting."} Its settings appear here in a moment.</div>`;

  const category = CATEGORIES.find((c) => c.id === cat) || CATEGORIES[0];
  return html`${head}
    <div class="macro">
      <nav class="macro-nav" aria-label="Macro sections">
        <label class="search"><${Icon} name="search" />
          <input type="search" placeholder="Find a setting" aria-label="Find a setting" value=${query}
            onInput=${(e) => setQuery(e.target.value)} /></label>
        ${CATEGORIES.map((c) => html`<button type="button" class="macro-cat" aria-current=${String(!query && c.id === category.id)}
          onClick=${() => pick(c.id)}><${Icon} name=${c.icon} /><span>${c.label}</span></button>`)}
      </nav>
      <div class="macro-body">
        ${query.trim()
          ? html`<${Search} query=${query} layout=${layout} data=${data} save=${save} />`
          : html`<${Category} key=${category.id} category=${category} layout=${layout} data=${data} save=${save} a=${a} />`}
      </div>
    </div>`;
}

function Category({ category, layout, data, save, a }) {
  const fromLayout = layout.categories.find((c) => c.id === category.id)?.pages || [];
  const pages = [];
  if (category.id === "gather") pages.push({ name: "Fields", body: () => html`<${Gather} layout=${layout} data=${data} save=${save} />` });
  if (category.id === "boost") pages.push({ name: "Hotbar", body: () => html`<${Hotbar} layout=${layout} data=${data} save=${save} />` });
  if (category.id === "planters") pages.push({ name: "Planters", body: () => html`<${Planters} layout=${layout} data=${data} save=${save} />` });
  if (category.id !== "gather") {
    for (const p of fromLayout) {
      const groups = visibleGroups(p, data);
      if (p.name === "Task Priorities") pages.push({ name: "Task order", body: () => html`<${TaskOrder} data=${data} save=${save} />` });
      else if (groups.length) pages.push({ name: PAGE_NAMES[p.name] || p.name || category.label,
        body: () => html`<${SettingsPage} groups=${groups} data=${data} save=${save} />` });
      if (p.name === "Rejoin & Recovery") pages[pages.length - 1].extra = () => html`<${JoinServer} a=${a} />`;
    }
  }
  const key = `beehive.macro.page.${category.id}`;
  const [name, setName] = useState(() => remember.get(key, ""));
  const page = pages.find((p) => p.name === name) || pages[0];
  const choose = (n) => { setName(n); remember.set(key, n); };
  return html`
    <header class="macro-title"><h2>${category.label}</h2><p class="muted">${category.about}</p></header>
    ${pages.length > 1 && html`<div class="segmented" role="tablist">${pages.map((p) => html`
      <button type="button" role="tab" aria-selected=${String(p === page)} onClick=${() => choose(p.name)}>${p.name}</button>`)}</div>`}
    ${page ? html`${page.extra?.()}${page.body()}` : html`<div class="notice">This macro has nothing to set here.</div>`}`;
}

// Every setting whose name or help matches, with where it lives.
function Search({ query, layout, data, save }) {
  const q = query.trim().toLowerCase();
  const hits = [];
  for (const c of layout.categories) {
    const cat = CATEGORIES.find((x) => x.id === c.id);
    if (!cat || c.id === "gather") continue;
    for (const p of c.pages) for (const g of visibleGroups(p, data)) {
      const settings = g.settings.filter((s) => s.kind !== "heading"
        && `${s.title} ${s.desc} ${s.id} ${g.title}`.toLowerCase().includes(q));
      if (settings.length) hits.push({ ...g, where: [cat.label, PAGE_NAMES[p.name] || p.name, plain(g.title)].filter(Boolean).join(" › "), settings });
    }
  }
  if (!hits.length) return html`<div class="empty">No setting matches “${query.trim()}”.</div>`;
  return html`<div class="opt-groups">${hits.slice(0, 30).map((g) => html`<${Group} key=${g.where} g=${{ title: g.where }}>
    ${g.settings.map((s) => html`<${Option} key=${s.id} s=${s} value=${valueOf(data, s.id)} onChange=${(v) => save.setting(s.id, v)} />`)}<//>`)}</div>`;
}

// ---------- gather ----------
const SLOTS = 5;

function Gather({ layout, data, save }) {
  const enabled = data.settings.fields_enabled || [];
  const fields = data.settings.fields || [];
  const [open, setOpen] = useState(0);
  const setAt = (list, i, v) => Array.from({ length: SLOTS }, (_, j) => (j === i ? v : list[j]));
  const page = layout.categories.find((c) => c.id === "gather")?.pages[0];
  return html`
    <div class="field-slots">${Array.from({ length: SLOTS }, (_, i) => {
      const f = fields[i];
      const v = data.fields[f] || {};
      return html`<div class="field-slot ${i === open ? "open" : ""} ${enabled[i] ? "" : "off"}" key=${i}>
        <button type="button" class="field-slot-main" onClick=${() => setOpen(i)} aria-expanded=${String(i === open)}>
          <${FieldIcon} name=${f} />
          <span class="field-slot-text"><b>${f ? title(f) : "No field"}</b>
            <small>${enabled[i] ? [v.shape && words(v.shape), v.size && String(v.size).toUpperCase(), v.mins && `${v.mins} min`].filter(Boolean).join(" · ") : "Off"}</small></span>
          <span class="slot-no">${i + 1}</span>
        </button>
        <${Switch} checked=${!!enabled[i]} label=${`Gather in slot ${i + 1}`}
          onChange=${(on) => save.setting("fields_enabled", setAt(enabled, i, on))} />
      </div>`;
    })}</div>
    <${FieldEditor} key=${`${open}:${fields[open]}`} slot=${open} field=${fields[open]} page=${page} data=${data} save=${save}
      nectar=${title(layout.extras.field_nectars[fields[open]] || "")}
      onField=${(f) => save.setting("fields", setAt(fields, open, f))} />`;
}

function FieldEditor({ slot, field, page, nectar, data, save, onField }) {
  const [picking, setPicking] = useState(!field);
  const values = data.fields[field] || {};
  const groups = (page?.groups || [])
    .filter((g) => !HIDDEN_GROUPS.has(plain(g.title)))
    .map((g) => ({ ...g, settings: g.settings.filter((s) => s.id in values && CONTROLS.has(s.kind)) }))
    .filter((g) => g.settings.length && (plain(g.title) !== "PineDupe" || field === "pine tree"));
  const change = (key, value) => save.field(field, { ...values, [key]: value });
  const patterns = (data.patterns || []).map((p) => ({ value: p, label: words(p) }));
  return html`<section class="field-editor-panel">
    <header class="field-head">
      <${FieldIcon} name=${field} big />
      <div><div class="muted">Slot ${slot + 1}${nectar ? ` · ${nectar} nectar` : ""}</div><h3>${field ? title(field) : "Choose a field"}</h3></div>
      <div class="spacer"></div>
      <button type="button" class="btn btn-sm" onClick=${() => setPicking(!picking)}>${picking ? "Close" : "Change field"}</button>
    </header>
    ${picking && html`<${FieldPicker} value=${field} names=${data.field_names}
      onPick=${(f) => { setPicking(false); if (f !== field) onField(f); }} />`}
    ${field && html`<div class="opt-groups">${groups.map((g) => html`<${Group} key=${g.title} g=${g}>
      ${g.settings.map((s) => html`<${Option} key=${s.id} s=${s} value=${values[s.id]}
        options=${s.id === "shape" ? patterns : null} onChange=${(v) => change(s.id, v)} />`)}<//>`)}</div>`}
  </section>`;
}

function FieldPicker({ value, names, onPick }) {
  const known = new Set(names);
  const zones = ZONES.map(([zone, list]) => [zone, list.filter((f) => known.has(f))]).filter(([, list]) => list.length);
  const rest = names.filter((f) => !ZONES.some(([, list]) => list.includes(f)));
  if (rest.length) zones.push(["Other", rest]);
  return html`<div class="field-picker">${zones.map(([zone, list]) => html`
    <div class="zone"><div class="zone-name">${zone}</div>
      <div class="zone-fields">${list.map((f) => html`<button type="button" class="field-choice" aria-pressed=${String(f === value)}
        onClick=${() => onPick(f)}><${FieldIcon} name=${f} /><span>${title(f)}</span></button>`)}</div></div>`)}
  </div>`;
}

// ---------- boost: the hotbar ----------
function Hotbar({ layout, data, save }) {
  const x = layout.extras;
  const [slot, setSlot] = useState(1);
  const key = (n, what) => `hotbar${n}_${what}`;
  const itemOf = (n) => x.hotbar_items.find((i) => i.value === valueOf(data, key(n, "item")));
  if (!scopeOf(data, key(1, "item"))) return html`<div class="notice">This macro has no hotbar settings.</div>`;
  const item = itemOf(slot);
  // picking an item also sets its usual interval, as the macro's own page does
  const pickItem = async (value) => {
    if (!(await save.setting(key(slot, "item"), value))) return;
    const it = x.hotbar_items.find((i) => i.value === value);
    if (it?.every) {
      await save.setting(key(slot, "use_every_value"), it.every);
      await save.setting(key(slot, "use_every_format"), it.unit);
    }
  };
  return html`
    <div class="hotbar" role="tablist" aria-label="Hotbar slots">${[1, 2, 3, 4, 5, 6, 7].map((n) => {
      const it = itemOf(n);
      const when = valueOf(data, key(n, "use_when"));
      return html`<button type="button" role="tab" class="hotbar-slot ${when && when !== "never" ? "used" : ""}" aria-selected=${String(n === slot)}
        onClick=${() => setSlot(n)} title=${it ? it.label : "Empty"}>
        ${it ? html`<${ItemIcon} file=${it.icon} label=${it.label} />` : html`<span class="item-icon item-empty"></span>`}
        <span class="slot-no">${n}</span></button>`;
    })}</div>
    <div class="opt-groups">
      <${Group} g=${{ title: `Slot ${slot}`, desc: item ? item.label : "Nothing in this slot yet." }}>
        <div class="opt opt-wide"><div class="opt-text"><div class="opt-title">Item</div>
          <p class="opt-desc">What is in this slot. Picking one sets Use every to its usual interval.</p></div>
          <div class="item-grid">${[{ value: "none", label: "None", icon: null }, ...x.hotbar_items].map((it) => html`
            <button type="button" class="item-choice" aria-pressed=${String(valueOf(data, key(slot, "item")) === it.value)}
              onClick=${() => pickItem(it.value)} title=${it.label}>
              ${it.value === "none" ? html`<span class="item-icon item-empty"></span>` : html`<${ItemIcon} file=${it.icon} label=${it.label} />`}
              <span>${it.label}</span></button>`)}</div></div>
        <${Option} s=${{ id: key(slot, "use_when"), kind: "dropdown", title: "Use when", desc: "When the macro may use this slot." }}
          value=${valueOf(data, key(slot, "use_when"))} options=${x.hotbar_use_when} onChange=${(v) => save.setting(key(slot, "use_when"), v)} />
        <div class="opt"><div class="opt-text"><div class="opt-title">Use every</div><p class="opt-desc">How long to wait between uses.</p></div>
          <div class="opt-control pair">
            <${TextInput} number step="any" label="Use every" value=${valueOf(data, key(slot, "use_every_value"))}
              onChange=${(v) => save.setting(key(slot, "use_every_value"), v)} />
            <${Select} options=${x.hotbar_use_every} label="Unit" value=${valueOf(data, key(slot, "use_every_format"))}
              onChange=${(v) => save.setting(key(slot, "use_every_format"), v)} /></div></div>
      <//>
    </div>`;
}

// ---------- planters ----------
const PLANTER_MODES = [["Off", 0], ["Manual", 1], ["Auto", 2]];

function Planters({ layout, data, save }) {
  const x = layout.extras;
  const mode = Number(valueOf(data, "planters_mode") || 0);
  if (!scopeOf(data, "planters_mode")) return html`<div class="notice">This macro has no planter settings.</div>`;
  const rows = (list) => list.filter((s) => scopeOf(data, s.id));
  return html`
    <div class="segmented big" role="radiogroup" aria-label="Planter mode">${PLANTER_MODES.map(([label, v]) => html`
      <button type="button" role="radio" aria-checked=${String(mode === v)} onClick=${() => save.setting("planters_mode", v)}>${label}</button>`)}</div>
    ${mode === 0 && html`<div class="notice">Planters are off: the macro does not plant or harvest. Pick Manual to choose
      the planters and fields yourself, or Auto to let the macro keep your nectars up.</div>`}
    ${mode === 1 && html`<div class="opt-groups">
      <${Group} g=${{ title: "Harvesting" }}>${rows(x.planters_manual).map((s) => html`<${Option} key=${s.id} s=${s}
        value=${valueOf(data, s.id)} onChange=${(v) => save.setting(s.id, v)} />`)}<//>
      <${Cycles} x=${x} data=${data} save=${save} /></div>`}
    ${mode === 2 && html`<div class="opt-groups">
      <${Group} g=${{ title: "Harvesting" }}>${rows(x.planters_auto).map((s) => html`<${Option} key=${s.id} s=${s}
        value=${valueOf(data, s.id)} onChange=${(v) => save.setting(s.id, v)} />`)}<//>
      <${Nectars} x=${x} data=${data} save=${save} />
      <${Allowed} x=${x} data=${data} save=${save} /></div>`}`;
}

// Manual mode: up to five cycles of three planters, each a planter in a field.
function Cycles({ x, data, save }) {
  const planters = [{ value: "none", label: "None" }, ...x.planters.map((p) => ({ value: p.value, label: p.label }))];
  const fields = [{ value: "none", label: "None" }, ...data.field_names.map((f) => ({ value: f, label: title(f) }))];
  const iconOf = (v) => x.planters.find((p) => p.value === v);
  const cycles = [1, 2, 3, 4, 5].filter((c) => scopeOf(data, `cycle${c}_1_planter`));
  return html`<${Group} g=${{ title: "Planter cycles", desc: "Each cycle places up to three planters. A slot with no planter or no field is skipped." }}>
    ${cycles.map((c) => html`<div class="cycle" key=${c}><div class="cycle-name">Cycle ${c}</div>
      ${[1, 2, 3].map((n) => {
        const k = (what) => `cycle${c}_${n}_${what}`;
        const p = iconOf(valueOf(data, k("planter")));
        return html`<div class="cycle-slot" key=${n}>
          ${p ? html`<${ItemIcon} file=${p.icon} label=${p.label} />` : html`<span class="item-icon item-empty"></span>`}
          <${Select} small options=${planters} label=${`Cycle ${c} planter ${n}`} value=${valueOf(data, k("planter"))} onChange=${(v) => save.setting(k("planter"), v)} />
          <${Select} small options=${fields} label=${`Cycle ${c} field ${n}`} value=${valueOf(data, k("field"))} onChange=${(v) => save.setting(k("field"), v)} />
          <label class="toggle"><${Switch} checked=${!!valueOf(data, k("gather"))} label="Gather there" onChange=${(v) => save.setting(k("gather"), v)} />Gather</label>
          <label class="toggle"><${Switch} checked=${!!valueOf(data, k("glitter"))} label="Use glitter" onChange=${(v) => save.setting(k("glitter"), v)} />Glitter</label>
        </div>`;
      })}</div>`)}
  <//>`;
}

// Auto mode: which nectars matter most, and at least how full each should stay.
function Nectars({ x, data, save }) {
  const options = x.nectars.map((n) => ({ value: n.value, label: n.label }));
  const rows = [0, 1, 2, 3, 4].filter((i) => scopeOf(data, `auto_priority_${i}_nectar`));
  return html`<${Group} g=${{ title: "Nectar priority", desc: "The macro keeps each nectar above its minimum. Higher in the list goes first." }}>
    ${rows.map((i) => {
      const n = x.nectars.find((y) => y.value === valueOf(data, `auto_priority_${i}_nectar`));
      return html`<div class="opt" key=${i}><div class="opt-text nectar-row"><span class="rank">${i + 1}</span>
        ${n && html`<${ItemIcon} file=${n.icon} label=${n.label} />`}
        <${Select} small options=${options} label=${`Nectar ${i + 1}`} value=${valueOf(data, `auto_priority_${i}_nectar`)}
          onChange=${(v) => save.setting(`auto_priority_${i}_nectar`, v)} /></div>
        <div class="opt-control pair"><${TextInput} number step=${1} label=${`Minimum for nectar ${i + 1}`}
          value=${valueOf(data, `auto_priority_${i}_min`)} onChange=${(v) => save.setting(`auto_priority_${i}_min`, v)} /><span class="muted">%</span></div></div>`;
    })}<//>`;
}

function Allowed({ x, data, save }) {
  const planters = x.planters.filter((p) => scopeOf(data, `auto_planter_${p.key}`));
  const fields = data.field_names.filter((f) => scopeOf(data, `auto_field_${f.replaceAll(" ", "_")}`));
  return html`<${Group} g=${{ title: "Planters you have", desc: "The macro only uses the planters and fields switched on here." }}>
    <div class="item-grid">${planters.map((p) => {
      const k = `auto_planter_${p.key}`;
      return html`<button type="button" class="item-choice" aria-pressed=${String(!!valueOf(data, k))} onClick=${() => save.setting(k, !valueOf(data, k))}>
        <${ItemIcon} file=${p.icon} label=${p.label} /><span>${p.label}</span></button>`;
    })}</div>
    <div class="opt-heading">Fields</div>
    <div class="item-grid">${fields.map((f) => {
      const k = `auto_field_${f.replaceAll(" ", "_")}`;
      return html`<button type="button" class="item-choice" aria-pressed=${String(!!valueOf(data, k))} onClick=${() => save.setting(k, !valueOf(data, k))}>
        <${FieldIcon} name=${f} /><span>${title(f)}</span></button>`;
    })}</div>
  <//>`;
}

// ---------- game: the order tasks run in ----------
const TASK_KINDS = [["gather_", "Gather"], ["collect_", "Collect"], ["kill_", "Kill"], ["quest_", "Quest"], ["badge_", "Badge"]];
function TaskOrder({ data, save }) {
  const order = valueOf(data, "task_priority_order") || [];
  const [filter, setFilter] = useState("");
  const move = (i, by) => {
    const j = i + by;
    if (j < 0 || j >= order.length) return;
    const next = [...order];
    [next[i], next[j]] = [next[j], next[i]];
    save.setting("task_priority_order", next);
  };
  const kindOf = (t) => TASK_KINDS.find(([p]) => t.startsWith(p)) || ["", "Other"];
  const shown = order.map((t, i) => [t, i]).filter(([t]) => !filter || words(t).includes(filter.toLowerCase()));
  return html`<${Group} g=${{ title: "Task order", desc: "When several tasks are due, the one higher in this list runs first." }}>
    <input class="input input-block" type="search" placeholder="Filter tasks" aria-label="Filter tasks" value=${filter}
      onInput=${(e) => setFilter(e.target.value)} />
    <ol class="task-order">${shown.map(([t, i]) => {
      const [prefix, kind] = kindOf(t);
      return html`<li key=${t}><span class="rank">${i + 1}</span><span class="task-kind">${kind}</span>
        <span class="task-name">${title(t.slice(prefix.length))}</span>
        <button type="button" class="btn btn-ghost btn-icon btn-sm" aria-label=${`Move ${words(t)} up`} disabled=${i === 0} onClick=${() => move(i, -1)}>↑</button>
        <button type="button" class="btn btn-ghost btn-icon btn-sm" aria-label=${`Move ${words(t)} down`} disabled=${i === order.length - 1} onClick=${() => move(i, 1)}>↓</button></li>`;
    })}</ol>
  <//>`;
}

// ---------- the server to play on ----------
export function JoinServer({ a }) {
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
  return html`<form class="opt-group join-server" onSubmit=${submit}>
    <header><h3>Server</h3><p>Paste a private server or share link from roblox.com. While the game runs it moves there;
      otherwise it opens there the next time the macro starts.</p></header>
    <div class="join-row">
      <input class="input" name="link" required placeholder="https://www.roblox.com/games/1537690962/…" autocomplete="off" aria-label="Server link" />
      <button class="btn btn-sm ${busy ? "busy" : ""}" disabled=${busy}>Go to this server</button></div>
    ${a.roblox?.join_link && html`<p class="muted mono">Now: ${a.roblox.join_link.replace(/linkCode=[^&]+/, "linkCode=…")}</p>`}
  </form>`;
}
