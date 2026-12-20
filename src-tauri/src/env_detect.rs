//! Détection de l'environnement du joueur (commande `detect_env`, flag `--detect-env`).
//! Lecture seule : aucun dossier créé, aucun fichier écrit. Chaque champ peut être inconnu
//! (`null`) avec une raison courte en français, sans jamais faire échouer l'ensemble.

use crate::server_install;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const GAME_APP_ID: &str = "108600";

/// Entrées de la détection, passées explicitement pour pouvoir tester sur des dossiers temporaires.
pub(crate) struct EnvInputs {
    pub steam_root: Option<PathBuf>,
    /// Bibliothèques Steam (la racine de Steam comprise), vide si Steam est introuvable.
    pub libraries: Vec<PathBuf>,
    /// Dossier `Zomboid` du joueur (`%USERPROFILE%\Zomboid`).
    pub zomboid: PathBuf,
    /// Dossier des profils `.ini` du serveur (réglage `serverDir` ou `Zomboid\Server`).
    pub server_dir: PathBuf,
    /// Profils retournés par `list_profiles` (les entrées `ftp:` sont ignorées ici).
    pub profiles: Vec<String>,
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn steam_part(i: &EnvInputs) -> Value {
    match &i.steam_root {
        Some(root) => json!({
            "found": true,
            "path": path_str(root),
            "libraries": i.libraries.iter().map(|l| path_str(l)).collect::<Vec<_>>(),
            "reason": Value::Null,
        }),
        None => json!({
            "found": false,
            "path": Value::Null,
            "libraries": [],
            "reason": "Steam est introuvable (registre et dossiers habituels).",
        }),
    }
}

/// Jeu installé : manifeste `appmanifest_108600.acf` dans une bibliothèque + dossier du jeu présent.
fn game_part(i: &EnvInputs) -> Value {
    if i.steam_root.is_none() {
        return json!({"installed": Value::Null, "path": Value::Null, "buildId": Value::Null,
            "reason": "Steam est introuvable : impossible de savoir si le jeu est installé."});
    }
    for lib in &i.libraries {
        let manifest = lib.join("steamapps").join(format!("appmanifest_{GAME_APP_ID}.acf"));
        let Ok(txt) = fs::read_to_string(&manifest) else { continue };
        let Some(fields) = server_install::parse_app_state(&txt) else {
            return json!({"installed": Value::Null, "path": Value::Null, "buildId": Value::Null,
                "reason": "Le manifeste Steam du jeu est illisible."});
        };
        let dir = fields.get("installdir").cloned().unwrap_or_default();
        let path = lib.join("steamapps").join("common").join(&dir);
        if dir.is_empty() || dir.contains(['/', '\\']) || !path.is_dir() {
            continue; // manifeste orphelin (désinstallation en cours ou dossier supprimé)
        }
        return json!({
            "installed": true,
            "path": path_str(&path),
            "buildId": fields.get("buildid").cloned(),
            "reason": Value::Null,
        });
    }
    json!({"installed": false, "path": Value::Null, "buildId": Value::Null,
        "reason": "Project Zomboid n'est installé dans aucune bibliothèque Steam."})
}

/// Version lue dans `Zomboid\version.txt` (même règle que `game_version`) ; absente tant que le jeu n'a jamais tourné.
fn read_version(zomboid: &Path) -> Option<String> {
    let t = fs::read_to_string(zomboid.join("version.txt")).ok()?;
    let v = t.split_whitespace().next()?.to_string();
    v.split('.').all(|x| x.parse::<u32>().is_ok()).then_some(v)
}

/// Jeu lancé au moins une fois : `Zomboid` existe et contient au moins un de ses éléments habituels.
fn zomboid_part(i: &EnvInputs) -> Value {
    let z = &i.zomboid;
    let exists = z.is_dir();
    let server = z.join("Server").is_dir();
    let saves = z.join("Saves").is_dir();
    let mods = z.join("mods").is_dir();
    let version = read_version(z);
    let launched = exists && (server || saves || mods || version.is_some());
    let reason = if !exists {
        Some("Le dossier Zomboid n'existe pas : le jeu n'a jamais été lancé.")
    } else if !launched {
        Some("Le dossier Zomboid est vide : le jeu n'a pas fini son premier lancement.")
    } else {
        None
    };
    json!({
        "path": path_str(z),
        "exists": exists,
        "launchedOnce": launched,
        "hasServer": server,
        "hasSaves": saves,
        "hasMods": mods,
        "version": version,
        "versionReason": if version.is_none() { json!("version.txt absent : lance le jeu une fois.") } else { Value::Null },
        "reason": reason,
    })
}

/// Items Workshop installés : sous-dossiers numériques de `workshop\content\108600`.
fn workshop_part(i: &EnvInputs) -> Value {
    if i.steam_root.is_none() {
        return json!({"installedItems": Value::Null, "reason": "Steam est introuvable : impossible de compter les mods du Workshop."});
    }
    let mut count = 0usize;
    for lib in &i.libraries {
        let dir = lib.join("steamapps").join("workshop").join("content").join(GAME_APP_ID);
        if let Ok(rd) = fs::read_dir(dir) {
            count += rd
                .flatten()
                .filter(|e| e.path().is_dir() && e.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()))
                .count();
        }
    }
    json!({"installedItems": count, "reason": Value::Null})
}

/// Serveur dédié (appid 380870) : réutilise `server_install::discover_candidates`.
fn dedicated_part(i: &EnvInputs) -> Value {
    if i.steam_root.is_none() {
        return json!({"installed": Value::Null, "path": Value::Null, "reason": "Steam est introuvable : impossible de chercher le serveur dédié."});
    }
    let candidates = server_install::discover_candidates(&i.libraries);
    if let Some(c) = candidates.iter().find(|c| c.valid) {
        return json!({"installed": true, "path": path_str(&c.path), "reason": Value::Null});
    }
    let reason = if candidates.is_empty() {
        "Le serveur dédié n'est pas installé dans Steam."
    } else {
        "Le serveur dédié est installé mais incomplet (fichiers manquants)."
    };
    json!({"installed": false, "path": candidates.first().map(|c| path_str(&c.path)), "reason": reason})
}

fn profiles_part(i: &EnvInputs) -> Value {
    let names: Vec<&String> = i.profiles.iter().filter(|p| !p.starts_with("ftp:")).collect();
    json!({
        "count": names.len(),
        "names": names,
        "serverDir": path_str(&i.server_dir),
        "reason": if names.is_empty() { json!("Aucun fichier .ini de serveur local trouvé.") } else { Value::Null },
    })
}

pub(crate) fn detect(i: &EnvInputs) -> Value {
    json!({
        "steam": steam_part(i),
        "game": game_part(i),
        "zomboid": zomboid_part(i),
        "workshop": workshop_part(i),
        "dedicatedServer": dedicated_part(i),
        "profiles": profiles_part(i),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!("pzmm-env-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn manifest(lib: &Path, app: &str, dir: &str, extra: &str) {
        let sa = lib.join("steamapps");
        fs::create_dir_all(&sa).unwrap();
        fs::write(sa.join(format!("appmanifest_{app}.acf")), format!("\"AppState\"\n{{\n\t\"appid\"\t\"{app}\"\n\t\"installdir\"\t\"{dir}\"\n{extra}}}\n")).unwrap();
    }

    fn inputs(base: &Path, steam: bool) -> EnvInputs {
        let steam_dir = base.join("Steam");
        if steam {
            fs::create_dir_all(steam_dir.join("steamapps")).unwrap();
        }
        EnvInputs {
            steam_root: steam.then(|| steam_dir.clone()),
            libraries: if steam { vec![steam_dir] } else { vec![] },
            zomboid: base.join("Zomboid"),
            server_dir: base.join("Zomboid").join("Server"),
            profiles: vec![],
        }
    }

    #[test]
    fn steam_absent_donne_des_inconnus_sans_erreur() {
        let base = tmp("nosteam");
        let v = detect(&inputs(&base, false));
        assert_eq!(v["steam"]["found"], false);
        assert!(v["steam"]["reason"].is_string());
        for k in ["game", "dedicatedServer"] {
            assert!(v[k]["installed"].is_null(), "{k}");
            assert!(v[k]["reason"].is_string(), "{k}");
        }
        assert!(v["workshop"]["installedItems"].is_null());
        assert_eq!(v["zomboid"]["launchedOnce"], false);
        assert_eq!(v["profiles"]["count"], 0);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn jeu_absent() {
        let base = tmp("nogame");
        let v = detect(&inputs(&base, true));
        assert_eq!(v["steam"]["found"], true);
        assert_eq!(v["game"]["installed"], false);
        assert!(v["game"]["reason"].is_string());
        assert_eq!(v["workshop"]["installedItems"], 0);
        assert_eq!(v["dedicatedServer"]["installed"], false);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn manifeste_orphelin_compte_comme_absent() {
        let base = tmp("orphan");
        let i = inputs(&base, true);
        manifest(&i.libraries[0], "108600", "ProjectZomboid", "");
        assert_eq!(detect(&i)["game"]["installed"], false);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn jeu_installe_jamais_lance() {
        let base = tmp("neverran");
        let i = inputs(&base, true);
        manifest(&i.libraries[0], "108600", "ProjectZomboid", "\t\"buildid\"\t\"123\"\n");
        fs::create_dir_all(i.libraries[0].join("steamapps").join("common").join("ProjectZomboid")).unwrap();
        let v = detect(&i);
        assert_eq!(v["game"]["installed"], true);
        assert_eq!(v["game"]["buildId"], "123");
        assert_eq!(v["zomboid"]["exists"], false);
        assert_eq!(v["zomboid"]["launchedOnce"], false);
        assert!(v["zomboid"]["version"].is_null());
        // dossier Zomboid créé mais vide : toujours « pas lancé »
        fs::create_dir_all(&i.zomboid).unwrap();
        let v = detect(&i);
        assert_eq!(v["zomboid"]["exists"], true);
        assert_eq!(v["zomboid"]["launchedOnce"], false);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn serveur_absent_ou_incomplet() {
        let base = tmp("srv");
        let i = inputs(&base, true);
        assert_eq!(detect(&i)["dedicatedServer"]["installed"], false);
        manifest(&i.libraries[0], "380870", "Project Zomboid Dedicated Server", "");
        fs::create_dir_all(i.libraries[0].join("steamapps").join("common").join("Project Zomboid Dedicated Server")).unwrap();
        let v = detect(&i);
        assert_eq!(v["dedicatedServer"]["installed"], false);
        assert!(v["dedicatedServer"]["reason"].as_str().unwrap().contains("incomplet"));
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn tout_present() {
        let base = tmp("all");
        let mut i = inputs(&base, true);
        let lib = i.libraries[0].clone();
        manifest(&lib, "108600", "ProjectZomboid", "");
        fs::create_dir_all(lib.join("steamapps").join("common").join("ProjectZomboid")).unwrap();
        // serveur dédié complet
        manifest(&lib, "380870", "PZServer", "");
        let srv = lib.join("steamapps").join("common").join("PZServer");
        fs::create_dir_all(srv.join("jre64").join("bin")).unwrap();
        fs::create_dir_all(srv.join("java")).unwrap();
        fs::create_dir_all(srv.join("natives")).unwrap();
        fs::write(srv.join("StartServer64.bat"), "").unwrap();
        fs::write(srv.join("jre64").join("bin").join("java.exe"), "").unwrap();
        // workshop : 2 items numériques + un intrus
        let ws = lib.join("steamapps").join("workshop").join("content").join("108600");
        fs::create_dir_all(ws.join("111")).unwrap();
        fs::create_dir_all(ws.join("222")).unwrap();
        fs::create_dir_all(ws.join("notes")).unwrap();
        // Zomboid lancé
        for d in ["Server", "Saves", "mods"] {
            fs::create_dir_all(i.zomboid.join(d)).unwrap();
        }
        fs::write(i.zomboid.join("version.txt"), "42.22.2 rev:abc\n").unwrap();
        i.profiles = vec!["servertest".into(), "ftp:abc".into()];
        let v = detect(&i);
        assert_eq!(v["steam"]["found"], true);
        assert_eq!(v["game"]["installed"], true);
        assert_eq!(v["zomboid"]["launchedOnce"], true);
        assert_eq!(v["zomboid"]["version"], "42.22.2");
        assert_eq!(v["zomboid"]["hasServer"], true);
        assert_eq!(v["workshop"]["installedItems"], 2);
        assert_eq!(v["dedicatedServer"]["installed"], true);
        assert_eq!(v["profiles"]["count"], 1);
        assert!(v["profiles"]["reason"].is_null());
        let _ = fs::remove_dir_all(base);
    }
}
