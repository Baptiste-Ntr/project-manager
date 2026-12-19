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

