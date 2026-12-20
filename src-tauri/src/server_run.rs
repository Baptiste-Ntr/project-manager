//! Démarrage direct du serveur dédié local et diffusion de ses journaux.
//!
//! Choix d'architecture (validés sur un serveur et un monde jetables, voir README) :
//! - le serveur est lancé directement avec le Java de l'installation, jamais via Steam ni via `StartServer64.bat` ;
//! - l'application tient ses trois tubes (stdin, stdout, stderr) : stdin sert au mot de passe administrateur du
//!   premier démarrage et servira à `save`/`quit` (ticket d'arrêt propre) ;
//! - aucun Job Object, aucun arrêt forcé : si l'application se ferme, le serveur continue de tourner, mais l'application
//!   ne voit plus ses journaux ni ne peut lui parler ;
//! - les essais utilisent un `-cachedir` dédié, qui isole entièrement `Server`, `Saves` et `Logs` du dossier Zomboid réel.

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const MIN_MEMORY_MB: u32 = 1024;
pub(crate) const MAX_MEMORY_MB: u32 = 65536;
pub(crate) const DEFAULT_MEMORY_MB: u32 = 4096;
/// Nombre maximal de lignes de journal gardées par l'application (les plus anciennes sont écartées).
pub(crate) const LOG_MAX_LINES: usize = 2000;
/// Longueur maximale d'une ligne de journal, en octets UTF-8 (le reste de la ligne est écarté).
pub(crate) const LOG_MAX_LINE_BYTES: usize = 4000;
/// Nombre maximal de lignes envoyées à l'interface par événement.
const EMIT_MAX_LINES: usize = 500;
const EMIT_INTERVAL: Duration = Duration::from_millis(150);
/// Délai au-delà duquel l'arrêt est jugé trop long : on propose une marche manuelle, sans jamais forcer.
const STOP_TIMEOUT: Duration = Duration::from_secs(120);
const TRIAL_MARKER_FILE: &str = ".pzmm-essai";

const MARKER_STARTED: &str = "*** SERVER STARTED ****";
const MARKER_ADMIN_ENTER: &str = "Enter new administrator password";
const MARKER_ADMIN_CONFIRM: &str = "Confirm the password";

const FALLBACK_MAIN_CLASS: &str = "zombie.network.GameServer";
const FALLBACK_CLASSPATH: [&str; 2] = ["java/", "java/projectzomboid.jar"];
const FALLBACK_VM_ARGS: [&str; 6] = [
    "-Djava.awt.headless=true",
    "-Dzomboid.steam=1",
    "-Dzomboid.znetlog=1",
    "-XX:+UseZGC",
    "-XX:-CreateCoredumpOnCrash",
    "-XX:-OmitStackTraceInFastThrow",
];

// ---------------------------------------------------------------- commande de lancement
pub(crate) struct LaunchSpec {
    pub(crate) current_dir: PathBuf,
    pub(crate) command: OsString,
    pub(crate) args: Vec<OsString>,
}

struct VmConfig {
    main_class: String,
    classpath: Vec<String>,
    vm_args: Vec<String>,
}

fn safe_arg(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_control()) && !value.contains('"')
}

fn safe_relative(value: &str) -> bool {
    safe_arg(value)
        && !Path::new(value).is_absolute()
        && !value.split(['/', '\\']).any(|part| part == "..")
        && !value.contains(':')
}

fn fallback_vm_config() -> VmConfig {
    VmConfig {
        main_class: FALLBACK_MAIN_CLASS.into(),
        classpath: FALLBACK_CLASSPATH.iter().map(|s| (*s).into()).collect(),
        vm_args: FALLBACK_VM_ARGS.iter().map(|s| (*s).into()).collect(),
    }
}

/// Lit `ProjectZomboid64.json` (la source de vérité du jeu : Steam réécrit `StartServer64.bat` à la validation).
/// Retombe sur les valeurs du `.bat` fourni avec le serveur si le fichier manque ou est inattendu.
fn read_vm_config(root: &Path) -> VmConfig {
    let parsed = fs::read_to_string(root.join("ProjectZomboid64.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let Some(json) = parsed else { return fallback_vm_config() };

    let main_class = json
        .get("mainClass")
        .and_then(Value::as_str)
        .map(|s| s.replace('/', "."))
        .filter(|s| safe_arg(s) && s.chars().all(|c| c.is_alphanumeric() || "._$".contains(c)));
    let classpath: Option<Vec<String>> = json.get("classpath").and_then(Value::as_array).map(|a| {
        a.iter().filter_map(Value::as_str).map(str::to_string).collect()
    });
    let classpath = classpath.filter(|c| !c.is_empty() && c.iter().all(|e| safe_relative(e)));
    let (Some(main_class), Some(classpath)) = (main_class, classpath) else { return fallback_vm_config() };

    let collect = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let mut vm_args = collect(json.get("vmArgs"));
    vm_args.extend(collect(json.get("windows").and_then(|w| w.get("10")).and_then(|w| w.get("vmArgs"))));
    // la mémoire vient du champ validé de l'application, pas du fichier
    vm_args.retain(|a| safe_arg(a) && a.starts_with('-') && !a.starts_with("-Xmx") && !a.starts_with("-Xms"));
    if vm_args.is_empty() {
        return fallback_vm_config();
    }
    VmConfig { main_class, classpath, vm_args }
}

pub(crate) fn validate_memory(memory_mb: u32) -> Result<u32, String> {
    if (MIN_MEMORY_MB..=MAX_MEMORY_MB).contains(&memory_mb) {
        Ok(memory_mb)
    } else {
        Err(format!("mémoire invalide : choisis une valeur entre {MIN_MEMORY_MB} et {MAX_MEMORY_MB} Mo"))
    }
}

/// Commande de lancement : Java de l'installation, profil explicite, mémoire validée, `-cachedir` optionnel.
/// Chaque valeur est un argument séparé : rien ne passe par un interpréteur de commandes.
pub(crate) fn launch_spec(
    root: &Path,
    profile: &str,
    memory_mb: u32,
    data_dir: Option<&Path>,
) -> Result<LaunchSpec, String> {
    if !crate::valid_local_profile_name(profile) {
        return Err("profil local invalide".into());
    }
    let validation = crate::server_install::validate_installation(root);
    if !validation.valid {
        return Err(format!("installation incomplète : {}", validation.missing.join(", ")));
    }
    let memory_mb = validate_memory(memory_mb)?;
    let config = read_vm_config(root);
    for entry in &config.classpath {
        if !root.join(entry.trim_end_matches(['/', '\\'])).exists() {
            return Err(format!("installation incomplète : {}", entry.replace('/', "\\")));
        }
    }

    let mut args: Vec<OsString> = config.vm_args.iter().map(OsString::from).collect();
    args.push(format!("-Xms{memory_mb}m").into());
    args.push(format!("-Xmx{memory_mb}m").into());
    args.push("-cp".into());
    args.push(config.classpath.join(";").into());
    args.push(config.main_class.into());
    args.extend(["-statistic", "0", "-servername"].map(OsString::from));
    args.push(profile.into());
    if let Some(dir) = data_dir {
        let mut arg = OsString::from("-cachedir=");
        arg.push(dir);
        args.push(arg);
    }
    Ok(LaunchSpec {
        current_dir: root.to_path_buf(),
        command: root.join("jre64").join("bin").join("java.exe").into_os_string(),
        args,
    })
}

// ---------------------------------------------------------------- dossier de données (essais)
fn normalize(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    text.trim_start_matches("\\\\?\\").trim_end_matches('\\').to_lowercase()
}

fn overlaps(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}\\")) || b.starts_with(&format!("{a}\\"))
}

/// Valide (et crée) le `cachedir` d'un essai : absolu, sans `..`, jamais une racine, jamais le dossier Zomboid réel
/// (ni un dossier qui le contient ou qui est dedans), et vide ou déjà marqué comme dossier d'essai.
pub(crate) fn prepare_trial_dir(dir: &Path, protected: &[PathBuf]) -> Result<PathBuf, String> {
    let text = dir.to_string_lossy();
    if text.chars().any(|c| c.is_control()) || text.contains('"') {
        return Err("dossier de données invalide : caractères interdits".into());
    }
    if !dir.is_absolute() {
        return Err("dossier de données invalide : un chemin absolu est requis".into());
    }
    if dir.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("dossier de données invalide : « .. » est interdit".into());
    }
    if !dir.components().any(|c| matches!(c, Component::Normal(_))) {
        return Err("dossier de données invalide : une racine de disque est interdite".into());
    }

    // contrôle avant toute création : un essai ne doit même pas créer de dossier dans le Zomboid réel
    let overlaps_protected = |candidate: &str| protected.iter().any(|p| overlaps(candidate, &normalize(p)));
    let refusal = "dossier de données refusé : un essai ne doit jamais utiliser le dossier Zomboid réel (ni un dossier qui le contient)";
    if overlaps_protected(&normalize(dir)) {
        return Err(refusal.into());
    }
    let marker = dir.join(TRIAL_MARKER_FILE);
    if dir.exists() {
        if !dir.is_dir() {
            return Err("dossier de données invalide : ce chemin n'est pas un dossier".into());
        }
        let empty = fs::read_dir(dir).map_err(|e| format!("dossier de données illisible : {e}"))?.next().is_none();
        if !empty && !marker.is_file() {
            return Err(
                "dossier de données refusé : il n'est pas vide et n'a pas été créé par un essai de l'application".into(),
            );
        }
    } else {
        fs::create_dir_all(dir).map_err(|e| format!("impossible de créer le dossier de données : {e}"))?;
    }
    // second contrôle sur le chemin réel (liens, jonctions, 8.3) ; on retire le dossier vide qu'on vient de créer
    if overlaps_protected(&normalize(dir)) {
        let _ = fs::remove_dir(dir);
        return Err(refusal.into());
    }
    if !marker.is_file() {
        fs::write(&marker, "Dossier d'essai du serveur dédié créé par Project Manager.\r\n")
            .map_err(|e| format!("impossible d'écrire dans le dossier de données : {e}"))?;
    }
    Ok(dir.to_path_buf())
}

// ---------------------------------------------------------------- ports
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Ports {
    pub(crate) game: u16,
    pub(crate) udp: u16,
    /// Port RCON, seulement si un mot de passe RCON est défini (sinon le serveur ne l'ouvre pas).
    pub(crate) rcon: Option<u16>,
}

pub(crate) fn read_ports(ini: Option<&Path>) -> Ports {
    let text = ini.and_then(|p| fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let value = |key: &str| -> Option<String> {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(&format!("{key}=")).map(|v| v.trim().to_string()))
    };
    let port = |key: &str, default: u16| value(key).and_then(|v| v.parse::<u16>().ok()).filter(|p| *p != 0).unwrap_or(default);
    let rcon_password = value("RCONPassword").unwrap_or_default();
    Ports {
        game: port("DefaultPort", 16261),
        udp: port("UDPPort", 16262),
        rcon: (!rcon_password.is_empty()).then(|| port("RCONPort", 27015)),
    }
}

/// Un monde de serveur réel existe-t-il déjà ? Le serveur range sa partie dans `Zomboid\Saves\Multiplayer\<profil>`
/// (à ne pas confondre avec les caches du client, `<ip>_<port>_<hash>`, au même endroit).
pub(crate) fn world_exists(zomboid: &Path, profile: &str) -> bool {
    let dir = zomboid.join("Saves").join("Multiplayer").join(profile);
    fs::read_dir(dir).map(|mut entries| entries.next().is_some()).unwrap_or(false)
}

/// Adresse de ce PC sur le réseau local (celle qu'un ami chez toi utiliserait). « Connecter » un socket UDP ne
/// envoie aucun paquet : on lit seulement l'interface que le système choisirait pour sortir.
pub(crate) fn lan_ip() -> Option<String> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified() && ip.is_ipv4()).then(|| ip.to_string())
}

pub(crate) fn check_ports_free(ports: &Ports) -> Result<(), String> {
    for port in [ports.game, ports.udp] {
        if UdpSocket::bind(("0.0.0.0", port)).is_err() {
            return Err(format!("le port UDP {port} est déjà utilisé : un autre serveur ou programme l'occupe"));
        }
    }
    if let Some(port) = ports.rcon {
        if TcpListener::bind(("0.0.0.0", port)).is_err() {
            return Err(format!("le port RCON {port} (TCP) est déjà utilisé : un autre serveur ou programme l'occupe"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- lecture des journaux
/// Découpe un flux d'octets en lignes bornées : UTF-8 tolérant, caractères de contrôle retirés, lignes trop longues tronquées.
#[derive(Default)]
pub(crate) struct LineSplitter {
    pending: Vec<u8>,
    discarding: bool,
}

fn clean_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| *c == '\t' || !c.is_control())
        .collect()
}

impl LineSplitter {
    pub(crate) fn feed(&mut self, data: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in data {
            if byte == b'\n' {
                if self.discarding {
                    self.discarding = false;
                } else {
                    lines.push(clean_line(&self.pending));
                }
                self.pending.clear();
            } else if !self.discarding {
                if self.pending.len() >= LOG_MAX_LINE_BYTES {
                    lines.push(clean_line(&self.pending));
                    self.pending.clear();
                    self.discarding = true;
                } else {
                    self.pending.push(byte);
                }
            }
        }
        lines
    }

    /// Ligne incomplète en cours (une invite sans retour à la ligne, par exemple).
    pub(crate) fn partial(&self) -> String {
        if self.discarding { String::new() } else { clean_line(&self.pending) }
    }

    pub(crate) fn take_partial(&mut self) -> Option<String> {
        let text = self.partial();
        self.pending.clear();
        (!text.is_empty()).then_some(text)
    }
}

// ---------------------------------------------------------------- diagnostic des échecs
/// Cause probable d'un arrêt, d'après une ligne du serveur. Ne sert qu'à expliquer un échec : rien n'est corrigé automatiquement.
pub(crate) fn diagnose_line(text: &str) -> Option<String> {
    if let Some(rest) = text.split("onItemNotDownloaded itemID=").nth(1) {
        let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let code: String = rest.split("result=").nth(1).unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
        if !id.is_empty() {
            let code = if code.is_empty() { String::new() } else { format!(" (code Steam {code})") };
            return Some(format!(
                "Steam n'a pas pu télécharger l'item Workshop {id}{code}. Le serveur refuse de démarrer tant qu'un item de WorkshopItems n'est pas téléchargé : vérifie que Steam est lancé et connecté et que l'item existe toujours, ou désactive-le (onglet Problèmes) puis réessaie."
            ));
        }
    }
    if text.contains("OutOfMemoryError") || text.contains("Could not reserve enough space") || text.contains("Invalid maximum heap size") || text.contains("insufficient memory") {
        return Some("Mémoire insuffisante : diminue la mémoire du serveur (ou libère de la RAM) puis réessaie.".into());
    }
    if text.contains("Address already in use") || text.contains("BindException") {
        return Some("Un port du serveur est déjà utilisé par un autre programme.".into());
    }
    if text.contains("Unsupported class file major version") || text.contains("UnsupportedClassVersionError") {
        return Some("La version de Java de l'installation ne correspond pas au serveur : valide ou réinstalle les fichiers du serveur.".into());
    }
    None
}

// ---------------------------------------------------------------- état d'un lancement
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RunState {
    Starting,
    Running,
    /// `save` puis `quit` envoyés : on attend la fin réelle du processus avant de confirmer.
    Stopping,
    Stopped,
    Failed,
}

impl RunState {
    pub(crate) fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Stopping)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunMode {
    /// Profil réel : fichiers habituels dans le dossier Zomboid de l'utilisateur.
    Real,
    /// Essai isolé : `-cachedir` dédié, monde jetable.
    Trial,
}

impl RunMode {
    pub(crate) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "real" => Ok(Self::Real),
            "trial" => Ok(Self::Trial),
            _ => Err("mode de lancement inconnu".into()),
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Real => "real",
            Self::Trial => "trial",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prompt {
    None,
    Enter,
    Confirm,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct LogLine {
    pub(crate) seq: u64,
    pub(crate) stream: &'static str,
    pub(crate) text: String,
}

pub(crate) struct Run {
    id: u64,
    profile: String,
    mode: RunMode,
    memory_mb: u32,
    data_dir: Option<PathBuf>,
    pid: Option<u32>,
    state: RunState,
    started_at: u64,
    ended_at: Option<u64>,
    exit_code: Option<i32>,
    reason: Option<String>,
    /// Cause probable d'un échec, déduite des messages du serveur (la première reconnue est gardée).
    hint: Option<String>,
    logs: VecDeque<LogLine>,
    next_seq: u64,
    emitted_seq: u64,
    state_dirty: bool,
    stdin: Option<ChildStdin>,
    prompt: Prompt,
    password: Option<String>,
    password_done: bool,
    trial_password: Option<String>,
    /// Vrai quand l'arrêt demandé dépasse `STOP_TIMEOUT` (le processus tourne toujours).
    stop_slow: bool,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Run {
    fn push_line(&mut self, stream: &'static str, text: String) {
        self.next_seq += 1;
        self.logs.push_back(LogLine { seq: self.next_seq, stream, text });
        while self.logs.len() > LOG_MAX_LINES {
            self.logs.pop_front();
        }
    }

    fn set_state(&mut self, state: RunState) {
        if self.state != state {
            self.state = state;
            self.state_dirty = true;
        }
    }

    /// Réagit aux marqueurs connus : démarrage terminé, invites du mot de passe administrateur.
    fn observe(&mut self, text: &str) {
        if self.hint.is_none() {
            self.hint = diagnose_line(text);
        }
        if self.state == RunState::Starting && text.contains(MARKER_STARTED) {
            self.set_state(RunState::Running);
        }
        if self.password_done {
            return;
        }
        if text.contains(MARKER_ADMIN_ENTER) {
            self.prompt = Prompt::Enter;
            self.state_dirty = true;
            self.answer_prompt();
        } else if text.contains(MARKER_ADMIN_CONFIRM) {
            self.prompt = Prompt::Confirm;
            self.state_dirty = true;
            self.answer_prompt();
        }
    }

    /// Répond à l'invite en cours si le mot de passe est connu. Le mot de passe n'est jamais journalisé.
    fn answer_prompt(&mut self) {
        if self.prompt == Prompt::None {
            return;
        }
        let Some(password) = self.password.clone() else { return };
        let Some(stdin) = self.stdin.as_mut() else { return };
        // une seule écriture (mot de passe + fin de ligne) : une écriture scindée peut être lue comme deux lignes
        let mut line = password.into_bytes();
        line.push(b'\n');
        let written = stdin.write_all(&line).and_then(|_| stdin.flush());
        if written.is_err() {
            self.push_line("app", "Impossible d'envoyer le mot de passe administrateur au serveur.".into());
            return;
        }
        if self.prompt == Prompt::Confirm {
            self.password = None;
            self.password_done = true;
        }
        self.prompt = Prompt::None;
        self.state_dirty = true;
    }

    fn finished(&mut self, code: Option<i32>) {
        let was_running = self.state == RunState::Running;
        self.exit_code = code;
        self.ended_at = Some(unix_now());
        self.stdin = None;
        self.password = None;
        self.prompt = Prompt::None;
        let described = code.map(|c| format!("code {c}")).unwrap_or_else(|| "sans code de sortie".into());
        let cause = self.hint.as_ref().map(|h| format!(" Cause probable : {h}")).unwrap_or_default();
        if self.state == RunState::Stopped || self.state == RunState::Failed {
            return;
        }
        if self.state == RunState::Stopping {
            // arrêt demandé par l'utilisateur : confirmé seulement maintenant que le processus a vraiment fini
            self.stop_slow = false;
            if code == Some(0) {
                self.set_state(RunState::Stopped);
                self.push_line("app", "Le serveur est arrêté : le monde a été sauvegardé.".into());
            } else {
                let message = format!("Le serveur s'est arrêté ({described}), mais pas de façon normale : vérifie le journal avant de relancer.");
                self.reason = Some(message.clone());
                self.set_state(RunState::Failed);
                self.push_line("app", message);
            }
            self.state_dirty = true;
            return;
        }
        if was_running && code == Some(0) {
            self.set_state(RunState::Stopped);
            self.push_line("app", format!("Le serveur s'est arrêté ({described})."));
        } else if was_running {
            let message = format!("Le serveur s'est arrêté de façon inattendue ({described}).{cause}");
            self.reason = Some(message.clone());
            self.set_state(RunState::Failed);
            self.push_line("app", message);
        } else {
            let message = if cause.is_empty() {
                format!("Le serveur s'est arrêté avant d'être prêt ({described}). Aucune cause connue n'a été reconnue : lis les derniers messages du journal, juste en dessous.")
            } else {
                format!("Le serveur s'est arrêté avant d'être prêt ({described}).{cause}")
            };
            self.reason = Some(message.clone());
            self.set_state(RunState::Failed);
            self.push_line("app", message);
        }
        self.state_dirty = true;
    }

    fn describe(&self) -> Value {
        json!({
            "id": self.id,
            "profile": self.profile,
            "mode": self.mode.as_str(),
            "state": self.state,
            "memoryMb": self.memory_mb,
            "dataDir": self.data_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            "pid": self.pid,
            "startedAt": self.started_at,
            "endedAt": self.ended_at,
            "exitCode": self.exit_code,
            "reason": self.reason,
            "stopSlow": self.stop_slow,
            "awaitingPassword": self.prompt != Prompt::None && self.password.is_none(),
            "trialPassword": self.trial_password,
            "lastSeq": self.next_seq,
        })
    }

    pub(crate) fn snapshot(&self) -> Value {
        let mut value = self.describe();
        value["logs"] = json!(self.logs);
        value
    }

    /// Données à pousser à l'interface depuis le dernier envoi (lignes nouvelles, bornées).
    fn take_update(&mut self) -> Option<Value> {
        let fresh: Vec<&LogLine> = self.logs.iter().filter(|l| l.seq > self.emitted_seq).take(EMIT_MAX_LINES).collect();
        if fresh.is_empty() && !self.state_dirty {
            return None;
        }
        let mut value = self.describe();
        value["lines"] = json!(fresh);
        if let Some(last) = fresh.last() {
            self.emitted_seq = last.seq;
        }
        self.state_dirty = false;
        Some(value)
    }

    fn has_pending(&self) -> bool {
        self.state_dirty || self.logs.back().is_some_and(|l| l.seq > self.emitted_seq)
    }
}

type SharedRun = Arc<Mutex<Run>>;
type Emitter = Arc<dyn Fn(Value) + Send + Sync>;

fn lock(run: &SharedRun) -> std::sync::MutexGuard<'_, Run> {
    run.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read_stream(mut reader: impl Read, stream: &'static str, run: SharedRun) {
    let mut splitter = LineSplitter::default();
    let mut buffer = [0u8; 4096];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut lines = splitter.feed(&buffer[..read]);
        // une invite sans retour à la ligne (mot de passe administrateur) ne doit pas attendre la ligne suivante
        let partial = splitter.partial();
        if partial.contains(MARKER_ADMIN_ENTER) || partial.contains(MARKER_ADMIN_CONFIRM) {
            lines.extend(splitter.take_partial());
        }
        if lines.is_empty() {
            continue;
        }
        let mut guard = lock(&run);
        for line in lines {
            guard.observe(&line);
            guard.push_line(stream, line);
        }
    }
    if let Some(rest) = splitter.take_partial() {
        let mut guard = lock(&run);
        guard.observe(&rest);
        guard.push_line(stream, rest);
    }
}

// ---------------------------------------------------------------- registre
#[derive(Default)]
pub struct ServerRuns {
    current: Mutex<Option<SharedRun>>,
    starting: AtomicBool,
    next_id: AtomicU64,
}

struct StartingGuard<'a>(&'a AtomicBool);
impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub(crate) struct StartRequest {
    pub(crate) profile: String,
    pub(crate) mode: RunMode,
    pub(crate) memory_mb: u32,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) trial_password: Option<String>,
}

impl ServerRuns {
    fn current(&self) -> Option<SharedRun> {
        self.current.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.current().is_some_and(|run| lock(&run).state.active())
    }

    pub(crate) fn snapshot(&self) -> Value {
        self.current().map(|run| lock(&run).snapshot()).unwrap_or(Value::Null)
    }

    /// Réserve le droit de démarrer : une seule demande à la fois, et jamais pendant qu'un serveur de l'application tourne.
    pub(crate) fn claim(&self) -> Result<impl Drop + '_, String> {
        if self.is_active() {
            return Err("Un serveur lancé par l'application est déjà en cours de démarrage ou d'exécution.".into());
        }
        if self.starting.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err("Un démarrage est déjà en cours.".into());
        }
        Ok(StartingGuard(&self.starting))
    }

    /// Lance le processus et démarre la lecture des journaux. Les vérifications préalables sont faites par l'appelant.
    pub(crate) fn spawn(&self, spec: &LaunchSpec, request: StartRequest, emitter: Emitter) -> Result<Value, String> {
        let mut command = Command::new(&spec.command);
        command
            .args(&spec.args)
            .current_dir(&spec.current_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW ; pas de Job Object : jamais d'arrêt forcé implicite
        }
        let mut child = command.spawn().map_err(|e| format!("impossible de lancer le serveur dédié : {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let run = Arc::new(Mutex::new(Run {
            id: self.next_id.fetch_add(1, Ordering::SeqCst) + 1,
            profile: request.profile,
            mode: request.mode,
            memory_mb: request.memory_mb,
            data_dir: request.data_dir,
            pid: Some(child.id()),
            state: RunState::Starting,
            started_at: unix_now(),
            ended_at: None,
            exit_code: None,
            reason: None,
            hint: None,
            logs: VecDeque::new(),
            next_seq: 0,
            emitted_seq: 0,
            state_dirty: true,
            stdin: child.stdin.take(),
            prompt: Prompt::None,
            password: request.trial_password.clone(),
            password_done: false,
            trial_password: request.trial_password,
            stop_slow: false,
        }));
        lock(&run).push_line("app", "Serveur lancé : lecture des journaux en cours.".into());

        let mut readers = Vec::new();
        if let Some(out) = stdout {
            let run = run.clone();
            readers.push(std::thread::spawn(move || read_stream(out, "out", run)));
        }
        if let Some(err) = stderr {
            let run = run.clone();
            readers.push(std::thread::spawn(move || read_stream(err, "err", run)));
        }
        {
            let run = run.clone();
            std::thread::spawn(move || {
                let status = child.wait();
                for reader in readers {
                    let _ = reader.join();
                }
                lock(&run).finished(status.ok().and_then(|s| s.code()));
            });
        }
        {
            let run = run.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(EMIT_INTERVAL);
                let (update, done) = {
                    let mut guard = lock(&run);
                    let update = guard.take_update();
                    (update, !guard.state.active() && !guard.has_pending())
                };
                if let Some(update) = update {
                    emitter(update);
                }
                if done {
                    break;
                }
            });
        }

        let snapshot = lock(&run).snapshot();
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = Some(run);
        Ok(snapshot)
    }

    /// Arrêt propre : `save` puis `quit` sur l'entrée du serveur, puis attente de la fin réelle du processus.
    /// Jamais de terminaison forcée : au-delà de `STOP_TIMEOUT`, l'interface propose une marche manuelle.
    pub(crate) fn stop(&self) -> Result<Value, String> {
        let run = self.current().ok_or("aucun serveur lancé par l'application")?;
        {
            let mut guard = lock(&run);
            match guard.state {
                RunState::Running => {}
                RunState::Starting => return Err("Le serveur démarre encore : attends qu'il soit en marche pour l'arrêter.".into()),
                RunState::Stopping => return Err("L'arrêt est déjà en cours.".into()),
                _ => return Err("Le serveur n'est pas en marche.".into()),
            }
            let Some(stdin) = guard.stdin.as_mut() else {
                return Err("Impossible d'envoyer l'ordre d'arrêt : le canal du serveur est fermé.".into());
            };
            let sent = stdin.write_all(b"save\n").and_then(|_| stdin.flush()).and_then(|_| stdin.write_all(b"quit\n")).and_then(|_| stdin.flush());
            if sent.is_err() {
                guard.push_line("app", "Impossible d'envoyer l'ordre d'arrêt au serveur.".into());
                return Err("Impossible d'envoyer l'ordre d'arrêt au serveur.".into());
            }
            guard.set_state(RunState::Stopping);
            guard.push_line("app", "Arrêt demandé : sauvegarde du monde puis fermeture du serveur…".into());
        }
        let watched = run.clone();
        std::thread::spawn(move || {
            std::thread::sleep(STOP_TIMEOUT);
            let mut guard = lock(&watched);
            if guard.state == RunState::Stopping && !guard.stop_slow {
                guard.stop_slow = true;
                guard.state_dirty = true;
                guard.push_line("app", "L'arrêt prend plus de temps que prévu. Le serveur tourne toujours : laisse-lui un peu de temps. S'il ne se ferme pas, ferme sa fenêtre ou termine « java.exe » dans le gestionnaire des tâches (le monde ne sera peut-être pas sauvegardé).".into());
            }
        });
        let snapshot = lock(&run).snapshot();
        Ok(snapshot)
    }

    /// Mot de passe administrateur saisi par l'utilisateur pour la création du compte (profil réel, premier démarrage).
    pub(crate) fn provide_admin_password(&self, password: &str) -> Result<(), String> {
        if password.is_empty() || password.chars().count() > 128 || password.chars().any(|c| c.is_control()) {
            return Err("mot de passe invalide : 1 à 128 caractères, sans retour à la ligne".into());
        }
        let run = self.current().ok_or("aucun serveur lancé par l'application")?;
        let mut guard = lock(&run);
        if guard.state != RunState::Starting || guard.password_done {
            return Err("le serveur ne demande pas de mot de passe administrateur".into());
        }
        guard.password = Some(password.to_string());
        guard.answer_prompt();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pzmm-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_install(root: &Path) {
        fs::write(root.join("StartServer64.bat"), "@echo off").unwrap();
        fs::create_dir_all(root.join("jre64").join("bin")).unwrap();
        fs::write(root.join("jre64").join("bin").join("java.exe"), "").unwrap();
        fs::create_dir_all(root.join("java")).unwrap();
        fs::write(root.join("java").join("projectzomboid.jar"), "").unwrap();
        fs::create_dir_all(root.join("natives").join("win64")).unwrap();
    }

    fn args(spec: &LaunchSpec) -> Vec<String> {
        spec.args.iter().map(|a| a.to_string_lossy().to_string()).collect()
    }

    #[test]
    fn launch_spec_runs_the_install_java_directly_with_explicit_profile_and_memory() {
        let root = fixture("spec");
        write_install(&root);
        let spec = launch_spec(&root, "My Server", 4096, None).unwrap();
        assert_eq!(PathBuf::from(&spec.command), root.join("jre64").join("bin").join("java.exe"));
        assert_eq!(spec.current_dir, root);
        let a = args(&spec);
        assert!(a.contains(&"-Xms4096m".to_string()) && a.contains(&"-Xmx4096m".to_string()));
        assert!(a.contains(&"zombie.network.GameServer".to_string()));
        let name = a.iter().position(|x| x == "-servername").unwrap();
        assert_eq!(a[name + 1], "My Server");
        assert!(!a.iter().any(|x| x.starts_with("-cachedir")), "pas de cachedir pour le profil réel");
        assert!(!a.iter().any(|x| x.contains("StartServer64") || x.contains("steam://") || x.contains("cmd")));
        assert!(!spec.command.to_string_lossy().to_lowercase().contains("cmd.exe"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn launch_spec_passes_cachedir_as_one_argument_and_reads_the_game_json() {
        let root = fixture("json");
        write_install(&root);
        fs::write(
            root.join("ProjectZomboid64.json"),
            r#"{"mainClass":"zombie/network/GameServer","classpath":["java/.","java/projectzomboid.jar"],
               "vmArgs":["-Xmx3072m","-Dzomboid.steam=1","-Djava.library.path=natives/"],
               "windows":{"10":{"vmArgs":["-XX:+UseZGC"]}}}"#,
        )
        .unwrap();
        let trial = root.join("essai avec espaces");
        let spec = launch_spec(&root, "alpha", 2048, Some(&trial)).unwrap();
        let a = args(&spec);
        assert!(a.contains(&"-XX:+UseZGC".to_string()), "arguments de Windows 10 repris");
        assert!(!a.contains(&"-Xmx3072m".to_string()), "la mémoire du fichier est remplacée");
        assert!(a.contains(&"-Xmx2048m".to_string()));
        assert_eq!(a[a.iter().position(|x| x == "-cp").unwrap() + 1], "java/.;java/projectzomboid.jar");
        assert_eq!(a.last().unwrap(), &format!("-cachedir={}", trial.display()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn launch_spec_rejects_bad_inputs() {
        let root = fixture("bad");
        assert!(launch_spec(&root, "alpha", 4096, None).is_err(), "installation incomplète");
        write_install(&root);
        assert!(launch_spec(&root, "../world", 4096, None).is_err());
        assert!(launch_spec(&root, "ftp:alpha", 4096, None).is_err());
        assert!(launch_spec(&root, "alpha", 100, None).is_err());
        assert!(launch_spec(&root, "alpha", 999_999, None).is_err());
        // JSON hostile : classpath hors de l'installation → retombe sur les valeurs par défaut du .bat
        fs::write(root.join("ProjectZomboid64.json"), r#"{"mainClass":"x","classpath":["..\\..\\evil.jar"],"vmArgs":["-Da=b"]}"#).unwrap();
        let a = args(&launch_spec(&root, "alpha", 4096, None).unwrap());
        assert!(!a.iter().any(|x| x.contains("evil")));
        assert!(a.contains(&"zombie.network.GameServer".to_string()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn trial_dir_is_validated_and_never_the_real_zomboid_dir() {
        let base = fixture("trial");
        let real = base.join("Zomboid");
        fs::create_dir_all(real.join("Server")).unwrap();
        let protected = vec![real.clone()];

        assert!(prepare_trial_dir(Path::new("relatif\\essai"), &protected).is_err());
        assert!(prepare_trial_dir(Path::new("C:\\"), &protected).is_err());
        assert!(prepare_trial_dir(&base.join("a").join("..").join("b"), &protected).is_err());
        assert!(prepare_trial_dir(&real, &protected).is_err(), "le dossier Zomboid réel est interdit");
        assert!(prepare_trial_dir(&real.join("Server"), &protected).is_err(), "un sous-dossier aussi");
        let inside = real.join("nouveau");
        assert!(prepare_trial_dir(&inside, &protected).is_err());
        assert!(!inside.exists(), "rien ne doit être créé dans le dossier Zomboid réel");
        assert!(prepare_trial_dir(&base, &protected).is_err(), "un dossier qui le contient aussi");

        let ok = base.join("essais").join("alpha");
        assert_eq!(prepare_trial_dir(&ok, &protected).unwrap(), ok);
        assert!(ok.join(TRIAL_MARKER_FILE).is_file());
        assert!(prepare_trial_dir(&ok, &protected).is_ok(), "un dossier d'essai marqué peut être réutilisé");

        let foreign = base.join("documents");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("note.txt"), "x").unwrap();
        assert!(prepare_trial_dir(&foreign, &protected).is_err(), "dossier non vide et inconnu refusé");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn existing_world_is_detected_in_saves_multiplayer() {
        let root = fixture("world");
        assert!(!world_exists(&root, "servertest"));
        let world = root.join("Saves").join("Multiplayer").join("servertest");
        fs::create_dir_all(&world).unwrap();
        assert!(!world_exists(&root, "servertest"), "un dossier vide n'est pas un monde");
        // un cache de client (<ip>_<port>_<hash>) n'est pas le monde du serveur
        fs::create_dir_all(root.join("Saves").join("Multiplayer").join("servertest_player")).unwrap();
        assert!(!world_exists(&root, "servertest"));
        fs::write(world.join("map_meta.bin"), b"x").unwrap();
        assert!(world_exists(&root, "servertest"));
        assert!(!world_exists(&root, "autre"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ports_are_read_from_the_ini_and_checked() {
        let root = fixture("ports");
        let ini = root.join("a.ini");
        fs::write(&ini, "DefaultPort=17000\r\nUDPPort=17001\r\nRCONPort=27999\r\nRCONPassword=\r\n").unwrap();
        assert_eq!(read_ports(Some(&ini)), Ports { game: 17000, udp: 17001, rcon: None });
        fs::write(&ini, "RCONPassword=secret\nRCONPort=27999\n").unwrap();
        assert_eq!(read_ports(Some(&ini)), Ports { game: 16261, udp: 16262, rcon: Some(27999) });
        assert_eq!(read_ports(None), Ports { game: 16261, udp: 16262, rcon: None });

        let held = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let err = check_ports_free(&Ports { game: port, udp: port.wrapping_add(1).max(1025), rcon: None }).unwrap_err();
        assert!(err.contains(&port.to_string()));
        let tcp = TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let tcp_port = tcp.local_addr().unwrap().port();
        let free_a = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let free_b = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let (a, b) = (free_a.local_addr().unwrap().port(), free_b.local_addr().unwrap().port());
        drop((free_a, free_b));
        assert!(check_ports_free(&Ports { game: a, udp: b, rcon: Some(tcp_port) }).is_err());
        assert!(check_ports_free(&Ports { game: a, udp: b, rcon: None }).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn splitter_bounds_cleans_and_detects_prompts() {
        let mut s = LineSplitter::default();
        assert_eq!(s.feed(b"un\r\ndeux\ntr"), vec!["un", "deux"]);
        assert_eq!(s.feed(b"ois\n"), vec!["trois"]);
        assert_eq!(s.feed("accent é \u{1b}[31mrouge\u{7}\n".as_bytes()), vec!["accent é [31mrouge"]);
        assert_eq!(s.feed(&[0xff, 0xfe, b'\n']), vec!["\u{fffd}\u{fffd}"]);
        assert!(s.feed(b"Enter new administrator password: ").is_empty());
        assert!(s.partial().contains(MARKER_ADMIN_ENTER));
        assert_eq!(s.take_partial().unwrap(), "Enter new administrator password: ");
        assert_eq!(s.partial(), "");

        let long = vec![b'x'; LOG_MAX_LINE_BYTES * 3];
        let mut data = long.clone();
        data.extend_from_slice(b"\nsuite\n");
        let lines = s.feed(&data);
        assert_eq!(lines.len(), 2, "la fin de la ligne trop longue est écartée : {lines:?}");
        assert_eq!(lines[0].len(), LOG_MAX_LINE_BYTES);
        assert_eq!(lines[1], "suite");
    }

    #[test]
    fn ring_buffer_is_bounded() {
        let mut run = sample_run();
        for i in 0..(LOG_MAX_LINES + 50) {
            run.push_line("out", format!("ligne {i}"));
        }
        assert_eq!(run.logs.len(), LOG_MAX_LINES);
        assert_eq!(run.logs.front().unwrap().text, "ligne 50");
        let update = run.take_update().unwrap();
        assert_eq!(update["lines"].as_array().unwrap().len(), EMIT_MAX_LINES, "un événement est borné");
        assert!(run.has_pending());
    }

    fn sample_run() -> Run {
        Run {
            id: 1, profile: "alpha".into(), mode: RunMode::Trial, memory_mb: 2048, data_dir: None, pid: None,
            state: RunState::Starting, started_at: 0, ended_at: None, exit_code: None, reason: None,
            hint: None, logs: VecDeque::new(), next_seq: 0, emitted_seq: 0, state_dirty: false, stdin: None,
            prompt: Prompt::None, password: None, password_done: false, trial_password: None, stop_slow: false,
        }
    }

    #[test]
    fn markers_move_the_state_machine() {
        let mut run = sample_run();
        run.observe("LOG  : un message ordinaire");
        assert_eq!(run.state, RunState::Starting);
        run.observe("LOG  : Network      f:0 st:1> *** SERVER STARTED ****");
        assert_eq!(run.state, RunState::Running);
        run.finished(Some(0));
        assert_eq!(run.state, RunState::Stopped);

        let mut crashed = sample_run();
        crashed.observe("*** SERVER STARTED ****");
        crashed.finished(Some(137));
        assert_eq!(crashed.state, RunState::Failed);
        assert!(crashed.reason.as_ref().unwrap().contains("137"));

        let mut early = sample_run();
        early.finished(Some(1));
        assert_eq!(early.state, RunState::Failed);
        assert!(early.reason.as_ref().unwrap().contains("avant d'être prêt"));
        let mut early_zero = sample_run();
        early_zero.finished(Some(0));
        assert_eq!(early_zero.state, RunState::Failed, "une sortie avant le démarrage complet est un échec");
    }

    #[test]
    fn failures_get_a_probable_cause_from_the_server_messages() {
        let hint = diagnose_line("LOG  : General      f:0 st:1> Workshop: onItemNotDownloaded itemID=3478633453 result=2").unwrap();
        assert!(hint.contains("3478633453") && hint.contains("code Steam 2"));
        assert!(diagnose_line("java.lang.OutOfMemoryError: Java heap space").unwrap().contains("Mémoire"));
        assert!(diagnose_line("Error occurred during initialization of VM\nCould not reserve enough space for object heap").is_some());
        assert!(diagnose_line("java.net.BindException: Address already in use").unwrap().contains("port"));
        assert!(diagnose_line("LOG  : General > un message ordinaire").is_none());

        let mut run = sample_run();
        run.observe("Workshop: onItemNotDownloaded itemID=42 result=2");
        run.observe("Workshop: onItemNotDownloaded itemID=43 result=2");
        run.finished(Some(1));
        let reason = run.reason.clone().unwrap();
        assert!(reason.contains("avant d'être prêt") && reason.contains("Cause probable") && reason.contains("item Workshop 42"), "{reason}");
        assert!(!reason.contains("43"), "la première cause est gardée");
        assert!(run.logs.back().unwrap().text.contains("Cause probable"), "la cause est aussi dans le journal");

        let mut unknown = sample_run();
        unknown.finished(Some(1));
        assert!(unknown.reason.unwrap().contains("Aucune cause connue"));
    }

    fn collect_updates() -> (Emitter, mpsc::Receiver<Value>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        (Arc::new(move |v| { let _ = tx.lock().unwrap().send(v); }), rx)
    }

    fn script_spec(root: &Path, body: &str) -> LaunchSpec {
        let script = root.join("fake-server.cmd");
        fs::write(&script, body.replace('\n', "\r\n")).unwrap();
        LaunchSpec {
            current_dir: root.to_path_buf(),
            command: OsString::from("cmd.exe"),
            args: ["/D", "/C"].into_iter().map(OsString::from).chain([script.into_os_string()]).collect(),
        }
    }

    fn request(trial_password: Option<&str>) -> StartRequest {
        StartRequest { profile: "alpha".into(), mode: RunMode::Trial, memory_mb: 2048, data_dir: None, trial_password: trial_password.map(str::to_string) }
    }

    fn wait_for(runs: &ServerRuns, expected: RunState) -> Value {
        for _ in 0..200 {
            let snapshot = runs.snapshot();
            if snapshot["state"] == json!(expected) {
                return snapshot;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("état {expected:?} non atteint : {}", runs.snapshot());
    }

    #[cfg(windows)]
    #[test]
    fn streams_logs_and_reports_a_clean_exit() {
        let root = fixture("life");
        let spec = script_spec(&root, "@echo off\necho premiere ligne\necho ^<img src=x onerror=alert(1)^>\necho erreur>&2\necho *** SERVER STARTED ****\nping -n 2 127.0.0.1 >nul\nexit /b 0\n");
        let runs = ServerRuns::default();
        let _claim = runs.claim().unwrap();
        let (emitter, rx) = collect_updates();
        runs.spawn(&spec, request(None), emitter).unwrap();
        let done = wait_for(&runs, RunState::Stopped);
        assert_eq!(done["exitCode"], json!(0));
        let texts: Vec<String> = done["logs"].as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap().to_string()).collect();
        assert!(texts.iter().any(|t| t == "premiere ligne"));
        assert!(texts.iter().any(|t| t.contains("<img src=x onerror=alert(1)>")), "le texte est conservé tel quel : l'interface l'échappe");
        assert!(done["logs"].as_array().unwrap().iter().any(|l| l["stream"] == "err" && l["text"] == "erreur"));
        // les événements ont diffusé les lignes sans doublon, dans l'ordre
        std::thread::sleep(Duration::from_millis(400));
        let mut seqs = Vec::new();
        while let Ok(update) = rx.try_recv() {
            for line in update["lines"].as_array().unwrap() {
                seqs.push(line["seq"].as_u64().unwrap());
            }
        }
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "séquences : {seqs:?}");
        assert!(seqs.len() >= 4);
        assert!(!runs.is_active());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_second_start_is_refused_while_a_server_runs() {
        let root = fixture("second");
        let spec = script_spec(&root, "@echo off\necho *** SERVER STARTED ****\nping -n 6 127.0.0.1 >nul\nexit /b 0\n");
        let runs = ServerRuns::default();
        {
            let _claim = runs.claim().unwrap();
            assert!(runs.claim().is_err(), "deux demandes simultanées");
            let (emitter, _rx) = collect_updates();
            runs.spawn(&spec, request(None), emitter).unwrap();
        }
        assert!(runs.is_active());
        assert!(runs.claim().is_err(), "un serveur de l'application tourne déjà");
        wait_for(&runs, RunState::Stopped);
        assert!(runs.claim().is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn reports_a_failure_before_start() {
        let root = fixture("fail");
        let spec = script_spec(&root, "@echo off\necho Exception au chargement 1>&2\nexit /b 3\n");
        let runs = ServerRuns::default();
        let _claim = runs.claim().unwrap();
        let (emitter, _rx) = collect_updates();
        runs.spawn(&spec, request(None), emitter).unwrap();
        let done = wait_for(&runs, RunState::Failed);
        assert_eq!(done["exitCode"], json!(3));
        assert!(done["reason"].as_str().unwrap().contains("avant d'être prêt"));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn admin_password_prompts_are_answered_without_logging_the_password() {
        let root = fixture("pwd");
        // set /p écrit l'invite sans retour à la ligne, comme le serveur
        let body = "@echo off\nset /p \"PW=Enter new administrator password: \"\nset /p \"PW2=Confirm the password: \"\nif \"%PW%\"==\"%PW2%\" (echo *** SERVER STARTED ****) else (exit /b 5)\nping -n 2 127.0.0.1 >nul\nexit /b 0\n";
        let spec = script_spec(&root, body);

        // essai : le mot de passe jetable est envoyé automatiquement
        let runs = ServerRuns::default();
        let _claim = runs.claim().unwrap();
        let (emitter, _rx) = collect_updates();
        runs.spawn(&spec, request(Some("Essai-1234")), emitter).unwrap();
        let done = wait_for(&runs, RunState::Stopped);
        let all: String = done["logs"].as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap().to_string()).collect::<Vec<_>>().join("\n");
        assert!(!all.contains("Essai-1234"), "le mot de passe ne doit jamais apparaître dans le journal");
        drop(_claim);

        // profil réel : l'application attend la saisie de l'utilisateur
        let runs = ServerRuns::default();
        let _claim = runs.claim().unwrap();
        let (emitter, _rx) = collect_updates();
        runs.spawn(&spec, request(None), emitter).unwrap();
        for _ in 0..100 {
            if runs.snapshot()["awaitingPassword"] == json!(true) { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(runs.snapshot()["awaitingPassword"], json!(true));
        assert!(runs.provide_admin_password("bad\nline").is_err());
        runs.provide_admin_password("Choisi-5678").unwrap();
        let done = wait_for(&runs, RunState::Stopped);
        assert_eq!(done["awaitingPassword"], json!(false));
        assert!(runs.provide_admin_password("Autre-0000").is_err(), "plus de demande en cours");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn stop_sends_save_and_quit_and_confirms_only_after_the_process_ends() {
        let root = fixture("stop");
        // simule le serveur : lit les commandes sur stdin, sort proprement sur « quit »
        let body = "@echo off\necho *** SERVER STARTED ****\n:loop\nset \"CMD=x\"\nset /p \"CMD=\"\nif /i \"%CMD%\"==\"save\" echo SAVED\nif /i \"%CMD%\"==\"quit\" goto bye\ngoto loop\n:bye\necho BYE\nping -n 2 127.0.0.1 >nul\nexit /b 0\n";
        let spec = script_spec(&root, body);
        let runs = ServerRuns::default();
        assert!(runs.stop().is_err(), "rien à arrêter");
        let _claim = runs.claim().unwrap();
        let (emitter, _rx) = collect_updates();
        runs.spawn(&spec, request(None), emitter).unwrap();
        wait_for(&runs, RunState::Running);
        let stopping = runs.stop().unwrap();
        assert_eq!(stopping["state"], json!("stopping"));
        assert!(runs.stop().is_err(), "un seul arrêt à la fois");
        assert!(runs.is_active(), "pas confirmé tant que le processus tourne");
        let done = wait_for(&runs, RunState::Stopped);
        assert_eq!(done["exitCode"], json!(0));
        let texts: Vec<String> = done["logs"].as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap().to_string()).collect();
        assert!(texts.iter().any(|t| t == "SAVED"), "save reçu : {texts:?}");
        assert!(texts.iter().any(|t| t.contains("BYE")), "quit reçu : {texts:?}");
        assert!(!runs.is_active());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn stop_is_refused_while_the_server_is_still_starting() {
        let root = fixture("stop-early");
        let spec = script_spec(&root, "@echo off\nping -n 4 127.0.0.1 >nul\nexit /b 0\n");
        let runs = ServerRuns::default();
        let _claim = runs.claim().unwrap();
        let (emitter, _rx) = collect_updates();
        runs.spawn(&spec, request(None), emitter).unwrap();
        assert!(runs.stop().is_err());
        wait_for(&runs, RunState::Failed);
        let _ = fs::remove_dir_all(&root);
    }
}
