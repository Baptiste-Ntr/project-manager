//! Dossiers choisis par le joueur quand la détection automatique se trompe (réglages `steamDir` et `zomboidDir`).
//! Les valeurs sont validées avant d'être retenues : un dossier qui ne ressemble pas à ce qu'on attend est refusé.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Default)]
struct Overrides {
    steam: Option<PathBuf>,
    zomboid: Option<PathBuf>,
}

static OVERRIDES: RwLock<Overrides> = RwLock::new(Overrides { steam: None, zomboid: None });

fn default_zomboid() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Zomboid")
}

/// Dossier `Zomboid` du joueur : celui choisi, sinon `%USERPROFILE%\Zomboid`.
pub fn zomboid() -> PathBuf {
    OVERRIDES.read().ok().and_then(|o| o.zomboid.clone()).unwrap_or_else(default_zomboid)
}

/// Dossier de Steam choisi par le joueur (la détection automatique prend le relais s'il est absent).
pub fn steam_override() -> Option<PathBuf> {
    OVERRIDES.read().ok().and_then(|o| o.steam.clone())
}

/// Recharge les dossiers retenus depuis `settings.json` ; une valeur devenue invalide est ignorée.
pub fn apply(settings: &serde_json::Value) {
    let read = |key: &str, check: fn(&Path) -> Result<PathBuf, String>| {
        settings.get(key).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).and_then(|s| check(Path::new(s)).ok())
    };
    if let Ok(mut o) = OVERRIDES.write() {
        o.steam = read("steamDir", validate_steam);
        o.zomboid = read("zomboidDir", validate_zomboid);
    }
}

fn clean(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("choisis un dossier complet (avec sa lettre de lecteur)".into());
    }
    if !path.is_dir() {
        return Err("ce dossier n'existe pas".into());
    }
    Ok(path.to_path_buf())
}

/// Steam : `steam.exe` à la racine, ou un dossier `steamapps` (bibliothèque).
pub fn validate_steam(path: &Path) -> Result<PathBuf, String> {
    let dir = clean(path)?;
    if dir.join("steam.exe").is_file() || dir.join("steamapps").is_dir() {
        Ok(dir)
    } else {
        Err("ce dossier ne ressemble pas à Steam : il doit contenir steam.exe ou un dossier steamapps".into())
    }
}

/// Dossier Zomboid : il doit contenir au moins un élément que le jeu y crée.
pub fn validate_zomboid(path: &Path) -> Result<PathBuf, String> {
    let dir = clean(path)?;
    let known = ["Saves", "Server", "mods", "Lua", "Logs", "version.txt", "console.txt", "options.ini"];
    if known.iter().any(|name| dir.join(name).exists()) {
        Ok(dir)
    } else {
        Err("ce dossier ne ressemble pas à celui de Project Zomboid (il doit contenir Saves, Server, mods…) : lance le jeu une fois, ou choisis le dossier « Zomboid » de ton profil Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("pzmm-paths-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn steam_needs_steam_exe_or_steamapps() {
        let dir = temp("steam");
        assert!(validate_steam(&dir).is_err());
        fs::create_dir(dir.join("steamapps")).unwrap();
        assert!(validate_steam(&dir).is_ok());
        assert!(validate_steam(Path::new("relatif")).is_err());
        assert!(validate_steam(&dir.join("absent")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zomboid_needs_a_known_entry() {
        let dir = temp("zomboid");
        assert!(validate_zomboid(&dir).is_err());
        fs::create_dir(dir.join("Saves")).unwrap();
        assert!(validate_zomboid(&dir).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_ignores_invalid_values() {
        let good = temp("apply");
        fs::create_dir(good.join("mods")).unwrap();
        apply(&serde_json::json!({"zomboidDir": good.to_string_lossy(), "steamDir": "C:\\n'existe\\pas"}));
        assert_eq!(zomboid(), good);
        assert!(steam_override().is_none());
        apply(&serde_json::json!({}));
        assert_eq!(zomboid(), default_zomboid());
        let _ = fs::remove_dir_all(&good);
    }
}
