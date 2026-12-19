# USB-123 Local Dedicated Server Installation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Detect, validate, associate, and explicitly launch a local Project Zomboid dedicated-server installation for one or more local `.ini` profiles.

**Architecture:** Add a focused Rust module for Steam manifest discovery, install validation, and launch construction. Persist a profile-to-install-path mapping separately from `serverDir`, expose it through Tauri commands, then add a compact profile-scoped UI that presents candidates, status, and launch controls.

**Tech Stack:** Rust, Tauri 2 commands and dialog plugin already used by the app, serde/serde_json already in the project, inline HTML/CSS/JavaScript in `ui/index.html`.

**Spec:** `docs/superpowers/specs/2026-12-18-local-dedicated-server-install-design.md`

## Global Constraints

- The install directory is distinct from the server configuration and world-data directory under `%USERPROFILE%\Zomboid`.
- Persist a mapping from local profile name to dedicated-server installation path in `settings.json`, separate from `serverDir`.
- Only local `.ini` profiles may be associated or launched; FTP profiles are excluded.
- The Windows validation set is `StartServer64.bat`, `jre64\bin\java.exe`, the `java` runtime/classpath directory, and the `natives\win64` directory.
- Detection and validation are read-only against the install and game-data directories. Persisting or changing an association writes only the app's `settings.json`.
- Enable launch only for a valid associated installation; launch `StartServer64.bat` from its installation working directory with `-servername` and the selected local profile name. Never use `steam://run`.
- Installing, downloading, repairing, updating, or deleting server files is out of scope.

## Review Focus

- A malformed or mismatched `appmanifest_380870.acf` must not produce a trusted installation candidate; pin this in Task 1's manifest tests.
- Paths containing spaces, non-ASCII characters, duplicate Steam-library entries, and a missing manifest target must resolve without false positives; pin these in Task 1's candidate tests.
- A partial or subsequently removed linked installation must list missing markers and must not launch; pin this in Tasks 1 and 3.
- FTP, nonexistent, or unsafe profile identifiers must not be associated or launched; pin this in Task 2's profile tests and Task 3's launch-gating tests.
- Clearing or changing one profile's association must not break another profile sharing the same path or overwrite `serverDir`; pin this in Task 2's persistence tests.

---

## File Structure

- Create `src-tauri/src/server_install.rs` for manifest parsing, candidate discovery, marker validation, and a testable launch specification. Keep filesystem checks and process creation out of the UI.
- Modify `src-tauri/src/lib.rs` to register the module, expose profile-scoped commands, and store associations in `settings.json`. Preserve the existing `serverDir` semantics.
- Modify `ui/index.html` to render installation status for the current local server profile and connect candidate selection, folder browsing, unlinking, and launching to Tauri commands.
- Modify `README.md` to document the new local dedicated-server install workflow.
- Do not add a dependency; use the existing Tauri dialog plugin and Rust standard library.

## Task 1: Discover and Validate Installations

**Files:**
- Create: `src-tauri/src/server_install.rs`
- Modify: `src-tauri/src/lib.rs` (module declaration and visibility of the existing Steam-library helper only if needed)

**Interfaces:**
- Produces `InstallationValidation { valid: bool, missing: Vec<String> }`.
- Produces serializable `InstallationCandidate { path: PathBuf, valid: bool, missing: Vec<String> }` with `#[serde(rename_all = "camelCase")]`.
- Exposes `pub(crate) fn validate_installation(root: &Path) -> InstallationValidation`.
- Exposes `pub(crate) fn discover_candidates(libraries: &[PathBuf]) -> Vec<InstallationCandidate>`.
- Consumes Steam-library paths supplied by the existing `steam_libraries()` helper; tests pass explicit temporary library paths and do not read the user's registry.

- [ ] **Step 1: Add failing validation and manifest tests** in `server_install.rs`. Register the module with `mod server_install;` in `src-tauri/src/lib.rs` before running the targeted test so Cargo compiles these tests while the production functions are still missing. Use a fixture helper that creates only the named files/directories under a unique `std::env::temp_dir()` path and removes it after each test.

```rust
#[cfg(test)]
mod tests {
use super::*;
use std::fs;
use std::path::Path;

fn fixture_dir(label: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "pzmm-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn remove_fixture(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

fn write_manifest(path: &Path, app_id: &str, install_dir: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{app_id}\"\n\t\"installdir\"\t\"{install_dir}\"\n}}\n"
        ),
    )
    .unwrap();
}

fn write_complete_install(root: &Path) {
    for relative in [
        "StartServer64.bat",
        "jre64/bin/java.exe",
        "java/example.jar",
        "natives/win64/example.dll",
    ] {
        let file = root.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"fixture").unwrap();
    }
}

#[test]
fn validation_reports_each_missing_runtime_marker() {
    let root = fixture_dir("pzmm-empty-install");
    let result = validate_installation(&root);
    assert!(!result.valid);
    assert_eq!(
        result.missing,
        vec![
            "StartServer64.bat".to_string(),
            "jre64\\bin\\java.exe".to_string(),
            "java".to_string(),
            "natives\\win64".to_string()
        ]
    );
    remove_fixture(&root);
}

#[test]
fn discovery_resolves_manifest_install_dir_and_reports_validation() {
    let library = fixture_dir("Steam Bibliothèque With Spaces");
    let manifest = library.join("steamapps").join("appmanifest_380870.acf");
    write_manifest(&manifest, "380870", "Project Zomboid Dedicated Server");
    let install = library.join("steamapps/common/Project Zomboid Dedicated Server");
    write_complete_install(&install);

    let candidates = discover_candidates(&[library.clone(), library.clone()]);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, install);
    assert!(candidates[0].valid);
    remove_fixture(&library);
}

#[test]
fn malformed_or_wrong_app_manifest_is_ignored() {
    let library = fixture_dir("bad-manifest");
    let manifest = library.join("steamapps").join("appmanifest_380870.acf");
    write_manifest(&manifest, "108600", "Project Zomboid Dedicated Server");
    assert!(discover_candidates(&[library.clone()]).is_empty());
    fs::write(&manifest, "not a VDF manifest").unwrap();
    assert!(discover_candidates(&[library.clone()]).is_empty());
    remove_fixture(&library);
}

#[test]
fn discovery_does_not_modify_install_or_server_data() {
    let library = fixture_dir("read-only-detection");
    let manifest = library.join("steamapps").join("appmanifest_380870.acf");
    write_manifest(&manifest, "380870", "PZ Server");
    let install = library.join("steamapps/common/PZ Server");
    write_complete_install(&install);
    let sentinel = install.join("StartServer64.bat");
    let before = fs::read(&sentinel).unwrap();
    let data = fixture_dir("server-data");
    fs::write(data.join("sentinel.ini"), b"unchanged").unwrap();
    let data_entries_before: Vec<_> = fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    let _ = discover_candidates(&[library.clone()]);
    assert_eq!(fs::read(&sentinel).unwrap(), before);
    let data_entries_after: Vec<_> = fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(data_entries_after, data_entries_before);
    assert_eq!(fs::read(data.join("sentinel.ini")).unwrap(), b"unchanged");
    remove_fixture(&library);
    remove_fixture(&data);
}

#[test]
fn manifest_target_must_be_a_single_directory_name() {
    let library = fixture_dir("unsafe-install-dir");
    let manifest = library.join("steamapps").join("appmanifest_380870.acf");
    write_manifest(&manifest, "380870", "..\\outside");
    assert!(discover_candidates(&[library.clone()]).is_empty());
    remove_fixture(&library);
}
}
```

- [ ] **Step 2: Run the targeted tests and confirm they fail** because the module and functions do not exist yet.

Run from `src-tauri`: `cargo test --lib server_install::tests -- --nocapture`

Expected: compilation fails on the missing module/functions.

- [ ] **Step 3: Implement manifest parsing, candidate discovery, and validation.** Parse the manifest's `appid` and `installdir`; accept only app ID `380870`, require `installdir` to be a single non-empty directory name without separators or `.`/`..`, build the candidate below that library's `steamapps/common`, deduplicate case-insensitive paths, and validate all four markers from the spec. Ignore unreadable, malformed, mismatched, or missing manifests. Keep a manifest candidate with a missing target as invalid and include its missing markers. Do not write to candidate paths.

- [ ] **Step 4: Add failing cases for malformed manifest, wrong app ID, missing candidate directory, and a valid manually selected SteamCMD-style path.** A manifest with a missing target remains a candidate marked invalid with missing markers; a complete manual path validates without any manifest; a manifest alone never makes an incomplete directory valid.

```rust
#[test]
fn missing_manifest_target_is_a_candidate_with_missing_markers() {
    let library = fixture_dir("missing-steam-target");
    let manifest = library.join("steamapps").join("appmanifest_380870.acf");
    write_manifest(&manifest, "380870", "Missing Server");
    let candidates = discover_candidates(&[library.clone()]);
    assert_eq!(candidates.len(), 1);
    assert!(!candidates[0].valid);
    assert!(!candidates[0].missing.is_empty());
    remove_fixture(&library);
}

#[test]
fn complete_manual_steamcmd_path_validates_without_manifest() {
    let install = fixture_dir("manual-steamcmd-install");
    write_complete_install(&install);
    assert!(validate_installation(&install).valid);
    remove_fixture(&install);
}
```

- [ ] **Step 5: Run `cargo test --lib server_install::tests` and confirm all discovery/validation tests pass.**

- [ ] **Step 6: Commit the isolated backend unit.**

```bash
git add src-tauri/src/server_install.rs src-tauri/src/lib.rs
git commit -m "feat: discover local dedicated server installs"
```

## Task 2: Persist Profile Associations and Expose State

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Test: `src-tauri/src/lib.rs` unit tests or `src-tauri/src/server_install.rs` tests for pure settings helpers

**Interfaces:**
- Store paths under `settings.json["serverInstallPaths"][profile]`; do not change `settings.json["serverDir"]`.
- Add a pure helper to set or remove one profile entry while preserving all unrelated settings.
- Add `async fn server_install_state(app: AppHandle, profile: String) -> R<Value>` returning `{"profile": "...", "path": null|string, "state": "detected"|"invalid"|"notInstalled", "missing": [...], "candidates": [...]}`.
- Add `async fn server_install_set(app: AppHandle, profile: String, path: Option<String>) -> R<Value>` to associate, update, or clear a path.
- Add `async fn server_install_choose(app: AppHandle, profile: String) -> R<Option<Value>>` using the existing folder dialog; cancellation returns `None` and performs no write.
- Validate the profile as a local `.ini` profile before returning or mutating association data.

- [ ] **Step 1: Write failing tests** for the settings helper: preserve `serverDir`, allow two profiles to point to one path, clear only the requested profile, and leave unrelated JSON keys untouched. Add rejection tests for `ftp:...` and a profile with no matching local `.ini`.

```rust
#[test]
fn server_install_paths_are_independent_and_shared_per_profile() {
    let mut settings = json!({"serverDir":"C:/Users/test/Zomboid/Server","other":true});
    set_install_path(&mut settings, "alpha", Some("D:/PZ Dedicated".into()));
    set_install_path(&mut settings, "beta", Some("D:/PZ Dedicated".into()));
    set_install_path(&mut settings, "alpha", None);

    assert_eq!(settings["serverDir"], "C:/Users/test/Zomboid/Server");
    assert!(settings["serverInstallPaths"].get("alpha").is_none());
    assert_eq!(settings["serverInstallPaths"]["beta"], "D:/PZ Dedicated");
    assert_eq!(settings["other"], true);
}
```

- [ ] **Step 2: Run the targeted tests and verify failure** before adding the helper or commands.

Run from `src-tauri`: `cargo test --lib server_install_paths_are_independent_and_shared_per_profile`

Expected: compilation fails because the helper is not defined.

- [ ] **Step 3: Implement the settings helper and profile validation.** Only permit profiles present as local `.ini` files in `server_dir`; reject FTP profiles and any profile that fails the existing `valid_profile` check. Permit persisting a selected but invalid directory so its missing markers can be displayed and the association can be corrected.

- [ ] **Step 4: Implement the state, set, and choose Tauri commands.** Run filesystem work through the existing `blocking` helper. The choose command uses the existing dialog plugin, starts in the linked path when it exists (otherwise the current server directory), and saves only after the user picks a directory. Register all commands in `generate_handler!`.

- [ ] **Step 5: Add tests for invalid persisted paths and profile rejection; run `cargo test --lib server_install`.** Verify the state reports missing markers for an associated invalid path and clearing it does not affect a second profile.

- [ ] **Step 6: Commit the association and command layer.**

```bash
git add src-tauri/src/lib.rs
git commit -m "feat: link server installs to local profiles"
```

## Task 3: Gate and Launch the Selected Local Profile

**Files:**
- Modify: `src-tauri/src/server_install.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- Add `LaunchSpec { current_dir: PathBuf, command: OsString, args: Vec<OsString> }`, where `command` is `cmd.exe` and the arguments run the quoted `StartServer64.bat -servername "<profile>"` command.
- Add `pub(crate) fn launch_spec(root: &Path, profile: &str) -> R<LaunchSpec>`; it rejects invalid installations and profile names outside the existing safe local-profile character set before constructing a command.
- Add `async fn server_install_launch(app: AppHandle, profile: String) -> R<()>`; it independently verifies that the profile is local, the association exists, and the installation is valid before spawning.

- [ ] **Step 1: Write failing tests** showing that an invalid installation returns an error, a valid profile with spaces yields `-servername` followed by that exact profile name, and no Steam URI is present in the launch specification.

```rust
#[test]
fn launch_spec_uses_install_directory_and_exact_profile() {
    let root = complete_install_fixture("PZ Server");
    let spec = launch_spec(&root, "My Server").unwrap();
    assert_eq!(spec.current_dir, root);
    assert_eq!(spec.command, OsString::from("cmd.exe"));
    assert_eq!(spec.args[0], OsString::from("/D"));
    assert_eq!(spec.args[1], OsString::from("/S"));
    assert_eq!(spec.args[2], OsString::from("/C"));
    assert_eq!(
        spec.args[3],
        OsString::from("\"StartServer64.bat\" -servername \"My Server\"")
    );
    assert!(!spec.args.iter().any(|arg| arg.to_string_lossy().starts_with("steam://")));
    remove_fixture(&root);
}
```

- [ ] **Step 2: Run `cargo test --lib launch_spec_uses_install_directory_and_exact_profile` and confirm it fails** before implementation.

- [ ] **Step 3: Implement the launch specification and process spawn.** Run `StartServer64.bat` with `-servername <profile>` from the installation working directory. On Windows, invoke the batch file through `cmd.exe` in a new console; do not wait for the long-running server process. Keep the profile constrained to the existing safe local-profile character set and verify the corresponding `.ini` exists before spawning.

Use `/D`, `/S`, and `/C` with a command string that quotes the fixed batch filename and profile; the existing profile allowlist excludes `cmd.exe` metacharacters. Set `CREATE_NEW_CONSOLE` (`0x00000010`) through `std::os::windows::process::CommandExt::creation_flags`.

- [ ] **Step 4: Add backend launch-gating tests for FTP profiles, missing associations, invalid markers, an installation that becomes incomplete after it was linked, an unsafe profile such as `../world`, and a deleted `.ini` profile.** Keep process spawning behind a separate helper so unit tests only exercise launch construction and gating; revalidate the installation on every launch request.

- [ ] **Step 5: Run `cargo test --lib server_install` and `cargo clippy --all-targets` from `src-tauri`; confirm both pass.**

- [ ] **Step 6: Commit the guarded launch behavior.**

```bash
git add src-tauri/src/server_install.rs src-tauri/src/lib.rs
git commit -m "feat: launch validated local server profiles"
```

## Task 4: Add the Profile-Scoped Installation UI

**Files:**
- Modify: `ui/index.html`
- Validation owner: orchestrator
- Visual/interaction owner: @designer

**Interfaces:**
- On each local server profile load, call `server_install_state` and render its path, state, candidate list, and missing-marker list.
- Use `server_install_set` to link a detected candidate or clear the current association.
- Use `server_install_choose` for manual folder selection and `server_install_launch` for explicit launch.
- Hide or disable all local dedicated-server controls for `ftp:` profiles and non-server modes.

- [ ] **Step 1: Add UI rendering for `Détecté`, `Chemin invalide`, and `Serveur non installé`, with accessible status text and a visible list of missing markers for both the linked path and each incomplete Steam candidate.** Keep the app's current profile selector and `serverDir` chooser separate.

- [ ] **Step 2: Add interactions for candidate linking, manual folder selection, changing/clearing an association, and launching.** Refresh the panel after each successful association change; on picker cancellation, leave the current state intact. Disable launch unless the backend state is valid.

- [ ] **Step 3: Add concise French user-facing errors** for a missing installation, an incomplete path, a canceled folder picker, and a process-spawn failure. Do not say that the world is untouched after launch; explain that detection is read-only and launch may create normal server data.

- [ ] **Step 4: Run a Tauri development build and manually verify UI visibility across local profiles, FTP profiles, and other modes.** Confirm two profiles can show the same install, changing one does not change the other, and the panel refreshes after selection.

- [ ] **Step 5: Commit the UI integration.**

```bash
git add ui/index.html
git commit -m "feat: show local server install status"
```

## Task 5: Documentation and End-to-End Verification

**Files:**
- Modify: `README.md`
- Verify: `src-tauri/src/server_install.rs`, `src-tauri/src/lib.rs`, `ui/index.html`

**Interfaces:**
- Document how to link a detected or manually chosen install, how profiles map to an install, which Windows markers are checked, and that launching may create normal `%USERPROFILE%\Zomboid` data.

- [ ] **Step 1: Update the README's server-mode and data sections** to distinguish the server install directory from the `.ini` and world-data locations; describe the explicit launch action and the no-`steam://run` behavior.

- [ ] **Step 2: Run the complete Rust test suite and lint.**

Run from `src-tauri`:

```bash
cargo test --lib
cargo clippy --all-targets
```

Expected: both commands exit successfully; warnings are reviewed because CI does not treat warnings as errors.

- [ ] **Step 3: Run a Tauri build** from the repository root using the configured updater-signing environment described in `README.md`.

Run: `npm run build`

Expected: the Windows bundle completes without Rust, frontend, or Tauri command-registration errors.

- [ ] **Step 4: Manually verify the acceptance scenarios on Windows:** standard Steam library detection; manual SteamCMD path selection; invalid/missing-marker display; path persistence after app restart; shared association across two local profiles; no association for FTP profiles; valid profile launches with its own `-servername`; invalid profile cannot launch; detection does not change install or `%USERPROFILE%\Zomboid` files.

- [ ] **Step 5: Commit the documentation and any final test fixes.**

```bash
git add README.md src-tauri/src/server_install.rs src-tauri/src/lib.rs ui/index.html
git commit -m "docs: document local dedicated server setup"
```
