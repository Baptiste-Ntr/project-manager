//! Requêtes Steam A2S (A2S_INFO, A2S_RULES) vers un serveur de jeu, sans dépendance.
//! Spécification : https://developer.valvesoftware.com/wiki/Server_queries

use std::collections::{BTreeMap, HashMap};
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::Duration;

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub name: String,
    pub map: String,
    pub folder: String,
    pub game: String,
    pub app_id: u16,
    pub players: u8,
    pub max_players: u8,
    pub bots: u8,
    pub server_type: String,
    pub os: String,
    pub password: bool,
    pub vac: bool,
    pub version: String,
    pub port: Option<u16>,
    pub steam_id: Option<u64>,
    pub keywords: String,
    pub game_id: Option<u64>,
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b, i: 0 }
    }
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let s = self.b.get(self.i..self.i + 2)?;
        self.i += 2;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        let s = self.b.get(self.i..self.i + 4)?;
        self.i += 4;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        let s = self.b.get(self.i..self.i + 8)?;
        self.i += 8;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Some(u64::from_le_bytes(a))
    }
    fn cstr(&mut self) -> Option<String> {
        let rest = self.b.get(self.i..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        let s = String::from_utf8_lossy(&rest[..end]).to_string();
        self.i += end + 1;
        Some(s)
    }
    fn done(&self) -> bool {
        self.i >= self.b.len()
    }
}

/// Analyse une réponse A2S_INFO (en-tête 0x49), sans les 4 octets FF FF FF FF.
pub fn parse_info(p: &[u8]) -> Option<Info> {
    let mut r = Reader::new(p);
    if r.u8()? != 0x49 {
        return None;
    }
    let _protocol = r.u8()?;
    let mut i = Info {
        name: r.cstr()?,
        map: r.cstr()?,
        folder: r.cstr()?,
        game: r.cstr()?,
        app_id: r.u16()?,
        players: r.u8()?,
        max_players: r.u8()?,
        bots: r.u8()?,
        ..Default::default()
    };
    i.server_type = match r.u8()? { b'd' => "dédié", b'l' => "non dédié", b'p' => "proxy", _ => "?" }.into();
    i.os = match r.u8()? { b'l' => "Linux", b'w' => "Windows", b'm' | b'o' => "macOS", _ => "?" }.into();
    i.password = r.u8()? == 1;
    i.vac = r.u8()? == 1;
    i.version = r.cstr()?;
    if !r.done() {
        let edf = r.u8().unwrap_or(0);
        if edf & 0x80 != 0 { i.port = r.u16(); }
        if edf & 0x10 != 0 { i.steam_id = r.u64(); }
        if edf & 0x40 != 0 { let _ = r.u16(); let _ = r.cstr(); }
        if edf & 0x20 != 0 { i.keywords = r.cstr().unwrap_or_default(); }
        if edf & 0x01 != 0 { i.game_id = r.u64(); }
    }
    Some(i)
}

/// Analyse une réponse A2S_RULES (en-tête 0x45), sans les 4 octets FF FF FF FF.
pub fn parse_rules(p: &[u8]) -> Option<BTreeMap<String, String>> {
    let mut r = Reader::new(p);
    if r.u8()? != 0x45 {
        return None;
    }
    let n = r.u16()?;
    let mut out = BTreeMap::new();
    for _ in 0..n {
        let (Some(k), Some(v)) = (r.cstr(), r.cstr()) else { break };
        out.insert(k, v);
    }
    Some(out)
}

/// Rassemble une réponse (simple ou en plusieurs paquets, format Source) et renvoie la charge utile sans en-tête.
pub fn assemble<F: FnMut() -> std::io::Result<Vec<u8>>>(first: Vec<u8>, mut next: F) -> Option<Vec<u8>> {
    let mut r = Reader::new(&first);
    match r.u32()? {
        0xFFFF_FFFF => Some(first[4..].to_vec()),
        0xFFFF_FFFE => {
            let mut parts: HashMap<u8, Vec<u8>> = HashMap::new();
            let mut total;
            let mut pkt = first;
            loop {
                let mut r = Reader::new(&pkt);
                r.u32()?;
                let id = r.u32()?;
                if id & 0x8000_0000 != 0 {
                    return None; // compression bzip2 : jamais utilisée par les serveurs modernes
                }
                total = r.u8()?;
                let number = r.u8()?;
                let _size = r.u16()?;
                parts.insert(number, pkt[r.i..].to_vec());
                if parts.len() >= total as usize {
                    break;
                }
                pkt = next().ok()?;
            }
            let mut joined = Vec::new();
            for n in 0..total {
                joined.extend_from_slice(parts.get(&n)?);
            }
            if joined.len() >= 4 && joined[..4] == [0xFF; 4] { Some(joined[4..].to_vec()) } else { Some(joined) }
        }
        _ => None,
    }
}

fn exchange(sock: &UdpSocket, req: &[u8]) -> Option<Vec<u8>> {
    sock.send(req).ok()?;
    let recv = || -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0u8; 65535];
        let n = sock.recv(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    };
    let first = recv().ok()?;
    assemble(first, recv)
}

/// Envoie une requête avec gestion du challenge (réponse 0x41 → on renvoie avec le jeton).
fn query(sock: &UdpSocket, base: &[u8], challenge_in_place: bool) -> Option<Vec<u8>> {
    let mut req = base.to_vec();
    if challenge_in_place {
        req.extend_from_slice(&[0xFF; 4]);
    }
    for _ in 0..3 {
        let p = exchange(sock, &req)?;
        if p.first() == Some(&0x41) && p.len() >= 5 {
            req = base.to_vec();
            req.extend_from_slice(&p[1..5]);
            continue;
        }
        return Some(p);
    }
    None
}

pub struct Answer {
    pub info: Info,
    pub rules: Option<BTreeMap<String, String>>,
    pub ping_ms: u128,
}

/// Interroge host:port (port de requête Steam). Délai court pour ne pas bloquer.
pub fn ask(host: &str, port: u16, timeout: Duration) -> Result<Answer, String> {
    let addr = (host, port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("adresse introuvable")?;
    let sock = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(timeout)).ok();
    sock.connect(addr).map_err(|e| e.to_string())?;
    let t0 = std::time::Instant::now();
    let mut info_req = vec![0xFF, 0xFF, 0xFF, 0xFF, 0x54];
    info_req.extend_from_slice(b"Source Engine Query\0");
    let p = query(&sock, &info_req, false).ok_or("pas de réponse")?;
    let ping_ms = t0.elapsed().as_millis();
    let info = parse_info(&p).ok_or("réponse A2S_INFO invalide")?;
    let rules = query(&sock, &[0xFF, 0xFF, 0xFF, 0xFF, 0x56], true).and_then(|p| parse_rules(&p));
    Ok(Answer { info, rules, ping_ms })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cs(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        v
    }

    fn sample_info() -> Vec<u8> {
        let mut p = vec![0x49, 17];
        for s in ["Mon serveur", "Muldraugh, KY", "zomboid", "Project Zomboid"] {
            p.extend(cs(s));
        }
        p.extend(108600u32.to_le_bytes()[..2].iter()); // app id tronqué à u16 (comme le protocole)
        p.extend([3, 32, 0, b'd', b'w', 0, 1]);
        p.extend(cs("42.22.2"));
        p.push(0x80 | 0x20);
        p.extend(16261u16.to_le_bytes());
        p.extend(cs("hidden,mods"));
        p
    }

    #[test]
    fn info_parse() {
        let i = parse_info(&sample_info()).unwrap();
        assert_eq!(i.name, "Mon serveur");
        assert_eq!(i.map, "Muldraugh, KY");
        assert_eq!((i.players, i.max_players), (3, 32));
        assert_eq!(i.version, "42.22.2");
        assert_eq!(i.port, Some(16261));
        assert_eq!(i.keywords, "hidden,mods");
        assert!(i.vac && !i.password);
    }

    #[test]
    fn rules_single_and_split() {
        let mut body = vec![0x45];
        body.extend(2u16.to_le_bytes());
        body.extend(cs("Mods"));
        body.extend(cs(&"ModA;".repeat(400)));
        body.extend(cs("version"));
        body.extend(cs("42.22.2"));
        // simple
        let mut single = vec![0xFF; 4];
        single.extend(&body);
        let p = assemble(single, || Err(std::io::ErrorKind::TimedOut.into())).unwrap();
        let r = parse_rules(&p).unwrap();
        assert_eq!(r["version"], "42.22.2");
        // découpé en 3 paquets, reçus dans le désordre
        let mut full = vec![0xFF; 4];
        full.extend(&body);
        let chunks: Vec<Vec<u8>> = full.chunks(800).map(|c| c.to_vec()).collect();
        let n = chunks.len() as u8;
        let mk = |i: usize| {
            let mut h = vec![0xFE, 0xFF, 0xFF, 0xFF];
            h.extend(7u32.to_le_bytes());
            h.extend([n, i as u8]);
            h.extend(1248u16.to_le_bytes());
            h.extend(&chunks[i]);
            h
        };
        let mut queue: Vec<Vec<u8>> = (1..chunks.len()).rev().map(mk).collect();
        let p = assemble(mk(0), || queue.pop().ok_or(std::io::ErrorKind::TimedOut.into())).unwrap();
        let r = parse_rules(&p).unwrap();
        assert_eq!(r["Mods"].matches("ModA").count(), 400);
        assert_eq!(r["version"], "42.22.2");
    }

    #[test]
    fn truncated_is_none() {
        let p = sample_info();
        assert!(parse_info(&p[..10]).is_none());
        assert!(parse_rules(&[0x45, 5]).is_none());
    }
}
