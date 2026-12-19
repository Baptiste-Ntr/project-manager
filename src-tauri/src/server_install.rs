use serde::Serialize;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(crate) const DEDICATED_SERVER_APP_ID: &str = "380870";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstallationValidation {
    pub(crate) valid: bool,
    pub(crate) missing: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstallationCandidate {
    pub(crate) path: PathBuf,
    pub(crate) valid: bool,
    pub(crate) missing: Vec<String>,
}

pub(crate) fn validate_installation(root: &Path) -> InstallationValidation {
    let markers = [
        ("StartServer64.bat", root.join("StartServer64.bat"), false),
        (
            "jre64\\bin\\java.exe",
            root.join("jre64").join("bin").join("java.exe"),
            false,
        ),
        ("java", root.join("java"), true),
        // les bibliothèques natives sont à plat dans `natives` (Build 42) ou dans `natives\win64` (anciennes versions)
        ("natives", root.join("natives"), true),
    ];

    let missing: Vec<String> = markers
        .iter()
        .filter_map(|(name, path, is_directory)| {
            let exists = if *is_directory {
                path.is_dir()
            } else {
                path.is_file()
            };
            (!exists).then(|| (*name).to_string())
        })
        .collect();

    InstallationValidation {
        valid: missing.is_empty(),
        missing,
    }
}

pub(crate) fn discover_candidates(libraries: &[PathBuf]) -> Vec<InstallationCandidate> {
    let mut candidates = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for library in libraries {
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        let Ok(contents) = fs::read_to_string(manifest) else {
            continue;
        };
        let Some((app_id, install_dir)) = parse_app_manifest(&contents) else {
            continue;
        };
        if app_id != DEDICATED_SERVER_APP_ID || !is_single_directory_name(&install_dir) {
            continue;
        }

        let path = library.join("steamapps").join("common").join(install_dir);
        let key = path.to_string_lossy().to_lowercase();
        if !seen.insert(key) {
            continue;
        }

        let validation = validate_installation(&path);
        candidates.push(InstallationCandidate {
            path,
            valid: validation.valid,
            missing: validation.missing,
        });
    }

    candidates
}

fn is_single_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
        && Path::new(name).components().count() == 1
}

#[derive(Debug)]
pub(crate) enum VdfToken {
    Quoted(String),
    Open,
    Close,
}

fn parse_app_manifest(contents: &str) -> Option<(String, String)> {
    let mut fields = parse_app_state(contents)?;
    Some((fields.remove("appid")?, fields.remove("installdir")?))
}

/// Champs de premier niveau de `AppState` dans un `appmanifest_*.acf` (clé en minuscules).
pub(crate) fn parse_app_state(
    contents: &str,
) -> Option<std::collections::HashMap<String, String>> {
    let tokens = tokenize_vdf(contents)?;
    let app_state = tokens
        .iter()
        .position(|token| matches!(token, VdfToken::Quoted(key) if key == "AppState"))?;
    if !matches!(tokens.get(app_state + 1), Some(VdfToken::Open)) {
        return None;
    }

    let mut fields = std::collections::HashMap::new();
    let mut depth = 1usize;
    let mut index = app_state + 2;

    while index < tokens.len() && depth > 0 {
        match &tokens[index] {
            VdfToken::Open => {
                depth += 1;
                index += 1;
            }
            VdfToken::Close => {
                depth -= 1;
                index += 1;
            }
            VdfToken::Quoted(key) if depth == 1 => match tokens.get(index + 1) {
                Some(VdfToken::Quoted(value)) => {
                    fields.insert(key.to_lowercase(), value.clone());
                    index += 2;
                }
                Some(VdfToken::Open) => {
                    depth += 1;
                    index += 2;
                }
                _ => return None,
            },
            _ => index += 1,
        }
    }

    (depth == 0).then_some(fields)
}

pub(crate) fn tokenize_vdf(contents: &str) -> Option<Vec<VdfToken>> {
    let mut chars = contents.trim_start_matches('\u{feff}').chars().peekable();
    let mut tokens = Vec::new();

    while let Some(character) = chars.next() {
        match character {
            character if character.is_whitespace() => {}
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for comment_character in chars.by_ref() {
                    if comment_character == '\n' {
                        break;
                    }
                }
            }
            '{' => tokens.push(VdfToken::Open),
            '}' => tokens.push(VdfToken::Close),
            '"' => {
                let mut value = String::new();
                let mut closed = false;
                while let Some(character) = chars.next() {
                    match character {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => {
                            let escaped = chars.next()?;
                            if escaped == '"' || escaped == '\\' {
                                value.push(escaped);
                            } else {
                                value.push('\\');
                                value.push(escaped);
                            }
                        }
                        character => value.push(character),
                    }
                }
                if !closed {
                    return None;
                }
                tokens.push(VdfToken::Quoted(value));
            }
            _ => return None,
        }
    }

    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn fixture_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "pzmm-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn remove_fixture(path: &Path) {
        let _ = fs::remove_dir_all(path);
    }

    fn write_manifest(path: &Path, app_id: &str, install_dir: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let install_dir = install_dir.replace('\\', "\\\\").replace('"', "\\\"");
        fs::write(
            path,
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\"{app_id}\"\n\t\"installdir\"\t\"{install_dir}\"\n}}\n"
            ),
        )
        .unwrap();
    }

    fn write_complete_install(root: &Path) {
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
    fn validation_accepts_flat_and_legacy_natives_layouts() {
        let flat = fixture_dir("pzmm-flat-natives");
        write_complete_install(&flat);
        assert!(validate_installation(&flat).valid, "Build 42 : DLL à plat dans natives");
        let legacy = fixture_dir("pzmm-legacy-natives");
        write_complete_install(&legacy);
        fs::remove_dir_all(legacy.join("natives")).unwrap();
        fs::create_dir_all(legacy.join("natives").join("win64")).unwrap();
        assert!(validate_installation(&legacy).valid, "anciennes versions : natives\\win64");
        fs::remove_dir_all(legacy.join("natives")).unwrap();
        assert_eq!(validate_installation(&legacy).missing, vec!["natives".to_string()]);
        remove_fixture(&flat);
        remove_fixture(&legacy);
    }

    #[test]
    fn validation_reports_each_missing_runtime_marker() {
        let root = fixture_dir("pzmm-empty-install");
        let result = validate_installation(&root);
        assert!(!result.valid);
        assert_eq!(
            result.missing,
            vec![
                "StartServer64.bat".to_string(),
                "jre64\\bin\\java.exe".to_string(),
                "java".to_string(),
                "natives".to_string()
            ]
        );
        remove_fixture(&root);
    }

    #[test]
    fn discovery_resolves_manifest_install_dir_and_reports_validation() {
        let library = fixture_dir("Steam Bibliothèque With Spaces");
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        write_manifest(&manifest, "380870", "Project Zomboid Dedicated Server");
        let install = library.join("steamapps/common/Project Zomboid Dedicated Server");
        write_complete_install(&install);

        let candidates = discover_candidates(&[library.clone(), library.clone()]);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].path, install);
        assert!(candidates[0].valid);
        remove_fixture(&library);
    }

    #[test]
    fn malformed_or_wrong_app_manifest_is_ignored() {
        let library = fixture_dir("bad-manifest");
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        write_manifest(&manifest, "108600", "Project Zomboid Dedicated Server");
        assert!(discover_candidates(std::slice::from_ref(&library)).is_empty());
        fs::write(&manifest, "not a VDF manifest").unwrap();
        assert!(discover_candidates(std::slice::from_ref(&library)).is_empty());
        remove_fixture(&library);
    }

    #[test]
    fn discovery_does_not_modify_install_or_server_data() {
        let library = fixture_dir("read-only-detection");
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        write_manifest(&manifest, "380870", "PZ Server");
        let install = library.join("steamapps/common/PZ Server");
        write_complete_install(&install);
        let sentinel = install.join("StartServer64.bat");
        let before = fs::read(&sentinel).unwrap();
        let data = fixture_dir("server-data");
        fs::write(data.join("sentinel.ini"), b"unchanged").unwrap();
        let data_entries_before: Vec<_> = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();

        let _ = discover_candidates(std::slice::from_ref(&library));
        assert_eq!(fs::read(&sentinel).unwrap(), before);
        let data_entries_after: Vec<_> = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(data_entries_after, data_entries_before);
        assert_eq!(fs::read(data.join("sentinel.ini")).unwrap(), b"unchanged");
        remove_fixture(&library);
        remove_fixture(&data);
    }

    #[test]
    fn manifest_target_must_be_a_single_directory_name() {
        let library = fixture_dir("unsafe-install-dir");
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        write_manifest(&manifest, "380870", "..\\outside");
        assert!(discover_candidates(std::slice::from_ref(&library)).is_empty());
        fs::write(
            &manifest,
            r#""AppState"
{
    "appid" "380870"
    "installdir" "..\outside"
}"#,
        )
        .unwrap();
        assert!(discover_candidates(std::slice::from_ref(&library)).is_empty());
        remove_fixture(&library);
    }

    #[test]
    fn missing_manifest_target_is_a_candidate_with_missing_markers() {
        let library = fixture_dir("missing-steam-target");
        let manifest = library.join("steamapps").join("appmanifest_380870.acf");
        write_manifest(&manifest, "380870", "Missing Server");
        let candidates = discover_candidates(std::slice::from_ref(&library));
        assert_eq!(candidates.len(), 1);
        assert!(!candidates[0].valid);
        assert!(!candidates[0].missing.is_empty());
        remove_fixture(&library);
    }

    #[test]
    fn complete_manual_steamcmd_path_validates_without_manifest() {
        let install = fixture_dir("manual-steamcmd-install");
        write_complete_install(&install);
        assert!(validate_installation(&install).valid);
        remove_fixture(&install);
    }
}
