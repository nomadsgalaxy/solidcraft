//! Desktop sign-in (docs/teams-api.md, "Desktop sign-in"): OAuth 2.0 for a native app, the way
//! RFC 8252 describes. The app opens the system browser at `/oauth/authorize`, where the person is
//! already signed in through whatever sign-in serve has (the proxy today); they approve the
//! device, and the browser hands a one-use code to the app's listener on a loopback IP literal.
//! The app trades the code for a device token at `/oauth/token`, proving with PKCE (RFC 7636,
//! S256 only) that it started the request. There's no client secret. Codes and pending approvals
//! live in memory only; devices are kept with the personal tokens (`auth::Tokens`).

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::auth::{Identity, digest, same};
use super::http::{HttpError, Response, percent_decode};

/// The one client: installed SolidCraft. Public, so it has no secret.
pub const CLIENT_ID: &str = "solidcraft-native";
/// The one scope.
const SCOPE: &str = "files";
/// How long an approval page and a code last.
const CODE_SECS: u64 = 120;
/// Approvals and codes kept at once, server-wide and per person.
const MAX_PENDING: usize = 1000;
const MAX_PENDING_PER_USER: usize = 10;
/// The largest `/oauth/token` or `/oauth/revoke` body.
pub const MAX_FORM: u64 = 4096;
/// Refused token calls one address may make in [`REFUSAL_WINDOW`].
const MAX_REFUSALS: u32 = 20;
const REFUSAL_WINDOW: u64 = 600;
/// The device name when the app gives none.
const DEFAULT_DEVICE: &str = "SolidCraft desktop";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What the app asked for at `/oauth/authorize`, checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub redirect: String,
    pub state: String,
    challenge: String,
    nonce: Option<String>,
    pub device: String,
}

/// Why an authorize request is refused.
#[derive(Debug, PartialEq)]
pub enum AskError {
    /// A bad client or redirect URI: shown as a page, never redirected (RFC 6749 §4.1.2.1).
    Page(String),
    /// Anything else: sent back to the app's redirect URI with the state.
    Redirect { redirect: String, state: String, error: &'static str, description: String },
}

struct Pending {
    id: String,
    user: String,
    groups: Vec<String>,
    ask: Ask,
    expires: u64,
}

struct Code {
    digest: [u8; 32],
    user: String,
    groups: Vec<String>,
    ask: Ask,
    expires: u64,
    /// The device its first use made: a second use revokes it (RFC 6749 §10.5).
    used: Option<String>,
    /// Used again before its first use had made its device: [`OAuth::made`] revokes that one.
    replayed: bool,
}

/// The pending approvals and codes, and the refusal counts.
#[derive(Default)]
pub struct OAuth {
    pending: Mutex<Vec<Pending>>,
    codes: Mutex<Vec<Code>>,
    refusals: Mutex<HashMap<String, (u64, u32)>>,
}

/// An OAuth error answer (RFC 6749 §5.2).
pub fn error(status: u16, error: &str, description: &str) -> Response {
    let r = Response::json(status, &json!({"error": error, "error_description": description})).with("Pragma", "no-cache");
    if status == 401 { r.with("WWW-Authenticate", "Basic realm=\"solidcraft\"") } else { r }
}

/// A redirect URI an installed app may use: `http://127.0.0.1:<port>/<path>` or
/// `http://[::1]:<port>/<path>`, with a plain path and nothing else (RFC 8252 §7.3).
pub fn loopback_redirect(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else { return false };
    let Some(slash) = rest.find('/') else { return false };
    let (authority, path) = rest.split_at(slash);
    let port = match authority.strip_prefix("127.0.0.1:").or_else(|| authority.strip_prefix("[::1]:")) {
        Some(p) => p,
        None => return false,
    };
    let port_ok = !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()) && !port.starts_with('0');
    port_ok
        && port.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p))
        && uri.len() <= 512
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
        && !path.split('/').any(|s| s == "." || s == "..")
}

fn visible_ascii(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// The value of `name`, if it's there exactly once; `Err` when it's repeated.
fn single<'a>(params: &'a [(String, String)], name: &str) -> Result<Option<&'a str>, String> {
    let mut found = params.iter().filter(|(k, _)| k == name);
    let first = found.next().map(|(_, v)| v.as_str());
    if found.next().is_some() {
        return Err(format!("`{name}` was given more than once"));
    }
    Ok(first)
}

/// base64url without padding (RFC 4648 §5), for the S256 challenge.
fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 2);
    for chunk in bytes.chunks(3) {
        let b = [chunk.first().copied().unwrap_or(0), chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            let six = ((n >> (18 - 6 * i)) & 63) as usize;
            out.push(ABC.get(six).copied().map_or('A', char::from));
        }
    }
    out
}

/// A verifier of RFC 7636 §4.1's shape: 43 to 128 of `[A-Za-z0-9-._~]`.
fn verifier_shaped(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len()) && verifier.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

/// Whether `verifier` (RFC 7636 §4.1) hashes to `challenge`.
fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    verifier_shaped(verifier) && {
        let made: [u8; 32] = Sha256::digest(verifier.as_bytes()).into();
        same(&digest(&base64url(&made)), &digest(challenge))
    }
}

/// `s` percent-encoded for a query value.
fn query_value(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Where the browser goes back to the app.
pub fn back_to_app(redirect: &str, params: &[(&str, &str)]) -> String {
    let q: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", query_value(v))).collect();
    format!("{redirect}?{}", q.join("&"))
}

/// The pairs of an `application/x-www-form-urlencoded` body (`None`: not one).
pub fn form(body: &[u8]) -> Option<Vec<(String, String)>> {
    let text = std::str::from_utf8(body).ok()?;
    text.split('&')
        .filter(|kv| !kv.is_empty())
        .take(32)
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            Some((percent_decode(&k.replace('+', " "))?, percent_decode(&v.replace('+', " "))?))
        })
        .collect()
}

/// The `/oauth/authorize` query, checked (docs/teams-api.md, "1. `GET /oauth/authorize`").
pub fn ask(q: &[(String, String)]) -> Result<Ask, AskError> {
    let page = |m: String| AskError::Page(m);
    match single(q, "client_id").map_err(page)? {
        Some(CLIENT_ID) => {}
        _ => return Err(page(format!("this server knows only the client `{CLIENT_ID}`"))),
    }
    let redirect = single(q, "redirect_uri").map_err(page)?.unwrap_or("");
    if !loopback_redirect(redirect) {
        return Err(page("the app's address must be http://127.0.0.1:<port>/<path> or http://[::1]:<port>/<path>".into()));
    }
    let state = single(q, "state").map_err(page)?.unwrap_or("");
    let back = |error, description: String| AskError::Redirect { redirect: redirect.to_string(), state: state.to_string(), error, description };
    if !visible_ascii(state, 16, 256) {
        return Err(back("invalid_request", "`state` is 16 to 256 visible ASCII characters".into()));
    }
    let get = |name: &str| single(q, name).map_err(|m| back("invalid_request", m));
    if get("response_type")? != Some("code") {
        return Err(back("unsupported_response_type", "`response_type` is `code`".into()));
    }
    if get("code_challenge_method")? != Some("S256") {
        return Err(back("invalid_request", "`code_challenge_method` is `S256`".into()));
    }
    let challenge = get("code_challenge")?.unwrap_or("");
    if challenge.len() != 43 || !challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(back("invalid_request", "`code_challenge` is a base64url SHA-256 (43 characters)".into()));
    }
    let nonce = get("nonce")?;
    if nonce.is_some_and(|n| !visible_ascii(n, 1, 256)) {
        return Err(back("invalid_request", "`nonce` is up to 256 visible ASCII characters".into()));
    }
    if get("scope")?.is_some_and(|s| s.split(' ').any(|s| s != SCOPE)) {
        return Err(back("invalid_scope", format!("the only scope is `{SCOPE}`")));
    }
    let device = get("device_name")?.map(str::trim).unwrap_or(DEFAULT_DEVICE);
    if device.is_empty() || device.chars().count() > 64 || device.chars().any(char::is_control) {
        return Err(back("invalid_request", "`device_name` is 1 to 64 characters".into()));
    }
    Ok(Ask {
        redirect: redirect.to_string(),
        state: state.to_string(),
        challenge: challenge.to_string(),
        nonce: nonce.map(str::to_string),
        device: device.to_string(),
    })
}

/// Text made safe inside HTML.
fn esc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// A small page of serve's own, never framed and running no script.
pub fn page(status: u16, title: &str, body_html: &str) -> Response {
    page_with_form_action(status, title, body_html, "'self'")
}

fn page_with_form_action(status: u16, title: &str, body_html: &str, form_action: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>{t}</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:3rem auto;padding:0 1rem}}\
         button{{font:inherit;padding:.4rem 1rem;margin-right:.5rem}}</style></head><body><h1>{t}</h1>{body_html}</body></html>",
        t = esc(title)
    );
    Response::new(status, "text/html; charset=utf-8", html.into_bytes())
        .with("Cache-Control", "no-store")
        .with("X-Frame-Options", "DENY")
        .with("X-Content-Type-Options", "nosniff")
        .with("Referrer-Policy", "no-referrer")
        .with("Content-Security-Policy", format!("default-src 'none'; style-src 'unsafe-inline'; form-action {form_action}; frame-ancestors 'none'"))
}

/// A refusal as a page.
pub fn refusal(e: &HttpError) -> Response {
    let title = match e.code {
        Some("pending") => "Waiting for approval",
        Some("disabled") => "Account disabled",
        _ => "Can't sign in this app",
    };
    page(e.status, title, &format!("<p>{}</p>", esc(&e.message)))
}

/// A 303 to `to`.
pub fn see_other(to: &str) -> Response {
    Response::empty(303).with("Location", to).with("Cache-Control", "no-store").with("Referrer-Policy", "no-referrer")
}

fn port_of(redirect: &str) -> &str {
    redirect.split(']').next_back().and_then(|r| r.rsplit_once(':')).map_or("", |(_, p)| p.split('/').next().unwrap_or(""))
}

impl OAuth {
    /// Note `ask` for `who` and answer the page that asks them to approve it.
    pub fn approval_page(&self, who: &Identity, name: Option<&str>, ask: Ask) -> Result<Response, HttpError> {
        if !loopback_redirect(&ask.redirect) {
            return Err(HttpError::new(400, "the app's address must be a loopback redirect"));
        }
        let authority = ask
            .redirect
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .map(|(authority, _)| authority)
            .ok_or_else(|| HttpError::new(400, "the app's address must be a loopback redirect"))?;
        // Chromium checks the form's redirect too. Allow only this validated listener's origin.
        let form_action = format!("'self' http://{authority}");
        let id = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers"))?;
        let t = now();
        let mut pending = self.pending.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
        pending.retain(|p| p.expires > t);
        if pending.len() >= MAX_PENDING || pending.iter().filter(|p| p.user == who.id).count() >= MAX_PENDING_PER_USER {
            return Err(HttpError::new(429, "too many sign-ins waiting; try again in two minutes").with_code("rate_limited"));
        }
        let account = match name {
            Some(n) => format!("{} ({})", esc(n), esc(&who.id)),
            None => esc(&who.id),
        };
        let body = format!(
            "<p>SolidCraft on <strong>{device}</strong> wants to use your account <strong>{account}</strong> on this server: \
             your files, teams and comments, as you.</p>\
             <p>It answered from this computer, port {port}. Allow it only if you just started signing in from SolidCraft.</p>\
             <form method=\"post\" action=\"/oauth/authorize\"><input type=\"hidden\" name=\"request\" value=\"{id}\">\
             <button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\
             <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button></form>\
             <p>You can sign this device out later under your tokens.</p>",
            device = esc(&ask.device),
            port = esc(port_of(&ask.redirect)),
        );
        pending.push(Pending { id, user: who.id.clone(), groups: who.groups.clone(), ask, expires: t + CODE_SECS });
        Ok(page_with_form_action(200, "Sign in SolidCraft", &body, &form_action))
    }

    /// The approval page's answer: where the browser goes back to the app.
    pub fn decide(&self, who: &Identity, request: &str, allow: bool) -> Result<String, HttpError> {
        let t = now();
        let gone = || HttpError::new(400, "this sign-in expired or was already answered; start again from SolidCraft").with_code("bad_request");
        let p = {
            let mut pending = self.pending.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
            pending.retain(|p| p.expires > t);
            // Only the person it was shown to answers it.
            let i = pending.iter().position(|p| same(&digest(&p.id), &digest(request)) && p.user == who.id).ok_or_else(gone)?;
            pending.remove(i)
        };
        if !allow {
            return Ok(back_to_app(&p.ask.redirect, &[("error", "access_denied"), ("state", &p.ask.state)]));
        }
        let code = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers"))?;
        let mut codes = self.codes.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
        codes.retain(|c| c.expires > t);
        if codes.len() >= MAX_PENDING {
            return Err(HttpError::new(429, "too many sign-ins at once; try again in two minutes").with_code("rate_limited"));
        }
        let to = back_to_app(&p.ask.redirect, &[("code", &code), ("state", &p.ask.state)]);
        codes.push(Code { digest: digest(&code), user: p.user, groups: p.groups, ask: p.ask, expires: t + CODE_SECS, used: None, replayed: false });
        Ok(to)
    }

    /// Whether `client` has had too many refusals lately.
    pub fn blocked(&self, client: &str) -> bool {
        let t = now();
        self.refusals.lock().is_ok_and(|r| r.get(client).is_some_and(|(start, n)| t < start + REFUSAL_WINDOW && *n >= MAX_REFUSALS))
    }

    /// Count a refusal for `client`.
    pub fn refused(&self, client: &str) {
        let t = now();
        if let Ok(mut r) = self.refusals.lock() {
            if r.len() > 100_000 {
                r.retain(|_, (start, _)| t < *start + REFUSAL_WINDOW);
            }
            let e = r.entry(client.to_string()).or_insert((t, 0));
            if t >= e.0 + REFUSAL_WINDOW {
                *e = (t, 0);
            }
            e.1 = e.1.saturating_add(1);
        }
    }

    /// The code exchange: the person and what they approved, or the error to answer. A code
    /// used before is refused, and `Err(Some(device))` names the device its first use made.
    pub fn redeem(&self, form: &[(String, String)]) -> Result<Redeemed, Redeem> {
        let get = |n: &str| single(form, n).map_err(|_| Redeem::Request).map(|v| v.unwrap_or(""));
        let (code, redirect, client, verifier) = (get("code")?, get("redirect_uri")?, get("client_id")?, get("code_verifier")?);
        if client != CLIENT_ID {
            return Err(Redeem::Client);
        }
        if code.is_empty() || redirect.is_empty() || !verifier_shaped(verifier) {
            return Err(Redeem::Request);
        }
        let t = now();
        let mut codes = self.codes.lock().map_err(|_| Redeem::Grant)?;
        codes.retain(|c| c.expires > t);
        let given = digest(code);
        let c = codes.iter_mut().find(|c| same(&c.digest, &given)).ok_or(Redeem::Grant)?;
        if let Some(device) = &c.used {
            // Its device may not be made yet: then `made` revokes it as it's made.
            c.replayed = true;
            return Err(Redeem::Replayed(c.user.clone(), device.clone()));
        }
        // The redirect URI byte for byte, and the verifier that hashes to the challenge.
        if !same(&digest(redirect), &digest(&c.ask.redirect)) || !pkce_ok(verifier, &c.ask.challenge) {
            return Err(Redeem::Grant);
        }
        c.used = Some(String::new());
        Ok(Redeemed { user: c.user.clone(), groups: c.groups.clone(), device: c.ask.device.clone(), nonce: c.ask.nonce.clone(), code: given })
    }

    /// Note which device code `code` made, so a later replay can revoke it. `false`: the code
    /// was replayed while the device was being made, and the caller must revoke it now.
    pub fn made(&self, code: &[u8; 32], device: &str) -> bool {
        let Ok(mut codes) = self.codes.lock() else { return false };
        match codes.iter_mut().find(|c| same(&c.digest, code)) {
            Some(c) => {
                c.used = Some(device.to_string());
                !c.replayed
            }
            None => false,
        }
    }
}

/// A code that worked.
pub struct Redeemed {
    pub user: String,
    pub groups: Vec<String>,
    pub device: String,
    pub nonce: Option<String>,
    code: [u8; 32],
}

impl Redeemed {
    pub fn code(&self) -> &[u8; 32] {
        &self.code
    }
}

/// Why a code exchange is refused.
#[derive(Debug, PartialEq)]
pub enum Redeem {
    Request,
    Client,
    Grant,
    /// Used before: the person and the device its first use made (empty if none was made).
    Replayed(String, String),
}

/// The metadata at `/.well-known/oauth-authorization-server` (RFC 8414) for `issuer`.
pub fn metadata(issuer: &str) -> Value {
    json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "revocation_endpoint": format!("{issuer}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [SCOPE],
        "client_id": CLIENT_ID,
    })
}

/// The tokens answer.
pub fn issued(access: &str, refresh: &str, device: &str, user: &str, nonce: Option<&str>) -> Value {
    let mut v = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": super::auth::ACCESS_SECS,
        "refresh_token": refresh,
        "scope": SCOPE,
        "device_id": device,
        "user": user,
    });
    if let Some(n) = nonce {
        v["nonce"] = json!(n);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn only_loopback_ip_literals_are_redirect_uris() {
        for good in ["http://127.0.0.1:1/cb", "http://127.0.0.1:65535/oauth/callback", "http://[::1]:49152/x"] {
            assert!(loopback_redirect(good), "{good}");
        }
        for bad in [
            "http://localhost:5000/cb",
            "https://127.0.0.1:5000/cb",
            "http://127.0.0.1/cb",
            "http://127.0.0.1:5000",
            "http://127.0.0.1:0/cb",
            "http://127.0.0.1:65536/cb",
            "http://127.0.0.1:05000/cb",
            "http://127.0.0.1:5000/cb?x=1",
            "http://127.0.0.1:5000/cb#f",
            "http://user@127.0.0.1:5000/cb",
            "http://127.0.0.1:5000@evil.example/cb",
            "http://127.0.0.2:5000/cb",
            "http://127.0.0.1.evil.example:5000/cb",
            "http://[::2]:5000/cb",
            "http://127.0.0.1:5000/../cb",
            "http://evil.example/cb",
        ] {
            assert!(!loopback_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn approval_csp_allows_only_the_validated_loopback_origin() {
        let who = Identity { id: "member".into(), email: None, source: super::super::auth::Source::Proxy, groups: vec![] };
        for (redirect, origin) in
            [("http://127.0.0.1:43111/oauth/callback", "http://127.0.0.1:43111"), ("http://[::1]:43222/oauth/callback", "http://[::1]:43222")]
        {
            let request = ask(&q(&[
                ("response_type", "code"),
                ("client_id", CLIENT_ID),
                ("redirect_uri", redirect),
                ("state", "0123456789abcdef"),
                ("code_challenge", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"),
                ("code_challenge_method", "S256"),
            ]))
            .unwrap();
            let response = OAuth::default().approval_page(&who, None, request).unwrap();
            let policies: Vec<_> =
                response.headers.iter().filter(|(name, _)| *name == "Content-Security-Policy").map(|(_, value)| value.as_str()).collect();
            assert_eq!(policies, vec![format!("default-src 'none'; style-src 'unsafe-inline'; form-action 'self' {origin}; frame-ancestors 'none'")]);
        }
        let refusal = page(400, "Can't sign in", "");
        assert!(refusal.headers.iter().any(|(name, value)| *name == "Content-Security-Policy" && value.contains("form-action 'self';")));
    }

    #[test]
    fn s256_matches_rfc_7636_appendix_b() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(pkce_ok(verifier, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!pkce_ok(verifier, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cN"));
        assert!(!pkce_ok("short", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
    }

    #[test]
    fn a_bad_client_or_redirect_is_a_page_and_the_rest_go_back() {
        let ok = [
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", "http://127.0.0.1:5000/cb"),
            ("state", "0123456789abcdef"),
            ("code_challenge", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"),
            ("code_challenge_method", "S256"),
        ];
        assert!(ask(&q(&ok)).is_ok());
        let with = |k: &str, v: &str| {
            let mut p = q(&ok);
            p.retain(|(n, _)| n != k);
            p.push((k.into(), v.into()));
            ask(&p)
        };
        assert!(matches!(with("client_id", "other"), Err(AskError::Page(_))));
        assert!(matches!(with("redirect_uri", "http://localhost:5000/cb"), Err(AskError::Page(_))));
        assert!(matches!(with("code_challenge_method", "plain"), Err(AskError::Redirect { .. })));
        assert!(matches!(with("state", "short"), Err(AskError::Redirect { .. })));
        let mut twice = q(&ok);
        twice.push(("redirect_uri".into(), "http://127.0.0.1:6000/cb".into()));
        assert!(matches!(ask(&twice), Err(AskError::Page(_))));
    }

    #[test]
    fn a_code_works_once_with_its_verifier_and_redirect() {
        let o = OAuth::default();
        let who = Identity { id: "ann".into(), email: None, source: super::super::auth::Source::Proxy, groups: vec![] };
        let a = Ask {
            redirect: "http://127.0.0.1:5000/cb".into(),
            state: "0123456789abcdef".into(),
            challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
            nonce: None,
            device: "laptop".into(),
        };
        o.approval_page(&who, None, a).unwrap();
        let id = o.pending.lock().unwrap()[0].id.clone();
        let bob = Identity { id: "bob".into(), ..who.clone() };
        assert!(o.decide(&bob, &id, true).is_err(), "someone else can't answer it");
        let to = o.decide(&who, &id, true).unwrap();
        assert!(o.decide(&who, &id, true).is_err(), "answered once");
        let code = to.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let form = |redirect: &str, verifier: &str| {
            q(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", redirect),
                ("client_id", CLIENT_ID),
                ("code_verifier", verifier),
            ])
        };
        let good = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(o.redeem(&form("http://127.0.0.1:5001/cb", good)).err(), Some(Redeem::Grant));
        assert_eq!(o.redeem(&form("http://127.0.0.1:5000/cb", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXX")).err(), Some(Redeem::Grant));
        assert_eq!(o.redeem(&form("http://127.0.0.1:5000/cb", "too-short")).err(), Some(Redeem::Request));
        let r = o.redeem(&form("http://127.0.0.1:5000/cb", good)).unwrap();
        assert!(o.made(r.code(), "dev1"));
        assert_eq!(o.redeem(&form("http://127.0.0.1:5000/cb", good)).err(), Some(Redeem::Replayed("ann".into(), "dev1".into())));
    }

    #[test]
    fn a_replay_while_the_device_is_being_made_revokes_it() {
        let o = OAuth::default();
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string();
        let ask = Ask { redirect: "http://127.0.0.1:5000/cb".into(), state: "0123456789abcdef".into(), challenge, nonce: None, device: "d".into() };
        let code = "c0de";
        o.codes.lock().unwrap().push(Code {
            digest: digest(code),
            user: "ann".into(),
            groups: vec![],
            ask,
            expires: now() + 60,
            used: None,
            replayed: false,
        });
        let form = q(&[
            ("code", code),
            ("redirect_uri", "http://127.0.0.1:5000/cb"),
            ("client_id", CLIENT_ID),
            ("code_verifier", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        ]);
        let first = o.redeem(&form).unwrap();
        assert_eq!(o.redeem(&form).err(), Some(Redeem::Replayed("ann".into(), String::new())));
        assert!(!o.made(first.code(), "dev1"), "the first exchange's device must be revoked");
    }

    #[test]
    fn page_text_is_escaped() {
        assert_eq!(esc("<b a=\"x\">&'"), "&lt;b a=&quot;x&quot;&gt;&amp;&#39;");
    }
}
