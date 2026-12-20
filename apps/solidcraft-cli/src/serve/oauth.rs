//! Desktop sign-in (docs/teams-api.md, "Desktop sign-in"): OAuth 2.0 for a native app, the way
//! RFC 8252 describes. The app opens the system browser at `/oauth/authorize`, where the person is
//! already signed in through whatever sign-in serve has (the proxy today); they approve the
//! device, and the browser hands a one-use code to the app's listener on a loopback IP literal.
//! The app trades the code for a device token at `/oauth/token`, proving with PKCE (RFC 7636,
//! S256 only) that it started the request. There's no client secret. Codes and pending approvals
//! live in memory only; devices are kept with the personal tokens (`auth::Tokens`).
//!
//! Outside apps (plugins, docs/writing-a-plugin.md) sign in the same way with their own app id
//! and the scopes they need, or, when they can't open a browser, with the device authorization
//! grant (RFC 8628): the person types a short code at `/oauth/device`. Scopes only ever take away
//! from what the person may do; the permissions resolver still decides every call.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::auth::{Identity, digest, same};
use super::http::{HttpError, Response, percent_decode};

/// Installed SolidCraft. Public, so it has no secret; outside apps are public clients too.
pub const CLIENT_ID: &str = "solidcraft-native";
/// The desktop app's scope from before scopes: everything its person may.
const FILES_SCOPE: &str = "files";
/// The scopes a token can carry, in the order they're listed.
/// There is no `admin` scope: an outside app never changes users, teams or settings.
pub const SCOPES: &[&str] = &["read", "write", "reserve"];
/// The device authorization grant (RFC 8628 §3.4).
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// How long a device code lasts, and how often its app may ask (seconds).
const DEVICE_SECS: u64 = 600;
const DEVICE_INTERVAL: u64 = 5;
/// A user code's letters: no vowels, so a code never spells a word (RFC 8628 §6.1).
const USER_CODE_LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
/// How long an approval page and a code last.
const CODE_SECS: u64 = 120;
/// Approvals and codes kept at once, server-wide and per person.
const MAX_PENDING: usize = 1000;
/// Device sign-ins one address may have waiting: a script can't fill the table for everyone.
const MAX_DEVICES_PER_ADDRESS: usize = 10;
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
    /// The app asking: [`CLIENT_ID`] or an outside app's id.
    pub client: String,
    /// The scopes it asked for (`None`: everything, the desktop app's `files`).
    pub scopes: Option<Vec<String>>,
}

/// Whether `id` can be an outside app's id: 3 to 64 of `a-z 0-9 . _ -`, starting with a letter
/// or digit (a reverse domain name such as `org.example.cad-sync` is the convention).
pub fn client_ok(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-_".contains(&b))
}

/// The scopes `client` gets for `asked` (space-separated). `None`: everything its person may, which
/// only the desktop app gets (asking nothing or `files`). An outside app asking nothing gets `read`.
pub fn scopes_for(client: &str, asked: Option<&str>) -> Result<Option<Vec<String>>, String> {
    let words: Vec<&str> = asked.unwrap_or("").split(' ').filter(|w| !w.is_empty()).collect();
    if client == CLIENT_ID && words.iter().all(|w| *w == FILES_SCOPE) {
        return Ok(None);
    }
    if words.is_empty() {
        return Ok(Some(vec!["read".to_string()]));
    }
    // Writing, reserving and admin all read first.
    let mut out = vec!["read"];
    for w in words {
        match w {
            FILES_SCOPE => out.extend(["write", "reserve"]),
            w if SCOPES.contains(&w) => out.push(w),
            "admin" => return Err("an outside app can't have the `admin` scope: admin changes are made in SolidCraft itself".into()),
            w => return Err(format!("`{}` isn't a scope; the scopes are {}", w.chars().take(32).collect::<String>(), SCOPES.join(", "))),
        }
    }
    Ok(Some(SCOPES.iter().filter(|s| out.contains(s)).map(|s| s.to_string()).collect()))
}

/// The `scope` a token answer names.
pub fn scope_text(scopes: Option<&[String]>) -> String {
    scopes.map_or_else(|| FILES_SCOPE.to_string(), |s| s.join(" "))
}

/// What each scope lets an app do, in the person's words.
fn scope_words(scope: &str) -> &'static str {
    match scope {
        "read" => "see your files, their versions and who has them open",
        "write" => "save new versions, and move, delete and comment on files",
        "reserve" => "reserve files and release them",
        _ => "",
    }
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
    /// A device-flow approval: its user code (the answer goes there, not to a redirect).
    user_code: Option<String>,
}

/// A device authorization (RFC 8628) waiting for its person, or answered.
struct DeviceAuth {
    /// The device code's SHA-256.
    code: [u8; 32],
    /// Eight letters of [`USER_CODE_LETTERS`], without the dash.
    user_code: String,
    /// The address that started it.
    from: String,
    client: String,
    scopes: Option<Vec<String>>,
    device: String,
    expires: u64,
    /// When the app may ask next, and how long it waits between asks.
    next_poll: u64,
    interval: u64,
    state: DeviceState,
}

enum DeviceState {
    Waiting,
    Approved {
        user: String,
        groups: Vec<String>,
    },
    Denied,
    /// Its tokens were handed out.
    Done,
}

/// Where an approval's answer goes.
#[derive(Debug, PartialEq)]
pub enum Decided {
    /// Back to the app's loopback listener.
    Redirect(String),
    /// A device-flow approval: the page says so, allowed or not.
    Device(bool),
}

/// A device authorization the person approved, handed to the app once.
pub struct DeviceGrant {
    pub user: String,
    pub groups: Vec<String>,
    pub device: String,
    pub client: String,
    pub scopes: Option<Vec<String>>,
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
    devices: Mutex<Vec<DeviceAuth>>,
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
pub fn query_value(s: &str) -> String {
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
    let client = match single(q, "client_id").map_err(page)? {
        Some(c) if c == CLIENT_ID || client_ok(c) => c.to_string(),
        _ => return Err(page("`client_id` is the app's id: 3 to 64 of a-z, 0-9, dot, dash and underscore".into())),
    };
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
    let scopes = scopes_for(&client, get("scope")?).map_err(|m| back("invalid_scope", m))?;
    let device = device_name(get("device_name")?, &client).map_err(|m| back("invalid_request", m))?;
    Ok(Ask {
        redirect: redirect.to_string(),
        state: state.to_string(),
        challenge: challenge.to_string(),
        nonce: nonce.map(str::to_string),
        device,
        client,
        scopes,
    })
}

/// The device's name as asked, or a default naming the app.
fn device_name(asked: Option<&str>, client: &str) -> Result<String, String> {
    let device = match asked.map(str::trim) {
        Some(d) => d.to_string(),
        None if client == CLIENT_ID => DEFAULT_DEVICE.to_string(),
        None => client.to_string(),
    };
    if device.is_empty() || device.chars().count() > 64 || device.chars().any(char::is_control) {
        return Err("`device_name` is 1 to 64 characters".into());
    }
    Ok(device)
}

/// Text made safe inside HTML.
pub fn esc(s: &str) -> String {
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

/// A user code as typed: letters only, upper case.
fn normal_user_code(typed: &str) -> String {
    typed.chars().filter(char::is_ascii_alphabetic).take(16).map(|c| c.to_ascii_uppercase()).collect()
}

/// A user code as shown: `BCDF-GHJK`.
fn show_user_code(letters: &str) -> String {
    let (a, b) = letters.split_at(letters.len().min(4));
    format!("{a}-{b}")
}

/// The page where a person types a device's user code (`GET /oauth/device`), with `note` above it.
/// The code is posted, never put in an address, where history, logs and `Referer` would keep it.
pub fn device_entry_page(status: u16, note: &str) -> Response {
    let body = format!(
        "{note}<p>Type the code the app is showing you.</p>\
         <form method=\"post\" action=\"/oauth/device\"><label>Code <input name=\"user_code\" autocomplete=\"off\" \
         autocapitalize=\"characters\" spellcheck=\"false\" maxlength=\"16\" required autofocus></label> \
         <button type=\"submit\">Continue</button></form>"
    );
    page(status, "Sign in an app", &body)
}

/// Eight letters of [`USER_CODE_LETTERS`], each equally likely: a byte at or past the largest
/// multiple of 20 is drawn again rather than folded onto the first letters.
fn user_code(random: &dyn Fn() -> Result<String, HttpError>) -> Result<String, HttpError> {
    let fair = 256 - 256 % USER_CODE_LETTERS.len();
    let mut letters = String::new();
    // Each token gives 32 bytes, and fewer than one in ten is drawn again: four tokens are plenty.
    for _ in 0..4 {
        let token = random()?;
        let bytes = token.as_bytes().chunks(2).filter_map(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        for b in bytes.map(usize::from).filter(|b| *b < fair) {
            if let Some(&c) = USER_CODE_LETTERS.get(b % USER_CODE_LETTERS.len()) {
                letters.push(char::from(c));
            }
            if letters.len() == 8 {
                return Ok(letters);
            }
        }
    }
    Err(HttpError::new(500, "no random numbers"))
}

fn port_of(redirect: &str) -> &str {
    redirect.split(']').next_back().and_then(|r| r.rsplit_once(':')).map_or("", |(_, p)| p.split('/').next().unwrap_or(""))
}

impl OAuth {
    /// Note `ask` for `who` and answer the page that asks them to approve it. `app_name` is the
    /// name an admin gave the app (`None`: they haven't reviewed it).
    pub fn approval_page(&self, who: &Identity, name: Option<&str>, ask: Ask, app_name: Option<&str>) -> Result<Response, HttpError> {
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
        let from =
            format!("It answered from this computer, port {}. Allow it only if you just started signing in from it.", esc(port_of(&ask.redirect)));
        self.consent(who, name, ask, app_name, None, &from, &form_action)
    }

    /// The approval page for a device authorization whose user code `user_code` the person typed.
    pub fn device_approval_page(
        &self,
        who: &Identity,
        name: Option<&str>,
        user_code: &str,
        app_name: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Response, HttpError> {
        let t = now();
        let wanted = normal_user_code(user_code);
        let ask = {
            let mut devices = self.devices.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
            devices.retain(|d| d.expires + DEVICE_SECS > t);
            let d = devices
                .iter()
                .find(|d| d.expires > t && matches!(d.state, DeviceState::Waiting) && same(&digest(&d.user_code), &digest(&wanted)))
                .ok_or_else(|| HttpError::new(400, "that code isn't right, or it expired; check it on the other device").with_code("bad_code"))?;
            Ask {
                redirect: String::new(),
                state: String::new(),
                challenge: String::new(),
                nonce: None,
                device: d.device.clone(),
                client: d.client.clone(),
                scopes: d.scopes.clone(),
            }
        };
        let app = app_name(&ask.client);
        let from = format!(
            "It's signing in on another device that showed the code <strong>{}</strong>. Allow it only if you see that code there.",
            esc(&show_user_code(&wanted))
        );
        self.consent(who, name, ask, app.as_deref(), Some(wanted), &from, "'self'")
    }

    #[allow(clippy::too_many_arguments)]
    fn consent(
        &self,
        who: &Identity,
        name: Option<&str>,
        ask: Ask,
        app_name: Option<&str>,
        user_code: Option<String>,
        from: &str,
        form_action: &str,
    ) -> Result<Response, HttpError> {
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
        let (app, what, reviewed) = if ask.client == CLIENT_ID {
            ("SolidCraft".to_string(), "your files, teams and comments, as you".to_string(), String::new())
        } else {
            let app = match app_name {
                Some(n) => format!("{} (<code>{}</code>)", esc(n), esc(&ask.client)),
                None => format!("The app <code>{}</code>", esc(&ask.client)),
            };
            let can: Vec<String> = ask.scopes.iter().flatten().map(|s| format!("<li>{}</li>", scope_words(s))).collect();
            let what = format!("to do this as you, and only what you may do yourself:</p><ul>{}</ul><p>", can.join(""));
            let reviewed = if app_name.is_none() { "<p>Your server's admins haven't reviewed this app.</p>" } else { "" };
            (app, what, reviewed.to_string())
        };
        let body = format!(
            "<p>{app} on <strong>{device}</strong> wants to use your account <strong>{account}</strong> on this server: {what}</p>\
             {reviewed}<p>{from}</p>\
             <form method=\"post\" action=\"/oauth/authorize\"><input type=\"hidden\" name=\"request\" value=\"{id}\">\
             <button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\
             <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button></form>\
             <p>You can sign this device out later under Tokens and devices.</p>",
            device = esc(&ask.device),
        );
        pending.push(Pending { id, user: who.id.clone(), groups: who.groups.clone(), ask, expires: t + CODE_SECS, user_code });
        Ok(page_with_form_action(200, "Sign in an app", &body, form_action))
    }

    /// The approval page's answer: where the browser goes back to the app, or, for a device
    /// authorization, that it was answered.
    pub fn decide(&self, who: &Identity, request: &str, allow: bool) -> Result<Decided, HttpError> {
        let t = now();
        let gone = || HttpError::new(400, "this sign-in expired or was already answered; start again from the app").with_code("bad_request");
        let p = {
            let mut pending = self.pending.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
            pending.retain(|p| p.expires > t);
            // Only the person it was shown to answers it.
            let i = pending.iter().position(|p| same(&digest(&p.id), &digest(request)) && p.user == who.id).ok_or_else(gone)?;
            pending.remove(i)
        };
        if let Some(code) = &p.user_code {
            let mut devices = self.devices.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
            let d = devices.iter_mut().find(|d| d.expires > t && matches!(d.state, DeviceState::Waiting) && d.user_code == *code).ok_or_else(gone)?;
            d.state = if allow { DeviceState::Approved { user: p.user, groups: p.groups } } else { DeviceState::Denied };
            return Ok(Decided::Device(allow));
        }
        if !allow {
            return Ok(Decided::Redirect(back_to_app(&p.ask.redirect, &[("error", "access_denied"), ("state", &p.ask.state)])));
        }
        let code = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers"))?;
        let mut codes = self.codes.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
        codes.retain(|c| c.expires > t);
        if codes.len() >= MAX_PENDING {
            return Err(HttpError::new(429, "too many sign-ins at once; try again in two minutes").with_code("rate_limited"));
        }
        let to = back_to_app(&p.ask.redirect, &[("code", &code), ("state", &p.ask.state)]);
        codes.push(Code { digest: digest(&code), user: p.user, groups: p.groups, ask: p.ask, expires: t + CODE_SECS, used: None, replayed: false });
        Ok(Decided::Redirect(to))
    }

    /// `POST /oauth/device_authorization` from address `from`: a new device authorization for
    /// `client` with `scopes`. Answers the device code (for the app) and the user code (for the person).
    pub fn start_device(&self, from: &str, client: &str, scopes: Option<Vec<String>>, device: String) -> Result<(String, String), HttpError> {
        let random = || solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers"));
        let device_code = random()?;
        let letters = user_code(&random)?;
        let t = now();
        let mut devices = self.devices.lock().map_err(|_| HttpError::new(500, "the sign-in table is broken"))?;
        devices.retain(|d| d.expires + DEVICE_SECS > t);
        if devices.iter().filter(|d| d.from == from && d.expires > t).count() >= MAX_DEVICES_PER_ADDRESS {
            return Err(HttpError::new(429, "too many sign-ins waiting from this address; finish one or wait ten minutes").with_code("rate_limited"));
        }
        if devices.len() >= MAX_PENDING {
            return Err(HttpError::new(429, "too many sign-ins at once; try again in a few minutes").with_code("rate_limited"));
        }
        // Two waiting codes alike would let one person's approval reach the other's app.
        if devices.iter().any(|d| d.user_code == letters && d.expires > t) {
            return Err(HttpError::new(503, "try again").with_code("unavailable"));
        }
        devices.push(DeviceAuth {
            code: digest(&device_code),
            user_code: letters.clone(),
            from: from.to_string(),
            client: client.to_string(),
            scopes,
            device,
            expires: t + DEVICE_SECS,
            next_poll: t,
            interval: DEVICE_INTERVAL,
            state: DeviceState::Waiting,
        });
        Ok((device_code, show_user_code(&letters)))
    }

    /// The app's poll with its device code: the approval once, or the RFC 8628 §3.5 error word.
    pub fn poll_device(&self, device_code: &str, client: &str) -> Result<DeviceGrant, &'static str> {
        let t = now();
        let mut devices = self.devices.lock().map_err(|_| "invalid_grant")?;
        let given = digest(device_code);
        let i = devices.iter().position(|d| same(&d.code, &given)).ok_or("invalid_grant")?;
        let d = devices.get_mut(i).ok_or("invalid_grant")?;
        if d.client != client {
            return Err("invalid_client");
        }
        if t >= d.expires {
            return Err("expired_token");
        }
        if t < d.next_poll {
            d.interval += 5;
            d.next_poll = t + d.interval;
            return Err("slow_down");
        }
        d.next_poll = t + d.interval;
        match std::mem::replace(&mut d.state, DeviceState::Done) {
            DeviceState::Waiting => {
                d.state = DeviceState::Waiting;
                Err("authorization_pending")
            }
            DeviceState::Denied => Err("access_denied"),
            DeviceState::Done => Err("invalid_grant"),
            DeviceState::Approved { user, groups } => {
                Ok(DeviceGrant { user, groups, device: d.device.clone(), client: d.client.clone(), scopes: d.scopes.clone() })
            }
        }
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
        if client != CLIENT_ID && !client_ok(client) {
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
        // A code is the app's that asked for it.
        if c.ask.client != client {
            return Err(Redeem::Grant);
        }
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
        Ok(Redeemed {
            user: c.user.clone(),
            groups: c.groups.clone(),
            device: c.ask.device.clone(),
            nonce: c.ask.nonce.clone(),
            client: c.ask.client.clone(),
            scopes: c.ask.scopes.clone(),
            code: given,
        })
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
    pub client: String,
    pub scopes: Option<Vec<String>>,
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
        "device_authorization_endpoint": format!("{issuer}/oauth/device_authorization"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token", DEVICE_GRANT],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["read", "write", "reserve", FILES_SCOPE],
        "client_id": CLIENT_ID,
    })
}

/// The tokens answer.
pub fn issued(access: &str, refresh: &str, device: &str, user: &str, nonce: Option<&str>, scopes: Option<&[String]>) -> Value {
    let mut v = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": super::auth::ACCESS_SECS,
        "refresh_token": refresh,
        "scope": scope_text(scopes),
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
            let response = OAuth::default().approval_page(&who, None, request, None).unwrap();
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
        assert!(matches!(with("client_id", "Other"), Err(AskError::Page(_))));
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
            client: CLIENT_ID.into(),
            scopes: None,
        };
        o.approval_page(&who, None, a, None).unwrap();
        let id = o.pending.lock().unwrap()[0].id.clone();
        let bob = Identity { id: "bob".into(), ..who.clone() };
        assert!(o.decide(&bob, &id, true).is_err(), "someone else can't answer it");
        let Decided::Redirect(to) = o.decide(&who, &id, true).unwrap() else { panic!("a redirect") };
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
        let ask = Ask {
            redirect: "http://127.0.0.1:5000/cb".into(),
            state: "0123456789abcdef".into(),
            challenge,
            nonce: None,
            device: "d".into(),
            client: CLIENT_ID.into(),
            scopes: None,
        };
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
    fn scopes_only_take_away_and_the_desktop_keeps_everything() {
        assert_eq!(scopes_for(CLIENT_ID, None), Ok(None));
        assert_eq!(scopes_for(CLIENT_ID, Some("files")), Ok(None));
        let v = |s: &[&str]| Ok(Some(s.iter().map(|x| x.to_string()).collect::<Vec<_>>()));
        assert_eq!(scopes_for("org.example.cad-sync", None), v(&["read"]));
        assert_eq!(scopes_for("org.example.cad-sync", Some("reserve write")), v(&["read", "write", "reserve"]));
        assert_eq!(scopes_for("org.example.cad-sync", Some("files")), v(&["read", "write", "reserve"]));
        assert!(scopes_for("org.example.cad-sync", Some("files admin")).is_err(), "an outside app got `admin`");
        assert!(scopes_for("org.example.cad-sync", Some("admin")).is_err());
        assert!(scopes_for("org.example.cad-sync", Some("read everything")).is_err());
        for good in ["org.example.cad-sync", "abc", "a_b.c-d"] {
            assert!(client_ok(good), "{good}");
        }
        for bad in ["ab", "Org.example", "-abc", "a b", "a/b", &"a".repeat(65)] {
            assert!(!client_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_device_code_works_once_after_its_person_approves() {
        let o = OAuth::default();
        let who = Identity { id: "ann".into(), email: None, source: super::super::auth::Source::Proxy, groups: vec![] };
        let app = "org.example.cad-sync";
        let (device_code, user_code) = o.start_device("192.0.2.1", app, Some(vec!["read".into()]), "shop pc".into()).unwrap();
        assert_eq!(user_code.len(), 9);
        assert!(user_code.chars().all(|c| c == '-' || USER_CODE_LETTERS.contains(&(c as u8))));
        assert_eq!(o.poll_device(&device_code, app).err(), Some("authorization_pending"));
        assert_eq!(o.poll_device(&device_code, app).err(), Some("slow_down"), "asked again at once");
        assert_eq!(o.poll_device(&device_code, "org.example.other").err(), Some("invalid_client"));
        assert!(o.device_approval_page(&who, None, "BBBB-BBBB", &|_| None).is_err() || user_code == "BBBB-BBBB");
        // Typed in lower case and without the dash, it's still the code.
        o.device_approval_page(&who, None, &user_code.replace('-', "").to_lowercase(), &|_| None).unwrap();
        let id = o.pending.lock().unwrap()[0].id.clone();
        assert_eq!(o.decide(&who, &id, true).unwrap(), Decided::Device(true));
        o.devices.lock().unwrap()[0].next_poll = 0;
        let g = o.poll_device(&device_code, app).unwrap();
        assert_eq!((g.user.as_str(), g.client.as_str(), g.scopes), ("ann", app, Some(vec!["read".to_string()])));
        o.devices.lock().unwrap()[0].next_poll = 0;
        assert_eq!(o.poll_device(&device_code, app).err(), Some("invalid_grant"), "handed out once");
    }

    #[test]
    fn device_sign_ins_are_capped_per_address_and_codes_are_fair() {
        let o = OAuth::default();
        let app = "org.example.cad-sync";
        for _ in 0..MAX_DEVICES_PER_ADDRESS {
            o.start_device("192.0.2.1", app, None, "pc".into()).unwrap();
        }
        let flood = o.start_device("192.0.2.1", app, None, "pc".into());
        assert_eq!(flood.map_err(|e| e.status).err(), Some(429), "one address filled the table");
        o.start_device("192.0.2.2", app, None, "pc".into()).unwrap();
        // 0xf0 (240) is past the last multiple of 20: drawn again, never folded onto `B`.
        let tokens = std::cell::RefCell::new(vec!["13".repeat(32), "f0".repeat(32)]);
        let random = || tokens.borrow_mut().pop().ok_or_else(|| HttpError::new(500, "none"));
        assert_eq!(user_code(&random).unwrap(), "ZZZZZZZZ");
    }

    #[test]
    fn a_code_belongs_to_the_app_that_asked() {
        let o = OAuth::default();
        let who = Identity { id: "ann".into(), email: None, source: super::super::auth::Source::Proxy, groups: vec![] };
        let a = Ask {
            redirect: "http://127.0.0.1:5000/cb".into(),
            state: "0123456789abcdef".into(),
            challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
            nonce: None,
            device: "laptop".into(),
            client: "org.example.cad-sync".into(),
            scopes: Some(vec!["read".into()]),
        };
        o.approval_page(&who, None, a, None).unwrap();
        let id = o.pending.lock().unwrap()[0].id.clone();
        let Decided::Redirect(to) = o.decide(&who, &id, true).unwrap() else { panic!("a redirect") };
        let code = to.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let form = |client: &str| {
            q(&[
                ("code", &code),
                ("redirect_uri", "http://127.0.0.1:5000/cb"),
                ("client_id", client),
                ("code_verifier", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            ])
        };
        assert_eq!(o.redeem(&form(CLIENT_ID)).err(), Some(Redeem::Grant));
        let r = o.redeem(&form("org.example.cad-sync")).unwrap();
        assert_eq!(r.scopes, Some(vec!["read".to_string()]));
    }

    #[test]
    fn page_text_is_escaped() {
        assert_eq!(esc("<b a=\"x\">&'"), "&lt;b a=&quot;x&quot;&gt;&amp;&#39;");
    }
}
