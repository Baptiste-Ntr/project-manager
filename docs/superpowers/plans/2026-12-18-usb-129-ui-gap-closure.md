# USB-129 UI Gap Closure Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close USB-129’s remaining UI gaps by making current, missing, and unapplied mod states explicit while preserving the existing Tauri workflow and write safeguards.

**Architecture:** Keep the existing single-page UI and derive state labels from the current mod list, the loaded snapshot, and the installed mod index. Render missing IDs explicitly, retain the current filtered bulk-action behavior, and restore keyboard focus after list rerenders. Do not change Rust commands or persistence.

**Tech Stack:** Tauri 2, inline HTML/CSS/JavaScript in `ui/index.html`, Node.js built-in test runner for the pure state helper, Rust unit tests.

**Spec:** `docs/superpowers/specs/2026-12-18-usb-129-ui-gap-design.md`

## Global Constraints

- Keep the existing Tauri/HTML architecture; do not replace the UI stack.
- Make changes only to the existing UI flow; do not change Rust commands, profile formats, dependencies, or build configuration.
- Keep missing enabled IDs until the user explicitly disables them.
- Limit group actions to installed mods displayed after the current search and filters.
- Expose known warnings without claiming to guarantee mod compatibility.
- Preserve the current save preview, process checks, confirmations, and FTP safeguards.

## Review Focus

1. **Loaded vs. edited membership:** toggling a mod sets its pending marker; undoing back to the loaded selection clears it.
2. **Missing IDs:** a missing enabled ID remains visible and is retained unless explicitly disabled; a missing ID removed from the current list is marked as a pending removal.
3. **Filtered bulk scope:** bulk enable/disable affects only installed mods in the displayed filtered result, never hidden or missing IDs.
4. **Rerender and keyboard focus:** focus returns to the same control after a toggle or bulk action; if that control no longer exists, focus moves to a visible logical fallback.
5. **Preview/write safety:** preview reflects staged changes; cancel writes nothing; a confirmed save still passes the existing process and remote-server checks.

---

### Task 1: Derive mod state and cover it with focused tests

**Files:**
- Modify: `ui/index.html`
- Create: `scripts/test-mod-ui-state.cjs`

**Interfaces:**
- Produces `getModState(id, currentIds, savedIds, installedIds)`, a pure helper returning `{ active, missing, pending }`. `currentIds` and `savedIds` are `Set<string>` values; `installedIds` is a `Set<string>`.
- The helper does not read or mutate app globals. Rendering code supplies the current selection, the selection parsed from `saved`, and installed IDs from `modIndex`.

- [ ] **Step 1: Add failing tests for the state helper**

Create `scripts/test-mod-ui-state.cjs`:

```js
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
```

- [ ] **Step 2: Run the tests and confirm they fail because the helper is absent**

Run from `pzmm-app`:

```powershell
node --test scripts/test-mod-ui-state.cjs
```

Expected: FAIL with `ui/index.html must define getModState`.

- [ ] **Step 3: Add the minimal pure helper to `ui/index.html`**

Add near the existing mod-state utilities:

```js
function getModState(id, currentIds, savedIds, installedIds){
  return {
    active: currentIds.has(id),
    missing: !installedIds.has(id),
    pending: currentIds.has(id) !== savedIds.has(id),
  };
}
```

- [ ] **Step 4: Run the helper tests**

Run:

```powershell
node --test scripts/test-mod-ui-state.cjs
```

Expected: all four tests PASS.

- [ ] **Step 5: Commit the helper and tests**

```powershell
git add ui/index.html scripts/test-mod-ui-state.cjs
git commit -m "test: cover pending and missing mod states"
```

### Task 2: Render distinct states and keep missing IDs explicit

**Files:**
- Modify: `ui/index.html`
- Test: `scripts/test-mod-ui-state.cjs` and the Tauri UI smoke check below

**Interfaces:**
- Consumes `getModState` from Task 1.
- Adds no new backend or persistence interface.

- [ ] **Step 1: Record the UI smoke cases before changing the rendering**

Run `npm run dev` and note current behavior for an installed active mod, an installed inactive mod, and an unapplied toggle. Do not confirm an apply/save action during this baseline pass. To test a missing ID safely, use a disposable copy of a local `.ini` in a temporary directory, add `PZMM_USB129_MISSING_TEST` to its `Mods=` line, and select that directory through the app’s server-directory chooser. Record the original server directory first so it can be restored after the test.

- [ ] **Step 2: Derive one saved-membership set for each render**

Parse the first element of the existing `saved` snapshot once per `render()` call, with an empty set as the defensive fallback:

```js
function savedModIds(){
  try{ return new Set(JSON.parse(saved)[0]); }
  catch{ return new Set(); }
}
```

Build `currentIds` from `order`, `savedIds` from `savedModIds()`, and `installedIds` from `Object.keys(modIndex)` once per `render()` call. Create `stateForMod(id)` as `id => getModState(id, currentIds, savedIds, installedIds)`. Pass `stateForMod` to `card()` and the order/detail renderers instead of rebuilding sets for every row.

- [ ] **Step 3: Render current and pending state on installed mod rows**

Update the mod rows produced by `card()` and `renderDetail()` so the active/inactive label remains visible and a distinct “En attente” marker appears only when the mod’s active membership differs from the loaded snapshot. Update each control’s accessible name or description to include the mod name and current state. Keep the existing card-level partial state for items containing several mods.

- [ ] **Step 4: Label missing enabled IDs in order and issue views**

Update `renderOrder()` and `renderIssues()` so an enabled ID without installed metadata is visibly labeled “Manquant” and its ID remains readable. Keep its explicit disable action. Do not remove missing IDs from `order`, filter them out of the save payload, or include them in installed-mod bulk operations.

- [ ] **Step 5: Re-run state tests and manually verify the display**

Run:

```powershell
node --test scripts/test-mod-ui-state.cjs
```

Then in `npm run dev`, toggle an installed mod and verify its marker changes; use undo/redo and verify it returns to the baseline state. Enable a mod with a known installed dependency and verify that dependency is enabled too; disable a required mod and verify its dependent stays selected with a warning. In the disposable test profile, verify the missing ID is visible and remains present after an unrelated toggle, then open its preview and cancel without applying. Restore the original server directory in the app and delete the temporary test directory. Never add the test ID to a real profile.

- [ ] **Step 6: Commit the rendering changes**

```powershell
git add ui/index.html
git commit -m "feat: show pending and missing mod states"
```

### Task 3: Preserve focus and confirm bulk-action boundaries

**Files:**
- Modify: `ui/index.html`
- Test: manual keyboard and filtered-action smoke checks

**Interfaces:**
- Uses the existing delegated `change`/`click` handlers and `mutate()` rerender.
- No new public interfaces.

- [ ] **Step 1: Capture a stable focus key before `mutate()` rerenders**

Before calling `render()`, record the active control’s relevant `data-*` values and its containing UI area (`#grid`, `#p-detail`, `#order`, or `#issues`). Do not retain only the soon-to-be-detached element reference.

- [ ] **Step 2: Restore focus after rendering**

After `render()`, locate the replacement control with the same key inside the same area and focus it. If the action removed that control, focus the nearest remaining control in that area; if the area no longer exists, focus `#search`. Do not steal focus when the active element was outside an interactive app control.

- [ ] **Step 3: Verify filtered bulk behavior and keyboard focus**

In `npm run dev`:

1. Filter to a subset of installed mods, focus a bulk action with Tab, and activate it with Enter or Space.
2. Confirm only the displayed installed mods changed; hidden mods and missing IDs remain unchanged.
3. Confirm focus remains on the replacement action or moves to the documented fallback if that action becomes disabled.
4. Focus an individual mod toggle, activate it with Space, and confirm focus stays on that mod after the list rerenders.
5. Use Ctrl+Z and Ctrl+Y to confirm undo/redo still work without focus loss.

- [ ] **Step 4: Commit the focus restoration**

```powershell
git add ui/index.html
git commit -m "fix: preserve keyboard focus after mod updates"
```

### Task 4: Run final regression checks

**Files:**
- Test: `scripts/test-mod-ui-state.cjs`
- Test: Rust library suite in `src-tauri`
- Verify: Tauri app via `npm run dev`

- [ ] **Step 1: Run the pure state tests**

Run from `pzmm-app`:

```powershell
node --test scripts/test-mod-ui-state.cjs
```

Expected: all state tests PASS.

- [ ] **Step 2: Run Rust regression tests**

Run from `pzmm-app/src-tauri`:

```powershell
cargo test --lib
```

Expected: all non-ignored library tests PASS; no Rust source changes are expected.

- [ ] **Step 3: Verify preview and write-safety without applying test data**

In the Tauri app, stage a harmless mod toggle and open the save preview. Verify the additions/removals are listed, cancel, and confirm the loaded configuration remains unchanged. Verify the existing “server running” or FTP confirmation behavior only if a safe local test target is available; do not write to a production or remote profile for this check.

- [ ] **Step 4: Check the final diff**

Run from `pzmm-app`:

```powershell
git status --short
git diff --check
```

Expected: no whitespace errors; only the planned UI/test changes remain.
