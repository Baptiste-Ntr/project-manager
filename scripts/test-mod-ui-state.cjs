const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const html = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
const match = html.match(/function getModState\([\s\S]*?\n\}/);
assert.ok(match, "ui/index.html must define getModState");
const getModState = new Function(`${match[0]}; return getModState;`)();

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
