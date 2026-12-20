//! `serve --auth oidc`: serve signs people in itself through an OpenID Connect provider, so a
//! deployment needs no sign-in proxy in front (docs/server-edition.md, "Built-in sign-in"). The
//! authorization code flow with PKCE, a nonce and a state bound to the browser by a cookie; the ID
//! token is checked for its signature (the provider's published keys, cached), issuer, audience,
//! expiry and nonce. Every address given to the provider is built on `--public-origin`, never on a
//! request's Host. A signed-in person gets a server-side session in `--state` and an HttpOnly
//! cookie that names it. Who the person is comes from Teams, keyed on the provider's issuer and
//! subject ([`SignedIn`]); this module never decides that. The provider's refresh token from a
//! person's last browser sign-in is kept, so their groups can be asked for again whenever one of
//! their devices refreshes ([`Oidc::recheck`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openidconnect::core::{
    CoreAuthenticationFlow, CoreClient, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreProviderMetadata,
};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, OAuth2TokenResponse as _, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, RefreshToken, RequestTokenError, Scope, TokenResponse as _,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::http::{Head, HttpError, Response};
use super::{digest, hex, now, same, write_private};

/// The session cookie.
pub const SESSION_COOKIE: &str = "solidcraft_session";
/// The cookie that ties a sign-in's `state` to the browser that started it.
const STATE_COOKIE: &str = "solidcraft_signin";
/// The sessions' file in `--state` (digests only).
const SESSIONS_FILE: &str = "oidc-sessions.json";
/// The provider's refresh tokens in `--state`, by Teams user. Kept as they are, since they're
/// sent back to the provider: the file is readable by serve's account only, and never logged.
const REFRESH_FILE: &str = "oidc-refresh.json";
/// How long a browser session lasts.
const SESSION_SECS: u64 = 12 * 3600;
/// How long the provider's metadata and keys are kept before they're asked for again.
const PROVIDER_TTL: Duration = Duration::from_secs(3600);
/// A key the cache doesn't know is looked up again at most this often (key rotation).
const PROVIDER_REFRESH: Duration = Duration::from_secs(60);
/// How long a started sign-in may take.
const SIGN_IN_TTL: Duration = Duration::from_secs(600);
/// Sign-ins started and not finished, at most.
const MAX_PENDING: usize = 4096;
/// Sessions kept, at most.
const MAX_SESSIONS: usize = 100_000;
/// Groups taken from one ID token.
const MAX_GROUPS: usize = 256;
/// The largest answer read from the provider.
const MAX_PROVIDER_REPLY: u64 = 1 << 20;
/// The scopes asked for unless `--oidc-scope` names others.
pub const DEFAULT_SCOPES: &[&str] = &["openid", "email", "profile"];
/// The groups claim unless `--oidc-groups-claim` names another.
pub const DEFAULT_GROUPS_CLAIM: &str = "groups";

/// The `--oidc-*` settings.
pub struct Settings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    /// `--public-origin`: the provider sends people back to `<origin>/auth/callback`.
    pub origin: String,
    pub groups_claim: String,
    pub scopes: Vec<String>,
}

/// The client for the provider's metadata `$meta`, sending people back to `<origin>/auth/callback`.
macro_rules! client {
    ($self:ident, $meta:expr) => {
        CoreClient::from_provider_metadata($meta, $self.client_id.clone(), $self.client_secret.clone()).set_redirect_uri($self.redirect.clone())
    };
}

/// The claims besides the standard ones, kept whole: the groups claim's name is a setting.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Extra {
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}
impl openidconnect::AdditionalClaims for Extra {}
type IdToken = openidconnect::IdToken<Extra, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

struct Pending {
    nonce: String,
    verifier: String,
    back: String,
    made: Instant,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    /// The Teams user the sign-in is linked to.
    user: String,
    #[serde(default)]
    email: Option<String>,
    /// Seconds since 1970.
    expires: u64,
}

/// A sign-in the provider vouched for: who decides which person it is.
pub struct SignedIn {
    pub issuer: String,
    pub sub: String,
    pub email: Option<String>,
    pub email_verified: Option<bool>,
    pub groups: Vec<String>,
    /// The local page to go back to.
    pub back: String,
    /// The provider's refresh token, when it gave one: for [`Oidc::keep_refresh`].
    pub refresh: Option<String>,
}

/// A person's provider refresh token, and the subject it's for.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    sub: String,
    token: String,
}

/// An ID token's nonce isn't checked on a refresh: no sign-in sent one.
fn any_nonce(_: Option<&Nonce>) -> Result<(), String> {
    Ok(())
}

pub struct Oidc {
    issuer: IssuerUrl,
    client_id: ClientId,
    client_secret: Option<ClientSecret>,
    redirect: RedirectUrl,
    groups_claim: String,
    scopes: Vec<String>,
    secure: bool,
    agent: ureq::Agent,
    provider: Mutex<Option<(CoreProviderMetadata, Instant)>>,
    pending: Mutex<HashMap<String, Pending>>,
    file: PathBuf,
    /// Hex SHA-256 of the session id → the session.
    sessions: Mutex<HashMap<String, Session>>,
    refresh_file: PathBuf,
    /// Teams user → their provider refresh token.
    refresh: Mutex<HashMap<String, Kept>>,
    /// One group check at a time for each person: a provider that rotates refresh tokens would
    /// take a second use of the old one as theft.
    checking: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

/// The value of cookie `name` in the request.
pub fn cookie<'a>(head: &'a Head, name: &str) -> Option<&'a str> {
    head.headers
        .iter()
        .filter(|(n, _)| n == "cookie")
        .flat_map(|(_, v)| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.trim())
}

/// A local path to come back to after signing in (`/…`, never `//host` or a URL), made safe for a
/// `Location` header.
pub fn local_path(p: &str) -> String {
    if !p.starts_with('/') || p.starts_with("//") || p.starts_with("/\\") {
        return "/".to_string();
    }
    p.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~/?=&%+:@!$,;*'()".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Why a sign-in failed, for the person and the log.
fn refused(why: impl std::fmt::Display) -> HttpError {
    HttpError::new(403, format!("sign-in refused: {why}")).with_code("sign_in")
}

impl Oidc {
    pub fn new(s: Settings, state: &std::path::Path) -> Result<Oidc, String> {
        let issuer = IssuerUrl::new(s.issuer.clone()).map_err(|e| format!("--oidc-issuer {}: {e}", s.issuer))?;
        if s.client_id.is_empty() {
            return Err("--auth oidc needs --oidc-client-id".into());
        }
        let redirect = RedirectUrl::new(format!("{}/auth/callback", s.origin)).map_err(|e| format!("--public-origin {}: {e}", s.origin))?;
        let secure = s.origin.starts_with("https://");
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        // No redirects: following one from the provider would let it send this server anywhere.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(15)))
            .user_agent("SolidCraft-server")
            .build()
            .into();
        std::fs::create_dir_all(state).map_err(|e| format!("--state {}: {e}", state.display()))?;
        let file = state.join(SESSIONS_FILE);
        let mut sessions: HashMap<String, Session> = match std::fs::read(&file) {
            Ok(b) if b.len() <= 64 << 20 => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", file.display()))?,
            Ok(_) => return Err(format!("{}: too large", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        let t = now();
        sessions.retain(|_, s| s.expires > t);
        let refresh_file = state.join(REFRESH_FILE);
        let refresh: HashMap<String, Kept> = match std::fs::read(&refresh_file) {
            Ok(b) if b.len() <= 64 << 20 => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", refresh_file.display()))?,
            Ok(_) => return Err(format!("{}: too large", refresh_file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(format!("{}: {e}", refresh_file.display())),
        };
        Ok(Oidc {
            issuer,
            client_id: ClientId::new(s.client_id),
            client_secret: s.client_secret.map(ClientSecret::new),
            redirect,
            groups_claim: s.groups_claim,
            scopes: s.scopes,
            secure,
            agent,
            provider: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            file,
            sessions: Mutex::new(sessions),
            refresh_file,
            refresh: Mutex::new(refresh),
            checking: Mutex::new(HashMap::new()),
        })
    }

    /// The issuer as configured: every ID token accepted names exactly this one.
    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    /// One call to the provider, without following redirects, its answer capped.
    fn http(&self, req: openidconnect::HttpRequest) -> Result<openidconnect::HttpResponse, std::io::Error> {
        let resp = self.agent.run(req).map_err(std::io::Error::other)?;
        let (parts, mut body) = resp.into_parts();
        let bytes = body.with_config().limit(MAX_PROVIDER_REPLY).read_to_vec().map_err(std::io::Error::other)?;
        Ok(openidconnect::HttpResponse::from_parts(parts, bytes))
    }

    /// The provider's metadata and keys: cached, or asked for again (`fresh`, at most once a minute).
    fn provider(&self, fresh: bool) -> Result<CoreProviderMetadata, HttpError> {
        let mut cache = self.provider.lock().map_err(|_| HttpError::new(500, "the sign-in cache is broken"))?;
        if let Some((m, at)) = cache.as_ref()
            && (at.elapsed() < if fresh { PROVIDER_REFRESH } else { PROVIDER_TTL })
        {
            return Ok(m.clone());
        }
        let http = |r: openidconnect::HttpRequest| self.http(r);
        let m = CoreProviderMetadata::discover(&self.issuer, &http)
            .map_err(|e| HttpError::new(502, format!("the sign-in provider didn't answer as expected: {e}")))?;
        *cache = Some((m.clone(), Instant::now()));
        Ok(m)
    }

    /// The groups claim of verified claims (a list, or one comma-separated string).
    fn groups(&self, extra: &Extra) -> Vec<String> {
        let names: Vec<&str> = match extra.rest.get(&self.groups_claim) {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            Some(Value::String(s)) => s.split(',').collect(),
            _ => Vec::new(),
        };
        names.into_iter().filter_map(super::super::access::group_name).take(MAX_GROUPS).collect()
    }

    fn cookie_attrs(&self) -> &'static str {
        if self.secure { "; HttpOnly; Secure; SameSite=Lax" } else { "; HttpOnly; SameSite=Lax" }
    }

    /// `GET /auth/login?rd=/path`: off to the provider.
    pub fn login(&self, head: &Head) -> Result<Response, HttpError> {
        let back = local_path(head.query.iter().find(|(k, _)| k == "rd").map_or("/", |(_, v)| v.as_str()));
        let client = client!(self, self.provider(false)?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut req = client.authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random);
        for s in &self.scopes {
            req = req.add_scope(Scope::new(s.clone()));
        }
        let (url, state, nonce) = req.set_pkce_challenge(challenge).url();
        let mut pending = self.pending.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
        pending.retain(|_, p| p.made.elapsed() < SIGN_IN_TTL);
        if pending.len() >= MAX_PENDING {
            return Err(HttpError::new(503, "too many sign-ins at once; try again in a few minutes"));
        }
        pending.insert(
            state.secret().clone(),
            Pending { nonce: nonce.secret().clone(), verifier: verifier.secret().clone(), back, made: Instant::now() },
        );
        Ok(Response::empty(302)
            .with("Location", url.to_string())
            .with("Cache-Control", "no-store")
            .with("Set-Cookie", format!("{STATE_COOKIE}={}; Path=/auth; Max-Age=600{}", state.secret(), self.cookie_attrs())))
    }

    /// `GET /auth/callback?code&state`: everything checked, the sign-in the provider vouched for.
    pub fn callback(&self, head: &Head) -> Result<SignedIn, HttpError> {
        let q = |k: &str| head.query.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if let Some(e) = q("error") {
            return Err(refused(format!("the provider said {}", e.chars().filter(|c| !c.is_control()).take(64).collect::<String>())));
        }
        let (Some(code), Some(state)) = (q("code"), q("state")) else { return Err(refused("no code or state")) };
        // The state must be the one this browser started with, and is used once.
        let mine = cookie(head, STATE_COOKIE).is_some_and(|c| same(&digest(c), &digest(state)));
        let p = self.pending.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?.remove(state);
        let Some(p) = p.filter(|p| p.made.elapsed() < SIGN_IN_TTL) else {
            return Err(refused("this sign-in is unknown, used or too old; start again"));
        };
        if !mine {
            return Err(refused("this sign-in wasn't started in this browser"));
        }
        let client = client!(self, self.provider(false)?);
        let http = |r: openidconnect::HttpRequest| self.http(r);
        let token = client
            .exchange_code(AuthorizationCode::new(code.to_string()))
            .map_err(|e| HttpError::new(502, format!("the provider has no token endpoint: {e}")))?
            .set_pkce_verifier(PkceCodeVerifier::new(p.verifier))
            .request(&http)
            .map_err(|_| refused("the provider didn't accept the code"))?;
        // Read again with every claim kept, then checked: the groups come from the verified claims.
        let id_token: IdToken = token
            .id_token()
            .ok_or_else(|| refused("the provider sent no ID token"))?
            .to_string()
            .parse()
            .map_err(|_| refused("an ID token it can't read"))?;
        let nonce = Nonce::new(p.nonce);
        let claims = match id_token.claims(&client.id_token_verifier(), &nonce) {
            Ok(c) => c.clone(),
            // A key this cache doesn't know yet: the provider may have rotated its keys.
            Err(_) => {
                let client = client!(self, self.provider(true)?);
                id_token.claims(&client.id_token_verifier(), &nonce).map_err(|e| refused(format!("the ID token: {e}")))?.clone()
            }
        };
        Ok(SignedIn {
            issuer: self.issuer().to_string(),
            sub: claims.subject().as_str().to_string(),
            email: claims.email().map(|e| e.as_str().to_ascii_lowercase()),
            email_verified: claims.email_verified(),
            groups: self.groups(claims.additional_claims()),
            back: p.back,
            refresh: token.refresh_token().map(|r| r.secret().clone()),
        })
    }

    /// Keep `user`'s provider refresh token (for subject `sub`) for [`Oidc::recheck`]. Best
    /// effort: without it, their groups count as unconfirmed until the next sign-in.
    pub fn keep_refresh(&self, user: &str, sub: &str, token: &str) {
        let Ok(mut m) = self.refresh.lock() else { return };
        m.insert(user.to_string(), Kept { sub: sub.to_string(), token: token.to_string() });
        if let Ok(text) = serde_json::to_vec(&*m) {
            let _ = write_private(&self.refresh_file, &text);
        }
    }

    /// `user`'s groups, asked of the provider again with the refresh token from their last browser
    /// sign-in, from a fresh ID token that is checked like a sign-in's (but for its nonce) and must
    /// name the same subject. `Err`: why not, in words safe for the audit log.
    pub fn recheck(&self, user: &str) -> Result<Vec<String>, &'static str> {
        let broken = "the sign-in table is broken";
        let gate = Arc::clone(self.checking.lock().map_err(|_| broken)?.entry(user.to_string()).or_default());
        let _one_at_a_time = gate.lock().map_err(|_| broken)?;
        let kept = self.refresh.lock().map_err(|_| broken)?.get(user).cloned().ok_or("no provider refresh token from a browser sign-in")?;
        let client = client!(self, self.provider(false).map_err(|_| "the provider didn't answer")?);
        let http = |r: openidconnect::HttpRequest| self.http(r);
        let token = client
            .exchange_refresh_token(&RefreshToken::new(kept.token.clone()))
            .map_err(|_| "the provider has no token endpoint")?
            .request(&http)
            .map_err(|e| match e {
                RequestTokenError::ServerResponse(_) => "the provider refused the refresh token",
                RequestTokenError::Request(_) => "the provider didn't answer",
                _ => "the provider's answer couldn't be read",
            })?;
        if let Some(next) = token.refresh_token() {
            self.keep_refresh(user, &kept.sub, next.secret());
        }
        let id_token: IdToken = token
            .id_token()
            .ok_or("the provider sent no ID token with the refresh")?
            .to_string()
            .parse()
            .map_err(|_| "the provider's ID token couldn't be read")?;
        let claims = match id_token.claims(&client.id_token_verifier(), any_nonce) {
            Ok(c) => c.clone(),
            Err(_) => {
                let client = client!(self, self.provider(true).map_err(|_| "the provider didn't answer")?);
                id_token.claims(&client.id_token_verifier(), any_nonce).map_err(|_| "the provider's ID token didn't check out")?.clone()
            }
        };
        if claims.subject().as_str() != kept.sub {
            return Err("the provider's ID token named someone else");
        }
        Ok(self.groups(claims.additional_claims()))
    }

    /// A new session for Teams user `user`, and the browser sent back to `back`.
    pub fn start_session(&self, user: &str, email: Option<String>, back: &str) -> Result<Response, HttpError> {
        let id = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a session"))?;
        let session = Session { user: user.to_string(), email, expires: now() + SESSION_SECS };
        self.change(|m| {
            if m.len() >= MAX_SESSIONS {
                return Err(HttpError::new(503, "this server keeps no more sessions"));
            }
            m.insert(hex(&digest(&id)), session);
            Ok(())
        })?;
        Ok(Response::empty(302)
            .with("Location", local_path(back))
            .with("Cache-Control", "no-store")
            .with("Set-Cookie", format!("{SESSION_COOKIE}={id}; Path=/; Max-Age={SESSION_SECS}{}", self.cookie_attrs()))
            .with("Set-Cookie", format!("{STATE_COOKIE}=; Path=/auth; Max-Age=0{}", self.cookie_attrs())))
    }

    /// `POST /auth/logout`: the session ends here (the provider's own sign-in stays). The caller
    /// checks that the post came from this server's own page.
    pub fn logout(&self, head: &Head) -> Result<Response, HttpError> {
        if let Some(id) = cookie(head, SESSION_COOKIE) {
            let key = hex(&digest(id));
            self.change(|m| {
                m.remove(&key);
                Ok(())
            })?;
        }
        Ok(super::super::oauth::page(
            200,
            "Signed out",
            "<p>You're signed out of SolidCraft on this server. <a href=\"/auth/login\">Sign in again</a></p>",
        )
        .with("Set-Cookie", format!("{SESSION_COOKIE}=; Path=/; Max-Age=0{}", self.cookie_attrs())))
    }

    /// The Teams user and email of the session the request's cookie names, while it lasts.
    pub fn person(&self, head: &Head) -> Option<(String, Option<String>)> {
        let id = cookie(head, SESSION_COOKIE)?;
        let s = self.sessions.lock().ok()?.get(&hex(&digest(id))).cloned()?;
        (s.expires > now()).then_some((s.user, s.email))
    }

    /// Change the sessions and write them whole (expired ones dropped).
    fn change(&self, f: impl FnOnce(&mut HashMap<String, Session>) -> Result<(), HttpError>) -> Result<(), HttpError> {
        let mut m = self.sessions.lock().map_err(|_| HttpError::new(500, "the session table is broken"))?;
        let t = now();
        m.retain(|_, s| s.expires > t);
        f(&mut m)?;
        let text = serde_json::to_vec(&*m).map_err(|e| HttpError::new(500, e.to_string()))?;
        write_private(&self.file, &text).map_err(|e| HttpError::new(500, format!("could not keep the sessions: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_paths_are_followed_back() {
        assert_eq!(local_path("/teams/x?a=1"), "/teams/x?a=1");
        assert_eq!(local_path("//evil.example"), "/");
        assert_eq!(local_path("https://evil.example/"), "/");
        assert_eq!(local_path("/\\evil"), "/");
        assert_eq!(local_path("/a b\r\nSet-Cookie: x"), "/a%20b%0D%0ASet-Cookie:%20x");
    }

    #[test]
    fn cookies_are_read_by_name() {
        let head = super::super::super::http::read_head(&mut &b"GET / HTTP/1.1\r\nCookie: a=1; solidcraft_session=abc\r\n\r\n"[..]).unwrap().unwrap();
        assert_eq!(cookie(&head, SESSION_COOKIE), Some("abc"));
        assert_eq!(cookie(&head, "b"), None);
    }
}
