//! Mode solo : ~/Zomboid/mods/default.txt (liste du menu principal) et Saves/<mode>/<partie>/mods.txt.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub fn zomboid() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Zomboid")
}

pub fn backup_dir() -> PathBuf {
    zomboid().join("pzmm_backups").join("solo")
}

fn mtime(p: &Path) -> f64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn pretty_save(name: &str) -> String {
    // 2026-10-25_14-23-48 -> 25/10/2026 14:23
    let b = name.as_bytes();
    if name.len() == 19 && b[4] == b'-' && b[10] == b'_' {
        return format!("{}/{}/{} {}:{}", &name[8..10], &name[5..7], &name[0..4], &name[11..13], &name[14..16]);
    }
    name.to_string()
}

/// Cibles disponibles : la liste par défaut puis chaque partie solo (la plus récente d'abord).
pub fn targets() -> Vec<Value> {
    let z = zomboid();
    let mut out = vec![json!({"id": "default", "label": "Liste par défaut (menu Mods)", "path": z.join("mods").join("default.txt"), "kind": "default"})];
    let mut saves = Vec::new();
    if let Ok(modes) = fs::read_dir(z.join("Saves")) {
        for m in modes.flatten() {
            let mode = m.file_name().to_string_lossy().to_string();
            if mode == "Multiplayer" || !m.path().is_dir() {
                continue;
            }
            if let Ok(rd) = fs::read_dir(m.path()) {
                for s in rd.flatten() {
                    let f = s.path().join("mods.txt");
                    if f.is_file() {
                        let name = s.file_name().to_string_lossy().to_string();
                        saves.push((mtime(&f), json!({
                            "id": format!("save:{mode}/{name}"),
                            "label": format!("{mode} · {}", pretty_save(&name)),
                            "path": f, "kind": "save", "time": mtime(&f),
                        })));
                    }
                }
            }
        }
    }
    saves.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    out.extend(saves.into_iter().map(|s| s.1));
    out
}

pub fn target_path(id: &str) -> Result<PathBuf, String> {
    if id == "default" {
        return Ok(zomboid().join("mods").join("default.txt"));
    }
    let rest = id.strip_prefix("save:").ok_or("cible inconnue")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let ok = parts.len() == 2 && parts.iter().all(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains(['\\', ':']));
    if !ok || parts[0] == "Multiplayer" {
        return Err("cible invalide".into());
    }
    let p = zomboid().join("Saves").join(parts[0]).join(parts[1]).join("mods.txt");
    if !p.is_file() {
        return Err("partie introuvable".into());
    }
    Ok(p)
}

#[derive(Debug, PartialEq)]
pub struct ModsFile {
    pub nl: String,
    pub mods: Vec<String>,
    pub maps: Vec<String>,
    pub backslash: bool,
}

pub fn parse(text: &str) -> ModsFile {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" }.to_string();
    let (mut mods, mut maps, mut section, mut bs) = (Vec::new(), Vec::new(), "", 0usize);
    for line in text.lines() {
        let t = line.trim();
        match t {
            "mods" => section = "mods",
            "maps" => section = "maps",
            _ => {
                if let Some((k, v)) = t.split_once('=') {
                    let v = v.trim().trim_end_matches(',').trim();
                    if v.starts_with('\\') {
                        bs += 1;
                    }
                    let v = v.trim_start_matches('\\').to_string();
                    if v.is_empty() {
                        continue;
                    }
                    match (k.trim(), section) {
                        ("mod", "mods") => mods.push(v),
                        ("map", "maps") => maps.push(v),
                        _ => {}
                    }
                }
            }
        }
    }
    let backslash = bs * 2 > mods.len() + maps.len() && bs > 0;
    ModsFile { nl, mods, maps, backslash }
}

pub fn render(f: &ModsFile) -> String {
    let nl = &f.nl;
    let pre = if f.backslash { "\\" } else { "" };
    let mut s = format!("VERSION = 1,{nl}{nl}mods{nl}{{{nl}");
    for m in &f.mods {
        s.push_str(&format!("    mod = {pre}{m},{nl}"));
    }
    s.push_str(&format!("}}{nl}{nl}maps{nl}{{{nl}"));
    for m in &f.maps {
        s.push_str(&format!("    map = {m},{nl}"));
    }
    s.push_str(&format!("}}{nl}{nl}"));
    s
}

pub fn read(p: &Path) -> Result<ModsFile, String> {
    let raw = fs::read(p).map_err(|e| e.to_string())?;
    Ok(parse(&String::from_utf8_lossy(&raw)))
}

/// Le jeu réécrit default.txt en quittant : on refuse d'écrire pendant qu'il tourne.
pub fn game_running() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq ProjectZomboid64.exe", "/NH"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("projectzomboid64.exe"))
        .unwrap_or(false)
}

fn safe(id: &str) -> String {
    id.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

pub fn backup(id: &str, p: &Path, tag: &str) -> Result<PathBuf, String> {
    let d = backup_dir();
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let dst = d.join(format!("{}.{}{tag}.bak", safe(id), chrono::Local::now().format("%Y%m%d-%H%M%S")));
    fs::copy(p, &dst).map_err(|e| e.to_string())?;
    Ok(dst)
}

pub fn write(id: &str, mods: Vec<String>, maps: Vec<String>) -> Result<PathBuf, String> {
    let p = target_path(id)?;
    if id == "default" && game_running() {
        return Err("Project Zomboid est ouvert : ferme le jeu avant de modifier la liste par défaut (il la réécrit en quittant).".into());
    }
    let old = read(&p)?;
    let bak = backup(id, &p, "")?;
    let f = ModsFile { nl: old.nl, mods, maps, backslash: old.backslash };
    let tmp = p.with_extension("txt.pzmm.tmp");
    fs::write(&tmp, render(&f)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    Ok(bak)
}

pub fn list_backups(id: &str) -> Vec<Value> {
    let prefix = format!("{}.", safe(id));
    let mut v: Vec<(f64, Value)> = fs::read_dir(backup_dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .map(|e| {
                    let p = e.path();
                    let n = read(&p).map(|f| f.mods.len()).unwrap_or(0);
                    (mtime(&p), json!({"name": e.file_name().to_string_lossy(), "time": mtime(&p), "mods": n}))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    v.into_iter().map(|x| x.1).take(80).collect()
}

pub fn restore(id: &str, name: &str) -> Result<PathBuf, String> {
    let name = Path::new(name).file_name().ok_or("nom invalide")?.to_string_lossy().to_string();
    if !name.starts_with(&format!("{}.", safe(id))) {
        return Err("sauvegarde introuvable pour cette cible".into());
    }
    let src = backup_dir().join(&name);
    if !src.is_file() {
        return Err("sauvegarde introuvable".into());
    }
    let p = target_path(id)?;
    if id == "default" && game_running() {
        return Err("Ferme Project Zomboid avant de restaurer la liste par défaut.".into());
    }
    let bak = backup(id, &p, "-avant-restauration")?;
    fs::copy(&src, &p).map_err(|e| e.to_string())?;
    Ok(bak)
}

/// Serveurs déjà rejoints : dossiers Saves/Multiplayer/<ip>_<port>_<hash>.
pub fn mp_history() -> Vec<Value> {
    let mut out: Vec<(f64, Value)> = Vec::new();
    if let Ok(rd) = fs::read_dir(zomboid().join("Saves").join("Multiplayer")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let parts: Vec<&str> = n.split('_').collect();
            if parts.len() >= 3 {
                if let Ok(port) = parts[parts.len() - 2].parse::<u16>() {
                    let host = parts[..parts.len() - 2].join("_");
                    out.push((mtime(&e.path()), json!({"host": host, "port": port, "last": mtime(&e.path())})));
                }
            }
        }
    }
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    out.into_iter().map(|x| x.1).collect()
}

/// Mods et items workshop chargés lors de la dernière connexion à un serveur, lus dans le journal du jeu
/// (console.txt, réécrit à chaque lancement). Le serveur ne publie qu'un extrait de sa liste (≈120 caractères) :
/// c'est la seule source complète sans accès au .ini. Renvoie (mods, items workshop).
pub fn parse_connection_log(txt: &str) -> Option<(Vec<String>, Vec<String>)> {
    let start = txt.rfind("ConnectToServerState: Start")?;
    let part = &txt[start..];
    let mut mods: Vec<String> = Vec::new();
    let mut ws: Vec<String> = Vec::new();
    for line in part.lines() {
        if line.starts_with("LOG  : Mod") {
            if let Some((_, id)) = line.split_once("> loading ") {
                let id = id.trim().to_string();
                if !id.is_empty() && !mods.contains(&id) {
                    mods.push(id);
                }
            }
        } else if line.contains("ConnectToServerState: GetItemState()") {
            if let Some((_, id)) = line.rsplit_once("ID=") {
                let id = id.trim().to_string();
                if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() && !ws.contains(&id) {
                    ws.push(id);
                }
            }
        }
    }
    (!mods.is_empty() || !ws.is_empty()).then_some((mods, ws))
}

/// Lit console.txt et indique quel serveur a été rejoint en dernier (dossier Saves/Multiplayer le plus récent).
pub fn last_connection() -> Result<Value, String> {
    let p = zomboid().join("console.txt");
    let txt = fs::read(&p).map_err(|_| "journal du jeu introuvable (Zomboid\\console.txt) : lance le jeu et connecte-toi au serveur".to_string())?;
    let txt = String::from_utf8_lossy(&txt);
    let (mods, ws) = parse_connection_log(&txt)
        .ok_or("aucune connexion à un serveur dans le journal du jeu depuis son dernier lancement : connecte-toi au serveur (même si la connexion échoue), puis réessaie")?;
    Ok(json!({"mods": mods, "workshop": ws, "time": mtime(&p), "lastJoined": mp_history().into_iter().next()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_log() {
        let log = "LOG  : Mod          f:0> loading SoloOnly\n\
LOG  : General      f:0 st:0> ConnectToServerState: Start\n\
LOG  : General      f:0 st:0> ConnectToServerState: GetItemState()=Subscribed|Installed ID=3619862853\n\
LOG  : General      f:0 st:0> ConnectToServerState: item state CheckItemState -> Ready ID=3619862853\n\
LOG  : General      f:0 st:0> ConnectToServerState: GetItemState()=None ID=42\n\
LOG  : Mod          f:0 st:0> refusing to list examplemod\n\
LOG  : Mod          f:0 st:0> loading ZombieBuddy\n\
LOG  : Mod          f:0 st:0> mod \"ZombieBuddy\" overrides media/x.json\n\
LOG  : Mod          f:0 st:0> loading GanydeBielovzki's Frockin Splendor! Vol.6\n\
LOG  : Mod          f:0 st:0> loading ZombieBuddy\n";
        let (mods, ws) = parse_connection_log(log).unwrap();
        assert_eq!(mods, vec!["ZombieBuddy", "GanydeBielovzki's Frockin Splendor! Vol.6"]);
        assert_eq!(ws, vec!["3619862853", "42"]);
        assert!(parse_connection_log("LOG  : Mod f:0> loading A\n").is_none());
    }

    #[test]
    fn roundtrip_crlf() {
        let src = "VERSION = 1,\r\n\r\nmods\r\n{\r\n    mod = A,\r\n    mod = B_c,\r\n}\r\n\r\nmaps\r\n{\r\n    map = Spawn Selector,\r\n}\r\n\r\n";
        let f = parse(src);
        assert_eq!(f.mods, vec!["A", "B_c"]);
        assert_eq!(f.maps, vec!["Spawn Selector"]);
        assert_eq!(f.nl, "\r\n");
        assert!(!f.backslash);
        assert_eq!(render(&f), src);
    }

    #[test]
    fn backslash_style_kept() {
        let f = parse("VERSION = 1,\n\nmods\n{\n    mod = \\A,\n    mod = \\B,\n}\n\nmaps\n{\n}\n\n");
        assert!(f.backslash);
        assert_eq!(f.mods, vec!["A", "B"]);
        assert!(render(&f).contains("mod = \\A,"));
    }

    #[test]
    fn empty_sections() {
        let f = parse("VERSION = 1,\n\nmods\n{\n}\n\nmaps\n{\n}\n");
        assert!(f.mods.is_empty() && f.maps.is_empty());
    }
}
