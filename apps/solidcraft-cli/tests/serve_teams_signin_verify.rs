//! Desktop sign-in (docs/teams-api.md, Phase 3a) against someone trying to steal or misuse it.
//! Kept apart from the happy-path tests so it reads as one checklist:
//! - a code only ever goes to a loopback IP literal, and a bad client or redirect is a page, never a redirect;
//! - PKCE is S256 or nothing, and a code is bound to its redirect, client and verifier;
//! - a code works once, and a replay ends the device the first use made;
//! - a reused refresh token ends the device, and revoke ends all of it without saying if it knew the token;
//! - the approval form needs the Origin rule, the same person and a browser sign-in (not a device token);
//! - one person's device reaches nothing of another's and can't make tokens or use admin tools;
//! - no token, code or verifier is stored in the clear or written to the log;
//! - a request naming another account (`X-SolidCraft-Subject`) is 409 and changes nothing.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::serve_teams_verify::{Fixture, PROXY_SECRET, Reply, enc, fresh_addr, request};

const CLIENT: &str = "solidcraft-native";
const REDIRECT: &str = "http://127.0.0.1:49152/oauth/callback";

fn b64url(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// A verifier (43+ characters of the allowed set) and its S256 challenge.
fn pkce(seed: &str) -> (String, String) {
    let verifier = format!("v-{}", hex(&Sha256::digest(seed.as_bytes())));
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge.len(), 43);
    (verifier, challenge)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A query string from pairs, every value percent-encoded.
fn query(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&")
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One parameter of a URL's query (the first with that name), decoded.
fn param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?')?.1.split('#').next().unwrap_or("");
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| decode(v)))
}

/// Proxy sign-in headers for `who`, plus `extra`.
fn signed_in<'a>(who: &'a str, origin: &'a str, extra: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", who), ("Origin", origin)];
    h.extend_from_slice(extra);
    h
}

struct Flow<'a> {
    f: &'a Fixture,
    origin: String,
}

impl<'a> Flow<'a> {
    fn new(f: &'a Fixture) -> Flow<'a> {
        Flow { f, origin: format!("http://{}", f.s.addr) }
    }

    fn email(who: &str) -> String {
        format!("{who}@example.com")
    }

    /// `GET /oauth/authorize` with exactly `pairs`, as `who` (None: not signed in).
    fn authorize_raw(&self, who: Option<&str>, pairs: &[(&str, &str)]) -> Reply {
        let path = format!("/oauth/authorize?{}", query(pairs));
        match who {
            Some(w) => {
                let email = Self::email(w);
                request(&self.f.s.addr, "GET", &path, &signed_in(&email, &self.origin, &[]), b"")
            }
            None => request(&self.f.s.addr, "GET", &path, &[], b""),
        }
    }

    fn authorize(&self, who: &str, redirect: &str, state: &str, challenge: &str, extra: &[(&str, &str)]) -> Reply {
        let mut pairs = vec![
            ("response_type", "code"),
            ("client_id", CLIENT),
            ("redirect_uri", redirect),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ];
        pairs.extend_from_slice(extra);
        self.authorize_raw(Some(who), &pairs)
    }

    /// The approval page's one-use request id.
    fn request_id(page: &Reply) -> String {
        let html = page.text();
        let tag_start = html.find("name=\"request\"").unwrap_or_else(|| panic!("no request field: {} {html}", page.status));
        let open = html[..tag_start].rfind('<').unwrap();
        let close = tag_start + html[tag_start..].find('>').unwrap();
        let tag = &html[open..close];
        let v = tag.split("value=\"").nth(1).unwrap_or_else(|| panic!("no value in {tag}"));
        v[..v.find('"').unwrap()].to_string()
    }

    /// `POST /oauth/authorize` as `who`, with `origin` as the Origin header when given.
    fn decide(&self, who: &str, request_id: &str, decision: &str, origin: Option<&str>) -> Reply {
        let body = query(&[("request", request_id), ("decision", decision)]);
        let email = Self::email(who);
        let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email.as_str())];
        if let Some(o) = origin {
            h.push(("Origin", o));
        }
        h.push(("Content-Type", "application/x-www-form-urlencoded"));
        request(&self.f.s.addr, "POST", "/oauth/authorize", &h, body.as_bytes())
    }

    /// Authorize and allow as `who`: the code (and the full Location).
    fn code(&self, who: &str, redirect: &str, challenge: &str, extra: &[(&str, &str)]) -> (String, String) {
        let state = "state-0123456789abcdef";
        let page = self.authorize(who, redirect, state, challenge, extra);
        assert_eq!(page.status, 200, "authorize page: {}", page.text());
        let allowed = self.decide(who, &Self::request_id(&page), "allow", Some(&self.origin.clone()));
        assert_eq!(allowed.status, 303, "allow: {} {}", allowed.head, allowed.text());
        let to = allowed.header("Location").unwrap();
        assert!(to.starts_with(&format!("{redirect}?")), "allow went to {to}");
        assert_eq!(param(&to, "state").as_deref(), Some(state), "{to}");
        (param(&to, "code").unwrap_or_else(|| panic!("no code in {to}")), to)
    }

    /// A form POST to `/oauth/token` or `/oauth/revoke` from a fresh client address, no sign-in.
    fn form(&self, path: &str, pairs: &[(&str, &str)]) -> Reply {
        self.form_from(&fresh_addr(), path, pairs)
    }

    fn form_from(&self, from: &str, path: &str, pairs: &[(&str, &str)]) -> Reply {
        let body = query(pairs);
        let h = [("Content-Type", "application/x-www-form-urlencoded"), ("X-Forwarded-For", from)];
        request(&self.f.s.addr, "POST", path, &h, body.as_bytes())
    }

    fn exchange(&self, code: &str, redirect: &str, verifier: &str) -> Reply {
        self.form(
            "/oauth/token",
            &[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect), ("client_id", CLIENT), ("code_verifier", verifier)],
        )
    }

    fn refresh(&self, token: &str) -> Reply {
        self.form("/oauth/token", &[("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", CLIENT)])
    }

    /// The full sign-in as `who`: the token answer.
    fn sign_in(&self, who: &str, extra: &[(&str, &str)]) -> Value {
        let (verifier, challenge) = pkce(&format!("{who}-{}", fresh_addr()));
        let (code, _) = self.code(who, REDIRECT, &challenge, extra);
        let t = self.exchange(&code, REDIRECT, &verifier);
        assert_eq!(t.status, 200, "exchange: {}", t.text());
        t.json()
    }

    fn bearer(&self, access: &str, method: &str, path: &str, body: &[u8]) -> Reply {
        let auth = format!("Bearer {access}");
        let h = [("Authorization", auth.as_str()), ("Content-Type", "application/json")];
        request(&self.f.s.addr, method, path, &h, body)
    }
}

fn grant_error(r: &Reply, status: u16, error: &str, what: &str) {
    assert_eq!((r.status, r.json()["error"].as_str()), (status, Some(error)), "{what}: {} {}", r.status, r.text());
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_else(|| panic!("no {k} in {v}")).to_string()
}

#[test]
fn discovery_names_only_this_origin_and_s256() {
    let f = Fixture::new("p3a-discovery");
    let r = request(&f.s.addr, "GET", "/.well-known/oauth-authorization-server", &[], b"");
    assert_eq!(r.status, 200, "{}", r.text());
    let m = r.json();
    let origin = format!("http://{}", f.s.addr);
    assert_eq!(m["issuer"], origin.as_str());
    for k in ["authorization_endpoint", "token_endpoint", "revocation_endpoint"] {
        assert!(s(&m, k).starts_with(&format!("{origin}/")), "{k} is off this origin: {m}");
    }
    assert_eq!(m["code_challenge_methods_supported"], json!(["S256"]), "{m}");
    assert_eq!(m["token_endpoint_auth_methods_supported"], json!(["none"]), "{m}");
    // A non-loopback Host is never answered with an http:// issuer.
    let r = request(&f.s.addr, "GET", "/.well-known/oauth-authorization-server", &[("Host", "cad.example.com")], b"");
    if r.status == 200 {
        assert!(!r.text().contains("http://cad.example.com"), "plain-http issuer for a real host: {}", r.text());
    }
}

#[test]
fn sign_in_works_end_to_end_and_no_secret_is_kept_or_logged() {
    let f = Fixture::new("p3a-e2e");
    let flow = Flow::new(&f);
    let (verifier, challenge) = pkce("e2e");
    let (code, _) = flow.code("ann", REDIRECT, &challenge, &[("nonce", "nonce-123"), ("device_name", "Ann's laptop")]);
    let t = flow.exchange(&code, REDIRECT, &verifier);
    assert_eq!(t.status, 200, "{}", t.text());
    assert!(t.header("Cache-Control").unwrap_or_default().contains("no-store"), "{}", t.head);
    let tok = t.json();
    assert_eq!((tok["token_type"].as_str(), tok["user"].as_str(), tok["nonce"].as_str()), (Some("Bearer"), Some("ann"), Some("nonce-123")), "{tok}");
    let (access, refresh) = (s(&tok, "access_token"), s(&tok, "refresh_token"));
    assert!(tok["expires_in"].as_u64().is_some_and(|e| e > 0 && e <= 300), "{tok}");

    let me = flow.bearer(&access, "GET", "/api/v1/me", b"");
    assert_eq!((me.status, me.json()["id"].as_str()), (200, Some("ann")), "{}", me.text());

    let r = flow.refresh(&refresh);
    assert_eq!(r.status, 200, "{}", r.text());
    let r = r.json();
    assert!(r.get("nonce").is_none() || r["nonce"].is_null(), "nonce on a refresh: {r}");
    let (access2, refresh2) = (s(&r, "access_token"), s(&r, "refresh_token"));
    assert_ne!(refresh2, refresh, "the refresh token didn't rotate");
    assert_eq!(flow.bearer(&access2, "GET", "/api/v1/me", b"").status, 200);

    // Listed as a device, with its name, and nothing secret in the list.
    let list = f.call("ann", "GET", "/api/v1/tokens", Value::Null);
    assert_eq!(list.status, 200, "{}", list.text());
    let listed = list.json();
    let dev: Vec<&Value> = listed["tokens"].as_array().unwrap().iter().filter(|t| t["kind"] == "device").collect();
    assert_eq!(dev.len(), 1, "{}", list.text());
    assert_eq!(dev[0]["name"], "Ann's laptop");
    for secret in [&access, &refresh, &access2, &refresh2, &code, &verifier] {
        assert!(!list.text().contains(secret.as_str()), "the token list shows a secret");
    }

    // Nothing in the state folder holds a token, the code or the verifier in the clear.
    let mut files = vec![f.dir.0.join("state")];
    while let Some(p) = files.pop() {
        if p.is_dir() {
            files.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
        } else if let Ok(bytes) = std::fs::read(&p) {
            let text = String::from_utf8_lossy(&bytes);
            for secret in [&access, &refresh, &access2, &refresh2, &code, &verifier] {
                assert!(!text.contains(secret.as_str()), "{} holds a secret in the clear", p.display());
            }
        }
    }

    // Revoke ends the whole device: both tokens, at once.
    let rv = flow.form("/oauth/revoke", &[("token", &access2)]);
    assert_eq!((rv.status, rv.body.len()), (200, 0), "{}", rv.text());
    assert_eq!(flow.bearer(&access2, "GET", "/api/v1/me", b"").status, 401);
    grant_error(&flow.refresh(&refresh2), 400, "invalid_grant", "refresh after revoke");

    let log = f.s.stderr.lock().unwrap().clone();
    for secret in [&access, &refresh, &access2, &refresh2, &code, &verifier] {
        assert!(!log.contains(secret.as_str()), "serve logged a secret:\n{log}");
    }
}

#[test]
fn a_redirect_that_isnt_a_loopback_literal_is_an_error_page() {
    let f = Fixture::new("p3a-redirect");
    let flow = Flow::new(&f);
    let (_, challenge) = pkce("redirect");
    let bad = [
        "",
        "http://localhost:49152/cb",
        "http://LOCALHOST:49152/cb",
        "http://127.0.0.2:49152/cb",
        "http://127.1:49152/cb",
        "http://2130706433:49152/cb",
        "http://0x7f000001:49152/cb",
        "http://0177.0.0.1:49152/cb",
        "http://127.0.0.1.evil.example:49152/cb",
        "http://evil.example/cb",
        "http://evil.example:49152/cb",
        "https://127.0.0.1:49152/cb",
        "http://user@127.0.0.1:49152/cb",
        "http://user:pw@127.0.0.1:49152/cb",
        "http://127.0.0.1:49152@evil.example/cb",
        "http://127.0.0.1@evil.example:49152/cb",
        "http://127.0.0.1:49152\\@evil.example/cb",
        "http://127.0.0.1:49152/cb#frag",
        "http://127.0.0.1:49152/cb?next=http://evil.example",
        "http://127.0.0.1:0/cb",
        "http://127.0.0.1:65536/cb",
        "http://127.0.0.1:-1/cb",
        "http://127.0.0.1:49152x/cb",
        "http://[::ffff:127.0.0.1]:49152/cb",
        "http://[::1%25lo]:49152/cb",
        "http:/127.0.0.1:49152/cb",
        "//127.0.0.1:49152/cb",
        "http:\\\\127.0.0.1:49152\\cb",
        "javascript:alert(1)//127.0.0.1:49152/cb",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "http://127.0.0.1:49152/cb\r\nSet-Cookie: a=b",
        " http://127.0.0.1:49152/cb",
        "http://127.0.0.1:49152/c b",
    ];
    let pairs_for = |redirect: &str| {
        vec![
            ("response_type", "code".to_string()),
            ("client_id", CLIENT.to_string()),
            ("redirect_uri", redirect.to_string()),
            ("state", "state-0123456789abcdef".to_string()),
            ("code_challenge", challenge.clone()),
            ("code_challenge_method", "S256".to_string()),
        ]
    };
    for redirect in bad {
        let pairs = pairs_for(redirect);
        let pairs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let r = flow.authorize_raw(Some("ann"), &pairs);
        assert!((400..500).contains(&r.status), "{redirect:?}: wanted an error page, got {} {}", r.status, r.head);
        assert!(r.header("Location").is_none(), "{redirect:?} redirected: {}", r.head);
        assert!(!r.text().contains("name=\"request\""), "{redirect:?} got an approval form");
    }
    // The same redirect twice, one good and one bad: no redirect to either.
    let r = flow.authorize_raw(
        Some("ann"),
        &[
            ("response_type", "code"),
            ("client_id", CLIENT),
            ("redirect_uri", REDIRECT),
            ("redirect_uri", "http://evil.example/cb"),
            ("state", "state-0123456789abcdef"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ],
    );
    assert!(r.header("Location").is_none_or(|l| !l.contains("evil")), "repeated redirect_uri: {}", r.head);
    assert!(!r.text().contains("name=\"request\""), "repeated redirect_uri got an approval form");
    // Another client, or none: a page, never a redirect.
    for client in ["", "solidcraft", "solidcraft-native ", "SOLIDCRAFT-NATIVE", "evil"] {
        let r = flow.authorize_raw(
            Some("ann"),
            &[
                ("response_type", "code"),
                ("client_id", client),
                ("redirect_uri", REDIRECT),
                ("state", "state-0123456789abcdef"),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ],
        );
        assert!((400..500).contains(&r.status) && r.header("Location").is_none(), "client {client:?}: {} {}", r.status, r.head);
    }
    // Both loopback literals are accepted, on any port.
    for good in ["http://127.0.0.1:1/cb", "http://127.0.0.1:65535/a/b", "http://[::1]:49152/oauth/callback"] {
        let r = flow.authorize("ann", good, "state-0123456789abcdef", &challenge, &[]);
        assert_eq!(r.status, 200, "{good}: {} {}", r.status, r.text());
    }
}

#[test]
fn the_approval_page_is_locked_down_and_escapes_what_it_shows() {
    let f = Fixture::new("p3a-page");
    let flow = Flow::new(&f);
    let (_, challenge) = pkce("page");
    let evil = "<script>alert(1)</script>\"><img src=x onerror=alert(2)>";
    let r = flow.authorize("ann", REDIRECT, "state-0123456789abcdef", &challenge, &[("device_name", "dev<b>x</b>")]);
    // A device name with markup may be refused; if it's shown, it's escaped.
    if r.status == 200 {
        assert!(!r.text().contains("<b>x</b>"), "the device name was rendered as markup");
    }
    let r = flow.authorize("ann", REDIRECT, &format!("state-{}", enc(evil)), &challenge, &[]);
    if r.status == 200 {
        assert!(!r.text().contains("<script>alert(1)"), "the state was rendered as markup");
    }
    let r = flow.authorize("ann", REDIRECT, "state-0123456789abcdef", &challenge, &[]);
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.header("X-Frame-Options").as_deref(), Some("DENY"), "{}", r.head);
    let csp = r.header("Content-Security-Policy").unwrap_or_default();
    assert!(csp.contains("frame-ancestors 'none'") && csp.contains("default-src 'none'") && csp.contains("form-action 'self'"), "CSP: {csp}");
    assert!(r.header("Cache-Control").unwrap_or_default().contains("no-store"), "{}", r.head);
    assert!(r.header("Content-Type").unwrap_or_default().starts_with("text/html"), "{}", r.head);
}

#[test]
fn authorize_needs_a_browser_sign_in_of_an_active_person() {
    let f = Fixture::new("p3a-signin");
    let flow = Flow::new(&f);
    let (_, challenge) = pkce("signin");
    let pairs = [
        ("response_type", "code"),
        ("client_id", CLIENT),
        ("redirect_uri", REDIRECT),
        ("state", "state-0123456789abcdef"),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ];
    let path = format!("/oauth/authorize?{}", query(&pairs));
    let no_form = |r: &Reply, what: &str| {
        assert!(r.status >= 400, "{what}: {} {}", r.status, r.text());
        assert!(r.header("Location").is_none_or(|l| !l.contains("code=")), "{what}: {}", r.head);
        assert!(!r.text().contains("name=\"request\""), "{what} got an approval form");
    };
    no_form(&request(&f.s.addr, "GET", &path, &[], b""), "no sign-in");
    no_form(&request(&f.s.addr, "GET", &path, &[("X-Forwarded-Email", "ann@example.com")], b""), "no proxy secret");
    no_form(&request(&f.s.addr, "GET", &path, &[("X-Serve-Proxy-Secret", "wrong"), ("X-Forwarded-Email", "ann@example.com")], b""), "wrong secret");
    // A device token is not a browser sign-in: it can't approve another device for itself.
    let tok = flow.sign_in("ann", &[]);
    let access = s(&tok, "access_token");
    let auth = format!("Bearer {access}");
    no_form(&request(&f.s.addr, "GET", &path, &[("Authorization", auth.as_str())], b""), "a device's bearer token");
    let page = flow.authorize("ann", REDIRECT, "state-0123456789abcdef", &challenge, &[]);
    let id = Flow::request_id(&page);
    let body = query(&[("request", &id), ("decision", "allow")]);
    let origin = flow.origin.clone();
    let r = request(
        &f.s.addr,
        "POST",
        "/oauth/authorize",
        &[("Authorization", auth.as_str()), ("Origin", origin.as_str()), ("Content-Type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    );
    assert!(r.status >= 400 && r.header("Location").is_none_or(|l| !l.contains("code=")), "a device approved a device: {} {}", r.status, r.head);
    // A disabled person gets no page.
    f.ok(&f.call("boss", "POST", "/api/v1/admin/users/wkr:disable", json!({})), "disable wkr");
    no_form(&flow.authorize_raw(Some("wkr"), &pairs), "disabled");
}

#[test]
fn the_approval_form_needs_origin_the_same_person_and_works_once() {
    let f = Fixture::new("p3a-form");
    let flow = Flow::new(&f);
    let (_, challenge) = pkce("form");
    let state = "state-0123456789abcdef";
    let page = flow.authorize("ann", REDIRECT, state, &challenge, &[]);
    let id = Flow::request_id(&page);
    let no_code = |r: &Reply, what: &str| {
        assert!(r.status >= 400, "{what}: {} {}", r.status, r.head);
        assert!(r.header("Location").is_none_or(|l| !l.contains("code=")), "{what}: {}", r.head);
    };
    no_code(&flow.decide("ann", &id, "allow", None), "no Origin");
    no_code(&flow.decide("ann", &id, "allow", Some("http://evil.example")), "a foreign Origin");
    no_code(&flow.decide("ann", &id, "allow", Some("null")), "Origin null");
    let origin = flow.origin.clone();
    no_code(&flow.decide("wkr", &id, "allow", Some(&origin)), "another person's request");
    no_code(&flow.decide("ann", "0000", "allow", Some(&origin)), "an unknown request");
    no_code(&flow.decide("ann", &id, "yes", Some(&origin)), "a decision that isn't allow or deny");
    // Still good for its owner after all that, once.
    let ok = flow.decide("ann", &id, "allow", Some(&origin));
    assert_eq!(ok.status, 303, "{} {}", ok.head, ok.text());
    no_code(&flow.decide("ann", &id, "allow", Some(&origin)), "the same request again");

    // Deny sends the person back with access_denied and the state, and no code.
    let page = flow.authorize("ann", REDIRECT, state, &challenge, &[]);
    let r = flow.decide("ann", &Flow::request_id(&page), "deny", Some(&origin));
    assert_eq!(r.status, 303, "{}", r.head);
    let to = r.header("Location").unwrap();
    assert!(to.starts_with(&format!("{REDIRECT}?")), "{to}");
    assert_eq!(
        (param(&to, "error").as_deref(), param(&to, "state").as_deref(), param(&to, "code")),
        (Some("access_denied"), Some(state), None),
        "{to}"
    );
}

#[test]
fn pkce_cannot_be_downgraded_or_skipped() {
    let f = Fixture::new("p3a-pkce");
    let flow = Flow::new(&f);
    let (verifier, challenge) = pkce("pkce");
    let state = "state-0123456789abcdef";
    // At authorize: anything but a 43-character S256 challenge is sent back as invalid_request.
    let cases: Vec<(&str, Vec<(&str, String)>)> = vec![
        ("plain", vec![("code_challenge", verifier.clone()), ("code_challenge_method", "plain".into())]),
        ("no method", vec![("code_challenge", challenge.clone())]),
        ("lower-case s256", vec![("code_challenge", challenge.clone()), ("code_challenge_method", "s256".into())]),
        ("no challenge", vec![("code_challenge_method", "S256".into())]),
        ("42 characters", vec![("code_challenge", challenge[..42].to_string()), ("code_challenge_method", "S256".into())]),
        ("44 characters", vec![("code_challenge", format!("{challenge}A")), ("code_challenge_method", "S256".into())]),
        ("standard base64", vec![("code_challenge", format!("{}+/", &challenge[..41])), ("code_challenge_method", "S256".into())]),
        ("padded", vec![("code_challenge", format!("{}=", &challenge[..42])), ("code_challenge_method", "S256".into())]),
    ];
    for (what, extra) in cases {
        let mut pairs = vec![("response_type", "code"), ("client_id", CLIENT), ("redirect_uri", REDIRECT), ("state", state)];
        pairs.extend(extra.iter().map(|(k, v)| (*k, v.as_str())));
        let r = flow.authorize_raw(Some("ann"), &pairs);
        assert!(!r.text().contains("name=\"request\""), "{what}: got an approval form");
        let to = r.header("Location").unwrap_or_else(|| panic!("{what}: no redirect back: {} {}", r.status, r.text()));
        assert!(to.starts_with(&format!("{REDIRECT}?")), "{what}: {to}");
        assert_eq!(
            (param(&to, "error").as_deref(), param(&to, "state").as_deref(), param(&to, "code")),
            (Some("invalid_request"), Some(state), None),
            "{what}: {to}"
        );
    }
    // A state outside 16 to 256 visible characters is refused too.
    for bad in ["short".to_string(), "x".repeat(257), "has space in it, sixteen+".to_string()] {
        let r = flow.authorize("ann", REDIRECT, &bad, &challenge, &[]);
        assert!(!r.text().contains("name=\"request\""), "state {bad:?}: got an approval form");
    }

    // At the exchange: the verifier must be there, the right shape, and hash to the challenge.
    let (code, _) = flow.code("ann", REDIRECT, &challenge, &[]);
    let ex = |verifier: Option<&str>| {
        let mut p = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", REDIRECT), ("client_id", CLIENT)];
        if let Some(v) = verifier {
            p.push(("code_verifier", v));
        }
        flow.form("/oauth/token", &p)
    };
    grant_error(&ex(None), 400, "invalid_request", "no verifier");
    grant_error(&ex(Some(&"a".repeat(42))), 400, "invalid_request", "42-character verifier");
    grant_error(&ex(Some(&"a".repeat(129))), 400, "invalid_request", "129-character verifier");
    grant_error(&ex(Some(&format!("{}!", &verifier[..50]))), 400, "invalid_request", "verifier with a bad character");
    grant_error(&ex(Some(&challenge)), 400, "invalid_grant", "the challenge as the verifier (plain)");
    grant_error(&ex(Some(&pkce("other").0)), 400, "invalid_grant", "another verifier");
}

#[test]
fn a_code_is_bound_to_its_redirect_and_client_and_works_once() {
    let f = Fixture::new("p3a-code");
    let flow = Flow::new(&f);
    let (verifier, challenge) = pkce("code");
    let (code, _) = flow.code("ann", REDIRECT, &challenge, &[]);
    for other in ["http://127.0.0.1:49153/oauth/callback", "http://127.0.0.1:49152/oauth/callback/", "http://[::1]:49152/oauth/callback"] {
        grant_error(&flow.exchange(&code, other, &verifier), 400, "invalid_grant", &format!("redirect {other}"));
    }
    let r = flow.form(
        "/oauth/token",
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", REDIRECT), ("client_id", "evil"), ("code_verifier", &verifier)],
    );
    grant_error(&r, 401, "invalid_client", "another client");
    grant_error(&flow.exchange(&code.to_uppercase(), REDIRECT, &verifier), 400, "invalid_grant", "the code in upper case");
    grant_error(&flow.exchange(&format!("{code}0"), REDIRECT, &verifier), 400, "invalid_grant", "a longer code");

    // The real exchange works once; the second use is refused and ends what the first made.
    let first = flow.exchange(&code, REDIRECT, &verifier);
    assert_eq!(first.status, 200, "{}", first.text());
    let first = first.json();
    assert_eq!(flow.bearer(&s(&first, "access_token"), "GET", "/api/v1/me", b"").status, 200);
    grant_error(&flow.exchange(&code, REDIRECT, &verifier), 400, "invalid_grant", "the code again");
    assert_eq!(flow.bearer(&s(&first, "access_token"), "GET", "/api/v1/me", b"").status, 401, "a replayed code left its device working");
    grant_error(&flow.refresh(&s(&first, "refresh_token")), 400, "invalid_grant", "refresh of a replayed code's device");
    let devices = f.call("ann", "GET", "/api/v1/tokens", Value::Null).json();
    assert!(!devices["tokens"].as_array().unwrap().iter().any(|t| t["kind"] == "device"), "a device survived the replay: {devices}");
}

#[test]
fn a_reused_refresh_token_ends_the_device() {
    let f = Fixture::new("p3a-refresh");
    let flow = Flow::new(&f);
    let tok = flow.sign_in("ann", &[]);
    let stolen = s(&tok, "refresh_token");
    // The real app refreshes; the thief then plays the old one.
    let r = flow.refresh(&stolen);
    assert_eq!(r.status, 200, "{}", r.text());
    let good = r.json();
    grant_error(&flow.refresh(&stolen), 400, "invalid_grant", "the old refresh token");
    // Both sides are out: the newest access and refresh tokens are dead too.
    assert_eq!(flow.bearer(&s(&good, "access_token"), "GET", "/api/v1/me", b"").status, 401, "the device kept working after reuse");
    grant_error(&flow.refresh(&s(&good, "refresh_token")), 400, "invalid_grant", "the newest refresh token after reuse");
    // An access token is not a refresh token, and the other way round.
    let tok = flow.sign_in("ann", &[]);
    grant_error(&flow.refresh(&s(&tok, "access_token")), 400, "invalid_grant", "an access token as a refresh token");
    assert_eq!(flow.bearer(&s(&tok, "refresh_token"), "GET", "/api/v1/me", b"").status, 401, "a refresh token used as an access token");
}

#[test]
fn revoke_ends_the_whole_device_and_never_says_if_it_knew_the_token() {
    let f = Fixture::new("p3a-revoke");
    let flow = Flow::new(&f);
    let a = flow.sign_in("ann", &[]);
    let b = flow.sign_in("ann", &[("device_name", "second")]);
    // Revoking with the refresh token ends that device's access token too, and only that device.
    let r = flow.form("/oauth/revoke", &[("token", &s(&a, "refresh_token")), ("token_type_hint", "refresh_token")]);
    assert_eq!((r.status, r.body.len()), (200, 0));
    assert_eq!(flow.bearer(&s(&a, "access_token"), "GET", "/api/v1/me", b"").status, 401);
    assert_eq!(flow.bearer(&s(&b, "access_token"), "GET", "/api/v1/me", b"").status, 200, "revoke ended another device");
    // Unknown, already revoked, empty and absurd tokens all look the same.
    let shape = |r: &Reply| (r.status, r.body.clone());
    let known = shape(&flow.form("/oauth/revoke", &[("token", &s(&b, "access_token"))]));
    for t in [s(&a, "refresh_token"), "scdev_nope".into(), "scdrt_nope".into(), String::new(), "x".repeat(3000)] {
        assert_eq!(shape(&flow.form("/oauth/revoke", &[("token", &t)])), known, "revoke told {t:?} apart");
    }
    // A personal token can't be revoked anonymously through /oauth/revoke.
    let made = f.call("ann", "POST", "/api/v1/tokens", json!({"name": "pat", "admin_tools": false}));
    assert_eq!(made.status, 201, "{}", made.text());
    let pat = s(&made.json(), "token");
    let _ = flow.form("/oauth/revoke", &[("token", &pat)]);
    assert_eq!(flow.bearer(&pat, "GET", "/api/v1/me", b"").status, 200, "/oauth/revoke ended a personal token");
}

#[test]
fn a_device_reaches_only_its_person_and_cannot_escalate() {
    let f = Fixture::new("p3a-isolation");
    let flow = Flow::new(&f);
    f.ok(&f.call("out", "PUT", "/api/v1/files/users/out/mine.sc", json!("out's")), "out's file");
    let ann = flow.sign_in("ann", &[]);
    let out = flow.sign_in("out", &[]);
    let boss = flow.sign_in("boss", &[]);
    let (ann_a, out_a, boss_a) = (s(&ann, "access_token"), s(&out, "access_token"), s(&boss, "access_token"));
    // Reach is the person's, nothing more.
    for path in
        ["/api/v1/files/teams/bravo/hidden-plan.sc", "/api/v1/files/users/out/mine.sc", "/api/v1/files/teams/alpha/priv/../../bravo/hidden-plan.sc"]
    {
        let r = flow.bearer(&ann_a, "GET", path, b"");
        // 400 is `..` refused as a bad path, before reach is looked at.
        assert!(matches!(r.status, 400 | 403 | 404), "ann's device read {path}: {}", r.status);
    }
    assert_eq!(flow.bearer(&out_a, "GET", "/api/v1/files/users/out/mine.sc", b"").status, 200);
    // One person can't see or end another's device.
    let ann_dev = f.call("ann", "GET", "/api/v1/tokens", Value::Null).json()["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["kind"] == "device")
        .map(|t| s(t, "id"))
        .expect("ann's device is listed");
    assert!(!f.call("out", "GET", "/api/v1/tokens", Value::Null).text().contains(&ann_dev), "out sees ann's device");
    let r = f.call("out", "DELETE", &format!("/api/v1/tokens/{ann_dev}"), Value::Null);
    assert!(r.status == 403 || r.status == 404, "out revoked ann's device: {}", r.status);
    assert_eq!(flow.bearer(&ann_a, "GET", "/api/v1/me", b"").status, 200);
    // A device can't make or revoke tokens, or use admin tools, even an admin's.
    let body = json!({"name": "x", "admin_tools": true}).to_string();
    for a in [&ann_a, &boss_a] {
        assert_eq!(flow.bearer(a, "POST", "/api/v1/tokens", body.as_bytes()).status, 403, "a device made a token");
        assert_eq!(flow.bearer(a, "DELETE", &format!("/api/v1/tokens/{ann_dev}"), b"").status, 403, "a device revoked a token");
    }
    for (method, path, body) in [
        ("GET", "/api/v1/admin/users", Value::Null),
        ("POST", "/api/v1/admin/users", json!({"id": "evil", "name": "e", "emails": ["evil@example.com"], "roles": ["admin"]})),
        ("PATCH", "/api/v1/admin/users/ann", json!({"roles": ["admin"]})),
        ("POST", "/api/v1/teams", json!({"id": "evil", "name": "evil"})),
        ("PUT", "/api/v1/teams/alpha/members/out", json!({"role": "manager"})),
    ] {
        let b = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
        assert_eq!(flow.bearer(&boss_a, method, path, &b).status, 403, "an admin's device did {method} {path}");
    }
    // Proxy headers next to a device token don't turn it into someone else.
    let auth = format!("Bearer {ann_a}");
    let r = request(
        &f.s.addr,
        "GET",
        "/api/v1/me",
        &[("Authorization", auth.as_str()), ("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "boss@example.com")],
        b"",
    );
    assert!(r.status != 200 || r.json()["id"] != "boss", "a device token plus proxy headers became boss: {}", r.text());
    // The admin console lists the device, and an admin can end it.
    let listed = f.call("boss", "GET", "/api/v1/admin/users/ann/tokens", Value::Null);
    assert!(listed.text().contains(&ann_dev), "the admin console doesn't list ann's device: {}", listed.text());
    f.ok(&f.call("boss", "DELETE", &format!("/api/v1/admin/tokens/{ann_dev}"), Value::Null), "admin revokes");
    assert_eq!(flow.bearer(&ann_a, "GET", "/api/v1/me", b"").status, 401, "the device worked after the admin ended it");
    grant_error(&flow.refresh(&s(&ann, "refresh_token")), 400, "invalid_grant", "refresh after the admin ended it");
}

#[test]
fn disabling_a_person_ends_their_devices_and_their_pending_codes() {
    let f = Fixture::new("p3a-disable");
    let flow = Flow::new(&f);
    let tok = flow.sign_in("wkr", &[]);
    let (verifier, challenge) = pkce("disable");
    let (code, _) = flow.code("wkr", REDIRECT, &challenge, &[]);
    f.ok(&f.call("boss", "POST", "/api/v1/admin/users/wkr:disable", json!({})), "disable");
    assert_eq!(flow.bearer(&s(&tok, "access_token"), "GET", "/api/v1/me", b"").status, 401, "a disabled person's device still works");
    grant_error(&flow.refresh(&s(&tok, "refresh_token")), 400, "invalid_grant", "refresh after disable");
    grant_error(&flow.exchange(&code, REDIRECT, &verifier), 400, "invalid_grant", "a code issued before disable");
}

#[test]
fn the_token_endpoint_refuses_odd_requests_and_slows_down_guessing() {
    let f = Fixture::new("p3a-token-odd");
    let flow = Flow::new(&f);
    let post = |ct: &str, body: &[u8]| request(&f.s.addr, "POST", "/oauth/token", &[("Content-Type", ct), ("X-Forwarded-For", &fresh_addr())], body);
    let json_body = json!({"grant_type": "refresh_token", "refresh_token": "x", "client_id": CLIENT}).to_string();
    grant_error(&post("application/json", json_body.as_bytes()), 400, "invalid_request", "a JSON body");
    let big = format!("grant_type=refresh_token&client_id={CLIENT}&refresh_token={}", "x".repeat(5000));
    let r = post("application/x-www-form-urlencoded", big.as_bytes());
    assert!(r.status == 400 || r.status == 413, "a body over 4 KB: {} {}", r.status, r.text());
    let twice = format!("grant_type=refresh_token&grant_type=authorization_code&client_id={CLIENT}&refresh_token=x");
    grant_error(&post("application/x-www-form-urlencoded", twice.as_bytes()), 400, "invalid_request", "a repeated parameter");
    grant_error(
        &flow.form("/oauth/token", &[("grant_type", "password"), ("username", "ann"), ("password", "x"), ("client_id", CLIENT)]),
        400,
        "unsupported_grant_type",
        "password grant",
    );
    grant_error(
        &flow.form("/oauth/token", &[("grant_type", "client_credentials"), ("client_id", CLIENT)]),
        400,
        "unsupported_grant_type",
        "client credentials",
    );
    for body in
        [&b""[..], b"\xff\xfe", b"%", b"grant_type=%zz", b"=&=&=", b"grant_type=refresh_token&refresh_token=a%00b&client_id=solidcraft-native"]
    {
        let r = post("application/x-www-form-urlencoded", body);
        assert!((400..500).contains(&r.status), "{:?}: {} {}", String::from_utf8_lossy(body), r.status, r.text());
    }
    for method in ["GET", "PUT", "DELETE"] {
        let r = request(&f.s.addr, method, "/oauth/token", &[], b"");
        assert!((400..500).contains(&r.status), "{method} /oauth/token: {}", r.status);
    }
    // More than 20 refused calls from one address in 10 minutes: 429, while another address still works.
    let thief = "10.200.0.1";
    let mut last = 0;
    for n in 0..22 {
        let r = flow.form_from(
            thief,
            "/oauth/token",
            &[("grant_type", "refresh_token"), ("refresh_token", &format!("scdrt_guess{n}")), ("client_id", CLIENT)],
        );
        last = r.status;
        if r.status == 429 {
            assert_eq!(r.json()["error"], "slow_down", "{}", r.text());
            break;
        }
    }
    assert_eq!(last, 429, "22 guesses from one address were never slowed down");
    let tok = flow.sign_in("ann", &[]);
    let r = flow.refresh(&s(&tok, "refresh_token"));
    assert_eq!(r.status, 200, "another address was slowed down too: {}", r.text());
}

#[test]
fn a_request_meant_for_another_account_is_409_and_changes_nothing() {
    let f = Fixture::new("p3a-subject");
    let flow = Flow::new(&f);
    let origin = flow.origin.clone();
    let put = |who: &str, subject: Option<&str>, body: &[u8]| {
        let email = format!("{who}@example.com");
        let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email.as_str()), ("Origin", origin.as_str())];
        if let Some(s) = subject {
            h.push(("X-SolidCraft-Subject", s));
        }
        request(&f.s.addr, "PUT", "/api/v1/files/teams/alpha/plain.sc", &h, body)
    };
    let file = || f.call("ann", "GET", "/api/v1/files/teams/alpha/plain.sc", Value::Null).body;
    let before = file();
    // ann's browser still holds a page bound to wkr: refused before anything happens.
    for wrong in ["wkr", "ANN", "anne", "", "ann@example.com"] {
        let r = put("ann", Some(wrong), b"\"wrong account\"");
        assert_eq!((r.status, r.json()["code"].as_str()), (409, Some("account_changed")), "subject {wrong:?}: {}", r.text());
    }
    assert_eq!(file(), before, "a refused save changed the file");
    let r = f.call("ann", "GET", "/api/v1/activity?path=teams/alpha/plain.sc", Value::Null);
    assert!(!r.text().contains("wrong account"), "{}", r.text());
    // A comment too: nothing is posted.
    let email = "ann@example.com";
    let h = [("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email), ("Origin", origin.as_str()), ("X-SolidCraft-Subject", "wkr")];
    let r = request(
        &f.s.addr,
        "POST",
        "/api/v1/comments/teams/alpha/plain.sc",
        &h,
        json!({"text": "posted as the wrong account"}).to_string().as_bytes(),
    );
    assert_eq!(r.status, 409, "{}", r.text());
    assert!(!f.call("ann", "GET", "/api/v1/comments/teams/alpha/plain.sc", Value::Null).text().contains("wrong account"), "the comment was kept");
    // Matching, or absent, works.
    assert_eq!(put("ann", Some("ann"), b"\"matching\"").status, 200);
    assert_eq!(put("ann", None, b"\"absent\"").status, 200);
    // A device's bearer token is held to it the same way.
    let tok = flow.sign_in("ann", &[]);
    let access = s(&tok, "access_token");
    let auth = format!("Bearer {access}");
    let before = file();
    let r = request(
        &f.s.addr,
        "PUT",
        "/api/v1/files/teams/alpha/plain.sc",
        &[("Authorization", auth.as_str()), ("X-SolidCraft-Subject", "wkr")],
        b"\"device, wrong\"",
    );
    assert_eq!((r.status, r.json()["code"].as_str()), (409, Some("account_changed")), "{}", r.text());
    assert_eq!(file(), before, "a device's refused save changed the file");
    let r = request(&f.s.addr, "GET", "/api/v1/library", &[("Authorization", auth.as_str()), ("X-SolidCraft-Subject", "wkr")], b"");
    assert_eq!(r.status, 409, "a listing for another account: {}", r.text());
    let r = request(
        &f.s.addr,
        "PUT",
        "/api/v1/files/teams/alpha/plain.sc",
        &[("Authorization", auth.as_str()), ("X-SolidCraft-Subject", "ann")],
        b"\"device, right\"",
    );
    assert_eq!(r.status, 200, "{}", r.text());
}
