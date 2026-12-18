# USB-129 — Combler les écarts de l’interface de gestion des mods

## Contexte

USB-129 demande une interface rapide pour choisir une cible (solo, sauvegarde ou serveur), rechercher et filtrer les mods, les activer ou désactiver, comprendre les avertissements, puis prévisualiser et appliquer les changements.

Le dépôt contient déjà l’essentiel de ce parcours dans `ui/index.html` : sélection de cible, recherche et filtres, actions groupées, analyse des dépendances, historique annuler/rétablir, compteur de modifications, aperçu avant enregistrement, vérification de l’état du processus et confirmation. Le moteur Rust fournit déjà le diff et préserve les entrées de configuration inconnues tant qu’elles ne sont pas explicitement retirées.

Le travail visé est donc une mise à niveau ciblée de l’interface existante, pas une nouvelle stack ni une réécriture du parcours.

## Objectifs

- Distinguer visuellement l’état actif, inactif, manquant et en attente d’application.
- Rendre les mods déjà activés mais absents de l’installation visibles et explicites; ne jamais les retirer silencieusement.
- Garder les actions groupées limitées aux mods installés qui correspondent à la recherche et aux filtres courants.
- Maintenir une navigation clavier compréhensible et le focus sur le contrôle pertinent après les mises à jour de la liste.
- Conserver l’aperçu, les confirmations et les garde-fous d’écriture existants.

## Hors périmètre

- Remplacer Tauri, le HTML natif ou la structure actuelle du projet.
- Modifier le format des profils, le modèle de sauvegarde ou les commandes Rust.
- Garantir la compatibilité des mods; l’interface ne fait qu’exposer les avertissements connus.
- Réorganiser sans nécessité les autres modes de l’application.

## Conception

### États des mods

L’état courant reste déterminé par la sélection `order` : un mod installé est actif s’il y figure, sinon il est inactif. L’état en attente est un indicateur séparé, calculé en comparant cette sélection avec l’instantané chargé dans `saved`. L’interface montre donc l’état courant et le fait qu’il diffère de la configuration enregistrée, sans confondre « désactivé » et « désactivation en attente ».

Un identifiant présent dans la sélection mais absent de `modIndex` est un mod manquant. Il doit être repérable dans la liste d’ordre et les problèmes, avec son identifiant et une action explicite pour le désactiver. Si l’utilisateur ne choisit pas cette action, les autres opérations et l’enregistrement conservent cet identifiant.

### Recherche et actions groupées

Les contrôles groupés agissent uniquement sur les mods installés rendus dans la grille après recherche et filtres. Les entrées manquantes ne sont pas incluses implicitement. Le résumé de l’action garde le périmètre visible et le nombre concerné explicites. L’historique existant permet toujours d’annuler ou de rétablir les changements.

Les dépendances continuent d’être activées automatiquement selon le comportement actuel. Désactiver un mod ne supprime pas automatiquement les autres mods qui en dépendent; les avertissements existants expliquent alors le problème sans promettre une compatibilité certaine.

### Clavier, focus et états d’erreur

Les contrôles de sélection conservent des noms accessibles indiquant le mod concerné et son état. Lorsqu’une action reconstruit la liste, le focus revient au contrôle correspondant si celui-ci existe encore; sinon, il va vers un emplacement de repli cohérent et visible. Les dialogues, erreurs de chargement et annonces de sauvegarde restent dans les mécanismes existants.

### Prévisualisation et application

Le flux d’enregistrement existant n’est pas modifié : vérification de l’état du processus, préparation d’un diff, dialogue de prévisualisation, confirmation, nouvelle vérification puis écriture. Les protections FTP et solo restent intactes. Les changements apportés à l’interface ne doivent pas contourner ces contrôles.

## Fichiers et interfaces

- `ui/index.html` : rendu des états, affichage des mods manquants et conservation du focus après les actions.
- Aucun changement d’API, de commande Rust, de dépendance ou de configuration de build prévu.

## Vérification

Valider dans l’application :

1. Un mod activé et un mod désactivé ont des états distincts.
2. Une activation ou désactivation non enregistrée porte aussi un indicateur d’attente; annuler/rétablir actualise cet indicateur.
3. Un mod manquant activé reste visible et conservé si l’utilisateur ne le désactive pas explicitement.
4. Les actions groupées ne concernent que les mods installés correspondant aux filtres et à la recherche; leur périmètre et leur résultat sont compréhensibles.
5. L’activation conserve le comportement de dépendances; les avertissements restent explicites.
6. La navigation clavier peut rechercher et basculer des mods, et le focus ne se perd pas après un rendu.
7. Le diff de prévisualisation reflète les changements; annuler n’écrit rien; les vérifications et confirmations existantes précèdent l’écriture.

Exécuter également `cargo test --lib` comme contrôle de non-régression du moteur Rust, même si aucune modification de celui-ci n’est prévue.

## Validation de la spec

L’approche, les règles de comportement et le périmètre de vérification ont été approuvés en conversation. Cette spec attend la relecture de l’utilisateur avant la création d’un plan d’implémentation.
