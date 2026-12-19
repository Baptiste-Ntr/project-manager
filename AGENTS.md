# Project Manager : gestionnaire de mods Project Zomboid (Windows)

App Tauri 2 : moteur en Rust (`src-tauri/src/`), interface dans un seul fichier `ui/index.html` (pas de bundler, pas de framework). Windows uniquement (winreg, DPAPI, WebView2). Détails fonctionnels et structure : `README.md`.

## Commandes
Depuis la racine du dépôt (le chemin contient des espaces : toujours le mettre entre guillemets).

| Tâche | Commande |
|---|---|
| Lancer l'app en dev | `npx tauri dev` |
| Vérifier la compilation | `cargo check --manifest-path src-tauri/Cargo.toml` |
| Lints | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets` |
| Tests Rust | `cargo test --manifest-path src-tauri/Cargo.toml --lib` (un seul : ajouter son nom) |
| Tests de l'interface | `npm run test:ui` |
| Build local signé | voir « Compiler » dans `README.md` |

Définir `CARGO_TARGET_DIR=C:\pzt` (chemin court) évite les erreurs de chemins trop longs sous Windows. Ce que vérifie la CI : clippy, `cargo test --lib`, `npm run test:ui`.

## Conventions de code
- Interface : tout reste dans `ui/index.html`. N'ajoute ni bundler ni dépendance front sans accord.
- Les écritures de config (solo, serveur) sont gardées par la détection de processus (`runtime.rs`) : ne contourne pas ce garde-fou.
- Nouvelle dépendance Rust ou npm : demande d'abord.
- Textes de l'app, commentaires et docs en français.

## Issues et docs
- Les issues vivent dans **GitHub Issues** (plus de Linear). Labels : type (`feat`, `fix`, `improvement`, `tech`, `ui`, `decision`), priorité (`priority:*`), phase (`phase:*`). `gh issue list`, `gh issue view N`, `gh issue create`.
- Le dépôt est public : écris issues et PR comme si tout le monde les lisait (pas de secret, pas de chemin perso).
- `docs/` (specs, plans de travail) est **local et non versionné** (dans `.gitignore`). Ne l'ajoute pas à git ; ce qui doit rester doit aller dans le README ou dans l'issue.

## Git
- On ne pousse **jamais** sur `main` (ruleset GitHub + hook local). Une branche par issue, une PR, fusion en **squash**.
- Branche : `<type>/<n°-issue>-slug`, ex. `feat/12-demarrer-serveur-local` (`feat`, `fix`, `chore`, `docs`, `refactor`, `test`).
- Titre de PR = message de commit final, au format Conventional Commits : `feat(ui): afficher les mods manquants`. Le corps contient `Closes #N` : la fusion ferme l'issue.
- Worktrees (agents en parallèle) : uniquement dans `.worktrees/` (ignoré par git) : `git worktree add .worktrees/12-slug -b feat/12-slug origin/main`. Nettoyage après fusion : `git worktree remove .worktrees/12-slug`.

## Release
Process complet dans `README.md`. En deux temps : `.\scripts\release.ps1 X.Y.Z` (PR de version) puis, la PR fusionnée, `.\scripts\release.ps1 X.Y.Z -Tag`. Ne touche pas à `.github/workflows/release.yml`, à la clé de signature ni à `plugins.updater` de `tauri.conf.json` sans accord : une erreur casse la mise à jour automatique des apps installées. La version vit dans `src-tauri/Cargo.toml` et `package.json`, jamais dans `tauri.conf.json`.

## Terminé, c'est quand
Clippy sans nouvel avertissement, tests Rust et `npm run test:ui` verts, essai dans l'app (`npx tauri dev`) si l'interface ou le moteur change, issue liée par `Closes #N`, README à jour si le comportement visible change.
