const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const html = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
function extractFunction(name, dependencies = "") {
  const match = html.match(new RegExp(`function ${name}\\([\\s\\S]*?\\n\\}`));
  assert.ok(match, `ui/index.html must define ${name}`);
  return new Function(`${dependencies}\n${match[0]}; return ${name};`)();
}

const getModState = extractFunction("getModState");
const renderModState = extractFunction("renderModState");
const renderMissingModState = extractFunction("renderMissingModState");
const parseSavedModIds = extractFunction("parseSavedModIds");
const getBulkModIds = extractFunction("getBulkModIds");
const captureMutationFocus = extractFunction("captureMutationFocus");
const restoreMutationFocus = extractFunction("restoreMutationFocus");
const isTextEditingControl = extractFunction("isTextEditingControl");
const pagesLine = html.match(/^const PAGES = .*;$/m);
assert.ok(pagesLine, "ui/index.html must define PAGES on a single line");
const routeFor = extractFunction("routeFor", pagesLine[0]);
const pageForMode = extractFunction("pageForMode");
const summarizeChanges = extractFunction("summarizeChanges");
const checkSummary = extractFunction("checkSummary");
const describeBulkResult = extractFunction("describeBulkResult");

const sets = (current, saved, installed) => [
  new Set(current),
  new Set(saved),
  new Set(installed),
];

test("installed active and inactive mods match the loaded baseline", () => {
  const [current, saved, installed] = sets(["on"], ["on"], ["on", "off"]);
  assert.deepEqual(getModState("on", current, saved, installed), {
    active: true, missing: false, pending: false,
  });
  assert.deepEqual(getModState("off", current, saved, installed), {
    active: false, missing: false, pending: false,
  });
});

test("enabling or disabling a mod marks its state pending", () => {
  const [current, saved, installed] = sets(["new"], [], ["new", "old"]);
  assert.equal(getModState("new", current, saved, installed).pending, true);

  const removed = getModState(
    "old",
    new Set(),
    new Set(["old"]),
    installed,
  );
  assert.deepEqual(removed, { active: false, missing: false, pending: true });
});

test("a missing enabled mod remains distinct from an installed active mod", () => {
  const [current, saved, installed] = sets(["unknown"], ["unknown"], []);
  assert.deepEqual(getModState("unknown", current, saved, installed), {
    active: true, missing: true, pending: false,
  });
});

test("removing a missing enabled mod is both missing and pending", () => {
  const result = getModState(
    "unknown",
    new Set(),
    new Set(["unknown"]),
    new Set(),
  );
  assert.deepEqual(result, { active: false, missing: true, pending: true });
});

test("mod state rendering keeps active state visible and adds pending only when changed", () => {
  assert.equal(
    renderModState({ active: true, pending: false }),
    '<span class="mod-state active">Actif</span>',
  );
  assert.equal(
    renderModState({ active: false, pending: true }),
    '<span class="mod-state inactive">Inactif</span><span class="mod-pending">En attente</span>',
  );
});

test("missing mod rendering keeps the missing label and optional pending marker distinct", () => {
  assert.equal(
    renderMissingModState({ missing: true, pending: false }),
    '<span class="mod-state missing">Manquant</span>',
  );
  assert.equal(
    renderMissingModState({ missing: true, pending: true }),
    '<span class="mod-state missing">Manquant</span><span class="mod-pending">En attente</span>',
  );
});

test("saved mod IDs parse from the loaded snapshot and malformed snapshots fall back to empty", () => {
  assert.deepEqual([...parseSavedModIds(JSON.stringify([["saved-a", "saved-b"]]))], ["saved-a", "saved-b"]);
  assert.deepEqual([...parseSavedModIds("{bad json")], []);
  assert.deepEqual([...parseSavedModIds(JSON.stringify([null]))], []);
});

test("bulk actions include every installed mod in displayed items, but not filtered-out items", () => {
  const rows = [
    { it: { mods: [{ id: "visible-a" }, { id: "visible-b" }, { id: "missing-id" }] } },
    { it: { mods: [{ id: "visible-b" }, { id: "visible-c" }] } },
  ];
  const installed = new Set(["visible-a", "visible-b", "visible-c"]);
  assert.deepEqual(getBulkModIds(rows, installed), ["visible-a", "visible-b", "visible-c"]);
});

function fakeControl(tagName, dataset = {}, { disabled = false, visible = true } = {}) {
  return {
    tagName: tagName.toUpperCase(),
    dataset,
    disabled,
    visible,
    focusCalls: 0,
    matches(selector) {
      return selector.split(",").some(entry => entry.trim() === this.tagName.toLowerCase());
    },
    getClientRects() { return this.visible ? [{}] : []; },
    focus() { this.focusCalls++; },
  };
}

function fakeArea(controls = []) {
  return {
    controls,
    contains(control) { return controls.includes(control); },
    querySelectorAll() { return controls; },
  };
}

function fakeDocument(areas, search = fakeControl("input", { search: "" })) {
  return {
    activeElement: null,
    areas,
    search,
    querySelector(selector) {
      if (selector === "#search") return this.search;
      return this.areas[selector] || null;
    },
  };
}

test("mutation focus restores the replacement control without stealing unrelated focus", () => {
  const original = fakeControl("input", { mod: "visible-a" });
  const before = fakeDocument({ "#grid": fakeArea([original]) });
  before.activeElement = original;
  const focus = captureMutationFocus(before);

  const replacement = fakeControl("input", { mod: "visible-a" });
  const after = fakeDocument({ "#grid": fakeArea([replacement]) });
  restoreMutationFocus(focus, after);
  assert.equal(replacement.focusCalls, 1);

  const unrelated = fakeControl("input", { search: "" });
  const outside = fakeDocument({ "#grid": fakeArea([original]) });
  outside.activeElement = unrelated;
  assert.equal(captureMutationFocus(outside), null);
});

test("mutation focus falls back to the nearest available control or search", () => {
  const first = fakeControl("button", { act: "up", id: "a" });
  const removed = fakeControl("button", { act: "disable", id: "b" });
  const last = fakeControl("button", { act: "down", id: "c" });
  const before = fakeDocument({ "#order": fakeArea([first, removed, last]) });
  before.activeElement = removed;
  const focus = captureMutationFocus(before);

  const remaining = fakeControl("button", { act: "down", id: "c" });
  const after = fakeDocument({ "#order": fakeArea([remaining]) });
  restoreMutationFocus(focus, after);
  assert.equal(remaining.focusCalls, 1);

  const noArea = fakeDocument({});
  restoreMutationFocus(focus, noArea);
  assert.equal(noArea.search.focusCalls, 1);
});

test("mutation focus includes the filtered bulk-action controls", () => {
  const original = fakeControl("button", { act: "bulkOff" });
  const before = fakeDocument({ "#bulk": fakeArea([original]) });
  before.activeElement = original;
  const focus = captureMutationFocus(before);

  const replacement = fakeControl("button", { act: "bulkOff" });
  const after = fakeDocument({ "#bulk": fakeArea([replacement]) });
  restoreMutationFocus(focus, after);
  assert.equal(replacement.focusCalls, 1);
});

test("checkbox focus does not suppress app undo and redo shortcuts", () => {
  assert.equal(isTextEditingControl({ tagName: "INPUT", type: "checkbox" }), false);
  assert.equal(isTextEditingControl({ tagName: "INPUT", type: "text" }), true);
  assert.equal(isTextEditingControl({ tagName: "TEXTAREA" }), true);
  assert.equal(isTextEditingControl({ tagName: "SELECT" }), true);
});

test("navigation : chaque destination vise une cible, Accueil n'en change pas", () => {
  assert.deepEqual(routeFor("home"), {page: "home", mode: null, title: "Accueil"});
  assert.deepEqual(routeFor("solo"), {page: "solo", mode: "solo", title: "Solo"});
  assert.deepEqual(routeFor("server"), {page: "server", mode: "server", title: "Mon serveur"});
  assert.deepEqual(routeFor("join"), {page: "join", mode: "servers", title: "Serveurs à rejoindre"});
  assert.equal(routeFor("inconnue").page, "home");
});

test("navigation : la page se déduit de la cible chargée", () => {
  assert.equal(pageForMode("solo"), "solo");
  assert.equal(pageForMode("server"), "server");
  assert.equal(pageForMode("servers"), "join");
  for (const dest of ["solo", "server", "join"]) assert.equal(pageForMode(routeFor(dest).mode), dest);
});

const plural = (n, one, many) => `${n} ${n > 1 ? many : one}`;
const verdictLine = extractFunction("verdictLine", "const plural = (n, one, many) => `${n} ${n > 1 ? many : one}`;");
const vl = f => verdictLine({state: "checked", ...f});

test("Rejoindre : le verdict tient en une ligne et suit l'ordre de gravité", () => {
  assert.deepEqual(vl({}), {tone: "ok", text: "Tu peux rejoindre"});
  assert.equal(verdictLine({state: "busy"}).text, "Vérification en cours…");
  assert.equal(verdictLine({state: "never"}).tone, "none");
  assert.equal(verdictLine({state: "offline"}).tone, "bad");
  assert.equal(vl({conn: "password", versionBad: true, install: 3}).text, "Mot de passe refusé");
  assert.equal(vl({versionBad: true, sv: "42.21", mine: "42.22.2", install: 3}).text, "Version différente : serveur 42.21, toi 42.22.2");
  assert.equal(vl({conn: "workshop", install: 3}).tone, "warn");
});

test("Rejoindre : des mods à installer ne font pas une alerte (le jeu les télécharge peut-être seul)", () => {
  assert.deepEqual(vl({install: 1}), {tone: "info", text: "1 mod à installer"});
  assert.deepEqual(vl({install: 3}), {tone: "info", text: "3 mods à installer"});
});

test("Rejoindre : sans liste de mods, on ne dit jamais « Tu peux rejoindre »", () => {
  assert.deepEqual(vl({noList: true}), {tone: "none", text: "Liste de mods inconnue"});
  assert.equal(vl({partial: true}).tone, "warn");
  assert.equal(vl({level: "warn"}).tone, "warn");   // un avertissement sans cause identifiée n'est pas masqué
});

const moveItem = extractFunction("moveItem");
test("moveItem déplace d'un rang, respecte les bornes et ignore un élément absent", () => {
  assert.deepEqual(moveItem(["a", "b", "c"], "b", -1), ["b", "a", "c"]);
  assert.deepEqual(moveItem(["a", "b", "c"], "b", 1), ["a", "c", "b"]);
  assert.deepEqual(moveItem(["a", "b", "c"], "a", -1), ["a", "b", "c"]);
  assert.deepEqual(moveItem(["a", "b", "c"], "c", 1), ["a", "b", "c"]);
  assert.deepEqual(moveItem(["a", "b"], "z", 1), ["a", "b"]);
  const src = ["a", "b"]; assert.notEqual(moveItem(src, "a", 1), src);
});

test("le résumé des changements en attente compte activés, désactivés, ordre, items gardés et maps", () => {
  const base = JSON.stringify([["a", "b", "c"], ["10"], ["Muldraugh, KY"]]);
  assert.deepEqual(summarizeChanges(base, ["a", "b", "c"], new Set(["10"]), ["Muldraugh, KY"]), []);
  assert.deepEqual(summarizeChanges(base, ["a", "b", "c", "d"], new Set(["10"]), ["Muldraugh, KY"]), ["1 activé"]);
  assert.deepEqual(summarizeChanges(base, ["a"], new Set(["10"]), ["Muldraugh, KY"]), ["2 désactivés"]);
  assert.deepEqual(summarizeChanges(base, ["c", "b", "a"], new Set(["10"]), ["Muldraugh, KY"]), ["ordre modifié"]);
  assert.deepEqual(summarizeChanges(base, ["a", "b", "c"], new Set(), ["Riverside, KY", "Muldraugh, KY"]), ["items gardés modifiés", "maps modifiées"]);
  assert.deepEqual(summarizeChanges("restored", ["a"], new Set(), []), []);
});

test("le résumé « À vérifier » ne promet rien : aucun problème détecté ou N points à voir", () => {
  assert.deepEqual(checkSummary([]), { tone: "ok", n: 0, text: "Aucun problème détecté" });
  assert.deepEqual(checkSummary([{ sev: "warn" }]), { tone: "warn", n: 1, text: "1 point à voir" });
  assert.deepEqual(checkSummary([{ sev: "warn" }, { sev: "bad" }]), { tone: "bad", n: 2, text: "2 points à voir" });
});

test("une action groupée annonce son résultat : mods changés, dépendances hors filtre, ordre, total", () => {
  assert.equal(describeBulkResult("bulkOn", ["b"], ["a"], ["a", "b"]), "1 mod activé · 2 mods actifs au total");
  assert.equal(describeBulkResult("bulkOn", ["b"], ["a"], ["a", "dep", "b"]), "2 mods activés (dont 1 dépendance hors des mods affichés) · 3 mods actifs au total");
  assert.equal(describeBulkResult("bulkOn", ["b"], ["x", "a"], ["a", "x", "b"]), "1 mod activé · ordre de chargement réorganisé · 3 mods actifs au total");
  assert.equal(describeBulkResult("bulkOff", ["a", "b"], ["a", "b", "inconnu"], ["inconnu"]), "2 mods désactivés · 1 mod actif au total");
});
