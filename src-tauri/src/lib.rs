//! Project Manager — moteur Rust (lecture du workshop, mod.info, .ini serveur, Steam, conflits).

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

mod a2s;
mod env_detect;
mod ftp;
mod paths;
mod solo;
mod runtime;
mod server_install;
mod server_run;
mod steamcmd;

const APP_ID: &str = "108600";
const STEAM_API: &str = "https://api.steampowered.com/ISteamRemoteStorage/";
const STEAM_TTL: f64 = 6.0 * 3600.0;
const CONFLICT_EXT: [&str; 3] = [".lua", ".txt", ".xml"];
const MERGED_FILES: [&str; 5] = [
    "media/sandbox-options.txt",
    "media/registries.lua",
    "media/clothing/clothing.xml",
    "media/fileguidtable.xml",
    "media/spawnregions.lua",
];

type R<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn mtime(p: &Path) -> f64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------- modèle
#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModInfo {
    id: String,
    name: String,
    description: String,
    author: String,
    category: String,
    version_min: String,
    require: Vec<String>,
    maps: Vec<String>,
    versions: Vec<String>,
    compat: String,
    poster: Option<String>,
    #[serde(skip)]
    poster_path: Option<PathBuf>,
    #[serde(skip)]
    folder: PathBuf,
    #[serde(skip)]
    roots: Vec<PathBuf>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    wid: String,
    size: u64,
    mtime: f64,
    installed_updated: u64,
    mods: Vec<ModInfo>,
    #[serde(skip)]
    path: PathBuf,
}

#[derive(Default)]
pub struct Cache {
    key: Vec<(String, u64)>,
    items: BTreeMap<String, Item>,
    files: HashMap<PathBuf, HashSet<String>>,
}

pub struct AppState {
    data_dir: PathBuf,
    cache: Mutex<Cache>,
    ini_lock: Mutex<()>,
}

impl AppState {
    fn new(data_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        AppState { data_dir, cache: Mutex::new(Cache::default()), ini_lock: Mutex::new(()) }
    }

    fn load_json(&self, name: &str) -> Value {
        fs::read_to_string(self.data_dir.join(name))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}))
    }

    fn save_json(&self, name: &str, v: &Value) -> R<()> {
        let p = self.data_dir.join(name);
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(v).map_err(err)?).map_err(err)?;
        fs::rename(&tmp, &p).map_err(err)
    }

    fn server_dir(&self) -> PathBuf {
        if let Some(s) = self.load_json("settings.json").get("serverDir").and_then(|v| v.as_str()) {
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
        paths::zomboid().join("Server")
    }

    fn backup_dir(&self) -> PathBuf {
        self.server_dir().join("pzmm_backups")
    }
}

fn set_install_path(settings: &mut Value, profile: &str, path: Option<String>) {
    if !settings.is_object() {
        *settings = json!({});
    }

    let settings_object = settings.as_object_mut().unwrap();
    if path.is_none() && !settings_object.contains_key("serverInstallPaths") {
        return;
    }
    let paths = settings_object
        .entry("serverInstallPaths")
        .or_insert_with(|| json!({}));
    if !paths.is_object() {
        *paths = json!({});
    }
    let paths_object = paths.as_object_mut().unwrap();

    match path {
        Some(path) => {
            paths_object.insert(profile.to_string(), json!(path));
        }
        None => {
            paths_object.remove(profile);
        }
    }

    if paths_object.is_empty() {
        settings_object.remove("serverInstallPaths");
    }
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------- Steam (dossiers)
fn steam_root() -> Option<PathBuf> {
    if let Some(chosen) = paths::steam_override() {
        return Some(chosen);
    }
    use winreg::enums::HKEY_CURRENT_USER;
    if let Ok(k) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam") {
        if let Ok(p) = k.get_value::<String, _>("SteamPath") {
            let p = PathBuf::from(p.replace('/', "\\"));
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_dir())
}

fn steam_libraries() -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    let Some(root) = steam_root() else { return libs };
    libs.push(root.clone());
    if let Ok(vdf) = fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
        for line in vdf.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("\"path\"") {
                let rest = rest.trim();
                if let Some(v) = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
                    let p = PathBuf::from(v.replace("\\\\", "\\"));
                    let low = p.to_string_lossy().to_lowercase();
                    if !libs.iter().any(|l| l.to_string_lossy().to_lowercase() == low) {
                        libs.push(p);
                    }
                }
            }
        }
    }
    libs
}

/// Date de mise à jour (côté Steam) de chaque item tel qu'il est installé localement,
/// lue dans steamapps/workshop/appworkshop_108600.acf → sert à détecter les mises à jour en attente.
fn installed_updates() -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for lib in steam_libraries() {
        let Ok(txt) = fs::read_to_string(lib.join("steamapps").join("workshop").join(format!("appworkshop_{APP_ID}.acf"))) else { continue };
        let Some(start) = txt.find("\"WorkshopItemsInstalled\"") else { continue };
        let mut depth = 0i32;
        let mut cur: Option<String> = None;
        for line in txt[start..].lines().skip(1) {
            let t = line.trim();
            if t == "{" { depth += 1; continue; }
            if t == "}" { depth -= 1; if depth <= 0 { break; } if depth == 1 { cur = None; } continue; }
            let toks: Vec<&str> = t.split('"').filter(|x| !x.trim().is_empty()).collect();
            if depth == 1 && toks.len() == 1 { cur = Some(toks[0].to_string()); }
            if depth == 2 && toks.len() == 2 && toks[0] == "timeupdated" {
                if let (Some(id), Ok(v)) = (&cur, toks[1].parse::<u64>()) { out.insert(id.clone(), v); }
            }
        }
    }
    out
}

fn workshop_dirs() -> Vec<PathBuf> {
    steam_libraries()
        .into_iter()
        .map(|l| l.join("steamapps").join("workshop").join("content").join(APP_ID))
        .filter(|d| d.is_dir())
        .collect()
}

// ---------------------------------------------------------------- mod.info
fn version_key(name: &str) -> Option<Vec<u32>> {
    name.split('.').map(|x| x.parse::<u32>().ok()).collect()
}

/// Version du jeu installé, lue dans ~/Zomboid/version.txt (ex. "42.22.2").
pub fn game_version() -> Option<String> {
    let t = fs::read_to_string(paths::zomboid().join("version.txt")).ok()?;
    let v = t.split_whitespace().next()?.to_string();
    version_key(&v).map(|_| v)
}

/// Résolution B42 : le jeu fusionne `common/` avec le dossier de version le plus élevé
/// qui ne dépasse pas sa propre version. Renvoie (dossier du mod.info, racines, versions dispo, compat).
/// compat : "ok", "tooNew" (tous les dossiers sont plus récents que le jeu), "legacy" (format B41 à la racine).
fn mod_roots(mod_dir: &Path, game: Option<&[u32]>) -> (Option<PathBuf>, Vec<PathBuf>, Vec<String>, &'static str) {
    let mut found: Vec<(Vec<u32>, String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(mod_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(k) = version_key(&name) {
                if e.path().join("mod.info").is_file() {
                    found.push((k, name, e.path()));
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let versions: Vec<String> = found.iter().map(|f| f.1.clone()).collect();
    let common = mod_dir.join("common");
    let has_common = common.is_dir();
    if !found.is_empty() {
        let usable = found.iter().rev().find(|f| game.map_or(true, |g| f.0.as_slice() <= g));
        let (chosen, compat) = match usable {
            Some(f) => (f.2.clone(), "ok"),
            None => (found[0].2.clone(), "tooNew"),
        };
        let mut roots = Vec::new();
        if has_common {
            roots.push(common);
        }
        roots.push(chosen.clone());
        return (Some(chosen), roots, versions, compat);
    }
    if common.join("mod.info").is_file() {
        return (Some(common.clone()), vec![common], versions, "ok");
    }
    if mod_dir.join("mod.info").is_file() {
        let compat = if game.map_or(false, |g| g.first().copied().unwrap_or(0) >= 42) { "legacy" } else { "ok" };
        return (Some(mod_dir.to_path_buf()), vec![mod_dir.to_path_buf()], versions, compat);
    }
    (None, vec![], versions, "ok")
}

fn clean_desc(s: &str) -> String {
    // <LINE> -> saut de ligne, retire les balises <...> courtes et le bbcode [..]
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' || c == '[' {
            let close = if c == '<' { '>' } else { ']' };
            if let Some(j) = chars[i + 1..].iter().take(41).position(|&x| x == close) {
                let inner: String = chars[i + 1..i + 1 + j].iter().collect();
                let tag = inner.trim().to_lowercase();
                let is_tag = c == '<' || tag.chars().all(|x| x.is_ascii_alphanumeric() || "/=#*".contains(x));
                if is_tag {
                    if tag == "line" {
                        out.push('\n');
                    }
                    i += j + 2;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out.trim().to_string()
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_mod_info(folder: &Path, mod_dir: &Path, roots: Vec<PathBuf>, versions: Vec<String>, compat: &str, wid: &str) -> Option<ModInfo> {
    let raw = fs::read(folder.join("mod.info")).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let mut info: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim().to_lowercase();
            let v = v.trim().to_string();
            if k == "description" {
                let e = info.entry(k).or_default();
                if !e.is_empty() {
                    e.push('\n');
                }
                e.push_str(&v);
            } else {
                info.entry(k).or_insert(v);
            }
        }
    }
    let id = info.get("id")?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let mut poster = None;
    'outer: for dir in [folder.to_path_buf(), mod_dir.to_path_buf(), mod_dir.join("common")] {
        for name in [info.get("poster").cloned(), Some("poster.png".into()), Some("preview.png".into()), info.get("icon").cloned()]
            .into_iter()
            .flatten()
        {
            let p = dir.join(&name);
            if !name.is_empty() && p.is_file() {
                poster = Some(p);
                break 'outer;
            }
        }
    }
    let require: Vec<String> = info
        .get("require")
        .map(|r| {
            r.split([',', ';'])
                .map(|x| x.trim().trim_start_matches('\\').trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut maps = Vec::new();
    for r in &roots {
        if let Ok(rd) = fs::read_dir(r.join("media").join("maps")) {
            let mut names: Vec<_> = rd.flatten().collect();
            names.sort_by_key(|e| e.file_name());
            for e in names {
                let n = e.file_name().to_string_lossy().to_string();
                if e.path().join("map.info").is_file() && !maps.contains(&n) {
                    maps.push(n);
                }
            }
        }
    }
    let name = info
        .get("name")
        .map(|n| n.trim().trim_matches(|c| c == '\'' || c == '"').to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.clone());
    Some(ModInfo {
        poster: poster.as_ref().map(|_| format!("http://poster.localhost/{wid}/{}", url_encode(&id))),
        poster_path: poster,
        id,
        name,
        description: clean_desc(info.get("description").map(|s| s.as_str()).unwrap_or("")),
        author: info.get("author").cloned().unwrap_or_default(),
        category: info.get("category").cloned().unwrap_or_default(),
        version_min: info.get("versionmin").cloned().unwrap_or_default(),
        require,
        maps,
        versions,
        compat: compat.to_string(),
        folder: mod_dir.to_path_buf(),
        roots,
    })
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                match e.file_type() {
                    Ok(t) if t.is_dir() => stack.push(e.path()),
                    Ok(_) => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                    Err(_) => {}
                }
            }
        }
    }
    total
}

fn scan_item(item_dir: &Path, wid: &str, game: Option<&[u32]>) -> Vec<ModInfo> {
    let mut mods: Vec<ModInfo> = Vec::new();
    let Ok(rd) = fs::read_dir(item_dir.join("mods")) else { return mods };
    let mut dirs: Vec<_> = rd.flatten().filter(|e| e.path().is_dir()).collect();
    dirs.sort_by_key(|e| e.file_name());
    for e in dirs {
        let md = e.path();
        let (f, roots, versions, compat) = mod_roots(&md, game);
        if let Some(f) = f {
            if let Some(m) = parse_mod_info(&f, &md, roots, versions, compat, wid) {
                if !mods.iter().any(|x| x.id == m.id) {
                    mods.push(m);
                }
            }
        }
    }
    mods
}

fn scan_all(st: &AppState, force: bool) -> BTreeMap<String, Item> {
    let dirs = workshop_dirs();
    let gv = game_version();
    let game: Option<Vec<u32>> = gv.as_deref().and_then(version_key);
    let installed = installed_updates();
    let mut key: Vec<(String, u64)> = vec![(gv.clone().unwrap_or_default(), 0)];
    for d in &dirs {
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                key.push((e.file_name().to_string_lossy().to_string(), (mtime(&e.path()) * 1000.0) as u64));
            }
        }
    }
    key.sort();
    {
        let c = st.cache.lock().unwrap();
        if !force && c.key == key && !c.items.is_empty() {
            return c.items.clone();
        }
    }
    let mut sizes = st.load_json("sizes.json");
    let mut items = BTreeMap::new();
    for d in &dirs {
        let Ok(rd) = fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let wid = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if !p.is_dir() || !wid.chars().all(|c| c.is_ascii_digit()) || items.contains_key(&wid) {
                continue;
            }
            let mt = mtime(&p);
            let cached = sizes.get(&wid).and_then(|s| {
                (s.get("mtime").and_then(|v| v.as_f64()) == Some(mt)).then(|| s.get("size").and_then(|v| v.as_u64())).flatten()
            });
            let size = cached.unwrap_or_else(|| {
                let s = dir_size(&p);
                sizes[&wid] = json!({"mtime": mt, "size": s});
                s
            });
            let mods = scan_item(&p, &wid, game.as_deref());
            let installed_updated = installed.get(&wid).copied().unwrap_or(0);
            items.insert(wid.clone(), Item { wid, size, mtime: mt, installed_updated, mods, path: p });
        }
    }
    let _ = st.save_json("sizes.json", &sizes);
    let mut c = st.cache.lock().unwrap();
    c.key = key;
    c.items = items.clone();
    c.files.clear();
    items
}

// ---------------------------------------------------------------- ini
fn valid_profile(p: &str) -> bool {
    let p = p.strip_prefix("ftp:").unwrap_or(p);
    !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || " ._-".contains(c))
}

fn valid_local_profile_name(profile: &str) -> bool {
    !profile.starts_with("ftp:") && valid_profile(profile)
}

/// Nom de fichier sûr pour un profil (les profils distants contiennent « : »).
fn safe_name(p: &str) -> String {
    p.replace(':', "_")
}

fn remote_dir(st: &AppState) -> PathBuf {
    st.data_dir.join("remote")
}

fn list_profiles(st: &AppState) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(st.server_dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.strip_suffix(".ini").filter(|_| e.path().is_file()).map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    // serveurs distants dont le .ini a été récupéré par FTP
    for s in servers_load(st) {
        if remote_dir(st).join(format!("{}.ini", s.id)).is_file() {
            out.push(format!("ftp:{}", s.id));
        }
    }
    out
}

fn ini_path(st: &AppState, profile: &str) -> R<PathBuf> {
    if !valid_profile(profile) {
        return Err("profil invalide".into());
    }
    let p = match profile.strip_prefix("ftp:") {
        Some(id) => remote_dir(st).join(format!("{id}.ini")),
        None => st.server_dir().join(format!("{profile}.ini")),
    };
    if !p.is_file() {
        return Err("profil introuvable".into());
    }
    Ok(p)
}

fn local_server_profile_path(st: &AppState, profile: &str) -> R<PathBuf> {
    if !valid_local_profile_name(profile) {
        return Err("un profil local est requis".into());
    }
    ini_path(st, profile)
}

struct Ini {
    nl: Vec<u8>,
    lines: Vec<Vec<u8>>,
}

impl Ini {
    fn read(path: &Path) -> R<Ini> {
        let raw = fs::read(path).map_err(err)?;
        let nl: Vec<u8> = if raw.windows(2).any(|w| w == b"\r\n") { b"\r\n".to_vec() } else { b"\n".to_vec() };
        let mut lines = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i + nl.len() <= raw.len() {
            if raw[i..i + nl.len()] == nl[..] {
                lines.push(raw[start..i].to_vec());
                i += nl.len();
                start = i;
            } else {
                i += 1;
            }
        }
        lines.push(raw[start..].to_vec());
        Ok(Ini { nl, lines })
    }

    fn get(&self, key: &str) -> Vec<String> {
        let prefix = format!("{key}=");
        for l in &self.lines {
            if l.starts_with(prefix.as_bytes()) {
                let v = String::from_utf8_lossy(&l[prefix.len()..]).to_string();
                return v.split(';').filter(|x| !x.trim().is_empty()).map(|x| x.to_string()).collect();
            }
        }
        vec![]
    }

    fn set(&mut self, key: &str, values: &[String]) {
        let prefix = format!("{key}=");
        let new_line = format!("{prefix}{}", values.join(";")).into_bytes();
        for l in self.lines.iter_mut() {
            if l.starts_with(prefix.as_bytes()) {
                *l = new_line;
                return;
            }
        }
        self.lines.push(new_line);
    }

    fn bytes(&self) -> Vec<u8> {
        self.lines.join(&self.nl[..])
    }
}

fn backup(st: &AppState, profile: &str, tag: &str) -> R<PathBuf> {
    let dir = st.backup_dir();
    fs::create_dir_all(&dir).map_err(err)?;
    let dst = dir.join(format!("{}.ini.{}{tag}.bak", safe_name(profile), chrono::Local::now().format("%Y%m%d-%H%M%S")));
    fs::copy(ini_path(st, profile)?, &dst).map_err(err)?;
    Ok(dst)
}

fn write_ini(st: &AppState, profile: &str, values: &[(&str, Vec<String>)]) -> R<PathBuf> {
    let p = ini_path(st, profile)?;
    let mut ini = Ini::read(&p)?;
    for (k, v) in values {
        ini.set(k, v);
    }
    let bak = backup(st, profile, "")?;
    let tmp = p.with_extension("ini.pzmm.tmp");
    fs::write(&tmp, ini.bytes()).map_err(err)?;
    fs::rename(&tmp, &p).map_err(err)?;
    Ok(bak)
}

fn owner_map(items: &BTreeMap<String, Item>) -> HashMap<String, String> {
    let mut owner = HashMap::new();
    for (w, it) in items {
        for m in &it.mods {
            owner.entry(m.id.clone()).or_insert_with(|| w.clone());
        }
    }
    owner
}

/// `remote` : serveur distant (FTP). Ses items absents de ce PC sont inconnus ici, pas inutiles :
/// on les garde (le serveur télécharge lui-même ses mods).
fn compute_workshop(items: &BTreeMap<String, Item>, mods: &[String], old: &[String], keep: &[String], remote: bool) -> Vec<String> {
    let owner = owner_map(items);
    let mut needed: Vec<String> = Vec::new();
    if remote {
        for w in old {
            if !items.contains_key(w) && !needed.contains(w) {
                needed.push(w.clone());
            }
        }
    }
    for m in mods {
        if let Some(w) = owner.get(m) {
            if !needed.contains(w) {
                needed.push(w.clone());
            }
        }
    }
    for w in keep {
        if items.contains_key(w) && !needed.contains(w) {
            needed.push(w.clone());
        }
    }
    let mut ws: Vec<String> = Vec::new();
    for w in old {
        if needed.contains(w) && !ws.contains(w) {
            ws.push(w.clone());
        }
    }
    for w in needed {
        if !ws.contains(&w) {
            ws.push(w);
        }
    }
    ws
}

fn check_ids(v: &[String], digits: bool) -> R<()> {
    for x in v {
        let bad = x.trim().is_empty()
            || x.contains([';', '=', '\r', '\n'])
            || (digits && !x.chars().all(|c| c.is_ascii_digit()));
        if bad {
            return Err(format!("ID invalide : {x}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- logique exposée
pub fn build_state(st: &AppState, profile: Option<String>, rescan: bool) -> R<Value> {
    let profiles = list_profiles(st);
    if profiles.is_empty() {
        return Err(format!("NO_INI:{}", st.server_dir().display()));
    }
    let profile = profile
        .filter(|p| profiles.contains(p))
        .unwrap_or_else(|| if profiles.iter().any(|p| p == "servertest") { "servertest".into() } else { profiles[0].clone() });
    let items = scan_all(st, rescan);
    let path = ini_path(st, &profile)?;
    let ini = Ini::read(&path)?;
    let runtime_state = if profile.starts_with("ftp:") {
        runtime::RuntimeState::Unknown(
            "Profil FTP : l’état du serveur distant ne peut pas être vérifié depuis cet ordinateur.".into(),
        )
    } else {
        runtime::local_server_process_state()
    };
    let last_save = st.load_json("meta.json").get("lastSave").and_then(|l| l.get(&profile)).cloned().unwrap_or(Value::Null);
    let mut state = json!({
        "profile": profile,
        "profileLabels": profile_labels(st, &profiles),
        "profiles": profiles,
        "iniPath": path,
        "serverDir": st.server_dir(),
        "workshopDirs": workshop_dirs(),
        "items": items.values().collect::<Vec<_>>(),
        "mods": ini.get("Mods").iter().map(|m| m.trim_start_matches('\\').to_string()).collect::<Vec<_>>(),
        "workshop": ini.get("WorkshopItems"),
        "map": ini.get("Map"),
        "lastSave": last_save,
        "gameVersion": game_version(),
        "mode": "server",
        "runtimeState": runtime_state.as_str(),
    });
    if let Some(reason) = runtime_state.reason() {
        state["runtimeReason"] = json!(reason);
    }
    Ok(state)
}

pub fn do_save(
    st: &AppState,
    profile: &str,
    mods: Vec<String>,
    keep: Vec<String>,
    map: Option<Vec<String>>,
    dry_run: bool,
    confirm_remote_server_stopped: Option<bool>,
) -> R<Value> {
    check_ids(&mods, false)?;
    check_ids(&keep, true)?;
    if let Some(m) = &map {
        check_ids(m, false)?;
    }
    runtime::ensure_remote_confirmation(
        profile,
        runtime::RemoteOperation::Save,
        dry_run,
        confirm_remote_server_stopped,
    )?;
    let _g = st.ini_lock.lock().unwrap();
    let path = ini_path(st, profile)?;
    let ini = Ini::read(&path)?;
    let old_mods_raw = ini.get("Mods");
    let prefix = old_mods_raw.iter().filter(|m| m.starts_with('\\')).count() * 2 > old_mods_raw.len();
    let old_mods: Vec<String> = old_mods_raw.iter().map(|m| m.trim_start_matches('\\').to_string()).collect();
    let old_ws = ini.get("WorkshopItems");
    let old_map = ini.get("Map");
    let items = scan_all(st, false);
    let ws = compute_workshop(&items, &mods, &old_ws, &keep, profile.starts_with("ftp:"));
    let common_old: Vec<&String> = old_mods.iter().filter(|m| mods.contains(m)).collect();
    let common_new: Vec<&String> = mods.iter().filter(|m| old_mods.contains(m)).collect();
    let diff = json!({
        "modsAdded": mods.iter().filter(|m| !old_mods.contains(m)).collect::<Vec<_>>(),
        "modsRemoved": old_mods.iter().filter(|m| !mods.contains(m)).collect::<Vec<_>>(),
        "orderChanged": common_old != common_new,
        "workshopAdded": ws.iter().filter(|w| !old_ws.contains(w)).collect::<Vec<_>>(),
        "workshopRemoved": old_ws.iter().filter(|w| !ws.contains(w)).collect::<Vec<_>>(),
        "workshopCount": ws.len(),
        "modsCount": mods.len(),
        "mapOld": old_map,
        "mapNew": map.clone().unwrap_or_else(|| old_map.clone()),
    });
    if dry_run {
        return Ok(json!({ "diff": diff }));
    }
    runtime::ensure_server_write_allowed(&runtime::local_server_process_state(), profile)?;
    let mods_out: Vec<String> = mods.iter().map(|m| if prefix { format!("\\{m}") } else { m.clone() }).collect();
    let mut values: Vec<(&str, Vec<String>)> = vec![("Mods", mods_out), ("WorkshopItems", ws)];
    if let Some(m) = map {
        values.push(("Map", m));
    }
    let bak = write_ini(st, profile, &values)?;
    let upload = match profile.strip_prefix("ftp:") {
        Some(id) => Some(ftp_push(st, id, confirm_remote_server_stopped)),
        None => None,
    };
    let mut meta = st.load_json("meta.json");
    if !meta.get("lastSave").map_or(false, |v| v.is_object()) {
        meta["lastSave"] = json!({});
    }
    meta["lastSave"][profile] = json!(now());
    st.save_json("meta.json", &meta)?;
    Ok(json!({ "diff": diff, "backup": bak, "upload": upload.map(|u| match u { Ok(m) => json!({"ok": true, "message": m}), Err(e) => json!({"ok": false, "error": e}) }) }))
}

// ---------------------------------------------------------------- Steam API publique
fn steam_post(method: &str, fields: &[(String, String)]) -> R<Value> {
    let form: Vec<(&str, &str)> = fields.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let resp = ureq::post(&format!("{STEAM_API}{method}/v1/"))
        .set("User-Agent", "pzmm-desktop/1")
        .timeout(std::time::Duration::from_secs(20))
        .send_form(&form)
        .map_err(err)?;
    let v: Value = serde_json::from_str(&resp.into_string().map_err(err)?).map_err(err)?;
    Ok(v.get("response").cloned().unwrap_or(Value::Null))
}

fn steam_details(st: &AppState, ids: &[String], force: bool) -> (Map<String, Value>, Option<String>) {
    let mut cache = st.load_json("steam_cache.json");
    if !cache.is_object() {
        cache = json!({});
    }
    let t = now();
    let mut seen = HashSet::new();
    let todo: Vec<String> = ids
        .iter()
        .filter(|i| seen.insert((*i).clone()))
        .filter(|i| force || cache.get(i.as_str()).and_then(|c| c.get("_t")).and_then(|v| v.as_f64()).map_or(true, |ct| t - ct > STEAM_TTL))
        .cloned()
        .collect();
    let mut error = None;
    for chunk in todo.chunks(100) {
        let mut fields = vec![("itemcount".to_string(), chunk.len().to_string())];
        for (j, id) in chunk.iter().enumerate() {
            fields.push((format!("publishedfileids[{j}]"), id.clone()));
        }
        match steam_post("GetPublishedFileDetails", &fields) {
            Ok(resp) => {
                for d in resp.get("publishedfiledetails").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                    let Some(id) = d.get("publishedfileid").and_then(|v| v.as_str()) else { continue };
                    if d.get("result").and_then(|v| v.as_i64()) != Some(1) {
                        cache[id] = json!({"_t": t, "missing": true});
                        continue;
                    }
                    let num = |k: &str| d.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0);
                    let subs = { let a = num("lifetime_subscriptions"); if a > 0 { a } else { num("subscriptions") } };
                    cache[id] = json!({
                        "_t": t,
                        "title": d.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        "preview": d.get("preview_url").and_then(|v| v.as_str()).unwrap_or(""),
                        "updated": num("time_updated"),
                        "created": num("time_created"),
                        "size": num("file_size"),
                        "subs": subs,
                        "favs": num("lifetime_favorited"),
                        "tags": d.get("tags").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|t| t.get("tag").and_then(|x| x.as_str()).map(|s| s.to_string())).collect::<Vec<_>>()).unwrap_or_default(),
                        "banned": d.get("banned").and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))).unwrap_or(false),
                    });
                }
            }
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    if !todo.is_empty() {
        let _ = st.save_json("steam_cache.json", &cache);
    }
    let mut out = Map::new();
    for id in ids {
        if let Some(c) = cache.get(id.as_str()) {
            let mut c = c.clone();
            if let Some(o) = c.as_object_mut() {
                o.remove("_t");
            }
            out.insert(id.clone(), c);
        }
    }
    (out, error)
}

fn collection_children(id: &str) -> R<Vec<Value>> {
    let resp = steam_post("GetCollectionDetails", &[("collectioncount".into(), "1".into()), ("publishedfileids[0]".into(), id.into())])?;
    let det = resp.get("collectiondetails").and_then(|v| v.get(0)).cloned().unwrap_or(Value::Null);
    if det.get("result").and_then(|v| v.as_i64()) != Some(1) {
        return Err("Collection introuvable (privée ou ce n'est pas une collection)".into());
    }
    Ok(det.get("children").and_then(|v| v.as_array()).cloned().unwrap_or_default())
}

fn steam_collection(st: &AppState, url: &str) -> R<Value> {
    // premier groupe d'au moins 6 chiffres
    let digits: String = {
        let mut best = String::new();
        let mut cur = String::new();
        for c in url.chars().chain(std::iter::once(' ')) {
            if c.is_ascii_digit() {
                cur.push(c);
            } else {
                if cur.len() >= 6 && best.is_empty() {
                    best = cur.clone();
                }
                cur.clear();
            }
        }
        best
    };
    if digits.is_empty() {
        return Err("Lien ou ID de collection invalide".into());
    }
    let mut children: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<(Vec<Value>, u8)> = vec![(collection_children(&digits)?, 0)];
    while let Some((list, depth)) = stack.pop() {
        for c in list {
            let Some(fid) = c.get("publishedfileid").and_then(|v| v.as_str()) else { continue };
            if !seen.insert(fid.to_string()) {
                continue;
            }
            if c.get("filetype").and_then(|v| v.as_i64()) == Some(2) && depth < 2 {
                if let Ok(sub) = collection_children(fid) {
                    stack.push((sub, depth + 1));
                }
            } else {
                children.push(fid.to_string());
            }
        }
    }
    let mut all = vec![digits.clone()];
    all.extend(children.iter().cloned());
    let (info, _) = steam_details(st, &all, false);
    let title = info.get(&digits).and_then(|v| v.get("title")).and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or(format!("Collection {digits}"));
    Ok(json!({ "id": digits, "title": title, "items": children, "details": info }))
}

// ---------------------------------------------------------------- conflits
fn mod_files(m: &ModInfo) -> HashSet<String> {
    let mut files = HashSet::new();
    for r in &m.roots {
        let base = r.join("media");
        let mut stack = vec![base];
        while let Some(d) = stack.pop() {
            let Ok(rd) = fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let rel = p.strip_prefix(r).map(|x| x.to_string_lossy().replace('\\', "/").to_lowercase()).unwrap_or_default();
                if p.is_dir() {
                    if !rel.contains("/translate") && !rel.starts_with("media/maps") {
                        stack.push(p);
                    }
                } else if CONFLICT_EXT.iter().any(|x| rel.ends_with(x)) && !MERGED_FILES.contains(&rel.as_str()) {
                    files.insert(rel);
                }
            }
        }
    }
    files
}

fn conflicts(st: &AppState, mods: &[String]) -> Vec<Value> {
    let items = scan_all(st, false);
    let mut by_id: HashMap<&str, &ModInfo> = HashMap::new();
    for it in items.values() {
        for m in &it.mods {
            by_id.entry(m.id.as_str()).or_insert(m);
        }
    }
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for mid in mods {
        let Some(m) = by_id.get(mid.as_str()) else { continue };
        let files = {
            let cached = st.cache.lock().unwrap().files.get(&m.folder).cloned();
            match cached {
                Some(f) => f,
                None => {
                    let f = mod_files(m);
                    st.cache.lock().unwrap().files.insert(m.folder.clone(), f.clone());
                    f
                }
            }
        };
        for f in files {
            owners.entry(f).or_default().push(mid.clone());
        }
    }
    let mut out: Vec<(String, Vec<String>)> = owners.into_iter().filter(|(_, v)| v.len() > 1).collect();
    out.sort_by(|a, b| (a.1.last(), &a.0).cmp(&(b.1.last(), &b.0)));
    out.into_iter().map(|(p, m)| json!({"path": p, "mods": m})).collect()
}

// ---------------------------------------------------------------- sauvegardes
fn list_backups(st: &AppState, profile: &str) -> Vec<Value> {
    let prefix = format!("{}.ini", safe_name(profile));
    let mut files: Vec<PathBuf> = Vec::new();
    for (dir, filter) in [(st.backup_dir(), ".bak"), (st.server_dir(), ".ini.bak-")] {
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if e.path().is_file() && n.contains(filter) && n.starts_with(&prefix) {
                    files.push(e.path());
                }
            }
        }
    }
    files.sort_by(|a, b| mtime(b).partial_cmp(&mtime(a)).unwrap_or(std::cmp::Ordering::Equal));
    files
        .iter()
        .take(80)
        .map(|f| {
            let txt = fs::read(f).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
            let mods = txt.lines().find_map(|l| l.strip_prefix("Mods=")).map(|v| v.split(';').filter(|x| !x.is_empty()).count()).unwrap_or(0);
            json!({"name": f.file_name().unwrap().to_string_lossy(), "time": mtime(f), "mods": mods})
        })
        .collect()
}

fn restore_backup(st: &AppState, profile: &str, name: &str) -> R<PathBuf> {
    runtime::ensure_remote_confirmation(
        profile,
        runtime::RemoteOperation::RestoreLocal,
        false,
        None,
    )?;
    let name = Path::new(name).file_name().ok_or("nom invalide")?.to_string_lossy().to_string();
    if !name.starts_with(&format!("{}.ini", safe_name(profile))) {
        return Err("sauvegarde introuvable pour ce profil".into());
    }
    let src = [st.backup_dir().join(&name), st.server_dir().join(&name)].into_iter().find(|p| p.is_file()).ok_or("sauvegarde introuvable")?;
    let _g = st.ini_lock.lock().unwrap();
    runtime::ensure_server_write_allowed(&runtime::local_server_process_state(), profile)?;
    let bak = backup(st, profile, "-avant-restauration")?;
    fs::copy(&src, ini_path(st, profile)?).map_err(err)?;
    Ok(bak)
}

// ---------------------------------------------------------------- commandes Tauri
async fn blocking<T: Send + 'static>(app: AppHandle, f: impl FnOnce(&AppState) -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<AppState>()))
        .await
        .map_err(err)?
}

/// Environnement du joueur (Steam, jeu, dossier Zomboid, Workshop, serveur dédié, profils .ini). Lecture seule.
fn detect_env_data(st: &AppState) -> Value {
    let libraries = steam_libraries();
    let mut data = env_detect::detect(&env_detect::EnvInputs {
        steam_root: steam_root(),
        libraries,
        zomboid: paths::zomboid(),
        server_dir: st.server_dir(),
        profiles: list_profiles(st),
    });
    // dossiers choisis à la main (le joueur peut les oublier pour revenir à la détection automatique)
    data["custom"] = json!({"steam": paths::steam_override().is_some(), "zomboid": st.load_json("settings.json").get("zomboidDir").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty() && paths::validate_zomboid(Path::new(s)).is_ok())});
    data
}

#[tauri::command]
async fn detect_env(app: AppHandle) -> R<Value> {
    blocking(app, |st| Ok(detect_env_data(st))).await
}

/// Choix manuel d'un dossier (« steam » ou « zomboid ») quand la détection se trompe. `None` si le joueur annule.
#[tauri::command]
async fn env_choose_path(app: AppHandle, kind: String) -> R<Option<Value>> {
    let (key, title, start) = match kind.as_str() {
        "steam" => ("steamDir", "Dossier de Steam (celui qui contient steam.exe)", steam_root().unwrap_or_else(home)),
        "zomboid" => ("zomboidDir", "Dossier Zomboid de ton profil Windows (contient Saves, Server, mods…)", paths::zomboid()),
        _ => return Err("dossier inconnu".into()),
    };
    let picked = app.dialog().file().set_title(title).set_directory(start).blocking_pick_folder();
    let Some(chosen) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    let checked = if key == "steamDir" { paths::validate_steam(&chosen) } else { paths::validate_zomboid(&chosen) }?;
    blocking(app, move |st| {
        let mut s = st.load_json("settings.json");
        if !s.is_object() {
            s = json!({});
        }
        s[key] = json!(checked.to_string_lossy());
        st.save_json("settings.json", &s)?;
        paths::apply(&s);
        Ok(detect_env_data(st))
    })
    .await
    .map(Some)
}

/// Oublie un dossier choisi à la main : la détection automatique reprend.
#[tauri::command]
async fn env_reset_path(app: AppHandle, kind: String) -> R<Value> {
    let key = match kind.as_str() {
        "steam" => "steamDir",
        "zomboid" => "zomboidDir",
        _ => return Err("dossier inconnu".into()),
    };
    blocking(app, move |st| {
        let mut s = st.load_json("settings.json");
        if let Some(o) = s.as_object_mut() {
            o.remove(key);
        }
        st.save_json("settings.json", &s)?;
        paths::apply(&s);
        Ok(detect_env_data(st))
    })
    .await
}

#[tauri::command]
async fn get_state(app: AppHandle, profile: Option<String>, rescan: Option<bool>) -> R<Value> {
    blocking(app, move |st| build_state(st, profile, rescan.unwrap_or(false))).await
}

#[tauri::command]
async fn save(
    app: AppHandle,
    profile: String,
    mods: Vec<String>,
    keep: Vec<String>,
    map: Option<Vec<String>>,
    dry_run: Option<bool>,
    confirm_remote_server_stopped: Option<bool>,
) -> R<Value> {
    blocking(app, move |st| {
        do_save(st, &profile, mods, keep, map, dry_run.unwrap_or(false), confirm_remote_server_stopped)
    })
    .await
}

#[tauri::command]
async fn steam(app: AppHandle, ids: Vec<String>, force: Option<bool>) -> R<Value> {
    check_ids(&ids, true)?;
    blocking(app, move |st| {
        let (d, e) = steam_details(st, &ids, force.unwrap_or(false));
        Ok(json!({"details": d, "error": e}))
    })
    .await
}

#[tauri::command]
async fn collection(app: AppHandle, url: String) -> R<Value> {
    blocking(app, move |st| steam_collection(st, &url)).await
}

#[tauri::command]
async fn get_conflicts(app: AppHandle, mods: Vec<String>) -> R<Value> {
    blocking(app, move |st| Ok(json!(conflicts(st, &mods)))).await
}

#[tauri::command]
async fn presets_get(app: AppHandle) -> R<Value> {
    blocking(app, |st| Ok(st.load_json("presets.json"))).await
}

#[tauri::command]
async fn presets_set(app: AppHandle, name: String, mods: Option<Vec<String>>, keep: Option<Vec<String>>, map: Option<Vec<String>>, delete: Option<bool>) -> R<Value> {
    blocking(app, move |st| {
        let name: String = name.trim().chars().take(60).collect();
        if name.is_empty() {
            return Err("nom requis".into());
        }
        let mut p = st.load_json("presets.json");
        if !p.is_object() {
            p = json!({});
        }
        if delete.unwrap_or(false) {
            p.as_object_mut().unwrap().remove(&name);
        } else {
            let (mods, keep, map) = (mods.unwrap_or_default(), keep.unwrap_or_default(), map.unwrap_or_default());
            check_ids(&mods, false)?;
            check_ids(&keep, true)?;
            p[&name] = json!({"mods": mods, "keep": keep, "map": map, "time": now()});
        }
        st.save_json("presets.json", &p)?;
        Ok(p)
    })
    .await
}

#[tauri::command]
async fn backups(app: AppHandle, mode: Option<String>, profile: String) -> R<Value> {
    blocking(app, move |st| {
        Ok(if mode.as_deref() == Some("solo") { json!(solo::list_backups(&profile)) } else { json!(list_backups(st, &profile)) })
    })
    .await
}

#[tauri::command]
async fn restore(app: AppHandle, mode: Option<String>, profile: String, name: String) -> R<Value> {
    blocking(app, move |st| {
        let bak = if mode.as_deref() == Some("solo") {
            solo::restore(&profile, &name)?
        } else {
            restore_backup(st, &profile, &name)?
        };
        Ok(json!({"backup": bak}))
    })
    .await
}

#[tauri::command]
async fn open_thing(app: AppHandle, what: String, profile: Option<String>, wid: Option<String>) -> R<()> {
    let a2 = app.clone();
    let path: Option<PathBuf> = blocking(app, move |st| {
        Ok(match what.as_str() {
            "ini" => Some(st.server_dir()),
            "solobackups" => {
                let d = solo::backup_dir();
                let _ = fs::create_dir_all(&d);
                Some(d)
            }
            "backups" => {
                let d = st.backup_dir();
                let _ = fs::create_dir_all(&d);
                Some(d)
            }
            "folder" => wid.and_then(|w| scan_all(st, false).get(&w).map(|i| i.path.clone())),
            _ => {
                let _ = profile;
                None
            }
        })
    })
    .await?;
    if let Some(p) = path {
        a2.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(err)?;
    }
    Ok(())
}

fn server_install_state_data(st: &AppState, profile: &str) -> R<Value> {
    local_server_profile_path(st, profile)?;
    let candidates = server_install::discover_candidates(&steam_libraries());
    server_install_state_data_with_candidates(st, profile, candidates)
}

fn server_install_state_data_with_candidates(
    st: &AppState,
    profile: &str,
    candidates: Vec<server_install::InstallationCandidate>,
) -> R<Value> {
    local_server_profile_path(st, profile)?;
    let settings = st.load_json("settings.json");
    let path = settings
        .get("serverInstallPaths")
        .and_then(|paths| paths.get(profile))
        .and_then(Value::as_str)
        .map(str::to_string);
    server_install_state_value(profile, path, candidates)
}

fn server_install_state_value(
    profile: &str,
    path: Option<String>,
    candidates: Vec<server_install::InstallationCandidate>,
) -> R<Value> {
    let validation = path
        .as_deref()
        .map(|path| server_install::validate_installation(Path::new(path)));
    let state = match validation.as_ref() {
        Some(result) if result.valid => "detected",
        Some(_) => "invalid",
        None => "notInstalled",
    };
    let missing = validation
        .as_ref()
        .map(|result| result.missing.clone())
        .unwrap_or_default();

    Ok(json!({
        "profile": profile,
        "path": path,
        "state": state,
        "missing": missing,
        "candidates": candidates,
    }))
}

/// Dossier d'installation associé à un profil local, revalidé à chaque lancement (profil, `.ini` et fichiers du serveur).
fn server_install_root(st: &AppState, profile: &str) -> R<PathBuf> {
    local_server_profile_path(st, profile)?;
    let settings = st.load_json("settings.json");
    let path = settings
        .get("serverInstallPaths")
        .and_then(|paths| paths.get(profile))
        .and_then(Value::as_str)
        .ok_or("aucune installation associée à ce profil")?;
    let validation = server_install::validate_installation(Path::new(path));
    if !validation.valid {
        return Err(format!("installation incomplète : {}", validation.missing.join(", ")));
    }
    Ok(PathBuf::from(path))
}

#[tauri::command]
async fn server_install_state(app: AppHandle, profile: String) -> R<Value> {
    blocking(app, move |st| server_install_state_data(st, &profile)).await
}

// ---------------------------------------------------------------- démarrage du serveur local (voir server_run.rs)
/// Mot de passe jetable d'un essai (monde sans valeur) : jamais celui d'un vrai serveur.
fn trial_password() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    format!("Essai-{:010x}", hasher.finish() & 0xff_ffff_ffff)
}

fn server_run_defaults(st: &AppState, profile: &str) -> Value {
    let ini = local_server_profile_path(st, profile).ok();
    let ports = server_run::read_ports(ini.as_deref());
    json!({
        "memory": {"min": server_run::MIN_MEMORY_MB, "max": server_run::MAX_MEMORY_MB, "default": server_run::DEFAULT_MEMORY_MB},
        "defaultTrialDir": st.data_dir.join("server-trials").join(safe_name(profile)).to_string_lossy(),
        // adresse à partager : ports lus du .ini du profil, adresse du PC sur le réseau local, monde déjà créé ou non
        "ports": {"game": ports.game, "udp": ports.udp},
        "lanIp": server_run::lan_ip(),
        "worldExists": server_run::world_exists(&paths::zomboid(), profile),
    })
}

fn server_run_start_sync(app: &AppHandle, st: &AppState, profile: String, memory_mb: u32, mode: String, data_dir: Option<String>) -> R<Value> {
    let runs = app.state::<server_run::ServerRuns>();
    let mode = server_run::RunMode::parse(&mode)?;
    if steamcmd::is_busy() {
        return Err("Une installation ou mise à jour SteamCMD est en cours : attends sa fin avant de lancer le serveur.".into());
    }
    let _claim = runs.claim()?;

    let root = server_install_root(st, &profile)?;
    let memory_mb = server_run::validate_memory(memory_mb)?;
    let ini = local_server_profile_path(st, &profile)?;
    let (data_dir, ini) = match mode {
        server_run::RunMode::Real => {
            if data_dir.as_deref().is_some_and(|d| !d.trim().is_empty()) {
                return Err("un dossier de données ne s'applique qu'aux essais isolés".into());
            }
            (None, ini)
        }
        server_run::RunMode::Trial => {
            let requested = match data_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                Some(dir) => PathBuf::from(dir),
                None => st.data_dir.join("server-trials").join(safe_name(&profile)),
            };
            let mut protected = vec![paths::zomboid()];
            if let Some(parent) = st.server_dir().parent() {
                protected.push(parent.to_path_buf());
            }
            let dir = server_run::prepare_trial_dir(&requested, &protected)?;
            let trial_ini = dir.join("Server").join(format!("{profile}.ini"));
            (Some(dir), trial_ini)
        }
    };

    // une seule instance : ni autre serveur Project Zomboid en cours, ni port déjà pris
    match runtime::local_server_process_state() {
        runtime::RuntimeState::Stopped => {}
        runtime::RuntimeState::Running => {
            return Err("Un serveur Project Zomboid local est déjà en cours d'exécution (lancé depuis Steam, un terminal ou une autre instance) : arrête-le avant d'en démarrer un autre, pour ne pas partager un monde ni des ports.".into());
        }
        runtime::RuntimeState::Unknown(reason) => {
            return Err(format!("{reason} Le démarrage est bloqué par sécurité."));
        }
    }
    server_run::check_ports_free(&server_run::read_ports(Some(&ini)))?;

    let spec = server_run::launch_spec(&root, &profile, memory_mb, data_dir.as_deref())?;
    let handle = app.clone();
    let emitter: std::sync::Arc<dyn Fn(Value) + Send + Sync> = std::sync::Arc::new(move |payload| {
        let _ = handle.emit("server-run", payload);
    });
    let request = server_run::StartRequest {
        profile,
        mode,
        memory_mb,
        data_dir,
        trial_password: (mode == server_run::RunMode::Trial).then(trial_password),
    };
    runs.spawn(&spec, request, emitter)
}

#[tauri::command]
async fn server_run_start(app: AppHandle, profile: String, memory_mb: u32, mode: String, data_dir: Option<String>) -> R<Value> {
    let handle = app.clone();
    blocking(app, move |st| server_run_start_sync(&handle, st, profile, memory_mb, mode, data_dir)).await
}

#[tauri::command]
async fn server_run_state(app: AppHandle, profile: Option<String>) -> R<Value> {
    let runs = app.state::<server_run::ServerRuns>();
    let run = runs.snapshot();
    let defaults = profile
        .filter(|p| valid_local_profile_name(p))
        .map(|p| server_run_defaults(&app.state::<AppState>(), &p))
        .unwrap_or(Value::Null);
    Ok(json!({"run": run, "defaults": defaults}))
}

#[tauri::command]
async fn server_run_stop(app: AppHandle) -> R<Value> {
    blocking(app.clone(), move |_| app.state::<server_run::ServerRuns>().stop()).await
}

#[tauri::command]
fn server_run_admin_password(app: AppHandle, password: String) -> R<()> {
    app.state::<server_run::ServerRuns>().provide_admin_password(&password)
}

#[tauri::command]
async fn server_install_set(app: AppHandle, profile: String, path: Option<String>) -> R<Value> {
    if path.as_deref().is_some_and(|path| path.trim().is_empty()) {
        return Err("chemin d'installation vide".into());
    }

    blocking(app, move |st| {
        local_server_profile_path(st, &profile)?;
        let mut settings = st.load_json("settings.json");
        set_install_path(&mut settings, &profile, path);
        st.save_json("settings.json", &settings)?;
        server_install_state_data(st, &profile)
    })
    .await
}

#[tauri::command]
async fn server_install_choose(app: AppHandle, profile: String) -> R<Option<Value>> {
    let initial_directory = blocking(app.clone(), {
        let profile = profile.clone();
        move |st| {
            local_server_profile_path(st, &profile)?;
            let settings = st.load_json("settings.json");
            let associated = settings
                .get("serverInstallPaths")
                .and_then(|paths| paths.get(&profile))
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|path| path.is_dir());
            Ok(associated.unwrap_or_else(|| st.server_dir()))
        }
    })
    .await?;

    let picked = app
        .dialog()
        .file()
        .set_title("Choisir l'installation du serveur dédié Project Zomboid")
        .set_directory(initial_directory)
        .blocking_pick_folder();
    let Some(path) = picked.and_then(|file| file.into_path().ok()) else {
        return Ok(None);
    };
    let path = path.to_string_lossy().to_string();

    blocking(app, move |st| {
        local_server_profile_path(st, &profile)?;
        let mut settings = st.load_json("settings.json");
        set_install_path(&mut settings, &profile, Some(path));
        st.save_json("settings.json", &settings)?;
        server_install_state_data(st, &profile)
    })
    .await
    .map(Some)
}

// ---- installation / mise à jour via SteamCMD (issue #3)
fn steamcmd_protected_paths(st: &AppState) -> Vec<PathBuf> {
    vec![steamcmd::steamcmd_dir(&st.data_dir), paths::zomboid(), st.server_dir()]
}

fn steamcmd_branch_key(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
}

fn steamcmd_state_data(st: &AppState, profile: &str) -> R<Value> {
    local_server_profile_path(st, profile)?;
    let settings = st.load_json("settings.json");
    let path = settings
        .get("serverInstallPaths")
        .and_then(|paths| paths.get(profile))
        .and_then(Value::as_str)
        .map(str::to_string);
    let build = path.as_deref().and_then(|p| steamcmd::read_installed_build(Path::new(p)));
    let branch = path
        .as_deref()
        .and_then(|p| settings.get("steamcmdBranches")?.get(steamcmd_branch_key(p))?.as_str().map(str::to_string))
        .filter(|b| steamcmd::valid_branch_name(b))
        .unwrap_or_else(|| steamcmd::DEFAULT_BRANCH.to_string());
    Ok(json!({
        "profile": profile,
        "busy": steamcmd::is_busy(),
        "path": path,
        "branch": branch,
        "buildId": build.as_ref().map(|b| b.build_id.clone()),
        "installComplete": build.as_ref().is_some_and(|b| b.state_flags == 4),
        "steamcmdDir": steamcmd::steamcmd_dir(&st.data_dir),
    }))
}

fn steamcmd_emitter(app: &AppHandle) -> impl FnMut(steamcmd::Event) + '_ {
    move |event| {
        let _ = match event {
            steamcmd::Event::Step(text) => app.emit("steamcmd-step", text),
            steamcmd::Event::Line(text) => app.emit("steamcmd-line", text),
            steamcmd::Event::Progress(progress) => app.emit("steamcmd-progress", progress),
            steamcmd::Event::DiskUsage(bytes) => app.emit("steamcmd-disk", bytes),
        };
    }
}

#[tauri::command]
async fn steamcmd_state(app: AppHandle, profile: String) -> R<Value> {
    blocking(app, move |st| steamcmd_state_data(st, &profile)).await
}

#[tauri::command]
async fn steamcmd_choose_target(app: AppHandle, profile: String) -> R<Option<String>> {
    let (initial, protected) = blocking(app.clone(), {
        let profile = profile.clone();
        move |st| {
            local_server_profile_path(st, &profile)?;
            Ok((home(), steamcmd_protected_paths(st)))
        }
    })
    .await?;
    let picked = app
        .dialog()
        .file()
        .set_title("Choisir le dossier où installer le serveur dédié Project Zomboid")
        .set_directory(initial)
        .blocking_pick_folder();
    let Some(path) = picked.and_then(|file| file.into_path().ok()) else {
        return Ok(None);
    };
    steamcmd::validate_install_target(&path, &protected).map(|p| Some(p.to_string_lossy().to_string()))
}

#[tauri::command]
async fn steamcmd_branches(app: AppHandle) -> R<Vec<steamcmd::Branch>> {
    let handle = app.clone();
    blocking(app, move |st| {
        let _guard = steamcmd::OperationGuard::acquire()?;
        steamcmd::discover_branches(&st.data_dir, &mut steamcmd_emitter(&handle))
    })
    .await
}

#[tauri::command]
async fn steamcmd_install(app: AppHandle, profile: String, path: String, branch: String, validate: bool) -> R<Value> {
    let handle = app.clone();
    blocking(app, move |st| {
        local_server_profile_path(st, &profile)?;
        if !steamcmd::valid_branch_name(&branch) {
            return Err("nom de branche invalide".into());
        }
        let _guard = steamcmd::OperationGuard::acquire()?;
        if handle.state::<server_run::ServerRuns>().is_active() {
            return Err("Un serveur lancé par l'application est en cours : arrête-le avant d'installer ou de mettre à jour le serveur dédié.".into());
        }
        runtime::ensure_server_install_allowed(&runtime::local_server_process_state())?;
        let target = steamcmd::validate_install_target(Path::new(&path), &steamcmd_protected_paths(st))?;
        let build = steamcmd::install(&st.data_dir, &target, &branch, validate, &mut steamcmd_emitter(&handle))?;

        let target_text = target.to_string_lossy().to_string();
        let mut settings = st.load_json("settings.json");
        set_install_path(&mut settings, &profile, Some(target_text.clone()));
        if let Some(object) = settings.as_object_mut() {
            let branches = object.entry("steamcmdBranches").or_insert_with(|| json!({}));
            if !branches.is_object() {
                *branches = json!({});
            }
            branches[steamcmd_branch_key(&target_text)] = json!(branch);
        }
        st.save_json("settings.json", &settings)?;

        let mut state = server_install_state_data(st, &profile)?;
        state["buildId"] = json!(build.build_id);
        state["branch"] = json!(branch);
        Ok(state)
    })
    .await
}

#[tauri::command]
fn open_url(app: AppHandle, url: String) -> R<()> {
    let ok = url.starts_with("steam://") || url.starts_with("https://steamcommunity.com/") || url.starts_with("https://store.steampowered.com/");
    if !ok {
        return Err("lien non autorisé".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(err)
}

#[tauri::command]
async fn choose_server_dir(app: AppHandle) -> R<Option<String>> {
    let st_dir = app.state::<AppState>().server_dir();
    let picked = app.dialog().file().set_title("Dossier contenant les .ini du serveur (Zomboid\\Server)").set_directory(st_dir).blocking_pick_folder();
    let Some(p) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    let st = app.state::<AppState>();
    let mut s = st.load_json("settings.json");
    if !s.is_object() {
        s = json!({});
    }
    s["serverDir"] = json!(p.to_string_lossy());
    st.save_json("settings.json", &s)?;
    Ok(Some(p.to_string_lossy().to_string()))
}

#[tauri::command]
async fn reset_server_dir(app: AppHandle) -> R<()> {
    blocking(app, |st| {
        let mut s = st.load_json("settings.json");
        if let Some(o) = s.as_object_mut() {
            o.remove("serverDir");
        }
        st.save_json("settings.json", &s)
    })
    .await
}

// ---------------------------------------------------------------- protocole des posters
fn poster_response(app: &AppHandle, path: &str) -> tauri::http::Response<Vec<u8>> {
    let mut parts = path.trim_start_matches('/').splitn(2, '/');
    let wid = parts.next().unwrap_or("").to_string();
    let mid = url_decode(parts.next().unwrap_or(""));
    let st = app.state::<AppState>();
    let file = st.cache.lock().unwrap().items.get(&wid).and_then(|it| it.mods.iter().find(|m| m.id == mid).and_then(|m| m.poster_path.clone()));
    let not_found = || tauri::http::Response::builder().status(404).body(Vec::new()).unwrap();
    let Some(file) = file else { return not_found() };
    let Ok(bytes) = fs::read(&file) else { return not_found() };
    let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ctype = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "application/octet-stream",
    };
    tauri::http::Response::builder()
        .header("Content-Type", ctype)
        .header("Cache-Control", "max-age=86400")
        .header("Access-Control-Allow-Origin", "*")
        .body(bytes)
        .unwrap()
}

// ---------------------------------------------------------------- mise à jour automatique
// Au démarrage, l'app regarde latest.json dans la dernière Release de ce dépôt (voir tauri.conf.json),
// télécharge la nouvelle version en arrière-plan puis prévient l'interface ("update-ready").
// L'interface installe tout de suite, ou demande d'abord s'il y a des modifications non enregistrées.

/// Mise à jour téléchargée, en attente d'installation.
#[derive(Default)]
struct PendingUpdate(Mutex<Option<(tauri_plugin_updater::Update, Vec<u8>)>>);

/// Seule la version installée se met à jour (l'exe portable n'a pas de désinstalleur à côté de lui).
fn is_installed() -> bool {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("uninstall.exe").exists())).unwrap_or(false)
}

async fn fetch_update(app: AppHandle) -> tauri_plugin_updater::Result<()> {
    let Some(update) = app.updater()?.check().await? else { return Ok(()) };
    let bytes = update.download(|_, _| {}, || {}).await?;
    let version = update.version.clone();
    *app.state::<PendingUpdate>().0.lock().unwrap() = Some((update, bytes));
    let _ = app.emit("update-ready", version);
    Ok(())
}

/// Version téléchargée et prête à installer, s'il y en a une.
#[tauri::command]
fn update_pending(st: tauri::State<PendingUpdate>) -> Option<String> {
    st.0.lock().unwrap().as_ref().map(|(u, _)| u.version.clone())
}

/// Lance l'installateur (petite fenêtre de progression, sans clic) puis redémarre l'app.
#[tauri::command]
fn update_install(app: AppHandle, st: tauri::State<PendingUpdate>) -> Result<(), String> {
    let Some((update, bytes)) = st.0.lock().unwrap().take() else { return Err("aucune mise à jour en attente".into()) };
    update.install(bytes).map_err(|e| e.to_string())?;
    app.restart()
}

// ---------------------------------------------------------------- point d'entrée
fn data_dir_fallback() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(home).join("fr.pzmodmanager.app")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Mode diagnostic : project-manager.exe --dump-state [profil]  (affiche l'état en JSON, sans fenêtre)
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--dump-solo") {
        let st = AppState::new(data_dir_fallback());
        match build_solo_state(&st, args.get(i + 1).cloned(), false) {
            Ok(v) => println!("{}", serde_json::to_string(&json!({"targets": v["profiles"], "labels": v["profileLabels"], "mods": v["mods"], "map": v["map"], "gameVersion": v["gameVersion"]})).unwrap()),
            Err(e) => eprintln!("{e}"),
        }
        return;
    }
    if args.iter().any(|a| a == "--detect-env") {
        let st = AppState::new(data_dir_fallback());
        println!("{}", serde_json::to_string_pretty(&detect_env_data(&st)).unwrap());
        return;
    }
    if args.iter().any(|a| a == "--last-connection") {
        match solo::last_connection() {
            Ok((a, t, lj)) => println!("{}", serde_json::to_string_pretty(&json!({"attempt": a, "time": t, "lastJoined": lj})).unwrap()),
            Err(e) => println!("erreur : {e}"),
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--query") {
        let target = args.get(i + 1).cloned().unwrap_or_default();
        let (h, p) = target.rsplit_once(':').map(|(h, p)| (h.to_string(), p.parse().unwrap_or(16261))).unwrap_or((target, 16261));
        println!("{}", serde_json::to_string_pretty(&query_server(&h, p)).unwrap());
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--dump-state") {
        let st = AppState::new(data_dir_fallback());
        match build_state(&st, args.get(i + 1).cloned(), false) {
            Ok(v) => println!("{}", serde_json::to_string(&v).unwrap()),
            Err(e) => eprintln!("{e}"),
        }
        if let Some(j) = args.iter().position(|a| a == "--dry-run") {
            let prof = args.get(j + 1).cloned().unwrap_or("servertest".into());
            let v = build_state(&st, Some(prof.clone()), false).unwrap();
            let mods: Vec<String> = serde_json::from_value(v["mods"].clone()).unwrap();
            let items = scan_all(&st, false);
            let ws: Vec<String> = serde_json::from_value(v["workshop"].clone()).unwrap();
            let enabled: HashSet<&String> = mods.iter().collect();
            let keep: Vec<String> = ws.iter().filter(|w| items.get(*w).map_or(false, |it| !it.mods.iter().any(|m| enabled.contains(&m.id)))).cloned().collect();
            eprintln!("{}", do_save(&st, &prof, mods, keep, None, true, None).unwrap());
        }
        return;
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let dir = app.path().app_data_dir().unwrap_or_else(|_| data_dir_fallback());
            app.manage(AppState::new(dir));
            paths::apply(&app.state::<AppState>().load_json("settings.json"));
            app.manage(PendingUpdate::default());
            app.manage(server_run::ServerRuns::default());
            // Pas de mise à jour en développement ni pour l'exe portable.
            if !cfg!(debug_assertions) && is_installed() {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = fetch_update(handle).await {
                        eprintln!("mise à jour : {e}"); // hors ligne, etc. : on réessaiera au prochain lancement
                    }
                });
            }
            Ok(())
        })
        .register_uri_scheme_protocol("poster", |ctx, req| poster_response(ctx.app_handle(), req.uri().path()))
        .invoke_handler(tauri::generate_handler![
            get_state, detect_env, env_choose_path, env_reset_path, save, steam, collection, get_conflicts, presets_get, presets_set, backups, restore, open_thing, open_url,
            choose_server_dir, reset_server_dir, server_install_state, server_install_set, server_install_choose, steamcmd_state, steamcmd_choose_target, steamcmd_branches, steamcmd_install, server_run_start, server_run_state, server_run_stop, server_run_admin_password, solo_state, solo_save, servers_get, servers_set, server_query, server_from_log, server_join, server_check_join, ftp_test, ftp_list,
            ftp_pull, ftp_upload, ftp_forget_password, export_ini, update_pending, update_install
        ])
        .run(tauri::generate_context!())
        .expect("erreur au lancement de Project Manager");
}

// ================================================================ mode solo
fn profile_labels(st: &AppState, profiles: &[String]) -> Map<String, Value> {
    let servers = servers_load(st);
    let mut m = Map::new();
    for p in profiles {
        let label = match p.strip_prefix("ftp:") {
            Some(id) => format!("🌐 {} (FTP)", servers.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or(id.to_string())),
            None => p.clone(),
        };
        m.insert(p.clone(), json!(label));
    }
    m
}

pub fn build_solo_state(st: &AppState, target: Option<String>, rescan: bool) -> R<Value> {
    let targets = solo::targets();
    let ids: Vec<String> = targets.iter().filter_map(|t| t["id"].as_str().map(|s| s.to_string())).collect();
    let target = target.filter(|t| ids.contains(t)).unwrap_or_else(|| "default".into());
    let path = solo::target_path(&target)?;
    let f = solo::read(&path)?;
    let items = scan_all(st, rescan);
    let mut labels = Map::new();
    for t in &targets {
        labels.insert(t["id"].as_str().unwrap_or("").to_string(), t["label"].clone());
    }
    let runtime_state = solo::runtime_state();
    let mut state = json!({
        "mode": "solo",
        "profile": target,
        "profiles": ids,
        "profileLabels": labels,
        "iniPath": path,
        "items": items.values().collect::<Vec<_>>(),
        "mods": f.mods,
        "workshop": [],
        "map": f.maps,
        "lastSave": Value::Null,
        "gameVersion": game_version(),
        "gameRunning": runtime_state.is_running(),
        "runtimeState": runtime_state.as_str(),
    });
    if let Some(reason) = runtime_state.reason() {
        state["runtimeReason"] = json!(reason);
    }
    Ok(state)
}

#[tauri::command]
async fn solo_state(app: AppHandle, target: Option<String>, rescan: Option<bool>) -> R<Value> {
    blocking(app, move |st| build_solo_state(st, target, rescan.unwrap_or(false))).await
}

#[tauri::command]
async fn solo_save(app: AppHandle, target: String, mods: Vec<String>, map: Vec<String>, dry_run: Option<bool>) -> R<Value> {
    check_ids(&mods, false)?;
    check_ids(&map, false)?;
    blocking(app, move |_st| {
        let old = solo::read(&solo::target_path(&target)?)?;
        let common_old: Vec<&String> = old.mods.iter().filter(|m| mods.contains(m)).collect();
        let common_new: Vec<&String> = mods.iter().filter(|m| old.mods.contains(m)).collect();
        let diff = json!({
            "modsAdded": mods.iter().filter(|m| !old.mods.contains(m)).collect::<Vec<_>>(),
            "modsRemoved": old.mods.iter().filter(|m| !mods.contains(m)).collect::<Vec<_>>(),
            "orderChanged": common_old != common_new,
            "workshopAdded": [], "workshopRemoved": [], "workshopCount": 0,
            "modsCount": mods.len(), "mapOld": old.maps, "mapNew": map,
        });
        if dry_run.unwrap_or(false) {
            return Ok(json!({"diff": diff}));
        }
        let bak = solo::write(&target, mods, map)?;
        Ok(json!({"diff": diff, "backup": bak}))
    })
    .await
}

// ================================================================ serveurs distants
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ServerEntry {
    id: String,
    name: String,
    host: String,
    port: u16,
    #[serde(default)]
    notes: String,
    /// liste collée à la main si le serveur ne publie pas ses mods
    #[serde(default)]
    manual_mods: Vec<String>,
    #[serde(default)]
    manual_workshop: Vec<String>,
    #[serde(default)]
    ftp: Option<ftp::FtpConfig>,
    /// listes lues dans le .ini récupéré par FTP (source la plus fiable)
    #[serde(default)]
    ini_mods: Vec<String>,
    #[serde(default)]
    ini_workshop: Vec<String>,
    #[serde(default)]
    ini_time: f64,
    /// listes lues dans le journal du jeu (console.txt) après une connexion à ce serveur
    #[serde(default)]
    log_mods: Vec<String>,
    #[serde(default)]
    log_workshop: Vec<String>,
    #[serde(default)]
    log_time: f64,
    /// diagnostic de la dernière tentative de connexion (journal du jeu)
    #[serde(default)]
    conn: Option<Value>,
    /// date de la dernière connexion réussie
    #[serde(default)]
    last_ok: f64,
    #[serde(default)]
    last: Option<Value>,
}

fn servers_load(st: &AppState) -> Vec<ServerEntry> {
    serde_json::from_value(st.load_json("servers.json").get("servers").cloned().unwrap_or(json!([]))).unwrap_or_default()
}

fn servers_store(st: &AppState, list: &[ServerEntry]) -> R<()> {
    st.save_json("servers.json", &json!({"servers": list}))
}

/// Version envoyée à l'interface : le mot de passe chiffré est remplacé par un simple indicateur.
fn server_public(s: &ServerEntry) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    if let Some(f) = v.get_mut("ftp").and_then(|f| f.as_object_mut()) {
        let has = f.get("passwordEnc").and_then(|x| x.as_str()).map_or(false, |x| !x.is_empty());
        f.remove("passwordEnc");
        f.insert("hasPassword".into(), json!(has));
    }
    v
}

#[tauri::command]
async fn servers_get(app: AppHandle) -> R<Value> {
    blocking(app, |st| {
        let list: Vec<Value> = servers_load(st).iter().map(server_public).collect();
        Ok(json!({"servers": list, "history": solo::mp_history(), "gameVersion": game_version()}))
    })
    .await
}

/// Enregistre la liste. Le mot de passe FTP n'est modifié que si `password` est fourni pour cet id.
#[tauri::command]
async fn servers_set(app: AppHandle, servers: Vec<Value>, password_for: Option<String>, password: Option<String>) -> R<Value> {
    blocking(app, move |st| {
        let old = servers_load(st);
        let mut out = Vec::new();
        for v in servers {
            let mut s: ServerEntry = serde_json::from_value(v).map_err(err)?;
            if s.id.is_empty() || !s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err("identifiant de serveur invalide".into());
            }
            let prev = old.iter().find(|o| o.id == s.id);
            if let Some(f) = s.ftp.as_mut() {
                f.password_enc = prev.and_then(|p| p.ftp.as_ref()).map(|p| p.password_enc.clone()).unwrap_or_default();
                if password_for.as_deref() == Some(s.id.as_str()) {
                    if let Some(pw) = &password {
                        f.password_enc = ftp::encrypt_password(pw)?;
                    }
                }
            }
            out.push(s);
        }
        // nettoie le .ini distant des serveurs supprimés
        for o in &old {
            if !out.iter().any(|s| s.id == o.id) {
                let _ = fs::remove_file(remote_dir(st).join(format!("{}.ini", o.id)));
            }
        }
        servers_store(st, &out)?;
        Ok(json!(out.iter().map(server_public).collect::<Vec<_>>()))
    })
    .await
}

fn split_list(v: &str) -> Vec<String> {
    v.split([';', ',']).map(|x| x.trim().trim_start_matches('\\').trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Concatène les règles « mods », « mods0 », « mods1 »… dans l'ordre numérique.
fn gather(rules: &BTreeMap<String, String>, pred: impl Fn(&str) -> bool) -> Vec<String> {
    let mut keys: Vec<(&String, &String)> = rules.iter().filter(|(k, _)| pred(&k.to_lowercase())).collect();
    keys.sort_by_key(|(k, _)| {
        let digits: String = k.chars().filter(|c| c.is_ascii_digit()).collect();
        (k.trim_end_matches(|c: char| c.is_ascii_digit()).to_lowercase(), digits.parse::<u32>().unwrap_or(0))
    });
    let joined: String = keys.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(";");
    split_list(&joined)
}

/// Cherche le port de requête Steam du serveur, puis l'interroge (A2S_INFO + A2S_RULES).
fn query_server(host: &str, game_port: u16) -> Value {
    let host = host.trim();
    let ip = (host, game_port)
        .to_socket_addrs_v4()
        .unwrap_or_else(|| host.to_string());
    let mut candidates: Vec<u16> = Vec::new();
    let mut steam_listed = Value::Null;
    // 1) Steam connaît-il ce serveur ? (donne le port de requête exact)
    if let Ok(resp) = ureq::get(&format!("https://api.steampowered.com/ISteamApps/GetServersAtAddress/v1/?addr={ip}"))
        .timeout(std::time::Duration::from_secs(6))
        .call()
        .and_then(|r| Ok(r.into_string().unwrap_or_default()))
    {
        if let Ok(v) = serde_json::from_str::<Value>(&resp) {
            let pz: Vec<&Value> = v["response"]["servers"].as_array().map(|a| a.iter().filter(|s| s["appid"].as_u64() == Some(108600)).collect()).unwrap_or_default();
            steam_listed = json!(pz.len());
            for s in pz {
                let qport = s["addr"].as_str().and_then(|a| a.rsplit_once(':')).and_then(|(_, p)| p.parse::<u16>().ok());
                if let Some(q) = qport {
                    if s["gameport"].as_u64() == Some(game_port as u64) {
                        candidates.insert(0, q);
                    } else {
                        candidates.push(q);
                    }
                }
            }
        }
    }
    // 2) ports usuels en secours
    for p in [game_port, game_port.wrapping_add(1), 27015, 16261] {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    }
    // interroge tous les candidats en parallèle, garde la première réponse dans l'ordre de priorité
    let handles: Vec<_> = candidates
        .iter()
        .map(|&p| {
            let h = ip.clone();
            std::thread::spawn(move || (p, a2s::ask(&h, p, std::time::Duration::from_millis(2500))))
        })
        .collect();
    let mut results: Vec<(u16, Result<a2s::Answer, String>)> = handles.into_iter().filter_map(|h| h.join().ok()).collect();
    results.sort_by_key(|(p, _)| candidates.iter().position(|c| c == p));
    let tried: Vec<u16> = candidates.clone();
    for (p, r) in results {
        if let Ok(a) = r {
            let rules = a.rules.clone().unwrap_or_default();
            let mods = gather(&rules, |k| k == "mods" || (k.starts_with("mods") && k[4..].chars().all(|c| c.is_ascii_digit())) || k == "mod" || k == "modids");
            let workshop = gather(&rules, |k| k.starts_with("workshop"));
            let version = rules.iter().find(|(k, _)| k.eq_ignore_ascii_case("version")).map(|(_, v)| v.clone()).unwrap_or(a.info.version.clone());
            // le jeu ne publie qu'un extrait de « mods » (≈120 caractères) mais donne le total dans « modCount »
            let mod_count = rules.iter().find(|(k, _)| k.eq_ignore_ascii_case("modCount")).and_then(|(_, v)| v.trim().parse::<usize>().ok());
            let truncated = mod_count.map_or(false, |n| n > mods.len());
            return json!({
                "online": true, "host": host, "ip": ip, "gamePort": game_port, "queryPort": p, "ping": a.ping_ms as u64,
                "info": a.info, "rules": rules, "rulesAvailable": a.rules.is_some(),
                "mods": mods, "workshop": workshop, "version": version, "modCount": mod_count, "modsTruncated": truncated,
                "steamListed": steam_listed, "tried": tried, "time": now(),
            });
        }
    }
    json!({"online": false, "host": host, "ip": ip, "gamePort": game_port, "steamListed": steam_listed, "tried": tried, "time": now()})
}

trait ToV4 {
    fn to_socket_addrs_v4(&self) -> Option<String>;
}
impl ToV4 for (&str, u16) {
    fn to_socket_addrs_v4(&self) -> Option<String> {
        use std::net::ToSocketAddrs;
        self.to_socket_addrs().ok()?.find(|a| a.is_ipv4()).map(|a| a.ip().to_string())
    }
}

#[tauri::command]
async fn server_query(app: AppHandle, id: Option<String>, host: String, port: u16) -> R<Value> {
    blocking(app, move |st| {
        let r = query_server(&host, port);
        if let Some(id) = id {
            let mut list = servers_load(st);
            if let Some(s) = list.iter_mut().find(|s| s.id == id) {
                s.last = Some(r.clone());
                servers_store(st, &list)?;
            }
        }
        Ok(r)
    })
    .await
}

/// Enregistre une tentative lue dans le journal du jeu pour ce serveur : listes complètes et diagnostic.
fn apply_attempt(s: &mut ServerEntry, a: &solo::Attempt, time: f64) {
    if !a.mods.is_empty() {
        s.log_mods = a.mods.clone();
    }
    if !a.workshop.is_empty() {
        s.log_workshop = a.workshop.clone();
    }
    if !a.mods.is_empty() || !a.workshop.is_empty() {
        s.log_time = time;
    }
    if a.outcome == "ok" {
        s.last_ok = time;
    }
    let mut v = serde_json::to_value(a).unwrap_or(Value::Null);
    v["time"] = json!(time);
    s.conn = Some(v);
}

/// Lit la dernière tentative dans le journal du jeu et l'enregistre pour ce serveur (bouton « Lire depuis le jeu »).
#[tauri::command]
async fn server_from_log(app: AppHandle, id: String) -> R<Value> {
    blocking(app, move |st| {
        let (a, time, last_joined) = solo::last_connection()?;
        let mut list = servers_load(st);
        let s = list.iter_mut().find(|s| s.id == id).ok_or("serveur inconnu")?;
        apply_attempt(s, &a, time);
        let out = json!({"server": server_public(s), "lastJoined": last_joined});
        servers_store(st, &list)?;
        Ok(out)
    })
    .await
}

/// « Rejoindre » : retient le serveur et l'heure, puis lance le jeu via Steam avec +connect.
#[tauri::command]
async fn server_join(app: AppHandle, id: String, address: String) -> R<()> {
    let ok = !address.is_empty() && address.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
    if !ok {
        return Err("adresse invalide".into());
    }
    let a2 = app.clone();
    blocking(app, move |st| st.save_json("join.json", &json!({"id": id, "time": now()}))).await?;
    a2.opener().open_url(format!("steam://run/108600//+connect%20{address}/"), None::<&str>).map_err(err)
}

/// Après un « Rejoindre » : si le jeu a écrit son journal depuis, attribue la tentative à ce serveur.
/// Renvoie le serveur mis à jour, ou null (rien de nouveau, ou tentative encore en cours).
#[tauri::command]
async fn server_check_join(app: AppHandle) -> R<Value> {
    blocking(app, move |st| {
        let j = st.load_json("join.json");
        let (Some(id), Some(t)) = (j["id"].as_str().map(String::from), j["time"].as_f64()) else { return Ok(Value::Null) };
        let clear = |st: &AppState| st.save_json("join.json", &json!({}));
        if now() - t > 12.0 * 3600.0 {
            clear(st)?;
            return Ok(Value::Null);
        }
        let Ok((a, time, last_joined)) = solo::last_connection() else { return Ok(Value::Null) };
        // tentative antérieure au clic (jeu déjà lancé, ou pas encore de nouvelle tentative), ou encore en cours
        if time + 10.0 < t || a.outcome == "pending" {
            return Ok(Value::Null);
        }
        let mut list = servers_load(st);
        let Some(s) = list.iter_mut().find(|s| s.id == id) else {
            clear(st)?;
            return Ok(Value::Null);
        };
        // une partie enregistrée après le clic sur un autre serveur : la tentative n'est pas celle-ci
        if let Some(lj) = last_joined {
            let other = lj["host"].as_str() != Some(s.host.as_str()) || lj["port"].as_u64() != Some(s.port as u64);
            if other && lj["last"].as_f64().unwrap_or(0.0) > t {
                clear(st)?;
                return Ok(Value::Null);
            }
        }
        apply_attempt(s, &a, time);
        let out = server_public(s);
        servers_store(st, &list)?;
        clear(st)?;
        Ok(out)
    })
    .await
}

// ================================================================ FTP
fn ftp_of(st: &AppState, id: &str) -> R<ftp::FtpConfig> {
    servers_load(st).into_iter().find(|s| s.id == id).and_then(|s| s.ftp).ok_or_else(|| "FTP non configuré pour ce serveur".to_string())
}

/// Teste une configuration (mot de passe saisi, ou celui enregistré si vide) et liste le dossier de départ.
#[tauri::command]
async fn ftp_test(app: AppHandle, id: String, config: ftp::FtpConfig, password: Option<String>) -> R<Value> {
    blocking(app, move |st| {
        let mut cfg = config;
        if password.as_deref().map_or(true, |p| p.is_empty()) {
            cfg.password_enc = ftp_of(st, &id).map(|c| c.password_enc).unwrap_or_default();
        }
        let pw = password.filter(|p| !p.is_empty());
        let mut s = ftp::Session::open(&cfg, pw.as_deref())?;
        let pwd = s.pwd().unwrap_or_else(|_| "/".into());
        let entries = s.list(&pwd).unwrap_or_default();
        let found = if cfg.ini_path.is_empty() { None } else { Some(s.get(&cfg.ini_path).is_ok()) };
        s.close();
        Ok(json!({"pwd": pwd, "entries": entries.iter().map(|(n, d, sz)| json!({"name": n, "dir": d, "size": sz})).collect::<Vec<_>>(), "iniFound": found}))
    })
    .await
}

#[tauri::command]
async fn ftp_list(app: AppHandle, id: String, dir: String) -> R<Value> {
    blocking(app, move |st| {
        let cfg = ftp_of(st, &id)?;
        let mut s = ftp::Session::open(&cfg, None)?;
        let entries = s.list(&dir)?;
        s.close();
        Ok(json!(entries.iter().map(|(n, d, sz)| json!({"name": n, "dir": d, "size": sz})).collect::<Vec<_>>()))
    })
    .await
}

/// Télécharge le .ini distant dans la copie locale (profil « ftp:<id> »), en sauvegardant l'ancienne copie.
#[tauri::command]
async fn ftp_pull(app: AppHandle, id: String) -> R<Value> {
    blocking(app, move |st| {
        runtime::ensure_remote_confirmation(
            &format!("ftp:{id}"),
            runtime::RemoteOperation::PullLocal,
            false,
            None,
        )?;
        let cfg = ftp_of(st, &id)?;
        if cfg.ini_path.trim().is_empty() {
            return Err("indique le chemin du .ini sur le serveur".into());
        }
        let mut s = ftp::Session::open(&cfg, None)?;
        let data = s.get(&cfg.ini_path)?;
        s.close();
        if !String::from_utf8_lossy(&data).lines().any(|l| l.starts_with("Mods=") || l.starts_with("WorkshopItems=") || l.starts_with("PublicName=")) {
            return Err("le fichier récupéré ne ressemble pas à un .ini de serveur Project Zomboid".into());
        }
        let _g = st.ini_lock.lock().unwrap();
        let dir = remote_dir(st);
        fs::create_dir_all(&dir).map_err(err)?;
        let local = dir.join(format!("{id}.ini"));
        let profile = format!("ftp:{id}");
        if local.is_file() {
            let _ = backup(st, &profile, "-avant-telechargement");
        }
        fs::write(&local, &data).map_err(err)?;
        refresh_ini_lists(st, &id);
        Ok(json!({"profile": profile, "bytes": data.len()}))
    })
    .await
}

/// Mémorise Mods= / WorkshopItems= de la copie locale du .ini distant, pour la comparaison.
fn refresh_ini_lists(st: &AppState, id: &str) {
    let Ok(ini) = Ini::read(&remote_dir(st).join(format!("{id}.ini"))) else { return };
    let mut list = servers_load(st);
    if let Some(s) = list.iter_mut().find(|s| s.id == id) {
        s.ini_mods = ini.get("Mods");
        s.ini_workshop = ini.get("WorkshopItems");
        s.ini_time = now();
        let _ = servers_store(st, &list);
    }
}

/// Envoie la copie locale vers le serveur, après avoir sauvegardé la version distante actuelle.
fn ftp_push(st: &AppState, id: &str, confirm_remote_server_stopped: Option<bool>) -> R<String> {
    runtime::ensure_remote_confirmation(
        &format!("ftp:{id}"),
        runtime::RemoteOperation::Upload,
        false,
        confirm_remote_server_stopped,
    )?;
    let cfg = ftp_of(st, id)?;
    let profile = format!("ftp:{id}");
    let data = fs::read(ini_path(st, &profile)?).map_err(err)?;
    let mut s = ftp::Session::open(&cfg, None)?;
    if let Ok(remote) = s.get(&cfg.ini_path) {
        let dir = st.backup_dir();
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join(format!("{}.ini.{}-distant.bak", safe_name(&profile), chrono::Local::now().format("%Y%m%d-%H%M%S"))), remote);
    }
    s.put(&cfg.ini_path, &data)?;
    s.close();
    refresh_ini_lists(st, id);
    Ok(format!("Envoyé sur {} ({})", cfg.host, cfg.ini_path))
}

#[tauri::command]
async fn ftp_upload(app: AppHandle, id: String, confirm_remote_server_stopped: Option<bool>) -> R<String> {
    blocking(app, move |st| ftp_push(st, &id, confirm_remote_server_stopped)).await
}

#[tauri::command]
async fn ftp_forget_password(app: AppHandle, id: String) -> R<()> {
    blocking(app, move |st| {
        let mut list = servers_load(st);
        if let Some(f) = list.iter_mut().find(|s| s.id == id).and_then(|s| s.ftp.as_mut()) {
            f.password_enc.clear();
        }
        servers_store(st, &list)
    })
    .await
}

// ================================================================ export
#[tauri::command]
async fn export_ini(app: AppHandle, mode: Option<String>, profile: String) -> R<Option<String>> {
    let st = app.state::<AppState>();
    let (src, name) = if mode.as_deref() == Some("solo") {
        (solo::target_path(&profile)?, format!("{}-mods.txt", profile.replace([':', '/'], "_")))
    } else {
        let p = ini_path(&st, &profile)?;
        let label = profile_labels(&st, &[profile.clone()]).get(&profile).and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or(profile.clone());
        let clean: String = label.chars().filter(|c| c.is_alphanumeric() || " ._-()".contains(*c)).collect();
        (p, format!("{}.ini", clean.trim().replace(' ', "_")))
    };
    let picked = app.dialog().file().set_title("Exporter").set_file_name(&name).blocking_save_file();
    let Some(dst) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    fs::copy(&src, &dst).map_err(err)?;
    Ok(Some(dst.to_string_lossy().to_string()))
}

#[cfg(test)]
mod workshop_tests {
    use super::*;

    fn item(wid: &str, mods: &[&str]) -> Item {
        Item {
            wid: wid.into(), size: 0, mtime: 0.0, installed_updated: 0, path: PathBuf::new(),
            mods: mods.iter().map(|m| ModInfo { id: m.to_string(), ..ModInfo::default() }).collect(),
        }
    }

    #[test]
    fn remote_keeps_unknown_items() {
        let mut items = BTreeMap::new();
        items.insert("1".to_string(), item("1", &["A"]));
        items.insert("2".to_string(), item("2", &["B"]));
        let old = vec!["9".to_string(), "1".to_string(), "2".to_string()];
        let mods = vec!["A".to_string()];
        assert_eq!(compute_workshop(&items, &mods, &old, &[], false), vec!["1"]);
        assert_eq!(compute_workshop(&items, &mods, &old, &[], true), vec!["9", "1"]);
    }

    fn test_app_state() -> (AppState, PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let data_dir = std::env::temp_dir().join(format!(
            "pzmm-server-install-settings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let server_dir = data_dir.join("profiles");
        fs::create_dir_all(&server_dir).unwrap();
        let st = AppState::new(data_dir.clone());
        st.save_json(
            "settings.json",
            &json!({"serverDir": server_dir.to_string_lossy()}),
        )
        .unwrap();
        (st, data_dir)
    }

    fn write_complete_server_install(root: &Path) {
        for relative in [
            "StartServer64.bat",
            "jre64/bin/java.exe",
            "java/example.jar",
            "natives/example.dll",
        ] {
            let file = root.join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"fixture").unwrap();
        }
    }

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

    #[test]
    fn server_install_associations_reject_ftp_and_missing_local_profiles() {
        let (st, data_dir) = test_app_state();
        assert!(local_server_profile_path(&st, "ftp:alpha").is_err());
        assert!(local_server_profile_path(&st, "missing").is_err());

        let profile_path = st.server_dir().join("alpha.ini");
        fs::write(&profile_path, b"").unwrap();
        assert_eq!(local_server_profile_path(&st, "alpha").unwrap(), profile_path);
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn invalid_server_install_path_is_reported_and_clear_preserves_other_profiles() {
        let (st, data_dir) = test_app_state();
        fs::write(st.server_dir().join("alpha.ini"), b"").unwrap();

        let mut settings = st.load_json("settings.json");
        set_install_path(
            &mut settings,
            "alpha",
            Some(data_dir.join("missing-install").to_string_lossy().to_string()),
        );
        set_install_path(&mut settings, "beta", Some("D:/Shared Install".into()));
        st.save_json("settings.json", &settings).unwrap();

        let state =
            server_install_state_data_with_candidates(&st, "alpha", Vec::new()).unwrap();
        assert_eq!(state["state"], "invalid");
        assert!(!state["missing"].as_array().unwrap().is_empty());
        assert_eq!(
            state["path"],
            data_dir.join("missing-install").to_string_lossy().as_ref()
        );

        set_install_path(&mut settings, "alpha", None);
        assert!(settings["serverInstallPaths"].get("alpha").is_none());
        assert_eq!(settings["serverInstallPaths"]["beta"], "D:/Shared Install");
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn server_install_root_revalidates_profile_association_and_install() {
        let (st, data_dir) = test_app_state();
        let profile_path = st.server_dir().join("alpha.ini");
        fs::write(&profile_path, b"").unwrap();
        let install = data_dir.join("dedicated");

        assert!(server_install_root(&st, "ftp:alpha").is_err());
        assert!(server_install_root(&st, "alpha").is_err());
        assert!(server_install_root(&st, "../world").is_err());

        let mut settings = st.load_json("settings.json");
        set_install_path(
            &mut settings,
            "alpha",
            Some(install.to_string_lossy().to_string()),
        );
        st.save_json("settings.json", &settings).unwrap();
        assert!(server_install_root(&st, "alpha").is_err());

        write_complete_server_install(&install);
        assert!(server_install_root(&st, "alpha").is_ok());

        fs::remove_file(install.join("StartServer64.bat")).unwrap();
        assert!(server_install_root(&st, "alpha").is_err());
        fs::write(install.join("StartServer64.bat"), b"fixture").unwrap();
        fs::remove_file(profile_path).unwrap();
        assert!(server_install_root(&st, "alpha").is_err());
        let _ = fs::remove_dir_all(data_dir);
    }
}
