//! Who a request is (docs/server-edition.md "Several people"). With `--auth token` (the default)
//! everyone with the server's token is one person, the owner. With `--auth proxy` people sign in
//! at a reverse proxy in front (oauth2-proxy and the like), which names them in a header; that
//! header is believed only from a trusted proxy address that also sends the shared secret. Agents
//! can't follow a browser sign-in, so a signed-in person makes personal access tokens for them.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::http::{Head, HttpError};

/// The header a trusted proxy proves itself with.
pub const SECRET_HEADER: &str = "x-serve-proxy-secret";
/// The identity header unless `--user-header` names another (oauth2-proxy's `--pass-user-headers`).
pub const DEFAULT_USER_HEADER: &str = "X-Forwarded-Email";
/// The groups header unless `--groups-header` names another: the sign-in provider's `groups`
/// claim, comma-separated (oauth2-proxy's `--pass-user-headers`).
pub const DEFAULT_GROUPS_HEADER: &str = "X-Forwarded-Groups";
/// Groups taken from one request.
const MAX_GROUPS: usize = 256;
/// How long a personal access token lasts.
const TOKEN_DAYS: u64 = 90;
/// Personal access tokens one person may hold.
const MAX_TOKENS_PER_USER: usize = 20;
/// Personal access tokens the server keeps.
const MAX_TOKENS: usize = 10_000;
/// The longest token name.
const MAX_TOKEN_NAME: usize = 64;
/// The token file's name in `--state`.
const TOKENS_FILE: &str = "tokens.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The server's own token (`--auth token`, or the admin token with `--auth proxy`).
    Token,
    /// Signed in at the proxy.
    Proxy,
    /// A personal access token.
    Pat,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Token => "token",
            Source::Proxy => "proxy",
            Source::Pat => "personal-token",
        }
    }
}

/// The person a request is from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The person: a `[users.ID]` from the access file, or the email they signed in with.
    pub id: String,
    /// The email the proxy named, for this request (`None` for a token).
    pub email: Option<String>,
    pub source: Source,
    /// The sign-in provider's groups (lower case), for the access file's `group:NAME`.
    pub groups: Vec<String>,
}

impl Identity {
    /// Whoever holds the server's token: the whole folder.
    pub fn owner() -> Identity {
        Identity { id: "owner".into(), email: None, source: Source::Token, groups: Vec::new() }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

/// Equal digests, compared without an early exit.
pub fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The bearer token in `head`, if any (`Err`: an Authorization header of another kind).
pub fn bearer(head: &Head) -> Result<Option<&str>, ()> {
    let Some(value) = head.header("authorization") else { return Ok(None) };
    match value.split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => Ok(Some(token.trim())),
        _ => Err(()),
    }
}

/// How `--auth proxy` believes a proxy.
pub struct Proxy {
    pub secret: [u8; 32],
    pub user_header: String,
    pub groups_header: String,
    pub trusted: Vec<IpAddr>,
}

impl Proxy {
    /// The person the proxy names, when `peer` is a trusted proxy sending the secret; `Ok(None)`
    /// when the request names nobody at all. A name from anywhere else is refused outright.
    pub fn person(&self, head: &Head, peer: IpAddr) -> Result<Option<Identity>, HttpError> {
        let named = head.header(&self.user_header);
        let secret = head.header(SECRET_HEADER);
        if named.is_none() && secret.is_none() && head.header(&self.groups_header).is_none() {
            return Ok(None);
        }
        let from_proxy = self.trusted.contains(&peer) && secret.is_some_and(|s| same(&digest(s.trim()), &self.secret));
        if !from_proxy {
            return Err(HttpError::new(403, "an identity header that didn't come from this server's proxy"));
        }
        let Some(named) = named else { return Ok(None) };
        // One name only: two would leave it to chance which one is believed.
        if head.headers.iter().filter(|(n, _)| *n == self.user_header).count() > 1 {
            return Err(HttpError::new(403, "the proxy named more than one person"));
        }
        let id = super::access::user_id(named).ok_or_else(|| HttpError::new(403, "the proxy named nobody this server can use as a user"))?;
        // A proxy sends a list either comma-separated or as the header repeated (oauth2-proxy
        // injects one line per group): every line counts.
        let groups = head
            .headers
            .iter()
            .filter(|(n, _)| *n == self.groups_header)
            .flat_map(|(_, g)| g.split(','))
            .filter_map(super::access::group_name)
            .take(MAX_GROUPS)
            .collect();
        Ok(Some(Identity { email: Some(id.clone()), id, source: Source::Proxy, groups }))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Pat {
    id: String,
    user: String,
    name: String,
    /// The token's SHA-256, in hex.
    digest: String,
    /// Seconds since 1970.
    created: u64,
    /// When it stops working, in seconds since 1970.
    expires: u64,
    /// The groups its owner had when they made it: an agent never signs in itself, so a change of
    /// team reaches its tokens when they are made again.
    #[serde(default)]
    groups: Vec<String>,
    /// Made with admin tools ticked: may change access (Teams).
    #[serde(default)]
    admin_tools: bool,
}

/// The personal access tokens, kept in `--state DIR/tokens.json` (digests only).
pub struct Tokens {
    file: PathBuf,
    list: Mutex<Vec<Pat>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    if s.len() != 64 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

impl Tokens {
    /// The tokens kept in `state` (made if missing).
    pub fn open(state: &std::path::Path) -> Result<Tokens, String> {
        std::fs::create_dir_all(state).map_err(|e| format!("--state {}: {e}", state.display()))?;
        let file = state.join(TOKENS_FILE);
        let list: Vec<Pat> = match std::fs::read(&file) {
            Ok(bytes) if bytes.len() <= 16 << 20 => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?,
            Ok(_) => return Err(format!("{}: too large", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        if list.len() > MAX_TOKENS {
            return Err(format!("{}: more than {MAX_TOKENS} tokens", file.display()));
        }
        Ok(Tokens { file, list: Mutex::new(list) })
    }

    /// Each token's person through `resolve`: a token made before its email joined a `[users.ID]`
    /// belongs to that user from now on (written with the next change).
    pub fn resolve_users(&self, resolve: impl Fn(&str) -> String) {
        if let Ok(mut list) = self.list.lock() {
            for p in list.iter_mut() {
                p.user = resolve(&p.user);
            }
        }
    }

    /// The folder the tokens are kept in.
    pub fn dir(&self) -> &std::path::Path {
        self.file.parent().unwrap_or(std::path::Path::new("."))
    }

    /// Who `token` is, while it lasts. Every kept token is compared, without an early exit.
    pub fn find(&self, token: &str) -> Option<Identity> {
        let given = digest(token);
        let list = self.list.lock().ok()?;
        let mut found = None;
        for p in list.iter() {
            if unhex(&p.digest).is_some_and(|d| same(&d, &given)) {
                found = Some(p);
            }
        }
        found.filter(|p| p.expires > now()).map(|p| Identity { id: p.user.clone(), email: None, source: Source::Pat, groups: p.groups.clone() })
    }

    /// Whether `token` was made with admin tools.
    pub fn has_admin_tools(&self, token: &str) -> bool {
        let given = digest(token);
        self.list.lock().is_ok_and(|l| l.iter().any(|p| p.admin_tools && unhex(&p.digest).is_some_and(|d| same(&d, &given))))
    }

    /// Delete every token of `user`; answers how many.
    pub fn revoke_user(&self, user: &str) -> Result<usize, HttpError> {
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        let before = list.len();
        list.retain(|p| p.user != user);
        let n = before - list.len();
        if n > 0 {
            self.save(&list)?;
        }
        Ok(n)
    }

    /// Revoke token `id`, whoever's it is; answers its user.
    pub fn revoke_any(&self, id: &str) -> Result<String, HttpError> {
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        let user = list.iter().find(|p| p.id == id).map(|p| p.user.clone()).ok_or_else(|| HttpError::new(404, "no such token"))?;
        list.retain(|p| p.id != id);
        self.save(&list)?;
        Ok(user)
    }

    /// `user`'s tokens, without the secrets.
    pub fn list(&self, user: &str) -> Value {
        let list = self.list.lock().map(|l| {
            l.iter()
                .filter(|p| p.user == user)
                .map(|p| json!({"id": p.id, "name": p.name, "created": p.created, "expires": p.expires, "admin_tools": p.admin_tools}))
                .collect::<Vec<_>>()
        });
        json!({"tokens": list.unwrap_or_default()})
    }

    /// A new token for `who`, named `name`: the only time its secret is shown.
    pub fn create(&self, who: &Identity, name: &str, admin_tools: bool) -> Result<Value, HttpError> {
        let user = who.id.as_str();
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_TOKEN_NAME || name.chars().any(char::is_control) {
            return Err(HttpError::new(400, format!("name the token in 1 to {MAX_TOKEN_NAME} characters")));
        }
        let random = || solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a token"));
        let secret = format!("scpat_{}", random()?);
        let id = random()?.chars().take(12).collect::<String>();
        let created = now();
        let expires = created + TOKEN_DAYS * 24 * 3600;
        let pat = Pat {
            id: id.clone(),
            user: user.to_string(),
            name: name.to_string(),
            digest: hex(&digest(&secret)),
            created,
            expires,
            groups: who.groups.clone(),
            admin_tools,
        };
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        if list.iter().filter(|p| p.user == user).count() >= MAX_TOKENS_PER_USER {
            return Err(HttpError::new(409, format!("you have {MAX_TOKENS_PER_USER} tokens, the most one person may; revoke one first")));
        }
        if list.len() >= MAX_TOKENS {
            return Err(HttpError::new(507, "this server keeps no more tokens"));
        }
        // Expired tokens go when a new one is made.
        let t = now();
        list.retain(|p| p.expires > t);
        list.push(pat);
        self.save(&list)?;
        Ok(json!({"id": id, "name": name, "created": created, "expires": expires, "admin_tools": admin_tools, "token": secret}))
    }

    /// Revoke `user`'s token `id`.
    pub fn revoke(&self, user: &str, id: &str) -> Result<(), HttpError> {
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        let before = list.len();
        list.retain(|p| !(p.user == user && p.id == id));
        if list.len() == before {
            return Err(HttpError::new(404, "no such token"));
        }
        self.save(&list)
    }

    /// The list written whole, through a temporary file and a rename.
    fn save(&self, list: &[Pat]) -> Result<(), HttpError> {
        let fail = |e: std::io::Error| HttpError::new(500, format!("could not keep the tokens: {e}"));
        let text = serde_json::to_vec_pretty(list).map_err(|e| HttpError::new(500, e.to_string()))?;
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, &self.file).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_kept_as_digests_and_belong_to_one_person() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-pat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tokens = Tokens::open(&dir).unwrap();
        let ann = Identity { id: "ann@example.com".into(), email: None, source: Source::Proxy, groups: vec!["sop:shop".into()] };
        let made = tokens.create(&ann, "laptop agent", false).unwrap();
        let secret = made["token"].as_str().unwrap().to_string();
        let found = tokens.find(&secret).unwrap();
        assert_eq!((found.id.as_str(), found.source, found.groups.as_slice()), ("ann@example.com", Source::Pat, ["sop:shop".to_string()].as_slice()));
        assert_eq!(tokens.find("scpat_wrong"), None);
        let kept = std::fs::read_to_string(dir.join(TOKENS_FILE)).unwrap();
        assert!(!kept.contains(&secret), "only the digest is written");
        // Read back, then revoked by its owner only.
        let again = Tokens::open(&dir).unwrap();
        assert_eq!(again.find(&secret).map(|i| i.id).as_deref(), Some("ann@example.com"));
        let id = made["id"].as_str().unwrap();
        assert!(again.revoke("bob@example.com", id).is_err());
        again.revoke("ann@example.com", id).unwrap();
        assert_eq!(again.find(&secret), None);
        assert!(tokens.create(&ann, "", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
