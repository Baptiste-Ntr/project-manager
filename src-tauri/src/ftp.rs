//! Connexion FTP / FTPS (TLS explicite) vers l'hébergeur du serveur, pour lire et renvoyer le .ini.
//! Le mot de passe est chiffré avec DPAPI (lié à la session Windows de l'utilisateur).

use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::Duration;
use suppaftp::types::FileType;
use suppaftp::{RustlsConnector, RustlsFtpStream};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FtpConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// "ftp" ou "ftps" (TLS explicite)
    pub security: String,
    /// accepter un certificat non vérifiable (auto-signé) — à cocher explicitement
    #[serde(default)]
    pub insecure: bool,
    /// chemin du .ini sur le serveur, ex. /Zomboid/Server/servertest.ini
    pub ini_path: String,
    /// mot de passe chiffré DPAPI (hex) — jamais renvoyé en clair à l'interface
    #[serde(default)]
    pub password_enc: String,
}

// ---------------------------------------------------------------- DPAPI
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn dpapi(data: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        if protect {
            CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        }
    };
    if ok == 0 || out.pbData.is_null() {
        return Err("chiffrement Windows (DPAPI) indisponible".into());
    }
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe { LocalFree(out.pbData as _) };
    Ok(v)
}

pub fn encrypt_password(p: &str) -> Result<String, String> {
    if p.is_empty() {
        return Ok(String::new());
    }
    dpapi(p.as_bytes(), true).map(|v| hex(&v))
}

fn decrypt_password(enc: &str) -> Result<String, String> {
    if enc.is_empty() {
        return Ok(String::new());
    }
    let raw = unhex(enc).ok_or("mot de passe enregistré illisible")?;
    String::from_utf8(dpapi(&raw, false)?).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- TLS
mod insecure {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};

    /// Accepte n'importe quel certificat : uniquement si l'utilisateur a coché l'option.
    #[derive(Debug)]
    pub struct AcceptAny(pub std::sync::Arc<rustls::crypto::CryptoProvider>);

    impl ServerCertVerifier for AcceptAny {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
}

#[allow(deprecated)]
fn tls_config(insecure_ok: bool) -> Arc<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().expect("TLS");
    let cfg = if insecure_ok {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(insecure::AcceptAny(provider))).with_no_client_auth()
    } else {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    Arc::new(cfg)
}

// ---------------------------------------------------------------- session
fn explain(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    let l = s.to_lowercase();
    if l.contains("530") || l.contains("login") && l.contains("incorrect") {
        format!("Identifiants refusés par le serveur ({s})")
    } else if l.contains("certificate") || l.contains("unknownissuer") || l.contains("invalid peer certificate") {
        format!("Certificat TLS non reconnu : l'hébergeur utilise peut-être un certificat auto-signé ({s})")
    } else if l.contains("timed out") || l.contains("10060") {
        format!("Délai dépassé : vérifie l'adresse, le port et que le FTP est bien activé chez l'hébergeur ({s})")
    } else if l.contains("refused") || l.contains("10061") {
        format!("Connexion refusée : mauvais port ou service FTP arrêté ({s})")
    } else {
        s
    }
}

pub struct Session(RustlsFtpStream);

impl Session {
    pub fn open(c: &FtpConfig, password: Option<&str>) -> Result<Session, String> {
        let pass = match password {
            Some(p) => p.to_string(),
            None => decrypt_password(&c.password_enc)?,
        };
        let host = c.host.trim();
        if host.is_empty() {
            return Err("adresse FTP manquante".into());
        }
        let port = if c.port == 0 { 21 } else { c.port };
        let addr = (host, port).to_socket_addrs().map_err(explain)?.next().ok_or("adresse introuvable")?;
        let mut s = RustlsFtpStream::connect_timeout(addr, Duration::from_secs(10)).map_err(explain)?;
        if c.security == "ftps" {
            let conn = RustlsConnector::from(tls_config(c.insecure));
            s = s.into_secure(conn, host).map_err(explain)?;
        }
        s.login(c.user.as_str(), pass.as_str()).map_err(explain)?;
        s.transfer_type(FileType::Binary).map_err(explain)?;
        Ok(Session(s))
    }

    pub fn pwd(&mut self) -> Result<String, String> {
        self.0.pwd().map_err(explain)
    }

    /// Liste un dossier : (nom, est_un_dossier). Utilise MLSD si possible, sinon LIST.
    pub fn list(&mut self, dir: &str) -> Result<Vec<(String, bool, u64)>, String> {
        let d = if dir.is_empty() { None } else { Some(dir) };
        if let Ok(lines) = self.0.mlsd(d) {
            let mut out = Vec::new();
            for l in lines {
                let Some((facts, name)) = l.split_once(' ') else { continue };
                let f = facts.to_lowercase();
                if name == "." || name == ".." || f.contains("type=cdir") || f.contains("type=pdir") {
                    continue;
                }
                let size = f.split(';').find_map(|x| x.strip_prefix("size=")).and_then(|v| v.parse().ok()).unwrap_or(0);
                out.push((name.to_string(), f.contains("type=dir"), size));
            }
            return Ok(out);
        }
        let lines = self.0.list(d).map_err(explain)?;
        let mut out = Vec::new();
        for l in lines {
            // format Unix : drwxr-xr-x 2 user group 4096 Jan 1 12:00 nom avec espaces
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() >= 9 {
                let name = parts[8..].join(" ");
                if name == "." || name == ".." {
                    continue;
                }
                out.push((name, l.starts_with('d'), parts[4].parse().unwrap_or(0)));
            } else if parts.len() >= 4 {
                // format Windows/IIS : 01-01-24 12:00PM <DIR> nom
                let is_dir = parts[2].eq_ignore_ascii_case("<dir>");
                out.push((parts[3..].join(" "), is_dir, if is_dir { 0 } else { parts[2].parse().unwrap_or(0) }));
            }
        }
        Ok(out)
    }

    pub fn get(&mut self, path: &str) -> Result<Vec<u8>, String> {
        Ok(self.0.retr_as_buffer(path).map_err(explain)?.into_inner())
    }

    /// Envoi sûr : on écrit d'abord un fichier temporaire puis on le renomme.
    pub fn put(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let tmp = format!("{path}.pzmm-upload");
        self.0.put_file(tmp.as_str(), &mut Cursor::new(data)).map_err(explain)?;
        if self.0.rename(tmp.as_str(), path).is_err() {
            // certains serveurs refusent d'écraser via RNTO : on supprime puis renomme
            let _ = self.0.rm(path);
            self.0.rename(tmp.as_str(), path).map_err(explain)?;
        }
        Ok(())
    }

    pub fn close(mut self) {
        let _ = self.0.quit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip() {
        let e = encrypt_password("s3cr3t-é").unwrap();
        assert!(!e.contains("s3cr3t"));
        assert_eq!(decrypt_password(&e).unwrap(), "s3cr3t-é");
        assert_eq!(decrypt_password("").unwrap(), "");
    }

    /// Nécessite le serveur de test local (FTP 2121, FTPS 2990) : cargo test -- --ignored
    #[test]
    #[ignore]
    fn live_roundtrip() {
        for (port, sec, insecure) in [(2121u16, "ftp", false), (2990, "ftps", true), (2990, "ftps", false)] {
            let c = FtpConfig { host: "127.0.0.1".into(), port, user: "pz".into(), security: sec.into(), insecure, ini_path: "/Zomboid/Server/servertest.ini".into(), password_enc: encrypt_password("testpass").unwrap() };
            let r = Session::open(&c, None);
            if sec == "ftps" && !insecure {
                let e = r.err().expect("le certificat auto-signé doit être refusé sans l'option");
                assert!(e.contains("Certificat"), "{e}");
                continue;
            }
            let mut s = r.unwrap();
            let l = s.list("/Zomboid/Server").unwrap();
            assert!(l.iter().any(|(n, d, _)| n == "servertest.ini" && !d), "{l:?}");
            let orig = s.get(&c.ini_path).unwrap();
            assert!(String::from_utf8_lossy(&orig).contains("Mods=ModA;ModB"));
            let new = String::from_utf8_lossy(&orig).replace("Mods=ModA;ModB", &format!("Mods=ModA;ModB;Via{sec}"));
            s.put(&c.ini_path, new.as_bytes()).unwrap();
            assert_eq!(s.get(&c.ini_path).unwrap(), new.as_bytes());
            s.put(&c.ini_path, &orig).unwrap();
            assert!(!s.list("/Zomboid/Server").unwrap().iter().any(|(n, _, _)| n.ends_with(".pzmm-upload")));
            s.close();
        }
        let bad = FtpConfig { host: "127.0.0.1".into(), port: 2121, user: "pz".into(), security: "ftp".into(), ..Default::default() };
        let e = Session::open(&bad, Some("mauvais")).err().unwrap();
        assert!(e.contains("Identifiants"), "{e}");
    }

    #[test]
    fn tls_configs_build() {
        let _ = tls_config(false);
        let _ = tls_config(true);
    }
}
