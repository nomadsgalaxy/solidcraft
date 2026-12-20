//! Who a request is (docs/server-edition.md "Several people"). With `--auth token` (the default)
//! everyone with the server's token is one person, the owner. With `--auth oidc` serve signs people
//! in itself through an OpenID Connect provider ([`oidc`]). With `--auth proxy` people sign in at a
//! reverse proxy in front (oauth2-proxy and the like), which names them in a header; that header is
//! believed only from a trusted proxy address that also sends the shared secret. Agents can't
//! follow a browser sign-in, so a signed-in person makes personal access tokens for them.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::http::{Head, HttpError};

#[cfg(feature = "teams")]
pub mod oidc;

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
/// How long a device's access token lasts (docs/teams-api.md, "Desktop sign-in").
pub const ACCESS_SECS: u64 = 300;
/// A device ends this long after its last refresh...
const DEVICE_IDLE_SECS: u64 = 30 * 24 * 3600;
/// ...or this long after it signed in, whichever comes first.
const DEVICE_MAX_SECS: u64 = 90 * 24 * 3600;
/// How long after a refresh the refresh token before it still gets that refresh's answer, once:
/// an app whose answer was lost on the network tries again instead of being signed out.
const REFRESH_GRACE_SECS: u64 = 60;
/// How stale a kept `last_used` may get before a use writes the file.
const LAST_USED_EVERY: u64 = 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The server's own token (`--auth token`, or the admin token with `--auth proxy`).
    Token,
    /// Signed in in a browser: at the proxy, or through the provider with `--auth oidc`.
    Proxy,
    /// A personal access token.
    Pat,
    /// A desktop app's device token (`/oauth/token`).
    Device,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Token => "token",
            Source::Proxy => "proxy",
            Source::Pat => "personal-token",
            Source::Device => "device",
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

pub fn now() -> u64 {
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

/// A token kept in tokens.json. Fields it no longer has (`groups`: a token's sign-in groups are
/// its person's last confirmed ones now) are ignored when an older file is read.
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
    /// Made with admin tools ticked: may change access (Teams).
    #[serde(default)]
    admin_tools: bool,
    /// When any of its tokens was last used, in seconds since 1970.
    #[serde(default)]
    last_used: Option<u64>,
    /// A desktop app's device (`digest` is then its current access token's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<Device>,
    /// The app that signed a device in: `solidcraft-native` or an outside app's id (`None`: a
    /// device made before outside apps, which is the desktop app's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client: Option<String>,
    /// What its tokens may do (docs/writing-a-plugin.md, "Scopes"); `None`: all its person may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scopes: Option<Vec<String>>,
}

/// What a token was granted besides its person: the app and the scopes it may use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    /// The app that made it (`None`: a personal access token, or a device from before outside apps).
    pub client: Option<String>,
    /// `None`: everything its person may.
    pub scopes: Option<Vec<String>>,
}

impl Grant {
    /// Whether the grant covers `scope`.
    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.as_ref().is_none_or(|s| s.iter().any(|x| x == scope))
    }
}

/// What a device keeps besides a token's fields: its refresh token and when it signed in.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Device {
    /// When the current access token stops working.
    access_expires: u64,
    /// The current refresh token's SHA-256, in hex.
    refresh: String,
    /// The refresh token before it: sent again, it's a stolen one (RFC 9700).
    #[serde(default)]
    previous: Option<String>,
    /// When the person signed it in.
    signed_in: u64,
}

impl Pat {
    fn kind(&self) -> &'static str {
        if self.device.is_some() { "device" } else { "pat" }
    }
    fn source(&self) -> Source {
        if self.device.is_some() { Source::Device } else { Source::Pat }
    }
}

/// A device's new pair of tokens.
pub struct Issued {
    pub id: String,
    pub user: String,
    pub access: String,
    pub refresh: String,
    /// The scopes it carries (`None`: everything its person may).
    pub scopes: Option<Vec<String>>,
    /// The last refresh's answer given again, inside its grace window.
    pub replayed: bool,
}

/// A refresh's answer, kept in memory only (never written) for its grace window.
struct Answer {
    /// The refresh token it answered.
    previous: [u8; 32],
    at: u64,
    access: String,
    refresh: String,
    /// Given once already: a second try is a reuse.
    replayed: bool,
}

fn pat_scopes(list: &[Pat], id: &str) -> Option<Vec<String>> {
    list.iter().find(|p| p.id == id).and_then(|p| p.scopes.clone())
}

/// Why a refresh token was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not one of this server's, or its device ended.
    Unknown,
    /// An old refresh token sent again: its device `(user, id)` is now revoked.
    Reused(String, String),
}

/// The personal access tokens, kept in `--state DIR/tokens.json` (digests only).
pub struct Tokens {
    file: PathBuf,
    list: Mutex<Vec<Pat>>,
    /// Each device's last refresh answer, by device id. Taken after `list`, never before.
    answers: Mutex<std::collections::HashMap<String, Answer>>,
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
        Ok(Tokens { file, list: Mutex::new(list), answers: Mutex::default() })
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
    /// Who `token` is and what it was granted, from the one entry, while it lasts: a token revoked
    /// between two lookups must not leave a person with no grant, which would mean everything.
    pub fn find(&self, token: &str) -> Option<(Identity, Grant)> {
        let given = digest(token);
        let mut list = self.list.lock().ok()?;
        let t = now();
        let mut found = None;
        for (i, p) in list.iter().enumerate() {
            if unhex(&p.digest).is_some_and(|d| same(&d, &given)) {
                found = Some(i);
            }
        }
        let p = list.get_mut(found?)?;
        if p.expires <= t || p.device.as_ref().is_some_and(|d| d.access_expires <= t) {
            return None;
        }
        // Its person's groups come from Teams, the last confirmed ones.
        let who = Identity { id: p.user.clone(), email: None, source: p.source(), groups: Vec::new() };
        let grant = Grant { client: p.client.clone(), scopes: p.scopes.clone() };
        let kept = p.last_used.unwrap_or(0);
        p.last_used = Some(t);
        // Written now and then, not on every call.
        if t.saturating_sub(kept) >= LAST_USED_EVERY {
            let _ = self.save(&list);
        }
        Some((who, grant))
    }

    /// A new device for `who` (signed in at the browser just now), named `name`, for the app
    /// `client` with `scopes` (`None`: everything its person may).
    pub fn create_device(&self, who: &Identity, name: &str, client: &str, scopes: Option<Vec<String>>) -> Result<Issued, HttpError> {
        let random = || solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a token"));
        let (access, refresh) = (format!("scdev_{}", random()?), format!("scdrt_{}", random()?));
        let id = random()?.chars().take(12).collect::<String>();
        let t = now();
        let pat = Pat {
            id: id.clone(),
            user: who.id.clone(),
            name: name.to_string(),
            digest: hex(&digest(&access)),
            created: t,
            expires: t + DEVICE_IDLE_SECS,
            admin_tools: false,
            last_used: None,
            device: Some(Device { access_expires: t + ACCESS_SECS, refresh: hex(&digest(&refresh)), previous: None, signed_in: t }),
            client: Some(client.to_string()),
            scopes,
        };
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        list.retain(|p| p.expires > t);
        if list.iter().filter(|p| p.user == who.id && p.device.is_some()).count() >= MAX_TOKENS_PER_USER {
            return Err(HttpError::new(
                409,
                format!("you have {MAX_TOKENS_PER_USER} devices signed in, the most one person may; sign one out first"),
            ));
        }
        if list.len() >= MAX_TOKENS {
            return Err(HttpError::new(507, "this server keeps no more tokens"));
        }
        list.push(pat);
        self.save(&list)?;
        let scopes = pat_scopes(&list, &id);
        Ok(Issued { id, user: who.id.clone(), access, refresh, scopes, replayed: false })
    }

    /// New tokens for the device whose refresh token is `refresh`; the old ones stop working.
    /// `client` must be the app that signed it in; `active` says whether its person may still
    /// sign in and its app is still allowed. That's asked without the token table held: it reads
    /// the directory, and Disable holds the directory while it revokes tokens, so the two would
    /// otherwise wait on each other for ever.
    pub fn refresh(&self, refresh: &str, client: &str, active: impl Fn(&str, &str) -> bool) -> Result<Issued, Refused> {
        let given = digest(refresh);
        let holder = |list: &[Pat]| {
            let (mut current, mut reused) = (None, None);
            for (i, p) in list.iter().enumerate() {
                let Some(d) = &p.device else { continue };
                if unhex(&d.refresh).is_some_and(|x| same(&x, &given)) {
                    current = Some(i);
                }
                if d.previous.as_deref().and_then(unhex).is_some_and(|x| same(&x, &given)) {
                    reused = Some(i);
                }
            }
            (current, reused)
        };
        let (user, app, again) = {
            let mut list = self.list.lock().map_err(|_| Refused::Unknown)?;
            match holder(&list) {
                (_, Some(i)) => {
                    if let Some(again) = list.get(i).and_then(|p| self.replay(p, &given, client)) {
                        (again.user.clone(), client.to_string(), Some(again))
                    } else {
                        let p = list.remove(i);
                        // Signed out in memory either way; said so only once it's kept.
                        self.save(&list).map_err(|_| Refused::Unknown)?;
                        return Err(Refused::Reused(p.user, p.id));
                    }
                }
                (Some(i), None) => {
                    let p = list.get(i).ok_or(Refused::Unknown)?;
                    let app = p.client.clone().unwrap_or_else(|| super::oauth::CLIENT_ID.to_string());
                    if app != client {
                        // Another app holding this one's refresh token: not a refresh this server gives.
                        return Err(Refused::Unknown);
                    }
                    (p.user.clone(), app, None)
                }
                (None, None) => return Err(Refused::Unknown),
            }
        };
        let active = active(&user, &app);
        let mut list = self.list.lock().map_err(|_| Refused::Unknown)?;
        if let Some(again) = again {
            if active {
                return Ok(again);
            }
            // No longer allowed: ended, as a refresh would have.
            list.retain(|p| p.id != again.id);
            self.save(&list).map_err(|_| Refused::Unknown)?;
            return Err(Refused::Unknown);
        }
        // Looked up again: the table may have changed while the directory was asked.
        let (Some(i), None) = holder(&list) else { return Err(Refused::Unknown) };
        let t = now();
        let p = list.get_mut(i).ok_or(Refused::Unknown)?;
        let signed_in = p.device.as_ref().map_or(0, |d| d.signed_in);
        if p.expires <= t || !active || p.user != user {
            list.remove(i);
            self.save(&list).map_err(|_| Refused::Unknown)?;
            return Err(Refused::Unknown);
        }
        let random = || solidcraft_control::server::new_token().ok_or(Refused::Unknown);
        let (access, new_refresh) = (format!("scdev_{}", random()?), format!("scdrt_{}", random()?));
        p.digest = hex(&digest(&access));
        p.expires = (t + DEVICE_IDLE_SECS).min(signed_in + DEVICE_MAX_SECS);
        p.last_used = Some(t);
        p.device = Some(Device { access_expires: t + ACCESS_SECS, refresh: hex(&digest(&new_refresh)), previous: Some(hex(&given)), signed_in });
        let issued = Issued { id: p.id.clone(), user: p.user.clone(), access, refresh: new_refresh, scopes: p.scopes.clone(), replayed: false };
        self.save(&list).map_err(|_| Refused::Unknown)?;
        if let Ok(mut answers) = self.answers.lock() {
            answers.retain(|_, a| a.at + REFRESH_GRACE_SECS >= t);
            let answer = Answer { previous: given, at: t, access: issued.access.clone(), refresh: issued.refresh.clone(), replayed: false };
            answers.insert(issued.id.clone(), answer);
        }
        Ok(issued)
    }

    /// The last refresh's answer again, for `p`'s refresh token before its current one: only
    /// within the grace window, from the app that signed it in, once, and while that answer's
    /// tokens are still the device's. A device revoked for any reason has left the table, so it
    /// never gets here.
    fn replay(&self, p: &Pat, given: &[u8; 32], client: &str) -> Option<Issued> {
        let d = p.device.as_ref()?;
        let app = p.client.as_deref().unwrap_or(super::oauth::CLIENT_ID);
        let mut answers = self.answers.lock().ok()?;
        let a = answers.get_mut(&p.id)?;
        let t = now();
        let current =
            unhex(&p.digest).is_some_and(|x| same(&x, &digest(&a.access))) && unhex(&d.refresh).is_some_and(|x| same(&x, &digest(&a.refresh)));
        if a.replayed || app != client || !same(&a.previous, given) || t > a.at + REFRESH_GRACE_SECS || p.expires <= t || !current {
            return None;
        }
        a.replayed = true;
        Some(Issued {
            id: p.id.clone(),
            user: p.user.clone(),
            access: a.access.clone(),
            refresh: a.refresh.clone(),
            scopes: p.scopes.clone(),
            replayed: true,
        })
    }

    /// Revoke the device any of whose tokens (access, refresh or the refresh before) is `token`;
    /// its `(user, id)`, or `None` when no device has it. An error when the revocation couldn't be
    /// kept: the device is signed out until a restart, which would bring it back.
    pub fn revoke_device_token(&self, token: &str) -> Result<Option<(String, String)>, HttpError> {
        let given = digest(token);
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        let hit = |h: &str| unhex(h).is_some_and(|x| same(&x, &given));
        let Some(i) =
            list.iter().position(|p| p.device.as_ref().is_some_and(|d| hit(&p.digest) || hit(&d.refresh) || d.previous.as_deref().is_some_and(hit)))
        else {
            return Ok(None);
        };
        let p = list.remove(i);
        self.save(&list)?;
        Ok(Some((p.user, p.id)))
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
                .map(|p| {
                    json!({"id": p.id, "kind": p.kind(), "name": p.name, "created": p.created, "expires": p.expires, "last_used": p.last_used,
                           "admin_tools": p.admin_tools, "app": p.client, "scopes": p.scopes})
                })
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
            admin_tools,
            last_used: None,
            device: None,
            client: None,
            scopes: None,
        };
        let mut list = self.list.lock().map_err(|_| HttpError::new(500, "the token table is broken"))?;
        if list.iter().filter(|p| p.user == user && p.device.is_none()).count() >= MAX_TOKENS_PER_USER {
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

    /// The list written whole, readable by this account only (see [`write_private`]).
    fn save(&self, list: &[Pat]) -> Result<(), HttpError> {
        let text = serde_json::to_vec_pretty(list).map_err(|e| HttpError::new(500, e.to_string()))?;
        write_private(&self.file, &text).map_err(|e| HttpError::new(500, format!("could not keep the tokens: {e}")))
    }
}

/// `bytes` written whole to `file`, readable by this account only, through a temporary file that
/// is on the disk before it replaces the old one.
fn write_private(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = file.with_extension("json.tmp");
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut f = open.open(&tmp)?;
    // A file left by an older serve keeps its mode when opened: set it again.
    #[cfg(unix)]
    f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, file)?;
    // The rename itself, kept: best effort, since not every system opens a folder.
    if let Some(dir) = file.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    Ok(())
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
        let (found, _) = tokens.find(&secret).unwrap();
        assert_eq!((found.id.as_str(), found.source), ("ann@example.com", Source::Pat));
        assert!(found.groups.is_empty(), "a token's groups are its person's, from Teams, not its own");
        assert_eq!(tokens.find("scpat_wrong"), None);
        let kept = std::fs::read_to_string(dir.join(TOKENS_FILE)).unwrap();
        assert!(!kept.contains(&secret), "only the digest is written");
        // Read back, then revoked by its owner only.
        let again = Tokens::open(&dir).unwrap();
        assert_eq!(again.find(&secret).map(|(i, _)| i.id).as_deref(), Some("ann@example.com"));
        let id = made["id"].as_str().unwrap();
        assert!(again.revoke("bob@example.com", id).is_err());
        again.revoke("ann@example.com", id).unwrap();
        assert_eq!(again.find(&secret), None);
        assert!(tokens.create(&ann, "", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lost_refresh_answer_is_given_again_once_and_only_inside_its_window() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-grace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tokens = Tokens::open(&dir).unwrap();
        let ann = Identity { id: "ann@example.com".into(), email: None, source: Source::Proxy, groups: Vec::new() };
        let app = crate::serve::oauth::CLIENT_ID;
        let yes = |_: &str, _: &str| true;
        let rotated = || {
            let first = tokens.create_device(&ann, "laptop", app, None).unwrap();
            let new = tokens.refresh(&first.refresh, app, yes).unwrap();
            assert!(!new.replayed);
            (first, new)
        };
        // Inside the window: the same pair again, and it still works.
        let (first, new) = rotated();
        let again = tokens.refresh(&first.refresh, app, yes).unwrap();
        assert!(again.replayed);
        assert_eq!((again.id.as_str(), again.access.as_str(), again.refresh.as_str()), (new.id.as_str(), new.access.as_str(), new.refresh.as_str()));
        assert!(tokens.find(&new.access).is_some());
        // A second replay is a reuse: the device is signed out.
        assert_eq!(tokens.refresh(&first.refresh, app, yes).err(), Some(Refused::Reused(ann.id.clone(), new.id.clone())));
        assert_eq!(tokens.find(&new.access), None);
        // Another app sending it is a reuse too.
        let (first, new) = rotated();
        assert!(matches!(tokens.refresh(&first.refresh, "other.app", yes), Err(Refused::Reused(..))));
        assert_eq!(tokens.find(&new.access), None);
        // Outside the window it's a reuse.
        let (first, new) = rotated();
        tokens.answers.lock().unwrap().get_mut(&new.id).unwrap().at -= REFRESH_GRACE_SECS + 1;
        assert!(matches!(tokens.refresh(&first.refresh, app, yes), Err(Refused::Reused(..))));
        assert_eq!(tokens.find(&new.access), None);
        // A device revoked another way has no window.
        let (first, new) = rotated();
        tokens.revoke(&ann.id, &new.id).unwrap();
        assert_eq!(tokens.refresh(&first.refresh, app, yes).err(), Some(Refused::Unknown));
        // Nor does a person or app that may no longer sign in: the device ends.
        let (first, new) = rotated();
        assert_eq!(tokens.refresh(&first.refresh, app, |_, _| false).err(), Some(Refused::Unknown));
        assert_eq!(tokens.find(&new.access), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_and_its_grant_come_from_one_lookup() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-grant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tokens = Tokens::open(&dir).unwrap();
        let ann = Identity { id: "ann@example.org".into(), email: None, source: Source::Proxy, groups: Vec::new() };
        let d = tokens.create_device(&ann, "sync", "org.example.cad-sync", Some(vec!["read".into()])).unwrap();
        let (who, grant) = tokens.find(&d.access).unwrap();
        assert_eq!(who.id, "ann@example.org");
        assert_eq!(grant, Grant { client: Some("org.example.cad-sync".into()), scopes: Some(vec!["read".into()]) });
        assert!(grant.allows("read") && !grant.allows("write"));
        // Revoked: no identity, so no grant to fall back on (it used to be "every scope").
        tokens.revoke_any(&d.id).unwrap();
        assert!(tokens.find(&d.access).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_token_file_is_private_and_a_revocation_reports_only_what_was_kept() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-revoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tokens = Tokens::open(&dir).unwrap();
        let ann = Identity { id: "ann@example.org".into(), email: None, source: Source::Device, groups: Vec::new() };
        let device = tokens.create_device(&ann, "laptop", super::super::oauth::CLIENT_ID, None).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join(TOKENS_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "tokens.json is readable by others");
        }
        // The disk refuses the next write: the revocation says so instead of answering success.
        std::fs::create_dir(dir.join("tokens.json.tmp")).unwrap();
        assert_eq!(tokens.revoke_device_token(&device.refresh).map_err(|e| e.status), Err(500));
        assert_eq!(tokens.find(&device.access), None, "still signed out in memory");
        std::fs::remove_dir(dir.join("tokens.json.tmp")).unwrap();
        assert_eq!(tokens.revoke_device_token("scdrt_unknown").map_err(|e| e.status), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_file_from_before_groups_were_dropped_still_loads() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-old-tokens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let secret = "scpat_old-token-from-an-older-serve";
        let old = json!([{"id": "abc123", "user": "ann", "name": "agent", "digest": hex(&digest(secret)), "created": 1,
                          "expires": now() + 3600, "groups": ["cad"], "admin_tools": false}]);
        std::fs::write(dir.join(TOKENS_FILE), old.to_string()).unwrap();
        let tokens = Tokens::open(&dir).unwrap();
        let (who, _) = tokens.find(secret).unwrap();
        assert_eq!(who.id, "ann");
        assert!(who.groups.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
