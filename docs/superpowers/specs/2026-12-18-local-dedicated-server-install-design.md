# USB-123: Local Dedicated Server Installation

## Goal

Let a user find, validate, associate, and explicitly launch a locally installed Project Zomboid Dedicated Server for one or more local server `.ini` profiles.

The install directory is distinct from the server configuration and world-data directory under `%USERPROFILE%\Zomboid`. Detecting or validating an installation must not change Project Zomboid files or worlds.

## Current state

- `AppState::server_dir()` resolves the directory containing local server `.ini` files, defaulting to `%USERPROFILE%\Zomboid\Server`; it is configurable through `settings.json` as `serverDir`.
- `build_state()` lists local `.ini` profiles from that directory. The profile name is the `.ini` filename without its extension.
- Steam library paths are already found by `steam_root()` and `steam_libraries()` in `src-tauri/src/lib.rs`.
- The app has no local dedicated-server launch action. Its existing `steam://` links launch the game, not the dedicated server.

## Chosen architecture

Persist a mapping from local profile name to dedicated-server installation path in `settings.json`, separate from `serverDir`. A path may be associated with multiple profiles. Keep this small mapping rather than adding a separate installation registry.

Only local `.ini` profiles may be associated or launched; FTP profiles are excluded. Existing `serverDir` behavior and profile discovery remain unchanged.

## Discovery and validation

1. Enumerate the Steam libraries already known to the app.
2. Read `steamapps/appmanifest_380870.acf` in each library as a candidate-install hint. Resolve the candidate from that library and the manifest's install directory.
3. Validate candidate and manually chosen paths by checking the dedicated-server launch/runtime markers, not by trusting the manifest alone. The Windows validation set is:
   - `StartServer64.bat`
   - `jre64\bin\java.exe`
   - the `java` runtime/classpath directory
   - the `natives\win64` directory
4. Report missing items when a selected path is incomplete. A manually selected SteamCMD installation is valid if its files pass the same checks, even with no app manifest.
5. Detection and validation are read-only against the install and game-data directories. Persisting or changing an association writes only the app's `settings.json`.

The manifest ID is 380870. The PZwiki dedicated-server and startup-parameter pages describe the Windows `StartServer64` batch file, bundled Java runtime, working-directory assumptions, `-servername`, and the separate `%USERPROFILE%\Zomboid` data location. Those pages may lag the current game build, so file validation is based on runtime markers rather than a hard-coded full depot inventory.

## User flow

- In local server-profile mode, show a compact installation section for the active profile with its state and associated path.
- Offer Steam-discovered candidate paths and a folder picker. The user explicitly selects a candidate to associate it with the current profile; selecting another profile can associate the same installation.
- Allow the association to be changed or cleared. Keep an invalid selected path visible and editable so the user can correct it.
- Show one of three states: **Détecté** (valid associated installation), **Chemin invalide** (associated path is missing or incomplete, with missing markers listed), or **Serveur non installé** (no valid associated installation).
- Enable **Lancer** only for a valid associated installation. Launch `StartServer64.bat` from its installation working directory with `-servername` and the selected local profile name. Never use `steam://run`.
- Make clear that launching is an explicit action and may create or update normal server configuration/world data. Detection alone must not do so.

## Data flow and errors

- The backend returns candidate installations and the active profile's validation result; the UI presents the state and missing-marker list.
- Cancelling the folder picker leaves the association unchanged.
- An invalid selected path remains persisted and can be changed; it cannot be launched.
- Launch errors are returned to the UI with actionable context. A missing or invalid association is rejected by the backend as well as disabled in the UI.
- Path association is keyed by local profile name, not by installation. This permits many profiles to share an install while preserving the distinction between installation and per-profile game data.

## Testing and verification

Automated Rust tests cover:

- Steam library manifest candidate resolution, including a manifest whose target directory is missing.
- Validation of complete and incomplete installations and the missing-marker list.
- Persistence being separate from `serverDir`, multiple profiles pointing to one path, and invalid-path editing semantics.
- Backend launch gating and construction of the selected profile's `-servername` arguments without starting a process in tests.
- Detection/validation leaving an installation fixture and its separate server-data fixture unchanged.

Manual Windows verification covers:

- A standard Steam-library installation and a manually selected SteamCMD installation.
- Missing/incomplete installation status and missing-marker display.
- Associating one installation with two profiles, changing one association, and confirming the other remains linked.
- Launching two local profiles and confirming the requested profile name is passed to the server script.
- Confirming detection/validation do not modify `%USERPROFILE%\Zomboid`; launching is tested separately because the server may create its normal data files.

Final project checks: `cargo test --lib`, Clippy, and a Tauri build.

## Out of scope

- Installing, downloading, repairing, updating, or deleting server files.
- Managing multiple installations as named entities beyond their paths in profile associations.
- Launching FTP profiles or launching the dedicated server through Steam.
- Modifying server worlds or configuration as part of detection.

## References

- [Project Zomboid Dedicated Server (PZwiki)](https://pzwiki.net/wiki/Dedicated_server/en)
- [Startup parameters (PZwiki)](https://pzwiki.net/wiki/Startup_parameters)
- [SteamDB app configuration, app 380870](https://steamdb.info/app/380870/config/)
