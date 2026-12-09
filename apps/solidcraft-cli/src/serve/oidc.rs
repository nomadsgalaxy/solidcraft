//! `serve --auth oidc`: serve signs people in itself through an OpenID Connect provider, so a
//! deployment needs no sign-in proxy in front (docs/solidcraft-server.md). The authorization code
//! flow with PKCE, a nonce and a state bound to the browser by a cookie; the ID token is checked
//! for its signature (the provider's published keys, cached), issuer, audience, expiry and nonce.
//! A signed-in person gets a server-side session in `--state` and an HttpOnly cookie that names
//! it; the person comes out as the same [`Identity`] the proxy mode makes, so the access file,
//! aliases, Teams, tokens for agents and the audit log work unchanged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
    TokenResponse as _,
};
use serde::{Deserialize, Serialize};

use super::auth::{Identity, Source, digest, same};
use super::http::{Head, HttpError, Response};

/// The session cookie.
pub const SESSION_COOKIE: &str = "solidcraft_session";
/// The cookie that ties a sign-in's `state` to the browser that started it.
const STATE_COOKIE: &str = "solidcraft_signin";
/// The sessions' file in `--state` (digests only).
const SESSIONS_FILE: &str = "oidc-sessions.json";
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

/// The `--oidc-*` settings.
pub struct Settings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    /// Where the provider sends people back (`https://cad.example.com/auth/callback`); several
    /// when the server has several names, chosen by the request's Host.
    pub redirect_urls: Vec<String>,
    /// Email domains allowed to sign in (lower case); `*` allows any.
    pub email_domains: Vec<String>,
    pub groups_claim: String,
    pub scopes: Vec<String>,
    pub session_hours: u64,
}

struct Pending {
    nonce: String,
    verifier: String,
    redirect: usize,
    back: String,
    made: Instant,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    email: String,
    groups: Vec<String>,
    /// Seconds since 1970.
    expires: u64,
}

pub struct Oidc {
    issuer: IssuerUrl,
    client_id: ClientId,
    client_secret: Option<ClientSecret>,
    redirects: Vec<RedirectUrl>,
    domains: Vec<String>,
    groups_claim: String,
    scopes: Vec<String>,
    session_secs: u64,
    secure: bool,
    agent: ureq::Agent,
    provider: Mutex<Option<(CoreProviderMetadata, Instant)>>,
    pending: Mutex<HashMap<String, Pending>>,
    file: PathBuf,
    /// Hex SHA-256 of the session id → the session.
    sessions: Mutex<HashMap<String, Session>>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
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

/// A local path to come back to after signing in (`/…`, never `//host` or a URL).
pub fn local_path(p: &str) -> String {
    if p.starts_with('/') && !p.starts_with("//") && !p.contains(['\\', '\r', '\n']) { p.to_string() } else { "/".to_string() }
}

/// Why a sign-in failed, for the person and the log.
fn refused(why: impl std::fmt::Display) -> HttpError {
    HttpError::new(403, format!("sign-in refused: {why}")).with_code("sign_in")
}

impl Oidc {
    pub fn new(s: Settings, state: &std::path::Path) -> Result<Oidc, String> {
        let issuer = IssuerUrl::new(s.issuer.clone()).map_err(|e| format!("--oidc-issuer {}: {e}", s.issuer))?;
        if s.redirect_urls.is_empty() {
            return Err("--auth oidc needs --oidc-redirect-url (such as https://cad.example.com/auth/callback)".into());
        }
        let redirects = s
            .redirect_urls
            .iter()
            .map(|u| {
                let r = RedirectUrl::new(u.clone()).map_err(|e| format!("--oidc-redirect-url {u}: {e}"))?;
                if r.url().path() != "/auth/callback" {
                    return Err(format!("--oidc-redirect-url {u}: the path is /auth/callback"));
                }
                Ok(r)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let secure = redirects.iter().all(|r| r.url().scheme() == "https");
        if s.email_domains.is_empty() {
            return Err("--auth oidc needs --oidc-email-domain (example.com, or * for any address the provider vouches for)".into());
        }
        if s.client_id.is_empty() {
            return Err("--auth oidc needs --oidc-client-id".into());
        }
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
        Ok(Oidc {
            issuer,
            client_id: ClientId::new(s.client_id),
            client_secret: s.client_secret.map(ClientSecret::new),
            redirects,
            domains: s.email_domains.iter().map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase()).collect(),
            groups_claim: s.groups_claim,
            scopes: s.scopes,
            session_secs: s.session_hours.saturating_mul(3600),
            secure,
            agent,
            provider: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            file,
            sessions: Mutex::new(sessions),
        })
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

    /// The redirect URL for the request's host (the first when none matches).
    fn redirect_for(&self, head: &Head) -> usize {
        let host = head.header("host").map(str::to_ascii_lowercase);
        self.redirects
            .iter()
            .position(|r| {
                let u = r.url();
                let named = match u.port() {
                    Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
                    None => u.host_str().unwrap_or("").to_string(),
                };
                host.as_deref() == Some(named.as_str())
            })
            .unwrap_or(0)
    }

    fn cookie_attrs(&self) -> &'static str {
        if self.secure { "; HttpOnly; Secure; SameSite=Lax" } else { "; HttpOnly; SameSite=Lax" }
    }

    /// `GET /auth/login?rd=/path`: off to the provider.
    pub fn login(&self, head: &Head) -> Result<Response, HttpError> {
        let back = local_path(head.query.iter().find(|(k, _)| k == "rd").map_or("/", |(_, v)| v.as_str()));
        let redirect = self.redirect_for(head);
        let meta = self.provider(false)?;
        let client = CoreClient::from_provider_metadata(meta, self.client_id.clone(), self.client_secret.clone())
            .set_redirect_uri(self.redirects.get(redirect).cloned().ok_or_else(|| HttpError::new(500, "no redirect URL"))?);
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
            Pending { nonce: nonce.secret().clone(), verifier: verifier.secret().clone(), redirect, back, made: Instant::now() },
        );
        Ok(Response::empty(302)
            .with("Location", url.to_string())
            .with("Cache-Control", "no-store")
            .with("Set-Cookie", format!("{STATE_COOKIE}={}; Path=/auth; Max-Age=600{}", state.secret(), self.cookie_attrs())))
    }

    /// `GET /auth/callback?code&state`: check everything, then start a session.
    pub fn callback(&self, head: &Head) -> Result<Response, HttpError> {
        let q = |k: &str| head.query.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if let Some(e) = q("error") {
            return Err(refused(format!("the provider said {e}")));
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
        let meta = self.provider(false)?;
        let redirect = self.redirects.get(p.redirect).cloned().ok_or_else(|| HttpError::new(500, "no redirect URL"))?;
        let client = CoreClient::from_provider_metadata(meta, self.client_id.clone(), self.client_secret.clone()).set_redirect_uri(redirect.clone());
        let http = |r: openidconnect::HttpRequest| self.http(r);
        let token = client
            .exchange_code(AuthorizationCode::new(code.to_string()))
            .map_err(|e| HttpError::new(502, format!("the provider has no token endpoint: {e}")))?
            .set_pkce_verifier(PkceCodeVerifier::new(p.verifier))
            .request(&http)
            .map_err(|e| refused(format!("the code was not accepted: {e}")))?;
        let id_token = token.id_token().ok_or_else(|| refused("the provider sent no ID token"))?;
        let nonce = Nonce::new(p.nonce);
        let claims = match id_token.claims(&client.id_token_verifier(), &nonce) {
            Ok(c) => c.clone(),
            // A key this cache doesn't know yet: the provider may have rotated its keys.
            Err(_) => {
                let client = CoreClient::from_provider_metadata(self.provider(true)?, self.client_id.clone(), self.client_secret.clone())
                    .set_redirect_uri(redirect);
                id_token.claims(&client.id_token_verifier(), &nonce).map_err(|e| refused(format!("the ID token: {e}")))?.clone()
            }
        };
        let email = claims.email().map(|e| e.as_str().to_ascii_lowercase()).ok_or_else(|| refused("the ID token names no email"))?;
        if claims.email_verified() == Some(false) {
            return Err(refused(format!("{email} is not verified at the provider")));
        }
        let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or("");
        if !self.domains.iter().any(|d| d == "*" || d == domain) {
            return Err(refused(format!("{email} is not in a domain this server takes")));
        }
        let email = super::access::user_id(&email).ok_or_else(|| refused("the email can't be a user here"))?;
        let groups = self.groups(&id_token.to_string());
        let id = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a session"))?;
        let session = Session { email, groups, expires: now() + self.session_secs };
        self.change(|m| {
            if m.len() >= MAX_SESSIONS {
                return Err(HttpError::new(503, "this server keeps no more sessions"));
            }
            m.insert(hex(&digest(&id)), session);
            Ok(())
        })?;
        Ok(Response::empty(302)
            .with("Location", p.back)
            .with("Cache-Control", "no-store")
            .with("Set-Cookie", format!("{SESSION_COOKIE}={id}; Path=/; Max-Age={}{}", self.session_secs, self.cookie_attrs()))
            .with("Set-Cookie", format!("{STATE_COOKIE}=; Path=/auth; Max-Age=0{}", self.cookie_attrs())))
    }

    /// The groups claim of a verified ID token (a list, or one comma-separated string).
    fn groups(&self, jwt: &str) -> Vec<String> {
        let payload = jwt.split('.').nth(1).unwrap_or("");
        let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')) else { return Vec::new() };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return Vec::new() };
        let names: Vec<&str> = match v.get(&self.groups_claim) {
            Some(serde_json::Value::Array(a)) => a.iter().filter_map(serde_json::Value::as_str).collect(),
            Some(serde_json::Value::String(s)) => s.split(',').collect(),
            _ => Vec::new(),
        };
        names.into_iter().filter_map(super::access::group_name).take(MAX_GROUPS).collect()
    }

    /// `/auth/logout`: the session ends here (the provider's own sign-in stays).
    pub fn logout(&self, head: &Head) -> Result<Response, HttpError> {
        if let Some(id) = cookie(head, SESSION_COOKIE) {
            let key = hex(&digest(id));
            self.change(|m| {
                m.remove(&key);
                Ok(())
            })?;
        }
        let page = "<!doctype html><meta charset=utf-8><title>Signed out</title><p>You're signed out of SolidCraft. <a href=\"/auth/login\">Sign in again</a></p>";
        Ok(Response::new(200, "text/html; charset=utf-8", page.as_bytes().to_vec())
            .with("Cache-Control", "no-store")
            .with("Set-Cookie", format!("{SESSION_COOKIE}=; Path=/; Max-Age=0{}", self.cookie_attrs())))
    }

    /// The person whose session cookie the request carries, while it lasts.
    pub fn person(&self, head: &Head) -> Option<Identity> {
        let id = cookie(head, SESSION_COOKIE)?;
        let s = self.sessions.lock().ok()?.get(&hex(&digest(id))).cloned()?;
        (s.expires > now()).then(|| Identity { id: s.email.clone(), email: Some(s.email), source: Source::Proxy, groups: s.groups })
    }

    /// Change the sessions and write them whole (expired ones dropped).
    fn change(&self, f: impl FnOnce(&mut HashMap<String, Session>) -> Result<(), HttpError>) -> Result<(), HttpError> {
        let mut m = self.sessions.lock().map_err(|_| HttpError::new(500, "the session table is broken"))?;
        let t = now();
        m.retain(|_, s| s.expires > t);
        f(&mut m)?;
        let text = serde_json::to_vec(&*m).map_err(|e| HttpError::new(500, e.to_string()))?;
        let tmp = self.file.with_extension("json.tmp");
        let fail = |e: std::io::Error| HttpError::new(500, format!("could not keep the sessions: {e}"));
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, &self.file).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_paths_are_followed_back() {
        assert_eq!(local_path("/teams/x"), "/teams/x");
        assert_eq!(local_path("//evil.example"), "/");
        assert_eq!(local_path("https://evil.example/"), "/");
        assert_eq!(local_path("/\\evil"), "/");
    }

    #[test]
    fn cookies_are_read_by_name() {
        let head = super::super::http::read_head(&mut &b"GET / HTTP/1.1\r\nCookie: a=1; solidcraft_session=abc\r\n\r\n"[..]).unwrap().unwrap();
        assert_eq!(cookie(&head, SESSION_COOKIE), Some("abc"));
        assert_eq!(cookie(&head, "b"), None);
    }
}
