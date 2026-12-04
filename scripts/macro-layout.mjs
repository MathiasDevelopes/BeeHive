// Reads how Fuzzy Macro's own pages group its settings and writes that as data
// for the dashboard: categories, their pages, the groups on each page and the
// settings in each group, with titles, help text and choices.
//
//   node scripts/macro-layout.mjs .work/fuzzy > hub/web/static/macro-layout.json
//
// Fuzzy builds its pages with buildStandardContainer(parent, title, desc, items)
// calls inside <script> blocks. This runs those blocks against a stub page that
// records each call instead of drawing it. Run it again when the Fuzzy pin moves.
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";

const root = path.join(process.argv[2] || ".work/fuzzy", "src/webapp");
const read = (p) => fs.readFileSync(path.join(root, p), "utf8");

// A stand-in for any DOM object: every property is another stand-in, every call returns one.
function stub(id = "") {
  const target = function () {};
  target.id = id;
  return new Proxy(target, {
    get: (t, k) => (k in t ? t[k] : k === Symbol.toPrimitive ? () => "" : stub()),
    set: (t, k, v) => { t[k] = v; return true; },
    apply: () => stub(),
    construct: () => stub(),
  });
}

const groups = [];
const context = {
  console, Object, Array, String, Number, JSON, Math, Set, Map, Symbol,
  document: Object.assign(stub(), {
    getElementById: (id) => stub(id),
    createElement: () => stub(),
    querySelector: () => stub(),
    querySelectorAll: () => [],
  }),
  eel: stub(), $: () => stub(), topNav: false,
  setTimeout: () => 0, setInterval: () => 0, addEventListener: () => {}, localStorage: stub(),
};
vm.createContext(context);
context.window = context;  // window.x = ... in a script is a global, as in a browser
// the page's own scripts, in index.html's order, for the lists and helpers the tabs use
for (const m of read("index.html").matchAll(/<script[^>]* src="\.\/(scripts\/[^"]+)"/g)) {
  if (m[1].endsWith("jquery.js")) continue;
  try {
    vm.runInContext(read(m[1]), context, { filename: m[1] });
  } catch (e) {
    console.error(`${m[1]}: ${e.message}`);
  }
}
let panel = "";  // the sub-tab panel the running script sits in
context.buildStandardContainer = (parent, title, desc, items) => groups.push({ panel, title, desc, items });
const inputs = {};  // controls a page builds by hand (the hotbar slots), by id
context.buildInput = (id, type) => { inputs[id] = type; return ""; };

const ENTITIES = { "&amp;": "&", "&lt;": "<", "&gt;": ">", "&quot;": '"', "&#39;": "'", "&nbsp;": " " };
const text = (s) => String(s ?? "").replace(/<br\s*\/?>/gi, "\n").replace(/<[^>]*>/g, "")
  .replace(/&(amp|lt|gt|quot|#39|nbsp);/g, (e) => ENTITIES[e]).replace(/[ \t]+/g, " ").replace(/ *\n */g, "\n").trim();
// Fuzzy stores a dropdown's text lowercased, without markup or emoji (setDropdownData, getInputValueFromElement)
const optionValue = (v) => (typeof v === "string" ? text(v).replace(/[^\p{L}\p{N}\p{P}\p{Z}^$\n]/gu, "").trim().toLowerCase() : v);
const option = (o) => {
  const value = o && typeof o === "object" ? o.value : o;
  const label = o && typeof o === "object" ? o.label ?? o.value : o;
  return { value: optionValue(value), label: text(label) };
};

function setting(item) {
  const t = item.type || {};
  if (t.name === "separator") return { kind: "heading", title: text(item.title), desc: text(item.desc) };
  const out = { id: item.id, title: text(item.title), desc: text(item.desc), kind: t.name };
  if (t.name === "dropdown" || t.name === "multicheck") out.options = (t.data || []).map(option);
  if (t.multiple) out.multiple = true;
  if (t.inputType) out.input = t.inputType;
  if (t.triggerFunction && /'general'/.test(t.triggerFunction)) out.scope = "general";
  return out;
}

const CATEGORIES = ["gather", "collect", "kill", "boost", "quests", "planters", "tools", "config"];
const layout = [];
for (const category of CATEGORIES) {
  const html = read(`htmlImports/tabs/${category}.html`);
  const before = groups.length;
  for (const m of html.matchAll(/<script>([\s\S]*?)<\/script>/g)) {
    const code = m[1];
    const panels = [...html.slice(0, m.index).matchAll(/<div id="([\w-]+)" class="[^"]*sub-tab-panel/g)];
    panel = panels.length ? panels[panels.length - 1][1] : "";
    try {
      vm.runInContext(`{${code}\n}`, context, { filename: category });
    } catch (e) {
      console.error(`${category}: a script failed (${e.message}); its groups may be missing`);
    }
  }
  // the page names come from the tab bar: <div id="collect-dispensers" class="collect-tab-item">Dispensers</div>
  const names = {};
  for (const m of html.matchAll(/<div id="([\w-]+)" class="[\w-]*tab-item[^"]*"[^>]*>([\s\S]*?)<\/div>/g)) {
    const label = text(m[2]);
    names[`${m[1]}-tab`] = label;
    names[m[1].replace(/^setting-/, "")] = label;
  }
  const pages = [];
  for (const g of groups.slice(before)) {
    const name = names[g.panel] || "";
    let page = pages.find((p) => p.name === name);
    if (!page) pages.push((page = { name, groups: [] }));
    page.groups.push({ title: text(g.title), desc: text(g.desc), settings: g.items.map(setting) });
  }
  layout.push({ id: category, pages });
}

// The planters page is written out by hand: <label>Title</label><p>help</p> and then its input.
function formRows(html) {
  const rows = [];
  for (const m of html.matchAll(/<label[^>]*>([^<]+)<\/label>\s*<p[^>]*>([\s\S]*?)<\/p>([\s\S]*?)(?=<label[^>]*>[^<]+<\/label>\s*<p|$)/g)) {
    const input = m[3].match(/<input type="(checkbox|text)" id ?= ?"([\w-]+)"([^>]*)>/);
    if (!input) continue;
    const id = (input[3].match(/data-setting-id="([\w-]+)"/) || [])[1] || input[2];
    const kind = input[1] === "checkbox" ? "checkbox" : "textbox";
    const type = (input[3].match(/data-input-type="(\w+)"/) || [])[1];
    rows.push({ id, title: text(m[1]), desc: text(m[2]), kind, ...(type ? { input: type } : {}) });
  }
  return rows;
}
const plantersHtml = read("htmlImports/tabs/planters.html");
const section = (from, to) => plantersHtml.slice(plantersHtml.indexOf(from), to ? plantersHtml.indexOf(to) : undefined);

const global = (name) => vm.runInContext(name, context);
const icon = (path) => (path && path.startsWith("./assets/icons/") ? path.slice("./assets/icons/".length) : null);
// Fuzzy saves a picked planter or nectar as its shown name, lowercased: red_clay -> "red clay"
const named = (obj) => Object.entries(obj).filter(([k]) => k !== "none")
  .map(([k, v]) => ({ value: k.replaceAll("_", " ").toLowerCase(), key: k, label: text(context.toTitleCase(k.replaceAll("_", " "))), icon: v ? `${v}.png` : null }));
const extras = {
  hotbar_items: global("boostHotbarItems").map((x) => ({ value: x.value, label: x.name, icon: icon(x.icon), every: x.every ?? null, unit: x.unit ?? null })),
  hotbar_use_when: (inputs.hotbar1_use_when?.data || []).map(option),
  hotbar_use_every: (inputs.hotbar1_use_every_format?.data || []).map(option),
  planters: named(global("planterIcons")),
  nectars: named(global("nectarIcons")),
  planters_manual: formRows(section('id = "planters-manual"', 'id = "planters-auto"')),
  planters_auto: formRows(section('id = "planters-auto"')),
  field_nectars: Object.fromEntries(Object.entries(global("fieldNectarIcons")).filter(([, v]) => v).map(([k, v]) => [k.replaceAll("_", " "), v])),
};
process.stdout.write(JSON.stringify({ categories: layout, extras }, null, 1) + "\n");
