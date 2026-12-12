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

/// Dernière tentative de connexion à un serveur, lue dans le journal du jeu (console.txt, réécrit à chaque lancement).
/// Donne la liste complète des mods et items du serveur (il n'en publie qu'un extrait) et la cause d'un échec.
#[derive(Debug, Default, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub mods: Vec<String>,
    pub workshop: Vec<String>,
    /// items installés dont la version diffère de celle du serveur (CheckItemState -> Fail)
    pub failed_items: Vec<String>,
    /// items que Steam n'a pas pu télécharger : (id, code EResult)
    pub not_downloaded: Vec<(String, i64)>,
    /// dépendances introuvables (« required mod "X" not found »)
    pub missing_required: Vec<String>,
    pub access_denied: Option<String>,
    pub bad_password: bool,
    pub connected: bool,
    pub disconnected: bool,
    /// ok | password | denied | workshop | download | pending | unknown
    pub outcome: String,
    /// horodatage local (naïf) de la ligne de début, si le journal en a ([JJ-MM-AA HH:MM:SS.mmm])
    #[serde(skip)]
    pub start_naive: Option<f64>,
}

/// « [12-12-26 15:56:22.853] … » → secondes depuis 1970 en heure locale « naïve » (sans fuseau).
fn line_ts(line: &str) -> Option<f64> {
    let b = line.as_bytes();
    if b.len() < 23 || b[0] != b'[' || b[22] != b']' {
        return None;
    }
    let n = |a: usize, l: usize| line.get(a..a + l)?.parse::<i64>().ok();
    let (d, mo, y, h, mi) = (n(1, 2)?, n(4, 2)?, 2000 + n(7, 2)?, n(10, 2)?, n(13, 2)?);
    let sec: f64 = line.get(16..22)?.parse().ok()?;
    // jours depuis 1970 (algorithme « days from civil »)
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + h * 3600 + mi * 60) as f64 + sec)
}

fn after<'a>(line: &'a str, pat: &str) -> Option<&'a str> {
    line.find(pat).map(|i| &line[i + pat.len()..])
}

fn push_unique(v: &mut Vec<String>, x: &str) {
    let x = x.trim();
    if !x.is_empty() && !v.iter().any(|y| y == x) {
        v.push(x.to_string());
    }
}

/// Analyse la dernière tentative (depuis le dernier « SteamConnecting, » ou « UDPConnecting, »).
pub fn parse_attempt(txt: &str) -> Option<Attempt> {
    let start = ["> SteamConnecting,", "> UDPConnecting,"].iter().filter_map(|p| txt.rfind(p)).max()?;
    let start = txt[..start].rfind('\n').map_or(0, |i| i + 1);
    let mut a = Attempt::default();
    a.start_naive = txt[start..].lines().next().and_then(line_ts);
    for raw in txt[start..].lines() {
        // DebugLog : « [horodatage] … . » → même forme que console.txt
        let line = match line_ts(raw) {
            Some(_) => {
                let l = raw.get(23..).unwrap_or("").trim_start();
                l.strip_suffix('.').unwrap_or(l)
            }
            None => raw,
        };
        let msg = line.split_once("> ").map_or(line, |(_, m)| m).trim_end();
        if line.starts_with("LOG  : Mod") {
            if let Some(id) = msg.strip_prefix("loading ") {
                push_unique(&mut a.mods, id);
            }
        } else if let Some(r) = after(line, "required mod \"") {
            if let Some((id, _)) = r.split_once('"') {
                push_unique(&mut a.missing_required, id);
            }
        } else if line.contains("ConnectToServerState:") {
            if line.contains("GetItemState()") {
                if let Some(id) = after(line, "ID=") {
                    let id = id.trim();
                    if id.chars().all(|c| c.is_ascii_digit()) {
                        push_unique(&mut a.workshop, id);
                    }
                }
            } else if line.contains("-> Fail ID=") {
                if let Some(id) = after(line, "-> Fail ID=") {
                    push_unique(&mut a.failed_items, id);
                }
            } else if let Some(r) = after(line, "onItemNotDownloaded itemID=") {
                let id = r.split_whitespace().next().unwrap_or("").to_string();
                let code = after(r, "result=").and_then(|c| c.trim().parse().ok()).unwrap_or(0);
                if !a.not_downloaded.iter().any(|(i, _)| *i == id) {
                    a.not_downloaded.push((id, code));
                }
            }
        } else if let Some(m) = after(line, "ReceiveAccessDenied:") {
            a.access_denied = Some(m.trim().to_string());
        } else if msg.starts_with("InvalidServerPassword,") {
            a.bad_password = true;
        } else if msg.starts_with("Connected,") {
            a.connected = true;
        } else if msg.starts_with("Disconnected,") || msg.starts_with("Disconnecting,") {
            a.disconnected = true;
        }
    }
    a.outcome = if a.bad_password {
        "password"
    } else if a.access_denied.is_some() {
        "denied"
    } else if !a.failed_items.is_empty() {
        "workshop"
    } else if !a.not_downloaded.is_empty() {
        "download"
    } else if !a.mods.is_empty() {
        "ok"
    } else if a.disconnected {
        "unknown"
    } else {
        "pending"
    }
    .into();
    Some(a)
}

/// Journaux complets et horodatés des sessions de jeu (Zomboid\\Logs\\<date>_DebugLog.txt, et les anciennes
/// sessions rangées dans Logs\\logs_<date>\\), du plus récent au plus ancien. console.txt n'en garde que la fin.
fn debuglogs() -> Vec<PathBuf> {
    let is_log = |p: &Path| p.is_file() && p.file_name().map_or(false, |n| n.to_string_lossy().ends_with("_DebugLog.txt"));
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(zomboid().join("Logs")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Ok(sub) = fs::read_dir(&p) {
                    out.extend(sub.flatten().map(|e| e.path()).filter(|p| is_log(p)));
                }
            } else if is_log(&p) {
                out.push(p);
            }
        }
    }
    out.sort_by(|a, b| mtime(b).partial_cmp(&mtime(a)).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Lit la dernière tentative de connexion : dans les DebugLog des dernières sessions, sinon dans console.txt.
/// Renvoie (tentative, date de la tentative, dernier serveur enregistré par le jeu dans Saves/Multiplayer).
pub fn last_connection() -> Result<(Attempt, f64, Option<Value>), String> {
    let mut sources = debuglogs();
    sources.truncate(4);
    sources.push(zomboid().join("console.txt"));
    let found = sources.iter().find_map(|src| {
        let txt = fs::read(src).ok()?;
        let txt = String::from_utf8_lossy(&txt).into_owned();
        parse_attempt(&txt).map(|a| (a, txt, mtime(src)))
    });
    let (a, txt, file_t) = found.ok_or("aucune connexion à un serveur dans les journaux du jeu : connecte-toi au serveur (même si la connexion échoue), puis réessaie")?;
    // heure de la tentative : horodatage local converti grâce à la dernière ligne (écrite ≈ à la date du fichier)
    let time = a
        .start_naive
        .and_then(|st| {
            let last = txt.lines().rev().take(2000).find_map(line_ts)?;
            let offset = ((file_t - last) / 900.0).round() * 900.0; // fuseau : multiple de 15 min
            Some(st + offset)
        })
        .unwrap_or(file_t);
    Ok((a, time, mp_history().into_iter().next()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_ok() {
        let log = "LOG  : Mod          f:0> loading SoloOnly\n\
LOG  : Lua          f:0 st:0> UDPConnecting,\n\
LOG  : Lua          f:0 st:0> Connected,\n\
LOG  : General      f:0 st:0> ConnectToServerState: Start\n\
LOG  : General      f:0 st:0> ConnectToServerState: GetItemState()=Subscribed|Installed ID=3619862853\n\
LOG  : General      f:0 st:0> ConnectToServerState: item state CheckItemState -> Ready ID=3619862853\n\
LOG  : General      f:0 st:0> ConnectToServerState: WorkshopConfirm GetItemState()=None ID=42\n\
LOG  : Mod          f:0 st:0> refusing to list examplemod\n\
WARN : Mod          f:0 st:0 at ZomboidFileSystem.loadModAndRequired> required mod \"ProjectViewpointADS\" not found\n\
LOG  : Mod          f:0 st:0> loading ZombieBuddy\n\
LOG  : Mod          f:0 st:0> mod \"ZombieBuddy\" overrides media/x.json\n\
LOG  : Mod          f:0 st:0> loading GanydeBielovzki's Frockin Splendor! Vol.6\n\
LOG  : Mod          f:0 st:0> loading ZombieBuddy\n";
        let a = parse_attempt(log).unwrap();
        assert_eq!(a.mods, vec!["ZombieBuddy", "GanydeBielovzki's Frockin Splendor! Vol.6"]);
        assert_eq!(a.workshop, vec!["3619862853", "42"]);
        assert_eq!(a.missing_required, vec!["ProjectViewpointADS"]);
        assert_eq!(a.outcome, "ok");
        assert!(parse_attempt("LOG  : Mod f:0> loading A\n").is_none());
    }

    #[test]
    fn timestamps() {
        assert_eq!(line_ts("[01-01-00 00:00:01.500] LOG"), Some(946684801.5));
        assert_eq!(line_ts("[12-12-26 15:56:22.853] LOG  : x").map(|t| t as i64), Some(1797090982));
        assert_eq!(line_ts("LOG  : x"), None);
    }

    #[test]
    fn attempt_failures() {
        // format des DebugLog (horodatage, point final) : item de version différente
        let wf = "[27-10-26 14:58:00.000] LOG  : Lua          f:0 st:0> SteamConnecting,.\n\
[27-10-26 14:58:04.092] LOG  : General      f:0 st:0> ConnectToServerState: GetItemState()=Subscribed|Installed ID=3770149036.\n\
[27-10-26 14:58:04.093] LOG  : General      f:0 st:0> ConnectToServerState: item state CheckItemState -> Fail ID=3770149036.\n\
[27-10-26 14:58:09.000] LOG  : Lua          f:0 st:0> Disconnected,.\n";
        let a = parse_attempt(wf).unwrap();
        assert_eq!(a.outcome, "workshop");
        assert_eq!(a.failed_items, vec!["3770149036"]);
        let okd = "[12-12-26 21:18:04.075] LOG  : Lua          f:0 st:2,746,339,721> UDPConnecting,.\n\
[12-12-26 21:18:19.171] LOG  : Mod          f:0 st:2,746,354,816> loading ZombieBuddy.\n\
[12-12-26 21:18:19.172] LOG  : Mod          f:0 st:2,746,354,816> loading Mod.With.Dots..\n";
        let a = parse_attempt(okd).unwrap();
        assert_eq!((a.outcome.as_str(), a.mods.clone()), ("ok", vec!["ZombieBuddy".to_string(), "Mod.With.Dots.".to_string()]));
        assert!(a.start_naive.is_some());
        let dl = "LOG  : Lua          f:0 st:0> SteamConnecting,\n\
LOG  : General      f:0 st:0> ConnectToServerState: onItemNotDownloaded itemID=3821721515 result=33\n";
        let a = parse_attempt(dl).unwrap();
        assert_eq!((a.outcome.as_str(), a.not_downloaded[0].clone()), ("download", ("3821721515".to_string(), 33)));
        let pw = "LOG  : Lua          f:0 st:0> SteamConnecting,\nLOG  : Lua          f:0 st:0> Connected,\n\
WARN : Multiplayer  f:0 st:0 at AccessDeniedPacket.processClientLoading> ReceiveAccessDenied: Un mot de passe est requis.\n\
LOG  : Lua          f:0 st:0> Disconnected,\n";
        let a = parse_attempt(pw).unwrap();
        assert_eq!((a.outcome.as_str(), a.access_denied.as_deref()), ("denied", Some("Un mot de passe est requis.")));
        let bad = "LOG  : Lua          f:0 st:0> UDPConnecting,\nLOG  : Lua          f:0 st:0> InvalidServerPassword,\n";
        assert_eq!(parse_attempt(bad).unwrap().outcome, "password");
        // seule la dernière tentative compte ; une tentative en cours reste « pending »
        let two = format!("{wf}LOG  : Lua          f:0 st:0> UDPConnecting,\n");
        assert_eq!(parse_attempt(&two).unwrap().outcome, "pending");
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
