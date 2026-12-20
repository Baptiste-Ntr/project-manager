use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    Stopped,
    Running,
    Unknown(String),
}

impl RuntimeState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Running => "running",
            Self::Unknown(_) => "unknown",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unknown(reason) => Some(reason),
            Self::Stopped | Self::Running => None,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

fn unknown_query(subject: &str, detail: &str) -> RuntimeState {
    let detail = detail.trim();
    let reason = if detail.is_empty() {
        format!("Impossible de vérifier l’état de {subject}.")
    } else {
        format!("Impossible de vérifier l’état de {subject} : {detail}")
    };
    RuntimeState::Unknown(reason)
}

/// Analyse le résultat CSV de tasklist sans dépendre de la machine où tournent les tests.
pub fn parse_tasklist_output(success: bool, stdout: &str, stderr: &str, image_name: &str) -> RuntimeState {
    if !success {
        return unknown_query(
            "Project Zomboid",
            &format!("la commande tasklist a échoué. {}", stderr.trim()),
        );
    }
    if stdout.trim().is_empty() {
        return unknown_query("Project Zomboid", "tasklist n’a renvoyé aucun résultat.");
    }

    for line in stdout.lines().map(str::trim).filter(|line| !line.is_empty()) {
        // Sans processus correspondant, tasklist (code de sortie 0) n'écrit qu'une phrase d'information, traduite selon la
        // langue de Windows (« INFO: … », « Information : … »). Seules les lignes CSV, qui commencent par un guillemet, comptent.
        let Some(name) = line.strip_prefix('"').and_then(|row| row.split('"').next()) else {
            continue;
        };
        if name.eq_ignore_ascii_case(image_name) {
            return RuntimeState::Running;
        }
    }
    RuntimeState::Stopped
}

/// Le filtre est volontairement exact sur l’exécutable et insensible à la casse sur la classe Java.
pub fn java_server_matches(image_name: &str, command_line: Option<&str>) -> bool {
    let is_java = image_name.eq_ignore_ascii_case("java.exe") || image_name.eq_ignore_ascii_case("javaw.exe");
    is_java
        && command_line.map_or(false, |line| {
            line.to_ascii_lowercase().contains("zombie.network.gameserver")
        })
}

/// Analyse une liste JSON produite par CIM: [{Name, CommandLine}, ...].
pub fn parse_cim_output(success: bool, stdout: &str, stderr: &str) -> RuntimeState {
    if !success {
        return unknown_query(
            "le serveur Project Zomboid local",
            &format!("PowerShell/Get-CimInstance a échoué. {}", stderr.trim()),
        );
    }
    let parsed: Value = match serde_json::from_str(stdout.trim().trim_start_matches('\u{feff}')) {
        Ok(value) => value,
        Err(error) => {
            return unknown_query(
                "le serveur Project Zomboid local",
                &format!("la réponse de PowerShell est illisible ({error})."),
            )
        }
    };
    let processes: Vec<&Value> = match &parsed {
        Value::Array(values) => values.iter().collect(),
        Value::Object(_) => vec![&parsed],
        _ => {
            return unknown_query(
                "le serveur Project Zomboid local",
                "la réponse de PowerShell n’est pas une liste de processus.",
            )
        }
    };
    for process in processes {
        let Some(name) = process.get("Name").and_then(Value::as_str) else {
            return unknown_query("le serveur Project Zomboid local", "un processus CIM est incomplet.");
        };
        let is_java = name.eq_ignore_ascii_case("java.exe") || name.eq_ignore_ascii_case("javaw.exe");
        let Some(command_line) = process.get("CommandLine").and_then(Value::as_str) else {
            return unknown_query(
                "le serveur Project Zomboid local",
                "la ligne de commande d’un processus CIM est inaccessible.",
            );
        };
        if is_java && command_line.is_empty() {
            return unknown_query(
                "le serveur Project Zomboid local",
                "la ligne de commande d’un processus Java est inaccessible.",
            );
        }
        if java_server_matches(name, Some(command_line)) {
            return RuntimeState::Running;
        }
    }
    RuntimeState::Stopped
}

pub fn ensure_solo_write_allowed(state: &RuntimeState, target: &str) -> Result<(), String> {
    match state {
        RuntimeState::Stopped => Ok(()),
        RuntimeState::Running => Err(format!(
            "Project Zomboid est en cours d’exécution : ferme le jeu avant de modifier ou restaurer la cible solo « {target} »."
        )),
        RuntimeState::Unknown(reason) => Err(format!(
            "{reason} L’écriture de la cible solo « {target} » est bloquée par sécurité."
        )),
    }
}

pub fn ensure_server_write_allowed(state: &RuntimeState, profile: &str) -> Result<(), String> {
    if profile.starts_with("ftp:") {
        return Ok(());
    }
    match state {
        RuntimeState::Stopped => Ok(()),
        RuntimeState::Running => Err(
            "Un serveur Project Zomboid local est en cours d’exécution : arrête-le avant de modifier ou restaurer son fichier .ini."
                .into(),
        ),
        RuntimeState::Unknown(reason) => Err(format!(
            "{reason} La modification du fichier .ini est bloquée par sécurité."
        )),
    }
}

/// Installer ou mettre à jour le serveur dédié (SteamCMD) remplace ses fichiers : refusé si un serveur local
/// tourne ou si l'état est incertain. Aucun processus n'est jamais arrêté pour forcer l'opération.
pub fn ensure_server_install_allowed(state: &RuntimeState) -> Result<(), String> {
    match state {
        RuntimeState::Stopped => Ok(()),
        RuntimeState::Running => Err(
            "Un serveur Project Zomboid local est en cours d’exécution : arrête-le avant d’installer ou de mettre à jour le serveur dédié."
                .into(),
        ),
        RuntimeState::Unknown(reason) => Err(format!(
            "{reason} L’installation et la mise à jour du serveur dédié sont bloquées par sécurité."
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOperation {
    Save,
    Upload,
    RestoreLocal,
    PullLocal,
}

pub fn ensure_remote_confirmation(
    profile: &str,
    operation: RemoteOperation,
    dry_run: bool,
    confirmed: Option<bool>,
) -> Result<(), String> {
    let writes_remote = matches!(operation, RemoteOperation::Save | RemoteOperation::Upload);
    if !profile.starts_with("ftp:") || !writes_remote || dry_run || confirmed == Some(true) {
        return Ok(());
    }
    Err(
        "Confirme que le serveur distant est arrêté avant d’enregistrer ou téléverser son fichier .ini."
            .into(),
    )
}

pub fn solo_process_state() -> RuntimeState {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let result = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ProjectZomboid64.exe", "/FO", "CSV", "/NH"])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output();
        return match result {
            Ok(output) => parse_tasklist_output(
                output.status.success(),
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
                "ProjectZomboid64.exe",
            ),
            Err(error) => unknown_query("Project Zomboid", &format!("impossible de lancer tasklist : {error}")),
        };
    }
    #[cfg(not(windows))]
    {
        unknown_query("Project Zomboid", "la vérification tasklist est disponible uniquement sous Windows.")
    }
}

pub fn local_server_process_state() -> RuntimeState {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
try {
  [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
  $processes = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -ieq 'java.exe' -or $_.Name -ieq 'javaw.exe' } | Select-Object Name, CommandLine)
  ConvertTo-Json -InputObject $processes -Compress
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
"#;
        let result = std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output();
        return match result {
            Ok(output) => parse_cim_output(
                output.status.success(),
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
            ),
            Err(error) => unknown_query(
                "le serveur Project Zomboid local",
                &format!("impossible de lancer PowerShell : {error}"),
            ),
        };
    }
    #[cfg(not(windows))]
    {
        unknown_query(
            "le serveur Project Zomboid local",
            "la vérification PowerShell/CIM est disponible uniquement sous Windows.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_server_command_line_matches_case_insensitively() {
        assert!(java_server_matches(
            "java.exe",
            Some(r#"C:\Program Files\Java\bin\java.exe -cp server.jar zombie.network.GameServer"#)
        ));
        assert!(java_server_matches(
            "JAVAW.EXE",
            Some("javaw -Dzombie.NETWORK.gameserver=true")
        ));
        assert!(!java_server_matches(
            "java.exe",
            Some("-cp tools.jar com.example.AdminTool")
        ));
        assert!(!java_server_matches(
            "notjava.exe",
            Some("zombie.network.GameServer")
        ));
        assert!(!java_server_matches("java.exe", None));
        assert_eq!(
            parse_cim_output(
                true,
                r#"[{"Name":"java.exe","CommandLine":"java -cp server.jar zombie.network.GameServer"}]"#,
                ""
            ),
            RuntimeState::Running
        );
        assert_eq!(
            parse_cim_output(
                true,
                r#"[{"Name":"javaw.exe","CommandLine":"javaw -cp tools.jar com.example.AdminTool"}]"#,
                ""
            ),
            RuntimeState::Stopped
        );
    }

    #[test]
    fn tasklist_process_match_is_exact_and_query_errors_are_unknown() {
        assert_eq!(
            parse_tasklist_output(
                true,
                r#""ProjectZomboid64.exe","1234","Console","1","1,000 K""#,
                "",
                "ProjectZomboid64.exe"
            ),
            RuntimeState::Running
        );
        assert_eq!(
            parse_tasklist_output(
                true,
                r#""not-ProjectZomboid64.exe","1234","Console","1","1,000 K""#,
                "",
                "ProjectZomboid64.exe"
            ),
            RuntimeState::Stopped
        );
        // Windows localisé : aucune tâche ne correspond = jeu fermé, quelle que soit la langue
        for info in [
            "INFO: No tasks are running which match the specified criteria.",
            "Information : aucune tâche en service ne correspond aux critères spécifiés.",
            "INFORMACIÓN: no hay tareas ejecutándose que coincidan con los criterios especificados.",
        ] {
            assert_eq!(parse_tasklist_output(true, info, "", "ProjectZomboid64.exe"), RuntimeState::Stopped, "{info}");
        }
        assert_eq!(
            parse_tasklist_output(true, "Information : autre\r\n\"ProjectZomboid64.exe\",\"1\",\"Console\",\"1\",\"1 K\"", "", "ProjectZomboid64.exe"),
            RuntimeState::Running
        );
        let state = parse_tasklist_output(false, "", "tasklist indisponible", "ProjectZomboid64.exe");
        assert!(matches!(state, RuntimeState::Unknown(_)));
        for target in ["default", "save:Survivor/2026-01-02_03-04-05"] {
            let err = ensure_solo_write_allowed(&state, target).unwrap_err();
            assert!(err.contains("impossible") || err.contains("vérifier"));
        }
    }

    #[test]
    fn solo_write_policy_blocks_default_and_every_save_when_running() {
        for target in ["default", "save:Survivor/latest", "save:Apocalypse/another"] {
            assert!(ensure_solo_write_allowed(&RuntimeState::Running, target).is_err());
        }
        assert!(ensure_solo_write_allowed(&RuntimeState::Stopped, "default").is_ok());
    }

    #[test]
    fn cim_query_errors_are_unknown_and_block_local_server_ini_writes() {
        let state = parse_cim_output(false, "", "Échec de Get-CimInstance");
        assert!(matches!(state, RuntimeState::Unknown(_)));
        assert!(ensure_server_write_allowed(&state, "servertest").is_err());
        let unreadable = parse_cim_output(true, r#"[{"Name":"java.exe","CommandLine":null}]"#, "");
        assert!(matches!(unreadable, RuntimeState::Unknown(_)));
        assert!(ensure_server_write_allowed(&unreadable, "servertest").is_err());
        assert!(ensure_server_write_allowed(&RuntimeState::Running, "servertest").is_err());
        assert!(ensure_server_write_allowed(&RuntimeState::Stopped, "servertest").is_ok());
    }

    #[test]
    fn server_install_is_blocked_while_a_server_runs_or_state_is_unknown() {
        assert!(ensure_server_install_allowed(&RuntimeState::Stopped).is_ok());
        assert!(ensure_server_install_allowed(&RuntimeState::Running).unwrap_err().contains("en cours"));
        let unknown = RuntimeState::Unknown("Détection impossible.".into());
        assert!(ensure_server_install_allowed(&unknown).unwrap_err().contains("bloquées"));
    }

    #[test]
    fn ftp_remote_writes_require_explicit_confirmation() {
        for operation in [RemoteOperation::Save, RemoteOperation::Upload] {
            assert!(ensure_remote_confirmation("ftp:server1", operation, false, None).is_err());
            assert!(ensure_remote_confirmation("ftp:server1", operation, false, Some(false)).is_err());
            assert!(ensure_remote_confirmation("ftp:server1", operation, false, Some(true)).is_ok());
        }
        assert!(ensure_remote_confirmation("ftp:server1", RemoteOperation::Save, true, None).is_ok());
        assert!(ensure_remote_confirmation("servertest", RemoteOperation::Save, false, None).is_ok());
    }

    #[test]
    fn ftp_restore_and_pull_only_change_local_cache_and_need_no_confirmation() {
        for operation in [RemoteOperation::RestoreLocal, RemoteOperation::PullLocal] {
            assert!(ensure_remote_confirmation("ftp:server1", operation, false, None).is_ok());
            assert!(ensure_remote_confirmation("ftp:server1", operation, false, Some(false)).is_ok());
        }
    }
}
