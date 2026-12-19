# Sécurité

Seule la dernière version publiée est maintenue.

Pour signaler une vulnérabilité, utilise le signalement privé de GitHub (onglet **Security** > **Report a vulnerability**) plutôt qu'une issue publique. Réponse sous quelques jours.

## Sécurité de l'interface (webview)

L'interface affiche des contenus qui ne sont pas contrôlés par l'application (noms et descriptions de mods, données Steam, réponses de serveurs, listings FTP, journaux). Pour qu'ils restent inertes :

- **CSP** (`src-tauri/tauri.conf.json`) : pas d'exécution inline (`script-src 'self'`, nonces/hashes ajoutés par Tauri), pas d'`eval`, pas d'objet ni d'iframe, `connect-src` limité à l'IPC Tauri. Les images viennent de l'application, des posters locaux (`poster.localhost`) et de `https:`.
- **Permissions Tauri** (`src-tauri/capabilities/default.json`) : uniquement l'écoute d'événements et la destruction de la fenêtre (confirmation de fermeture). Les plugins (ouverture de liens, dialogues, mise à jour) ne sont appelables que depuis le moteur Rust ; `open_url` n'accepte que `steam://` et les pages Steam.
- **Règle de rendu** (`ui/index.html`) : le texte externe passe par `esc()` ou `textContent`, les URL par `safeUrl()` / `imgStyle()`, aucun attribut `on*=` (les actions passent par `data-act`). Les lignes de journal doivent être ajoutées avec `appendLogLine()` (nœud texte, bornées en nombre et en longueur).
- `npm run test:ui` vérifie ces points (contenu HTML/JavaScript factice, configuration CSP et permissions).
