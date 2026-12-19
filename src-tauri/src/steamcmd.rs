//! Installation et mise à jour du serveur dédié Project Zomboid (app 380870) avec SteamCMD (issue #3).
//!
//! Connexion anonyme uniquement : l'application ne demande ni ne stocke aucun compte Steam.
//! Comportements relevés lors d'un essai réel sous Windows (compte rendu : README, « Installer le serveur dédié ») :
//! - le premier lancement de `steamcmd.exe` se met à jour lui-même et sort avec le code 7 ;
//! - une installation réussie sort avec 0, un échec (branche ou app inconnue) avec 8 ;
//! - la sortie est localisée, sauf `Success!`, `ERROR!` et `Update state` : on ne s'appuie donc jamais sur le
//!   texte seul, mais sur le code retour, le manifeste `appmanifest_380870.acf` et les fichiers présents.

use crate::server_install::{self, tokenize_vdf, VdfToken, DEDICATED_SERVER_APP_ID};
use serde::Serialize;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const ZIP_URL: &str = "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip";
const ZIP_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const DEFAULT_BRANCH: &str = "public";
const MAX_BRANCH_LEN: usize = 64;
const STATE_FULLY_INSTALLED: u32 = 4;
const EXIT_SELF_UPDATED: i32 = 7;
const SELF_UPDATE_ATTEMPTS: usize = 3;
const MAX_LOG_LINES: usize = 3000;
const MAX_LOG_LINE_CHARS: usize = 4000;
const TICK: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------- une seule opération à la fois
static BUSY: AtomicBool = AtomicBool::new(false);

/// Verrou global : une seule opération SteamCMD à la fois, relâché à la destruction.
pub(crate) struct OperationGuard;

impl OperationGuard {
    pub(crate) fn acquire() -> Result<Self, String> {
        BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| OperationGuard)
            .map_err(|_| "Une opération SteamCMD est déjà en cours : attends sa fin.".to_string())
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- données exposées à l'interface
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Branch {
    pub(crate) name: String,
    pub(crate) build_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledBuild {
    pub(crate) build_id: String,
    pub(crate) state_flags: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    pub(crate) label: String,
    pub(crate) percent: f32,
    pub(crate) done: u64,
    pub(crate) total: u64,
}

pub(crate) enum Event {
    Step(String),
    Line(String),
    Progress(Progress),
    /// Octets présents dans le dossier d'installation (SteamCMD ne vide pas sa sortie en direct).
    DiskUsage(u64),
}

// ---------------------------------------------------------------- validations d'entrée
pub(crate) fn valid_branch_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_BRANCH_LEN
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub(crate) fn ensure_branch_known(branch: &str, known: &[Branch]) -> Result<(), String> {
    if !valid_branch_name(branch) {
        return Err("nom de branche invalide (lettres, chiffres, point, tiret et tiret bas uniquement)".into());
    }
    if branch == DEFAULT_BRANCH || known.iter().any(|b| b.name == branch) {
        return Ok(());
    }
    Err(format!("la branche « {branch} » n'existe pas pour ce serveur"))
}

fn lower_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (lower_components(a), lower_components(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Valide le dossier d'installation demandé et renvoie son chemin normalisé (sans séparateur final).
/// `protected` : dossiers à ne jamais recouvrir (SteamCMD, données `Zomboid` des sauvegardes).
pub(crate) fn validate_install_target(path: &Path, protected: &[PathBuf]) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("le dossier d'installation doit être un chemin absolu".into());
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("le dossier d'installation ne doit pas contenir « . » ou « .. »".into());
    }
    let path: PathBuf = path.components().collect();
    if path.file_name().is_none() {
        return Err("choisis un dossier dédié, pas la racine d'un disque".into());
    }

    let lower = lower_components(&path);
    if lower
        .windows(3)
        .any(|w| w[0] == "steamapps" && w[1] == "common" && w[2] == "projectzomboid")
    {
        return Err("le serveur dédié doit rester séparé du jeu Project Zomboid (client)".into());
    }
    if protected.iter().any(|p| overlaps(&path, p)) {
        return Err(
            "ce dossier recouvre SteamCMD ou les données de sauvegarde (Zomboid) : choisis un autre dossier".into(),
        );
    }

    if path.is_file() {
        return Err("ce chemin est un fichier, pas un dossier".into());
    }
    if path.is_dir() {
        let empty = fs::read_dir(&path)
            .map_err(|e| format!("impossible de lire le dossier : {e}"))?
            .next()
            .is_none();
        let has_server = server_install::validate_installation(&path).valid
            || path
                .join("steamapps")
                .join(format!("appmanifest_{DEDICATED_SERVER_APP_ID}.acf"))
                .is_file();
        if !empty && !has_server {
            return Err(
                "ce dossier n'est pas vide et ne contient pas d'installation du serveur dédié : choisis un dossier vide ou une installation existante"
                    .into(),
            );
        }
    }
    Ok(path)
}

// ---------------------------------------------------------------- lignes de commande
/// Un jeton par argument (jamais de chaîne composée) : une branche ou un chemin ne peuvent pas injecter de commande.
pub(crate) fn install_args(install: &Path, branch: &str, validate: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["+@ShutdownOnFailedCommand", "1", "+@NoPromptForPassword", "1", "+force_install_dir"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(install.as_os_str().to_os_string());
    for token in ["+login", "anonymous", "+app_update", DEDICATED_SERVER_APP_ID, "-beta", branch] {
        args.push(OsString::from(token));
    }
    if validate {
        args.push(OsString::from("validate"));
    }
    args.push(OsString::from("+quit"));
    args
}

fn info_args() -> Vec<OsString> {
    [
        "+@ShutdownOnFailedCommand",
        "1",
        "+@NoPromptForPassword",
        "1",
        "+login",
        "anonymous",
        "+app_info_update",
        "1",
        "+app_info_print",
        DEDICATED_SERVER_APP_ID,
        "+quit",
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

// ---------------------------------------------------------------- lecture de la sortie
/// Découpe un flux d'octets en lignes sur `\r` et `\n` (SteamCMD redessine sa progression avec `\r`).
/// Le décodage UTF-8 se fait après découpe : un caractère coupé entre deux lectures n'est pas altéré.
#[derive(Default)]
pub(crate) struct LineSplitter {
    buf: Vec<u8>,
}

impl LineSplitter {
    const MAX_PENDING: usize = 64 * 1024;

    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in chunk {
            if byte == b'\r' || byte == b'\n' {
                self.flush_into(&mut lines);
            } else {
                self.buf.push(byte);
                if self.buf.len() >= Self::MAX_PENDING {
                    self.flush_into(&mut lines);
                }
            }
        }
        lines
    }

    pub(crate) fn finish(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        self.flush_into(&mut lines);
        lines
    }

    fn flush_into(&mut self, lines: &mut Vec<String>) {
        if self.buf.is_empty() {
            return;
        }
        let line = String::from_utf8_lossy(&self.buf).trim_end().to_string();
        self.buf.clear();
        if !line.is_empty() {
            lines.push(line);
        }
    }
}

/// Ligne affichable : caractères de contrôle retirés, longueur bornée.
pub(crate) fn sanitize_log_line(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .take(MAX_LOG_LINE_CHARS)
        .collect()
}

fn phase_label(phase: &str) -> &'static str {
    let phase = phase.to_lowercase();
    if phase.contains("verif") {
        "Vérification des fichiers"
    } else if phase.contains("download") {
        "Téléchargement"
    } else if phase.contains("commit") {
        "Écriture des fichiers"
    } else if phase.contains("preallocat") {
        "Préparation de l'espace disque"
    } else {
        "Mise à jour en cours"
    }
}

/// ` Update state (0x101) committing, progress: 61.08 (4388943201 / 7184987499)`.
pub(crate) fn parse_progress(line: &str) -> Option<Progress> {
    let rest = line.trim().strip_prefix("Update state (")?;
    let (_, rest) = rest.split_once(") ")?;
    let (phase, rest) = rest.split_once(", progress: ")?;
    let (percent, rest) = rest.split_once(" (")?;
    let (done, rest) = rest.split_once(" / ")?;
    let total = rest.strip_suffix(')')?;
    let (done, total): (u64, u64) = (done.trim().parse().ok()?, total.trim().parse().ok()?);
    let percent: f32 = percent.trim().parse().ok()?;
    if total == 0 || !percent.is_finite() {
        return None;
    }
    Some(Progress {
        label: phase_label(phase).to_string(),
        percent: percent.clamp(0.0, 100.0),
        done: done.min(total),
        total,
    })
}

/// Branches du bloc `"branches"` de `app_info_print`. Liste vide si le bloc est introuvable.
pub(crate) fn parse_branches(output: &str) -> Vec<Branch> {
    let Some(block) = extract_branches_block(output) else {
        return Vec::new();
    };
    let Some(tokens) = tokenize_vdf(&block) else {
        return Vec::new();
    };

    let mut branches = Vec::new();
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < tokens.len() {
        match &tokens[index] {
            VdfToken::Open => {
                depth += 1;
                index += 1;
            }
            VdfToken::Close => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            VdfToken::Quoted(name) if depth == 1 => {
                if matches!(tokens.get(index + 1), Some(VdfToken::Open)) && valid_branch_name(name) {
                    branches.push(Branch {
                        name: name.clone(),
                        build_id: None,
                    });
                }
                index += 1;
            }
            VdfToken::Quoted(key) if depth == 2 && key == "buildid" => {
                if let (Some(VdfToken::Quoted(value)), Some(last)) = (tokens.get(index + 1), branches.last_mut()) {
                    last.build_id = Some(value.clone());
                }
                index += 2;
            }
            _ => index += 1,
        }
    }
    branches
}

fn extract_branches_block(output: &str) -> Option<String> {
    let mut search_from = 0usize;
    while let Some(found) = output[search_from..].find("\"branches\"") {
        let start = search_from + found + "\"branches\"".len();
        let rest = &output[start..];
        let trimmed = rest.trim_start();
        if trimmed.starts_with('{') {
            let open = start + (rest.len() - trimmed.len());
            let (mut depth, mut in_quotes) = (0usize, false);
            for (offset, character) in output[open..].char_indices() {
                match character {
                    '"' => in_quotes = !in_quotes,
                    '{' if !in_quotes => depth += 1,
                    '}' if !in_quotes => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(output[open..open + offset + 1].to_string());
                        }
                    }
                    _ => {}
                }
            }
            return None;
        }
        search_from = start;
    }
    None
}

/// Build installé et état, lus dans `steamapps/appmanifest_380870.acf` du dossier d'installation.
pub(crate) fn read_installed_build(install: &Path) -> Option<InstalledBuild> {
    let manifest = install
        .join("steamapps")
        .join(format!("appmanifest_{DEDICATED_SERVER_APP_ID}.acf"));
    let fields = server_install::parse_app_state(&fs::read_to_string(manifest).ok()?)?;
    if fields.get("appid").map(String::as_str) != Some(DEDICATED_SERVER_APP_ID) {
        return None;
    }
    Some(InstalledBuild {
        build_id: fields.get("buildid").filter(|b| !b.is_empty())?.clone(),
        state_flags: fields.get("stateflags")?.parse().ok()?,
    })
}

/// Succès = code 0 ET manifeste « complètement installé » ET fichiers du serveur présents.
/// Un succès non confirmé est un échec, jamais un faux succès.
pub(crate) fn evaluate_outcome(
    exit_code: Option<i32>,
    error_line: Option<&str>,
    install: &Path,
) -> Result<InstalledBuild, String> {
    let detail = error_line.map(|l| format!(" — {l}")).unwrap_or_default();
    match exit_code {
        None => return Err(format!("SteamCMD s'est arrêté sans code retour{detail}")),
        Some(0) => {}
        Some(code) => return Err(format!("SteamCMD a échoué (code {code}){detail}")),
    }
    let build = read_installed_build(install).ok_or_else(|| {
        "SteamCMD a rendu le code 0 mais le manifeste de l'installation est absent ou illisible : succès non confirmé"
            .to_string()
    })?;
    if build.state_flags != STATE_FULLY_INSTALLED {
        return Err(format!(
            "SteamCMD a rendu le code 0 mais l'installation n'est pas terminée (état {}) : succès non confirmé",
            build.state_flags
        ));
    }
    let validation = server_install::validate_installation(install);
    if !validation.valid {
        return Err(format!(
            "SteamCMD a rendu le code 0 mais il manque des fichiers du serveur : {}",
            validation.missing.join(", ")
        ));
    }
    Ok(build)
}

// ---------------------------------------------------------------- processus
/// Dossier de SteamCMD, séparé du serveur et des sauvegardes. `steamcmd.exe` refuse de démarrer (code -2) quand
/// son propre chemin contient un caractère non ASCII (observé) ; les dossiers d'installation du serveur, eux,
/// peuvent en contenir. Si le dossier de données de l'application est concerné (nom d'utilisateur accentué),
/// on se rabat sur `%PROGRAMDATA%\ProjectManager\steamcmd`.
pub(crate) fn steamcmd_dir(data_dir: &Path) -> PathBuf {
    pick_steamcmd_dir(data_dir, std::env::var_os("PROGRAMDATA").map(PathBuf::from))
}

fn pick_steamcmd_dir(data_dir: &Path, program_data: Option<PathBuf>) -> PathBuf {
    let primary = data_dir.join("steamcmd");
    if primary.to_string_lossy().is_ascii() {
        return primary;
    }
    match program_data {
        Some(base) if base.to_string_lossy().is_ascii() => base.join("ProjectManager").join("steamcmd"),
        _ => primary,
    }
}

fn steamcmd_exe(data_dir: &Path) -> PathBuf {
    steamcmd_dir(data_dir).join("steamcmd.exe")
}

pub(crate) struct RunResult {
    pub(crate) exit_code: Option<i32>,
    pub(crate) error_line: Option<String>,
}

fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn read_pipe(mut pipe: impl Read + Send + 'static, sender: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let mut splitter = LineSplitter::default();
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for line in splitter.feed(&chunk[..n]) {
                        if sender.send(line).is_err() {
                            return;
                        }
                    }
                }
            }
        }
        for line in splitter.finish() {
            let _ = sender.send(line);
        }
    });
}

/// Lance `steamcmd.exe` sans fenêtre ni stdin et transmet chaque ligne (stdout + stderr) à `on_line`.
/// `on_line(None)` est appelé toutes les 3 s en l'absence de sortie : hors console, SteamCMD garde sa sortie
/// en tampon (observé : une validation de 59 s livre toutes ses lignes à la toute fin).
pub(crate) fn run_steamcmd(
    exe: &Path,
    args: &[OsString],
    on_line: &mut dyn FnMut(Option<&str>),
) -> Result<RunResult, String> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    let mut child = no_window(&mut command)
        .spawn()
        .map_err(|e| format!("impossible de lancer SteamCMD : {e}"))?;

    let (sender, receiver) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        read_pipe(stdout, sender.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        read_pipe(stderr, sender.clone());
    }
    drop(sender);

    let mut error_line = None;
    loop {
        match receiver.recv_timeout(TICK) {
            Ok(line) => {
                if error_line.is_none() && line.trim_start().starts_with("ERROR!") {
                    error_line = Some(sanitize_log_line(line.trim()));
                }
                on_line(Some(&line));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => on_line(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait().map_err(|e| format!("attente de SteamCMD impossible : {e}"))?;
    Ok(RunResult {
        exit_code: status.code(),
        error_line,
    })
}

fn steamcmd_running() -> bool {
    #[cfg(windows)]
    {
        let mut command = Command::new("tasklist");
        command.args(["/FI", "IMAGENAME eq steamcmd.exe", "/FO", "CSV", "/NH"]);
        if let Ok(output) = no_window(&mut command).output() {
            return crate::runtime::parse_tasklist_output(
                output.status.success(),
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
                "steamcmd.exe",
            )
            .is_running();
        }
    }
    false
}

/// Après un code 7, SteamCMD relance une nouvelle instance : on attend qu'elle soit finie avant de réessayer.
fn wait_steamcmd_exit() {
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(2));
    while steamcmd_running() && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn download_steamcmd_zip() -> Result<Vec<u8>, String> {
    let response = ureq::get(ZIP_URL)
        .timeout(Duration::from_secs(90))
        .call()
        .map_err(|e| format!("téléchargement de SteamCMD impossible : {e}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(ZIP_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("téléchargement de SteamCMD interrompu : {e}"))?;
    if bytes.len() as u64 > ZIP_MAX_BYTES || !bytes.starts_with(b"PK") {
        return Err("le fichier téléchargé n'est pas l'archive SteamCMD attendue".into());
    }
    Ok(bytes)
}

fn extract_zip(zip: &Path, destination: &Path) -> Result<(), String> {
    // tar.exe de Windows (bsdtar) lit les archives zip ; chemin absolu pour ne pas tomber sur un GNU tar du PATH.
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from("C:\\Windows"));
    let tar = PathBuf::from(system_root).join("System32").join("tar.exe");
    let mut command = Command::new(tar);
    command.arg("-xf").arg(zip).arg("-C").arg(destination);
    let output = no_window(&mut command)
        .output()
        .map_err(|e| format!("extraction de SteamCMD impossible (tar.exe) : {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "extraction de SteamCMD échouée : {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// Télécharge SteamCMD au besoin, puis lance une étape `+quit` seule : SteamCMD s'y met à jour (code 7)
/// avant toute vraie opération. Jamais de `app_update` dans un lancement qui peut se mettre à jour.
fn prepare_steamcmd(data_dir: &Path, emit: &mut dyn FnMut(Event)) -> Result<PathBuf, String> {
    let dir = steamcmd_dir(data_dir);
    let exe = steamcmd_exe(data_dir);
    if !dir.to_string_lossy().is_ascii() {
        return Err(format!(
            "SteamCMD ne démarre pas depuis un dossier contenant des caractères non ASCII ({}). Aucun dossier de repli n'est utilisable.",
            dir.display()
        ));
    }
    if !exe.is_file() {
        emit(Event::Step("Téléchargement de SteamCMD…".into()));
        fs::create_dir_all(&dir).map_err(|e| format!("impossible de créer le dossier SteamCMD : {e}"))?;
        let zip = dir.join("steamcmd.zip");
        fs::write(&zip, download_steamcmd_zip()?).map_err(|e| format!("écriture de SteamCMD impossible : {e}"))?;
        let extracted = extract_zip(&zip, &dir);
        let _ = fs::remove_file(&zip);
        extracted?;
        if !exe.is_file() {
            return Err("l'archive SteamCMD ne contient pas steamcmd.exe".into());
        }
    }

    emit(Event::Step("Préparation de SteamCMD (mise à jour automatique)…".into()));
    for attempt in 1..=SELF_UPDATE_ATTEMPTS {
        let result = run_steamcmd(&exe, &[OsString::from("+quit")], &mut |_| {})?;
        match result.exit_code {
            Some(0) => return Ok(exe),
            Some(EXIT_SELF_UPDATED) if attempt < SELF_UPDATE_ATTEMPTS => wait_steamcmd_exit(),
            code => {
                return Err(format!(
                    "SteamCMD n'a pas pu se préparer (code {})",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "aucun".into())
                ))
            }
        }
    }
    Err("SteamCMD continue de se mettre à jour : réessaie dans un instant".into())
}

pub(crate) fn discover_branches(data_dir: &Path, emit: &mut dyn FnMut(Event)) -> Result<Vec<Branch>, String> {
    let exe = prepare_steamcmd(data_dir, emit)?;
    emit(Event::Step("Lecture des branches disponibles…".into()));
    let mut output = String::new();
    let result = run_steamcmd(&exe, &info_args(), &mut |line| {
        if let Some(line) = line {
            output.push_str(line);
            output.push('\n');
        }
    })?;
    if result.exit_code != Some(0) {
        return Err(format!(
            "SteamCMD n'a pas pu lire les branches (code {}){}",
            result.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "aucun".into()),
            result.error_line.map(|l| format!(" — {l}")).unwrap_or_default()
        ));
    }
    let mut branches = parse_branches(&output);
    if branches.is_empty() {
        // Lecture impossible : on propose au moins la branche stable plutôt que d'échouer.
        branches.push(Branch {
            name: DEFAULT_BRANCH.into(),
            build_id: None,
        });
    }
    Ok(branches)
}

/// Taille cumulée des fichiers d'un dossier (liens symboliques ignorés, erreurs de lecture ignorées).
fn dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

/// Émet la progression seulement quand elle change (la validation imprime beaucoup de lignes).
struct ProgressThrottle {
    last_label: String,
    last_percent: f32,
}

impl ProgressThrottle {
    fn accept(&mut self, progress: &Progress) -> bool {
        let changed = progress.label != self.last_label || (progress.percent - self.last_percent).abs() >= 0.5;
        if changed {
            self.last_label = progress.label.clone();
            self.last_percent = progress.percent;
        }
        changed
    }
}

/// Installe ou met à jour le serveur dédié dans `install` (déjà validé), sur `branch`.
/// `validate` : vérifie tous les fichiers et restaure ceux qui ont été modifiés.
pub(crate) fn install(
    data_dir: &Path,
    install: &Path,
    branch: &str,
    validate: bool,
    emit: &mut dyn FnMut(Event),
) -> Result<InstalledBuild, String> {
    if branch != DEFAULT_BRANCH {
        let known = discover_branches(data_dir, emit)?;
        ensure_branch_known(branch, &known)?;
    }
    let exe = prepare_steamcmd(data_dir, emit)?;
    fs::create_dir_all(install).map_err(|e| format!("impossible de créer le dossier d'installation : {e}"))?;

    emit(Event::Step(
        if validate {
            "Validation des fichiers du serveur dédié…"
        } else {
            "Installation / mise à jour du serveur dédié…"
        }
        .into(),
    ));
    let mut throttle = ProgressThrottle {
        last_label: String::new(),
        last_percent: -1.0,
    };
    let mut emitted_lines = 0usize;
    let result = run_steamcmd(&exe, &install_args(install, branch, validate), &mut |line| {
        let Some(line) = line else {
            emit(Event::DiskUsage(dir_size(install)));
            return;
        };
        if let Some(progress) = parse_progress(line) {
            if throttle.accept(&progress) {
                emit(Event::Progress(progress));
            }
            return;
        }
        emitted_lines += 1;
        if emitted_lines <= MAX_LOG_LINES {
            emit(Event::Line(sanitize_log_line(line)));
        } else if emitted_lines == MAX_LOG_LINES + 1 {
            emit(Event::Line("… journal tronqué".into()));
        }
    })?;
    evaluate_outcome(result.exit_code, result.error_line.as_deref(), install)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn fixture_dir(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "pzmm-steamcmd-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_complete_install(root: &Path) {
        for relative in [
            "StartServer64.bat",
            "jre64/bin/java.exe",
            "java/example.jar",
            "natives/win64/example.dll",
        ] {
            let file = root.join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"fixture").unwrap();
        }
    }

    fn write_manifest(root: &Path, state_flags: &str, build_id: &str) {
        let manifest = root.join("steamapps").join("appmanifest_380870.acf");
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(
            manifest,
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\"380870\"\n\t\"name\"\t\"Project Zomboid Dedicated Server\"\n\t\"StateFlags\"\t\"{state_flags}\"\n\t\"installdir\"\t\"Project Zomboid Dedicated Server\"\n\t\"buildid\"\t\"{build_id}\"\n\t\"UserConfig\"\n\t{{\n\t\t\"BetaKey\"\t\"public\"\n\t}}\n}}\n"
            ),
        )
        .unwrap();
    }

    // Sortie réelle de `app_info_print 380870` (extrait, chemins et lignes localisées retirés).
    const APP_INFO: &str = "Steam Console Client (c) Valve Corporation - version 1797452023\n\
-- type 'quit' to exit --\n\
Loading Steam API...OK\n\
Connecting anonymously to Steam Public...OK\n\
AppID : 380870, change number : 1\n\
\"380870\"\n{\n\t\"common\"\n\t{\n\t\t\"name\"\t\"Project Zomboid Dedicated Server\"\n\t}\n\t\"depots\"\n\t{\n\t\t\"branches\"\n\t\t{\n\t\t\t\"public\"\n\t\t\t{\n\t\t\t\t\"buildid\"\t\t\"27379959\"\n\t\t\t\t\"timeupdated\"\t\t\"1797259270\"\n\t\t\t}\n\t\t\t\"pre-release\"\n\t\t\t{\n\t\t\t\t\"buildid\"\t\t\"27293642\"\n\t\t\t\t\"description\"\t\t\"Pre-release testing\"\n\t\t\t}\n\t\t}\n\t\t\"privatebranches\"\t\t\"1\"\n\t}\n}\nUnloading Steam API...OK\n";

    #[test]
    fn progress_lines_are_parsed_and_other_lines_ignored() {
        let progress = parse_progress(" Update state (0x101) committing, progress: 61.08 (4388943201 / 7184987499)").unwrap();
        assert_eq!(progress.label, "Écriture des fichiers");
        assert_eq!(progress.total, 7184987499);
        assert!((progress.percent - 61.08).abs() < 0.001);
        assert_eq!(
            parse_progress(" Update state (0x5) verifying install, progress: 4.79 (344172861 / 7184987499)")
                .unwrap()
                .label,
            "Vérification des fichiers"
        );
        // Ligne de fin sans total, texte libre et progression incohérente : ignorés.
        assert!(parse_progress(" Update state (0x0) unknown, progress: 0.00 (0 / 0)").is_none());
        assert!(parse_progress("Success! App '380870' fully installed.").is_none());
        assert!(parse_progress("Update state (0x5) x, progress: NaN (1 / 2)").is_none());
        assert_eq!(
            parse_progress("Update state (0x61) downloading, progress: 150.00 (9 / 3)").unwrap().percent,
            100.0
        );
    }

    #[test]
    fn splitter_handles_carriage_returns_and_split_multibyte_characters() {
        let mut splitter = LineSplitter::default();
        let text = "Vérification de l'installation…\r[  0%] Recherche\n\nfin".as_bytes();
        // coupe au milieu du « é » (2 octets) et du « … » (3 octets)
        let (a, rest) = text.split_at(2);
        let (b, c) = rest.split_at(14);
        let mut lines = splitter.feed(a);
        lines.extend(splitter.feed(b));
        lines.extend(splitter.feed(c));
        lines.extend(splitter.finish());
        assert_eq!(
            lines,
            vec!["Vérification de l'installation…", "[  0%] Recherche", "fin"]
        );
    }

    #[test]
    fn splitter_bounds_a_line_without_terminator() {
        let mut splitter = LineSplitter::default();
        let lines = splitter.feed(&vec![b'a'; LineSplitter::MAX_PENDING * 2 + 10]);
        assert_eq!(lines.len(), 2);
        assert_eq!(splitter.finish().len(), 1);
    }

    #[test]
    fn log_lines_are_sanitized_and_bounded() {
        assert_eq!(sanitize_log_line("a\u{0007}b\u{001b}[31mc"), "ab[31mc");
        assert_eq!(sanitize_log_line(&"x".repeat(10_000)).chars().count(), 4000);
    }

    #[test]
    fn branches_come_from_app_info_output_with_console_noise() {
        let branches = parse_branches(APP_INFO);
        assert_eq!(
            branches,
            vec![
                Branch { name: "public".into(), build_id: Some("27379959".into()) },
                Branch { name: "pre-release".into(), build_id: Some("27293642".into()) },
            ]
        );
        assert!(parse_branches("rien d'utile").is_empty());
        assert!(parse_branches("\"branches\" { \"public\" { ").is_empty());
    }

    #[test]
    fn branch_names_are_strict_and_must_be_known() {
        let known = parse_branches(APP_INFO);
        assert!(ensure_branch_known("public", &[]).is_ok());
        assert!(ensure_branch_known("pre-release", &known).is_ok());
        assert!(ensure_branch_known("inconnue", &known).is_err());
        for hostile in ["", "a b", "x +quit", "x\"y", "../x", "a;b", &"a".repeat(65)] {
            assert!(!valid_branch_name(hostile), "{hostile:?}");
            assert!(ensure_branch_known(hostile, &known).is_err());
        }
    }

    #[test]
    fn install_args_are_one_token_per_argument() {
        let path = Path::new("C:\\Dossier sér test\\PZ Server");
        let args = install_args(path, "pre-release", true);
        let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            text,
            vec![
                "+@ShutdownOnFailedCommand", "1", "+@NoPromptForPassword", "1", "+force_install_dir",
                "C:\\Dossier sér test\\PZ Server", "+login", "anonymous", "+app_update", "380870",
                "-beta", "pre-release", "validate", "+quit"
            ]
        );
        assert!(!install_args(path, "public", false).iter().any(|a| a == "validate"));
    }

    #[test]
    fn outcome_requires_exit_zero_manifest_and_files() {
        let root = fixture_dir("outcome");
        // code non nul : échec, avec la ligne ERROR! reprise
        let error = evaluate_outcome(Some(8), Some("ERROR! Failed to set beta 'x'"), &root).unwrap_err();
        assert!(error.contains("code 8") && error.contains("Failed to set beta"));
        assert!(evaluate_outcome(None, None, &root).is_err());
        // code 0 sans manifeste : succès non confirmé
        assert!(evaluate_outcome(Some(0), None, &root).unwrap_err().contains("non confirmé"));
        // manifeste incomplet (StateFlags 1026) : échec
        write_manifest(&root, "1026", "27379959");
        assert!(evaluate_outcome(Some(0), None, &root).unwrap_err().contains("pas terminée"));
        // manifeste complet mais fichiers absents : échec
        write_manifest(&root, "4", "27379959");
        assert!(evaluate_outcome(Some(0), None, &root).unwrap_err().contains("fichiers"));
        // tout est là : succès
        write_complete_install(&root);
        let build = evaluate_outcome(Some(0), None, &root).unwrap();
        assert_eq!(build, InstalledBuild { build_id: "27379959".into(), state_flags: 4 });
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn install_target_rules() {
        let base = fixture_dir("cible Hé");
        let steamcmd = base.join("steamcmd");
        let zomboid = base.join("Zomboid");
        fs::create_dir_all(&zomboid).unwrap();
        let protected = vec![steamcmd.clone(), zomboid.clone()];

        // dossier absent ou vide : accepté, espaces et accents compris
        assert!(validate_install_target(&base.join("Serveur dédié"), &protected).is_ok());
        let empty = base.join("vide");
        fs::create_dir_all(&empty).unwrap();
        assert!(validate_install_target(&empty, &protected).is_ok());
        // séparateur final normalisé
        let with_slash = PathBuf::from(format!("{}\\", empty.display()));
        assert_eq!(validate_install_target(&with_slash, &protected).unwrap(), empty);
        // relatif, « .. », racine : refusés
        assert!(validate_install_target(Path::new("serveur"), &protected).is_err());
        assert!(validate_install_target(&base.join("a").join("..").join("b"), &protected).is_err());
        assert!(validate_install_target(Path::new("C:\\"), &protected).is_err());
        // recouvre SteamCMD ou Zomboid : refusé dans les deux sens
        assert!(validate_install_target(&steamcmd.join("srv"), &protected).is_err());
        assert!(validate_install_target(&zomboid, &protected).is_err());
        assert!(validate_install_target(&zomboid.join("Saves"), &protected).is_err());
        assert!(validate_install_target(&base, &protected).is_err());
        // jeu client refusé
        let game = base.join("Steam").join("steamapps").join("common").join("ProjectZomboid");
        assert!(validate_install_target(&game, &protected).is_err());
        // dossier non vide sans serveur : refusé ; avec serveur ou manifeste : accepté
        let other = base.join("autre");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("notes.txt"), b"x").unwrap();
        assert!(validate_install_target(&other, &protected).is_err());
        let server = base.join("serveur");
        write_complete_install(&server);
        assert!(validate_install_target(&server, &protected).is_ok());
        let partial = base.join("partiel");
        write_manifest(&partial, "1026", "1");
        assert!(validate_install_target(&partial, &protected).is_ok());
        // un fichier n'est pas un dossier
        assert!(validate_install_target(&other.join("notes.txt"), &protected).is_err());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn only_one_operation_at_a_time() {
        let first = OperationGuard::acquire().unwrap();
        assert!(is_busy());
        assert!(OperationGuard::acquire().is_err());
        drop(first);
        assert!(!is_busy());
        let again = OperationGuard::acquire().unwrap();
        drop(again);
    }

    #[test]
    fn steamcmd_dir_avoids_non_ascii_paths() {
        let pd = Some(PathBuf::from("C:\\ProgramData"));
        assert_eq!(
            pick_steamcmd_dir(Path::new("C:\\Users\\Bob\\AppData\\Roaming\\app"), pd.clone()),
            PathBuf::from("C:\\Users\\Bob\\AppData\\Roaming\\app\\steamcmd")
        );
        assert_eq!(
            pick_steamcmd_dir(Path::new("C:\\Users\\Hélène\\AppData\\app"), pd),
            PathBuf::from("C:\\ProgramData\\ProjectManager\\steamcmd")
        );
        // pas de repli ASCII possible : on garde le chemin d'origine (l'opération échouera avec un message clair)
        assert!(!pick_steamcmd_dir(Path::new("C:\\Users\\Hélène\\app"), None).to_string_lossy().is_ascii());
    }

    #[test]
    fn dir_size_sums_files_recursively() {
        let root = fixture_dir("size");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("x.bin"), vec![0u8; 10]).unwrap();
        fs::write(root.join("a/b/y.bin"), vec![0u8; 5]).unwrap();
        assert_eq!(dir_size(&root), 15);
        assert_eq!(dir_size(&root.join("absent")), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn progress_is_throttled() {
        let mut throttle = ProgressThrottle { last_label: String::new(), last_percent: -1.0 };
        let make = |label: &str, percent: f32| Progress { label: label.into(), percent, done: 1, total: 2 };
        assert!(throttle.accept(&make("A", 0.0)));
        assert!(!throttle.accept(&make("A", 0.2)));
        assert!(throttle.accept(&make("A", 0.7)));
        assert!(throttle.accept(&make("B", 0.7)));
    }

    /// Essai réel (manuel) contre une installation jetable : `PZMM_STEAMCMD_DIR` (dossier de steamcmd.exe déjà
    /// amorcé) et `PZMM_STEAMCMD_INSTALL` (dossier serveur). Lance `cargo test -- --ignored real_steamcmd`.
    #[test]
    #[ignore]
    fn real_steamcmd_noop_update_and_validate_stream_lines() {
        let dir = PathBuf::from(std::env::var("PZMM_STEAMCMD_DIR").expect("PZMM_STEAMCMD_DIR"));
        let install_dir = PathBuf::from(std::env::var("PZMM_STEAMCMD_INSTALL").expect("PZMM_STEAMCMD_INSTALL"));
        let exe = dir.join("steamcmd.exe");

        let start = Instant::now();
        let mut first_line = None;
        let mut count = 0usize;
        let result = run_steamcmd(&exe, &install_args(&install_dir, "public", false), &mut |line| {
            if line.is_some() {
                count += 1;
                first_line.get_or_insert(start.elapsed());
            }
        })
        .unwrap();
        println!("noop : code {:?}, {count} lignes, première ligne à {:?}, total {:?}", result.exit_code, first_line, start.elapsed());
        assert_eq!(result.exit_code, Some(0));
        let outcome = evaluate_outcome(result.exit_code, result.error_line.as_deref(), &install_dir);
        println!("outcome : {outcome:?}");
        assert!(outcome.is_ok());

        let start = Instant::now();
        let (mut first_progress, mut progress_count) = (None, 0usize);
        let mut ticks = 0usize;
        let result = run_steamcmd(&exe, &install_args(&install_dir, "public", true), &mut |line| match line {
            Some(line) if parse_progress(line).is_some() => {
                progress_count += 1;
                first_progress.get_or_insert(start.elapsed());
            }
            Some(_) => {}
            None => ticks += 1,
        })
        .unwrap();
        println!("validate : {ticks} battements pendant l'exécution, dossier = {} octets", dir_size(&install_dir));
        assert!(ticks >= 1, "un battement doit être émis pendant une longue opération");
        println!("validate : code {:?}, {progress_count} lignes de progression, première à {:?}, total {:?}", result.exit_code, first_progress, start.elapsed());
        assert_eq!(result.exit_code, Some(0));
        // Constat réel : la sortie de SteamCMD n'est livrée qu'à la fin hors console (pas d'assertion de direct).

        let bad = run_steamcmd(&exe, &install_args(&install_dir, "nexistepas", false), &mut |_| {}).unwrap();
        assert_eq!(bad.exit_code, Some(8));
        assert!(bad.error_line.unwrap().contains("nexistepas"));
    }

    /// Essai réel (manuel, réseau) : téléchargement de steamcmd.zip, extraction, première mise à jour (code 7),
    /// lecture des branches. Dossier de données avec espaces et accent.
    #[test]
    #[ignore]
    fn real_bootstrap_from_scratch_and_branches() {
        let data = fixture_dir(&std::env::var("PZMM_BOOT_NAME").unwrap_or("amorcage".into()));
        let mut steps = Vec::new();
        let branches = discover_branches(&data, &mut |event| {
            if let Event::Step(text) = event {
                steps.push(text);
            }
        })
        .unwrap();
        println!("étapes : {steps:?}\nbranches : {branches:?}");
        assert!(branches.iter().any(|b| b.name == "public"));
        assert!(!is_busy());
        let _ = fs::remove_dir_all(data);
    }

    /// Essai réel (manuel) de `install` de bout en bout sur l'installation jetable : `PZMM_STEAMCMD_DATA` est le
    /// dossier de données (contenant `steamcmd\`), `PZMM_STEAMCMD_INSTALL` le dossier serveur.
    #[test]
    #[ignore]
    fn real_install_end_to_end_noop() {
        let data = PathBuf::from(std::env::var("PZMM_STEAMCMD_DATA").expect("PZMM_STEAMCMD_DATA"));
        let target = PathBuf::from(std::env::var("PZMM_STEAMCMD_INSTALL").expect("PZMM_STEAMCMD_INSTALL"));
        let (mut steps, mut lines, mut disks) = (Vec::new(), 0usize, 0usize);
        let build = install(&data, &target, "pre-release", false, &mut |event| match event {
            Event::Step(text) => steps.push(text),
            Event::Line(_) => lines += 1,
            Event::Progress(_) => {}
            Event::DiskUsage(_) => disks += 1,
        });
        println!("étapes {steps:?}, {lines} lignes, {disks} mesures disque, résultat {build:?}");
        // pre-release est connue de Steam : la commande est acceptée ; on remet ensuite la branche stable.
        let back = install(&data, &target, "public", false, &mut |_| {}).unwrap();
        println!("retour public : {back:?}");
        assert_eq!(back.state_flags, 4);
        assert!(install(&data, &target, "nexistepas", false, &mut |_| {}).unwrap_err().contains("n'existe pas"));
    }
}
