# Project Manager (app Windows)

Gestionnaire de mods Project Zomboid : moteur en Rust (Tauri 2) et interface HTML (`ui/index.html`) affichée par WebView2.

## Navigation
Barre latérale à quatre destinations (**Accueil**, **Solo**, **Mon serveur**, **Rejoindre**) et **Aide** et **Réglages** en pied (mise à jour, dossier des serveurs). Le header ne garde que le titre de la page et la cible courante (un menu permet de changer de partie ou de serveur), la pastille « Serveur en marche » quand un serveur lancé par l'app tourne, et **Jouer**. Recherche, historique, **Outils de liste** (listes enregistrées, collection Steam, versions précédentes, export, et en solo **Nouvelle partie avec cette liste** : copie la liste affichée dans la liste par défaut du menu Mods puis lance le jeu, qui ne peut pas être ouvert directement sur la création de partie) et **Enregistrer** sont dans la barre de la page d'édition. Sous 1100 px, le panneau Ordre / Problèmes / Conflits / Maps devient un tiroir.

**Accueil et premier lancement.** L'Accueil affiche trois cartes (Jouer en solo, Héberger un serveur, Rejoindre un serveur) pilotées par la détection de l'environnement (`detect_env`) et un bloc « Ce que l'app a trouvé » (Steam, jeu, mods du Workshop, serveur dédié, serveurs sur ce PC). Il s'ouvre tout seul au tout premier lancement (aucune préférence mémorisée) et tant que Steam, le jeu ou son premier lancement manquent : l'état vide propose alors l'action utile (réessayer, installer Steam, ouvrir la page du jeu, lancer le jeu une fois) et la détection se refait toute seule au retour dans l'app. Les écrans qui n'arrivent pas à charger (éditeur, Rejoindre) reprennent ces textes au lieu d'un message système, et « aucun mod installé » propose le Workshop Steam. Ensuite, l'app démarre sur la dernière page utilisée.

**Assistant de premier lancement.** Au tout premier lancement (aucun réglage local), un assistant plein écran en 3 étapes avec barre de progression : *Bienvenue* (ce que fait l'app, ce qu'elle ne touche pas), *Détection* (Steam, jeu, dossier Zomboid, mods, serveur dédié, chaque ligne en « trouvé » ou « à vérifier ») et *Tout est prêt* (jouer en solo, héberger, rejoindre : rien d'obligatoire). Si la détection se trompe, « Changer » / « Choisir… » ouvre un sélecteur de dossier pour Steam (il doit contenir `steam.exe` ou `steamapps`) ou pour Zomboid (il doit contenir `Saves`, `Server`, `mods`, etc.) ; un dossier qui ne ressemble pas à ce qu'on attend est refusé. Les choix sont retenus dans `steamDir` / `zomboidDir` (`settings.json`, module `paths.rs`) et « Revenir à la détection automatique » les oublie. Réglages > « Relancer l'assistant » rouvre l'étape Détection. Commandes : `env_choose_path`, `env_reset_path`.

**Aide et clavier.** `F1` (ou « Aide » dans la barre latérale) ouvre une aide intégrée : premiers pas, raccourcis, glossaire. Aucun lien externe n'y figure (la liste blanche de `open_url` ne change pas). Raccourcis : `Ctrl+S`, `Ctrl+Z` / `Ctrl+Y`, `Ctrl+F` (chercher un mod), `/` (seulement quand le focus est dans la grille ou le panneau Ordre), `Alt+↑` / `Alt+↓` pour déplacer une ligne de l'ordre ou des maps (les maps ont aussi des boutons ↑ ↓), flèches / Début / Fin dans les menus, `Échap` pour fermer. Les erreurs sont annoncées aux lecteurs d'écran.

## Destinations
- **Mon serveur** : édite `Mods=`, `WorkshopItems=` et `Map=` d'un .ini de `Zomboid\Server`, ou la copie locale d'un .ini distant récupéré par FTP (envoyée au serveur à l'enregistrement).
- **Solo** : édite `Zomboid\mods\default.txt` (liste du menu Mods) ou le `mods.txt` d'une partie existante.
- **Rejoindre** (écran « Serveurs à rejoindre ») : liste de serveurs (IP + port). L'app interroge chaque serveur (protocole Steam A2S, avec recherche du port de requête via l'API Steam) et compare sa liste de mods et sa version à ce qui est installé ici. Chaque serveur affiche **un verdict en une ligne** (« Tu peux rejoindre », « 3 mods à installer », « Version différente… », « Mot de passe refusé »…), le détail de la vérification est replié et « Rejoindre » reste le bouton principal. Des mods à installer ne sont pas présentés comme une alerte : le jeu peut peut-être les télécharger seul à la connexion (non vérifié sur un vrai serveur), l'app conseille simplement de s'abonner avant. Les options techniques (infos brutes du serveur, liste collée à la main, port, accès FTP) sont sous « Avancé » ou dans le menu ⋯. Le jeu ne publie qu'un extrait de la liste (≈120 caractères, avec le total dans `modCount`) : pour la liste complète, « Lire la dernière connexion » lit le journal du jeu (`Zomboid\Logs\<date>_DebugLog.txt`, horodaté et complet ; `console.txt` n'en garde que la fin), sinon .ini par FTP, ou liste collée à la main.
  - Le bouton **Rejoindre** d'un serveur lance le jeu via Steam avec `+connect ip:port` et retient le serveur et l'heure (`join.json`). Au retour sur l'app (focus de la fenêtre), la tentative faite après le clic est attribuée à ce serveur : liste complète des mods, et cause d'un échec.
  - **Diagnostic de connexion** (`solo::parse_attempt`) : mot de passe refusé (`InvalidServerPassword`), refus du serveur (`ReceiveAccessDenied: …`), item de version différente du serveur (`CheckItemState -> Fail`), téléchargement Steam raté (`onItemNotDownloaded … result=N`), dépendances introuvables.
  - **Mods mis à jour** : les items du serveur mis à jour sur Steam depuis la dernière connexion réussie (ou ces 48 h) sont signalés, car le serveur refuse tant qu'il n'a pas redémarré.

Pour chaque mod, l'app choisit le dossier de version comme le jeu (`common` + le plus haut dossier `42.x` ≤ version du jeu, lue dans `Zomboid\version.txt`) et signale les mods trop récents ou au format Build 41.

## Serveur dédié local

Dans **Mon serveur**, ouvre un profil `.ini` local : la page s'ouvre sur une **carte d'état** (lampe, verbe, un seul bouton principal) puis sur ta liste de mods. La carte détecte les installations dans les bibliothèques Steam et permet aussi de choisir manuellement le dossier d'installation. Le manifeste Steam (app 380870) sert à repérer un candidat, mais l'app vérifie également les fichiers requis, dont `StartServer64.bat` et le runtime Java ; un chemin invalide reste modifiable et affiche les marqueurs manquants.

L'association entre un profil local et le dossier du serveur est enregistrée dans les réglages de l'application. Plusieurs profils peuvent ainsi partager la même installation. Cette association est distincte de `serverDir` (le dossier des fichiers `.ini`) et des données de jeu dans `%USERPROFILE%\Zomboid`.

La détection et la validation sont en lecture seule. Seul le bouton **Démarrer mon serveur** (ou l'action **Tester sans toucher à ma partie — monde vide**, dans « Détails ») démarre explicitement le serveur. Un profil FTP, un profil non local ou une installation incomplète ne peut pas être lancé depuis l'app.

### La carte d'état de « Mon serveur »
- **Un verbe, un bouton principal** : *Non installé* (« Installer le serveur », ou « Mettre en place » si Steam a trouvé une installation complète), *Installation incomplète* (« Compléter l'installation »), *Prêt* (« Démarrer mon serveur »), *Démarrage…*, *Une réponse est attendue* (mot de passe administrateur), *En marche* (« Arrêter le serveur »), *Arrêt en cours…*, *Arrêté* et *Le serveur n'a pas démarré* / *s'est arrêté* (« Réessayer », « Voir le journal »). Le bouton « Arrêter le serveur » n'apparaît que lorsque le serveur est en marche (pas pendant le démarrage).
- **« Démarrer mon serveur » lance ta vraie partie** (mode réel). Tant qu'aucun monde n'est détecté dans `Zomboid\Saves\Multiplayer\<profil>`, l'app demande confirmation (le serveur peut créer ou mettre à jour des fichiers dans `Zomboid`). Des modifications de mods non enregistrées sont signalées : le serveur démarre avec la liste enregistrée.
- **Démarrage lent** : trois étapes (lancement, chargement des mods et du monde, en marche) et une barre de durée estimée (environ 80 s, plafonnée à 95 %). Au-delà de 150 s, un message prévient que c'est plus long que d'habitude et renvoie au journal ; l'app n'affiche « En marche » qu'au marqueur `*** SERVER STARTED ****`.
- **Mot de passe administrateur** : quand le serveur l'attend, le champ s'affiche dans la carte et prend le focus (« Afficher », « Générer », « Envoyer au serveur »).
- **Adresse à partager** (serveur en marche) : adresse du PC sur le réseau local et `127.0.0.1`, avec « Copier », les ports UDP lus du `.ini` (16261 et 16262 par défaut) et le rappel que `127.0.0.1` et l'adresse du réseau maison ne marchent que chez toi. L'app ne cherche pas ton adresse IP publique (aucune requête externe).
- **« Détails »** (replié, état mémorisé ; s'ouvre tout seul en cas de problème) : dossier du serveur, mémoire, **test sur un monde vide** (dossier séparé, mot de passe administrateur jetable masqué), ports, serveurs trouvés par Steam, installation ou mise à jour via SteamCMD, et le journal avec son résumé (avertissements, erreurs), un filtre « Avertissements et erreurs » et « Copier le journal ».

### Démarrer le serveur et lire ses journaux
- **Lancement direct** : l'app lance le Java de l'installation (`jre64\bin\java.exe`) avec la classe, le classpath et les arguments de `ProjectZomboid64.json`, le nom du profil (`-servername`) et une mémoire validée (1 024 à 65 536 Mo). Elle n'utilise ni Steam ni `StartServer64.bat`, et ne passe par aucun interpréteur de commandes.
- **Deux modes** : **ma vraie partie** (par défaut, bouton principal) utilise les fichiers habituels dans Zomboid ; le **test sur un monde vide** (action « Tester sans toucher à ma partie — monde vide » dans « Détails ») utilise un `-cachedir` dédié (par défaut `…\fr.pzmodmanager.app\server-trials\<profil>`) et ne touche jamais au dossier Zomboid réel ; le dossier est refusé s'il est relatif, contient `..`, est une racine, recouvre `Zomboid`, ou n'est pas vide sans avoir été créé par un essai. Les mods de ta liste ne sont pas copiés dans ce monde de test.
- **État et journaux** : démarrage, en cours (marqueur `*** SERVER STARTED ****`), arrêté ou échec (avec le code de sortie). stdout et stderr sont lus en continu, sans bloquer l'interface, par lots d'environ 150 ms. L'app garde au plus 2 000 lignes de 4 000 octets, et l'interface n'affiche chaque ligne que comme du texte.
- **Premier démarrage** : le serveur demande un mot de passe administrateur sur son entrée standard. Dans un test, l'app en génère un jetable (masqué dans « Détails », avec « Afficher » et « Copier ») ; pour ta vraie partie, la carte affiche un champ de saisie. Le mot de passe n'est jamais journalisé.
- **Une seule instance** : l'app refuse de démarrer si elle gère déjà un serveur, si un processus serveur Project Zomboid tourne déjà (Steam, terminal, autre instance) ou si les ports UDP (`DefaultPort`, `UDPPort`) ou RCON du profil sont occupés. Elle refuse aussi si elle ne peut pas vérifier les processus.
- **Fermeture de l'app** : le serveur appartient à l'app tant qu'elle tourne (elle tient ses tubes stdin/stdout/stderr), mais l'app ne l'arrête jamais de force et n'utilise aucun Job Object. Si tu fermes l'app (ou lances la mise à jour) alors qu'il tourne, elle te demande de choisir entre rester et quitter en laissant le serveur actif ; il continue alors de tourner, sans journaux dans l'app ni commande possible. 
- **Arrêt propre** : « Arrêter le serveur » demande confirmation, envoie `save` puis `quit` sur stdin et passe en *Arrêt en cours…*. L'app n'affiche *Arrêté* qu'une fois le processus réellement terminé (code 0 ; sinon l'état est signalé comme anormal). Après 2 minutes sans fin, l'app propose une marche manuelle (attendre, fermer la fenêtre du serveur, ou terminer `java.exe` au gestionnaire des tâches, avec le risque de perdre la sauvegarde) mais ne force jamais l'arrêt. L'app ne peut pas prévenir les joueurs à l'avance : aucun canal d'annonce n'a été validé.

Comportements observés sur un serveur et un monde jetables (Build 42, Windows) : `-cachedir` déplace entièrement `Server`, `Saves` et `Logs` (le dossier Zomboid réel reste intact) ; `save` puis `quit` envoyés sur stdin sauvegardent le monde et terminent le processus avec le code 0 ; le démarrage complet prend environ 80 s avec les mods de base ; un serveur lancé sans Job Object survit à la fermeture de son parent, même quand ses tubes sont fermés.

### Installer ou mettre à jour le serveur avec SteamCMD

Le même écran (« Installer le serveur » quand rien n'est installé, sinon « Détails ») permet d'installer le serveur dédié (app 380870) ou de le mettre à jour avec **SteamCMD**, en connexion **anonyme** : l'app ne demande ni ne stocke aucun compte ni mot de passe Steam. Tu choisis le dossier d'installation (vide, ou une installation existante) ; il doit rester séparé du jeu Project Zomboid (client), des données de sauvegarde (`%USERPROFILE%\Zomboid`) et de SteamCMD lui-même. Les chemins avec espaces ou caractères accentués sont acceptés.

- **Branche** : `public` par défaut ; « Lister les branches » interroge Steam à l'exécution (aujourd'hui `public` et `pre-release`). Changer de branche sur une installation existante demande une confirmation (un changement build 41 ↔ 42 peut rendre les mondes incompatibles : sauvegarde-les avant).
- **Valider les fichiers** compare tous les fichiers à ceux de Steam et restaure ceux qui ont été modifiés : tes réglages dans `ProjectZomboid64.json` (mémoire, `-Xmx`) ou `StartServer64.bat` sont alors annulés. Les mondes et les `.ini` ne sont pas touchés.
- **Refus** si un serveur local tourne (ou si la détection est incertaine), si une autre opération SteamCMD est en cours, et le lancement du serveur est refusé pendant une installation. L'app n'arrête jamais un processus pour forcer l'opération.
- **Résultat** : un succès n'est annoncé que si SteamCMD rend le code 0, que le manifeste `appmanifest_380870.acf` indique « complètement installé » (build affiché) et que les fichiers du serveur sont présents. Sinon l'opération est en échec, avec le code retour et la ligne `ERROR!` de SteamCMD.
- **Progression** : hors console, SteamCMD ne vide sa sortie qu'à la fin ; l'app affiche donc le chronomètre, la taille déjà présente sur le disque et, quand elle arrive, la progression. Premier téléchargement : environ 2 Go (7 Go sur disque).
- SteamCMD est téléchargé (`steamcmd.zip`, extrait avec `tar.exe` de Windows) dans `steamcmd\` du dossier de données de l'app, ou dans `%PROGRAMDATA%\ProjectManager\steamcmd` si ce chemin contient des caractères non ASCII (SteamCMD ne démarre pas depuis un tel chemin). Son premier lancement se met à jour tout seul (code 7) : l'app le gère avant toute installation.

À l'installation, l'app associe le dossier au profil, comme un choix manuel. La détection reconnaît le dossier `natives` du build 42 (DLL directement dans `natives\`) comme l'ancien `natives\win64`.

## Structure
- `ui/index.html` : toute l'interface (pas de bundler).
- `src-tauri/src/lib.rs` : le moteur (lecture du workshop et des mod.info, .ini serveur, API Steam publique, conflits, presets, sauvegardes, serveurs).
- `src-tauri/src/solo.rs` : fichiers de mods du solo (format exact conservé, fins de ligne CRLF).
- `src-tauri/src/a2s.rs` : requêtes A2S_INFO / A2S_RULES (challenge, réponses en plusieurs paquets).
- `src-tauri/src/env_detect.rs` : commande `detect_env` (lecture seule), JSON décrivant Steam, le jeu, le dossier `Zomboid`, les mods du Workshop, le serveur dédié et les profils `.ini`, pour les états de premier lancement.
- `src-tauri/src/server_install.rs` / `steamcmd.rs` : détection de l'installation du serveur dédié ; installation et mise à jour via SteamCMD (anonyme).
- `src-tauri/src/ftp.rs` : FTP / FTPS (TLS explicite), envoi via fichier temporaire puis renommage, mot de passe chiffré par DPAPI.
- `src-tauri/tauri.conf.json` : fenêtre, installateur NSIS (installation par utilisateur, sans droits admin).

## Compiler
Il faut Rust (stable, MSVC), Node.js et les Build Tools Visual Studio (C++). Depuis ce dossier :

```powershell
npm install
$env:CARGO_TARGET_DIR = "C:\pzt"   # chemin court : évite les erreurs de chemins trop longs sous Windows
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content "$HOME\.tauri\project-manager.key" -Raw   # signe la mise à jour
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""
npx tauri build
```

Résultat : `C:\pzt\release\bundle\nsis\Project Manager_<version>_x64-setup.exe` (installateur) et `C:\pzt\release\project-manager.exe` (portable).

Pour développer : `npx tauri dev`.

## Contribuer
Les issues sont sur [GitHub Issues](https://github.com/Baptiste-Ntr/pz-project-manager/issues). Une branche et une PR par issue (`Closes #N`), fusion en squash, titre de PR au format Conventional Commits. `main` est protégé (PR + CI verte). Les règles complètes, pour humains et agents, sont dans [`AGENTS.md`](AGENTS.md).

## CI / Releases (GitHub Actions)
- `.github/workflows/ci.yml` (job `ci`) : à chaque push sur `main` et chaque pull request, clippy, `cargo test --lib` et `npm run test:ui` sous Windows. C'est le check exigé pour fusionner.
- `.github/workflows/release.yml` : à chaque tag `vX.Y.Z`, compile l'app, signe la mise à jour, crée la Release **en brouillon** dans ce dépôt, y joint l'installateur NSIS, `.sig`, `latest.json`, l'exe portable et `SHA256SUMS.txt`, contrôle le tout, puis la publie. Rien n'est public tant que les contrôles n'ont pas passé. Les notes de version viennent des PR fusionnées (catégories : `.github/release.yml`).
- Lancé à la main (Actions > Release > Run workflow), il fait une répétition : compile et signe, sans rien publier. À faire après toute modification du workflow ou de la clé.
- Un seul secret du dépôt : `TAURI_SIGNING_PRIVATE_KEY` (contenu du fichier de la clé privée : `gh secret set TAURI_SIGNING_PRIVATE_KEY < "$HOME\.tauri\project-manager.key"`). Pas d'autre dépôt, pas de token.

### Publier une version
```powershell
.\scripts\release.ps1 1.4.0         # branche release/v1.4.0, version mise à jour, PR ouverte
# ... CI verte, fusionner la PR (squash) sur GitHub, puis :
.\scripts\release.ps1 1.4.0 -Tag     # tag v1.4.0 sur main -> le workflow Release publie
gh run watch
```
La version vit dans `src-tauri/Cargo.toml` (source de vérité, `tauri.conf.json` n'en a pas) et `package.json`. Le workflow échoue si le tag ne correspond pas. Si un tag a échoué : `gh release delete vX.Y.Z --cleanup-tag`, corriger, retaguer.

### Mise à jour automatique
Au lancement, la version **installée** lit `latest.json` de la dernière Release de ce dépôt, télécharge la nouvelle version en arrière-plan et l'installe (petite fenêtre de progression, puis redémarrage). Si rien n'est en cours, elle s'installe toute seule. Pendant le premier lancement (Accueil de bienvenue, Steam ou jeu introuvables), avec des modifications non enregistrées ou un serveur lancé par l'app, elle ne s'installe pas d'elle-même : un message non modal en haut de la fenêtre propose « Redémarrer pour l'installer » ou « Plus tard ». L'exe portable et `npx tauri dev` ne se mettent pas à jour. Code : `fetch_update` / `update_install` dans `lib.rs`, `onUpdateReady` dans `ui/index.html`.

Clé de signature : fichier `project-manager.key` dans `~/.tauri/` (privée, hors du dépôt), clé publique dans `tauri.conf.json` > `plugins.updater.pubkey`. **Sauvegarde la clé privée** (gestionnaire de mots de passe) : sans elle, ou si elle change, les apps installées refuseront toute nouvelle mise à jour et il faudra les réinstaller à la main.

## Diagnostic
Avec une version debug (qui a une console) :
- `project-manager.exe --dump-state servertest` : état du mode Serveur, en JSON.
- `project-manager.exe --dump-solo [cible]` : état du mode Solo.
- `project-manager.exe --query 1.2.3.4:16261` : interroge un serveur et affiche la réponse brute.
- `project-manager.exe --detect-env` : environnement détecté (Steam, jeu, dossier Zomboid, mods du Workshop, serveur dédié, profils `.ini`), en JSON. C'est la même réponse que la commande Tauri `detect_env`, en lecture seule ; un état inconnu vaut `null` avec une `reason` en français.
- `project-manager.exe --last-connection` : dernière tentative de connexion lue dans les journaux du jeu (mods, items, diagnostic, heure).

Tests : `cargo test --lib` et `npm run test:ui` (le test FTP réel est ignoré par défaut : `cargo test -- --ignored` avec un serveur FTP local sur 2121 et FTPS sur 2990, utilisateur `pz`).

## Données
Presets, cache Steam, réglages, serveurs (`servers.json`) et copies locales des .ini distants (`remote\`) : `%APPDATA%\fr.pzmodmanager.app`.
Sauvegardes des .ini : `Zomboid\Server\pzmm_backups` (pour un serveur FTP, la version distante est aussi sauvegardée avant chaque envoi). Sauvegardes du solo : `Zomboid\pzmm_backups\solo`.

## Distribution
L'exe n'est pas signé : Windows SmartScreen affiche « Windows a protégé votre ordinateur » au premier lancement (Informations complémentaires → Exécuter quand même). Seul un certificat de signature de code supprime ce message.

## Licence
MIT : voir [`LICENSE`](LICENSE).
