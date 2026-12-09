//! Share links (`/s/<token>`, docs/teams-api.md "Share links"), kept in `--state/links.json`
//! with only the token's SHA-256 and a salted, stretched digest of the password. Also the limits
//! that keep `/s/` from being guessed at or flooded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::super::http::HttpError;

const FILE: &str = "links.json";
/// The largest links file read.
const MAX_FILE: u64 = 64 << 20;
/// The most links kept, all teams together.
pub const MAX_LINKS: usize = 20_000;
/// A link's default and longest life (seconds).
pub const DEFAULT_DAYS: u64 = 14;
pub const MAX_DAYS: u64 = 90;
/// Password stretching: SHA-256 rounds.
const ROUNDS: u32 = 20_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    View,
    Download,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Active,
    Pending,
    Denied,
    Revoked,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Password {
    pub salt: String,
    pub hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Link {
    pub id: String,
    /// The token's SHA-256, hex.
    pub digest: String,
    pub team: String,
    /// The file or folder, relative to `--dir`.
    pub path: String,
    pub kind: String,
    pub mode: Mode,
    pub by: String,
    pub time: u64,
    pub expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Password>,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
    #[serde(default)]
    pub opened: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_opened: Option<u64>,
}

impl Link {
    /// The link as listed: never its digest or password.
    pub fn json(&self, now: u64) -> serde_json::Value {
        let state = if self.state == State::Active && now >= self.expires {
            "expired".to_string()
        } else {
            serde_json::to_value(self.state).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
        };
        serde_json::json!({
            "id": self.id, "team": self.team, "path": self.path, "kind": self.kind, "mode": self.mode, "by": self.by,
            "time": self.time, "expires": self.expires, "password": self.password.is_some(), "state": state,
            "decided_by": self.decided_by, "decided_at": self.decided_at, "opened": self.opened, "last_opened": self.last_opened,
        })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A token's digest as kept.
pub fn digest(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn stretch(salt: &str, password: &str) -> [u8; 32] {
    let mut h: [u8; 32] = Sha256::digest(format!("{salt}\0{password}").as_bytes()).into();
    for _ in 0..ROUNDS {
        let mut s = Sha256::new();
        s.update(h);
        s.update(password.as_bytes());
        h = s.finalize().into();
    }
    h
}

/// A password kept as a salted, stretched digest.
pub fn password(raw: &str) -> Option<Password> {
    let salt = solidcraft_control::server::new_token()?;
    let hash = hex(&stretch(&salt, raw));
    Some(Password { salt, hash })
}

/// Whether `given` is `p`, compared in constant time.
pub fn password_ok(p: &Password, given: &str) -> bool {
    let h = hex(&stretch(&p.salt, given));
    h.len() == p.hash.len() && h.bytes().zip(p.hash.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

pub struct Links {
    file: PathBuf,
    list: Mutex<Vec<Link>>,
    limits: Mutex<Limits>,
    /// Opens since the last save, by link: counted here so an anonymous request never rewrites
    /// the file; written with the next change.
    opens: Mutex<HashMap<String, (u64, u64)>>,
}

impl Links {
    pub fn open(state: &Path) -> Result<Links, String> {
        let file = state.join(FILE);
        let list = match std::fs::metadata(&file) {
            Ok(m) if m.len() > MAX_FILE => return Err(format!("{}: too large", file.display())),
            Ok(_) => {
                let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        Ok(Links { file, list: Mutex::new(list), limits: Mutex::new(Limits::default()), opens: Mutex::new(HashMap::new()) })
    }

    /// `list` with the opens counted since the last save.
    fn counted(&self, mut list: Vec<Link>) -> Vec<Link> {
        if let Ok(o) = self.opens.lock() {
            for l in &mut list {
                if let Some((n, last)) = o.get(&l.id) {
                    l.opened += n;
                    l.last_opened = Some(*last);
                }
            }
        }
        list
    }

    /// Count one open of link `id`.
    pub fn opened(&self, id: &str, now: u64) {
        if let Ok(mut o) = self.opens.lock()
            && (o.len() < MAX_LINKS || o.contains_key(id))
        {
            let e = o.entry(id.to_string()).or_insert((0, now));
            *e = (e.0 + 1, now);
        }
    }

    fn save(&self, list: &[Link]) -> Result<(), HttpError> {
        let text = serde_json::to_vec_pretty(list).map_err(|e| HttpError::new(500, format!("could not write the links: {e}")))?;
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, &self.file))
            .map_err(|e| HttpError::new(500, format!("could not keep the links: {e}")))
    }

    pub fn all(&self) -> Vec<Link> {
        self.counted(self.list.lock().map(|l| l.clone()).unwrap_or_default())
    }

    pub fn add(&self, link: Link) -> Result<(), HttpError> {
        let mut l = self.list.lock().map_err(|_| HttpError::new(500, "the links lock is broken"))?;
        if l.len() >= MAX_LINKS {
            // Old revoked, denied and expired links make room first.
            let now = super::now();
            l.retain(|x| (x.state == State::Active && x.expires > now) || x.state == State::Pending);
            if l.len() >= MAX_LINKS {
                return Err(HttpError::new(409, "this server keeps no more share links; revoke some first"));
            }
        }
        let mut next = self.counted(l.clone());
        next.push(link);
        self.save(&next)?;
        *l = next;
        self.forget_opens();
        Ok(())
    }

    /// Change link `id` with `f`, saved; answers what `f` answered.
    pub fn update<T>(&self, id: &str, f: impl FnOnce(&mut Link) -> Result<T, HttpError>) -> Result<T, HttpError> {
        let mut l = self.list.lock().map_err(|_| HttpError::new(500, "the links lock is broken"))?;
        let mut next = self.counted(l.clone());
        let link = next.iter_mut().find(|x| x.id == id).ok_or_else(|| HttpError::new(404, format!("no such link: {id}")))?;
        let out = f(link)?;
        self.save(&next)?;
        *l = next;
        self.forget_opens();
        Ok(out)
    }

    fn forget_opens(&self) {
        if let Ok(mut o) = self.opens.lock() {
            o.clear();
        }
    }

    /// The link whose token is `token`, in any state.
    pub fn by_token(&self, token: &str) -> Option<Link> {
        let want = digest(token);
        self.list.lock().ok()?.iter().find(|l| l.digest.len() == want.len() && l.digest.bytes().zip(want.bytes()).all(|(a, b)| a == b)).cloned()
    }

    /// Follow a moved item: links to `from` (or inside it) now name `to`.
    pub fn moved(&self, from: &str, to: &str) {
        if let Ok(mut l) = self.list.lock() {
            let mut changed = false;
            for x in l.iter_mut() {
                if x.path == from || x.path.starts_with(&format!("{from}/")) {
                    x.path = format!("{to}{}", x.path.get(from.len()..).unwrap_or(""));
                    changed = true;
                }
            }
            if changed {
                let _ = self.save(&l);
            }
        }
    }

    pub fn limits(&self) -> std::sync::MutexGuard<'_, Limits> {
        self.limits.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Requests per client a minute.
pub const CLIENT_REQUESTS: u32 = 300;
/// Refusals per client in [`FAIL_WINDOW`].
pub const CLIENT_FAILS: u32 = 20;
/// Wrong passwords per link in [`FAIL_WINDOW`].
pub const LINK_FAILS: u32 = 10;
pub const FAIL_WINDOW: u64 = 600;
const REQUEST_WINDOW: u64 = 60;
/// The most clients or links counted; past it, old windows are dropped.
const MAX_COUNTED: usize = 10_000;

#[derive(Default)]
pub struct Limits {
    requests: HashMap<String, (u64, u32)>,
    fails: HashMap<String, (u64, u32)>,
    link_fails: HashMap<String, (u64, u32)>,
}

/// Seconds until a window that started at `start` ends.
fn left(start: u64, window: u64, now: u64) -> u64 {
    (start + window).saturating_sub(now).max(1)
}

fn count(map: &mut HashMap<String, (u64, u32)>, key: &str, window: u64, now: u64) -> u32 {
    if map.len() >= MAX_COUNTED && !map.contains_key(key) {
        map.retain(|_, (start, _)| now < *start + window);
        if map.len() >= MAX_COUNTED {
            map.clear();
        }
    }
    let e = map.entry(key.to_string()).or_insert((now, 0));
    if now >= e.0 + window {
        *e = (now, 0);
    }
    e.1 = e.1.saturating_add(1);
    e.1
}

fn over(map: &HashMap<String, (u64, u32)>, key: &str, window: u64, max: u32, now: u64) -> Option<u64> {
    map.get(key).filter(|(start, n)| now < start + window && *n >= max).map(|(start, _)| left(*start, window, now))
}

impl Limits {
    /// Count a request from `client`; `Err(seconds)` when it's over the request rate.
    pub fn request(&mut self, client: &str, now: u64) -> Result<(), u64> {
        if count(&mut self.requests, client, REQUEST_WINDOW, now) > CLIENT_REQUESTS {
            return Err(self.requests.get(client).map_or(1, |(s, _)| left(*s, REQUEST_WINDOW, now)));
        }
        Ok(())
    }

    /// `Some(seconds)` while `client` has had too many tokens refused: an unknown token then gets
    /// 429. A token that resolves is never held up by this.
    pub fn client_blocked(&self, client: &str, now: u64) -> Option<u64> {
        over(&self.fails, client, FAIL_WINDOW, CLIENT_FAILS, now)
    }

    pub fn refused(&mut self, client: &str, now: u64) {
        count(&mut self.fails, client, FAIL_WINDOW, now);
    }

    /// `Some(seconds)` while link `id` is locked after wrong passwords.
    pub fn link_locked(&self, id: &str, now: u64) -> Option<u64> {
        over(&self.link_fails, id, FAIL_WINDOW, LINK_FAILS, now)
    }

    pub fn wrong_password(&mut self, id: &str, now: u64) {
        count(&mut self.link_fails, id, FAIL_WINDOW, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_limits() {
        let p = password("correct horse").unwrap();
        assert!(password_ok(&p, "correct horse"));
        assert!(!password_ok(&p, "correct hors"));
        assert_ne!(p.hash, password("correct horse").unwrap().hash, "salted");
        let mut l = Limits::default();
        for _ in 0..CLIENT_FAILS {
            assert_eq!(l.client_blocked("1.2.3.4", 100), None);
            l.refused("1.2.3.4", 100);
        }
        assert_eq!(l.client_blocked("1.2.3.4", 100), Some(FAIL_WINDOW));
        assert!(l.request("1.2.3.4", 100).is_ok(), "refusals don't hold up a token that resolves");
        assert_eq!(l.client_blocked("5.6.7.8", 100), None, "another client isn't held up");
        assert_eq!(l.client_blocked("1.2.3.4", 100 + FAIL_WINDOW), None, "the window ends");
        for _ in 0..LINK_FAILS {
            assert_eq!(l.link_locked("l-1", 5), None);
            l.wrong_password("l-1", 5);
        }
        assert_eq!(l.link_locked("l-1", 6), Some(FAIL_WINDOW - 1));
        for n in 0..CLIENT_REQUESTS {
            assert!(l.request("9.9.9.9", 7).is_ok(), "request {n}");
        }
        assert!(l.request("9.9.9.9", 7).is_err());
    }
}
