//! `serve --auth oidc` against a mock OpenID Connect provider on loopback (no network): the whole
//! sign-in, how a provider sign-in becomes a person (by issuer and subject, linked once by a
//! verified email), and the ways it must fail (a forged, expired or misaddressed ID token, a
//! replayed or foreign state, a wrong nonce, an unverified or unclear email, a cross-site change),
//! and groups asked of the provider again at every device refresh.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use openidconnect::core::{CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{Audience, EndUserEmail, IssuerUrl, Nonce, PrivateSigningKey, StandardClaims, SubjectIdentifier};
use serde_json::{Value, json};
use sha2::Digest;

const CLIENT_ID: &str = "solidcraft-test";
const CLIENT_SECRET: &str = "the-client-secret";
/// `--public-origin`: every request names this host, as a browser at that address would.
const ORIGIN: &str = "http://127.0.0.1";
const HOST: &str = "127.0.0.1";
const ADMIN_TOKEN: &str = "admin-token-admin-token-admin-token-0123";
/// The desktop app's sign-in (docs/teams-api.md, "Desktop sign-in").
const REDIRECT: &str = "http://127.0.0.1:53682/oauth/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// People at example.com are let in without an approval.
const AUTO_ACCEPT: &str = "version = 1\n[settings.signup]\nauto_accept_domains = [\"example.com\"]\n";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("solidcraft-oidc-test-{tag}-{}-{seed:x}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        TempDir(std::fs::canonicalize(&d).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// How the mock provider makes the ID token for one code.
#[derive(Clone)]
struct Plan {
    nonce: String,
    challenge: String,
    sub: String,
    email: String,
    verified: Option<bool>,
    groups: Vec<String>,
    audience: String,
    issuer: Option<String>,
    /// Seconds from now until it expires (negative: already expired).
    expires_in: i64,
    forged: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Groups {
    groups: Vec<String>,
}
impl openidconnect::AdditionalClaims for Groups {}
type Token = openidconnect::IdToken<Groups, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

fn rsa_key() -> CoreRsaPrivateSigningKey {
    use rsa::pkcs1::EncodeRsaPrivateKey;
    let k = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    CoreRsaPrivateSigningKey::from_pem(&k.to_pkcs1_pem(rsa::pkcs1::LineEnding::LF).unwrap(), None).unwrap()
}

/// The mock provider: discovery, keys and the token endpoint, one request at a time.
struct Idp {
    issuer: String,
    codes: Arc<Mutex<HashMap<String, Plan>>>,
    /// A person's groups from now on, by subject, for the ID tokens refreshes get.
    groups: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// Refuse every refresh.
    refusing: Arc<AtomicBool>,
}

fn read_request(s: &mut TcpStream) -> (String, String, HashMap<String, String>, Vec<u8>) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            headers.insert(n.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len = headers.get("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    (method, target, headers, body)
}

fn form(body: &[u8]) -> HashMap<String, String> {
    openidconnect::url::form_urlencoded::parse(body).into_owned().collect()
}

/// An ID token for `plan`, signed with `key`.
fn id_token(iss: &str, p: &Plan, key: &CoreRsaPrivateSigningKey) -> Token {
    let now = chrono::Utc::now();
    let mut standard = StandardClaims::new(SubjectIdentifier::new(p.sub.clone())).set_email_verified(p.verified);
    if !p.email.is_empty() {
        standard = standard.set_email(Some(EndUserEmail::new(p.email.clone())));
    }
    let claims = openidconnect::IdTokenClaims::new(
        IssuerUrl::new(p.issuer.clone().unwrap_or_else(|| iss.to_string())).unwrap(),
        vec![Audience::new(p.audience.clone())],
        now + chrono::TimeDelta::seconds(p.expires_in),
        now - chrono::TimeDelta::seconds(5),
        standard,
        Groups { groups: p.groups.clone() },
    )
    .set_nonce((!p.nonce.is_empty()).then(|| Nonce::new(p.nonce.clone())));
    Token::new(claims, key, CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256, None, None).unwrap()
}

impl Idp {
    fn start() -> Idp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let codes: Arc<Mutex<HashMap<String, Plan>>> = Arc::default();
        let groups: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::default();
        let refusing = Arc::new(AtomicBool::new(false));
        let (key, forged) = (rsa_key(), rsa_key());
        let (iss, plans, now_in, refuse) = (issuer.clone(), Arc::clone(&codes), Arc::clone(&groups), Arc::clone(&refusing));
        // Refresh token → the plan its next ID token follows; each one works once (rotation).
        let mut refreshes: HashMap<String, Plan> = HashMap::new();
        let made = AtomicU32::new(0);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let (method, target, headers, body) = read_request(&mut s);
                let (status, reply) = match (method.as_str(), target.as_str()) {
                    ("GET", "/.well-known/openid-configuration") => (
                        200,
                        json!({
                            "issuer": iss,
                            "authorization_endpoint": format!("{iss}/authorize"),
                            "token_endpoint": format!("{iss}/token"),
                            "jwks_uri": format!("{iss}/jwks"),
                            "response_types_supported": ["code"],
                            "subject_types_supported": ["public"],
                            "id_token_signing_alg_values_supported": ["RS256"],
                        }),
                    ),
                    ("GET", "/jwks") => (200, serde_json::to_value(CoreJsonWebKeySet::new(vec![key.as_verification_key()])).unwrap()),
                    ("POST", "/token") => {
                        let f = form(&body);
                        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}")));
                        let refresh = f.get("grant_type").map(String::as_str) == Some("refresh_token");
                        let plan = if refresh {
                            // A refusal leaves the token as it was, as a provider that is down would.
                            if refuse.load(Ordering::SeqCst) { None } else { f.get("refresh_token").and_then(|r| refreshes.remove(r)) }
                        } else {
                            f.get("code").and_then(|c| plans.lock().unwrap().remove(c))
                        };
                        let pkce_ok = |p: &Plan| {
                            let v = f.get("code_verifier").cloned().unwrap_or_default();
                            refresh || base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(v.as_bytes())) == p.challenge
                        };
                        match plan {
                            Some(mut p) if headers.get("authorization") == Some(&basic) && pkce_ok(&p) => {
                                if refresh {
                                    p.nonce = String::new();
                                    if let Some(g) = now_in.lock().unwrap().get(&p.sub) {
                                        p.groups = g.clone();
                                    }
                                }
                                let token = id_token(&iss, &p, if p.forged { &forged } else { &key });
                                let rt = format!("rt-{}", made.fetch_add(1, Ordering::SeqCst));
                                refreshes.insert(rt.clone(), p);
                                (
                                    200,
                                    json!({"access_token": "at", "token_type": "Bearer", "expires_in": 300, "id_token": token, "refresh_token": rt}),
                                )
                            }
                            _ => (400, json!({"error": "invalid_grant"})),
                        }
                    }
                    _ => (404, json!({"error": "not_found"})),
                };
                let body = reply.to_string();
                let _ = write!(
                    s,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Idp { issuer, codes, groups, refusing }
    }
}

struct Server {
    child: Child,
    addr: String,
    dir: TempDir,
    /// The first-admin code serve printed at start.
    code: Option<String>,
    /// What serve printed up to its listening line.
    log: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// serve with `--auth oidc` against `idp`, with Teams' directory `directory` to start from.
fn start(idp: &Idp, directory: Option<&str>) -> Server {
    start_at(idp, directory, ORIGIN)
}

/// [`start`] with `origin` as `--public-origin`.
fn start_at(idp: &Idp, directory: Option<&str>, origin: &str) -> Server {
    let dir = TempDir::new("serve");
    let (data, state, secret) = (dir.0.join("data"), dir.0.join("state"), dir.0.join("client-secret"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    if let Some(d) = directory {
        std::fs::write(state.join("directory.toml"), d).unwrap();
    }
    std::fs::write(&secret, format!("{CLIENT_SECRET}\n")).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"));
    cmd.args(["serve", "--listen", "127.0.0.1:0", "--pdm", "on", "--auth", "oidc", "--public-origin", origin, "--dir"]).arg(&data);
    cmd.arg("--state").arg(&state);
    cmd.args(["--oidc-issuer", &idp.issuer, "--oidc-client-id", CLIENT_ID, "--oidc-client-secret-file"]).arg(&secret);
    let mut child = cmd
        .env("SOLIDCRAFT_SERVE_TOKEN", ADMIN_TOKEN)
        .env_remove("SOLIDCRAFT_PDM")
        .env("SOLIDCRAFT_GPU", "cpu")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut seen = String::new();
    let addr = loop {
        let mut line = String::new();
        if err.read_line(&mut line).unwrap() == 0 {
            let _ = child.kill();
            panic!("serve stopped before listening:\n{seen}");
        }
        seen.push_str(&line);
        if let Some(rest) = line.split("listening on http://").nth(1) {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    // No one is an admin in these directories, so serve prints the first-admin code next.
    let mut code = None;
    for _ in 0..3 {
        let mut line = String::new();
        if err.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some(c) = line.split("one-time code: ").nth(1) {
            code = Some(c.trim().to_string());
            break;
        }
    }
    std::thread::spawn(move || {
        let mut sink = Vec::new();
        let _ = err.read_to_end(&mut sink);
    });
    Server { child, addr, dir, code, log: seen }
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// The value a `Set-Cookie` gives `name`.
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, v)| v.split(';').next()?.split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_string())
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.text()))
    }
}

/// A request to `addr` as a browser at [`ORIGIN`] sends it (`Host` given in `headers` wins).
fn request(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let host = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("host")).map_or(HOST, |(_, v)| v);
    let mut r = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\n", body.len());
    for (n, v) in headers.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("host")) {
        r.push_str(&format!("{n}: {v}\r\n"));
    }
    r.push_str("\r\n");
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    s.write_all(r.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").expect("a reply head");
    let head = String::from_utf8_lossy(&out[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    Reply { status, headers, body: out[split + 4..].to_vec() }
}

/// A sign-in started at serve: the state, its cookie, and the plan the provider is to follow.
struct Started {
    state: String,
    cookie: String,
    plan: Plan,
}

fn begin(s: &Server, sub: &str, email: &str) -> Started {
    begin_at(s, sub, email, ORIGIN)
}

/// [`begin`] at a server started with `origin` as its public origin, as a browser there.
fn begin_at(s: &Server, sub: &str, email: &str, origin: &str) -> Started {
    let host = origin.split("://").nth(1).unwrap();
    let r = request(&s.addr, "GET", "/auth/login?rd=/teams", &[("Host", host)], b"");
    assert_eq!(r.status, 302, "{}", r.text());
    let to = openidconnect::url::Url::parse(r.header("location").unwrap()).unwrap();
    let q: HashMap<String, String> = to.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["code_challenge_method"], "S256", "PKCE");
    assert_eq!(q["redirect_uri"], format!("{origin}/auth/callback"));
    assert!(q["scope"].split(' ').any(|s| s == "openid"));
    let cookie = r.cookie("solidcraft_signin").unwrap();
    assert_eq!(cookie, q["state"], "the state is tied to this browser");
    let plan = Plan {
        nonce: q["nonce"].clone(),
        challenge: q["code_challenge"].clone(),
        sub: sub.into(),
        email: email.into(),
        verified: Some(true),
        groups: vec!["CAD".into(), "everyone".into()],
        audience: CLIENT_ID.into(),
        issuer: None,
        expires_in: 300,
        forged: false,
    };
    Started { state: q["state"].clone(), cookie, plan }
}

/// The provider sends the browser back with a code for `plan`.
fn finish(s: &Server, idp: &Idp, started: &Started, cookie: Option<&str>) -> Reply {
    finish_at(s, idp, started, cookie, HOST)
}

/// [`finish`] as a browser at `host`.
fn finish_at(s: &Server, idp: &Idp, started: &Started, cookie: Option<&str>, host: &str) -> Reply {
    let code = format!("code-{}", started.state.get(..12).unwrap());
    idp.codes.lock().unwrap().insert(code.clone(), started.plan.clone());
    let jar = format!("solidcraft_signin={}", cookie.unwrap_or(&started.cookie));
    request(&s.addr, "GET", &format!("/auth/callback?code={code}&state={}", started.state), &[("Cookie", &jar), ("Host", host)], b"")
}

/// A finished sign-in's session cookie, as the browser sends it back.
fn session(r: &Reply) -> String {
    assert_eq!(r.status, 302, "{}", r.text());
    assert_eq!(r.header("location"), Some("/teams"), "back where the sign-in started");
    let set = r.headers.iter().find(|(n, v)| n.eq_ignore_ascii_case("set-cookie") && v.starts_with("solidcraft_session=")).unwrap();
    assert!(set.1.contains("HttpOnly") && set.1.contains("SameSite=Lax"), "{}", set.1);
    assert!(!set.1.contains("Secure"), "an http:// origin can't keep a Secure cookie: {}", set.1);
    format!("solidcraft_session={}", r.cookie("solidcraft_session").unwrap())
}

fn sign_in(s: &Server, idp: &Idp, sub: &str, email: &str) -> String {
    session(&finish(s, idp, &begin(s, sub, email), None))
}

/// A refused sign-in: no session, and the page says why.
fn refused(r: &Reply, why: &str) {
    assert_eq!(r.status, 403, "{why}: {}", r.text());
    assert!(r.cookie("solidcraft_session").is_none(), "{why}: no session");
}

fn me(s: &Server, jar: &str) -> Reply {
    request(&s.addr, "GET", "/api/v1/me", &[("Cookie", jar)], b"")
}

fn audit(s: &Server) -> String {
    std::fs::read_to_string(s.dir.0.join("state/audit.jsonl")).unwrap_or_default()
}

/// People reach servers by plain address and port: a plain-HTTP public origin on another computer
/// starts with a loud warning, and the whole browser sign-in works there.
#[test]
fn a_plain_http_origin_on_another_computer_signs_in_with_a_warning() {
    const PLAIN: &str = "http://192.0.2.10:8787";
    let idp = Idp::start();
    let s = start_at(&idp, Some(AUTO_ACCEPT), PLAIN);
    assert!(s.log.contains("WARNING") && s.log.contains("plain HTTP"), "{}", s.log);
    let host = "192.0.2.10:8787";
    let started = begin_at(&s, "s-ann", "ann@example.com", PLAIN);
    let jar = session(&finish_at(&s, &idp, &started, None, host));
    let me = request(&s.addr, "GET", "/api/v1/me", &[("Cookie", &jar), ("Host", host)], b"");
    assert_eq!(me.status, 200, "{}", me.text());

    let local = start(&idp, Some(AUTO_ACCEPT));
    assert!(!local.log.contains("WARNING"), "loopback http needs no warning: {}", local.log);
}

#[test]
fn a_person_signs_in_through_the_provider_and_is_kept_by_who_they_are_there() {
    let idp = Idp::start();
    let s = start(&idp, Some(AUTO_ACCEPT));
    assert_eq!(request(&s.addr, "GET", "/api/v1/health", &[], b"").json(), json!({"ok": true, "auth": "proxy", "sign_in": "oidc"}));
    // Pages need a sign-in, and come back where they started; so does the desktop's approval page.
    let page = request(&s.addr, "GET", "/teams/x?a=1", &[], b"");
    assert_eq!((page.status, page.header("location")), (302, Some("/auth/login?rd=%2Fteams%2Fx%3Fa%3D1")));
    let device = request(&s.addr, "GET", "/oauth/device", &[], b"");
    assert_eq!((device.status, device.header("location")), (302, Some("/auth/login?rd=%2Foauth%2Fdevice")));
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[], b"").status, 401);
    // The address the provider sends people back to is the public origin's, whatever Host says.
    let r = request(&s.addr, "GET", "/auth/login", &[("Host", "evil.example")], b"");
    let to = openidconnect::url::Url::parse(r.header("location").unwrap()).unwrap();
    assert_eq!(to.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1, format!("{ORIGIN}/auth/callback"));

    let jar = sign_in(&s, &idp, "s-ann", "Ann@Example.com");
    let ann = me(&s, &jar).json();
    assert_eq!((ann["id"].as_str(), ann["state"].as_str()), (Some("ann"), Some("active")), "{ann}");
    let kept = std::fs::read_to_string(s.dir.0.join("state/directory.toml")).unwrap();
    assert!(kept.contains("sub = \"s-ann\""), "the new person is linked to their sign-in: {kept}");
    // The provider names another email later: still the same person.
    let jar = sign_in(&s, &idp, "s-ann", "ann.lee@example.com");
    assert_eq!(me(&s, &jar).json()["id"], "ann");

    // Sessions are kept as digests, readable by this account only.
    let file = s.dir.0.join("state/oidc-sessions.json");
    assert!(!std::fs::read_to_string(&file).unwrap().contains(jar.trim_start_matches("solidcraft_session=")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // A proxy's header means nothing here.
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("X-Forwarded-Email", "boss@example.com")], b"").status, 401);

    // Tokens for agents, made from the session; a change from another site is refused.
    let made = request(&s.addr, "POST", "/api/v1/tokens", &[("Cookie", &jar), ("Origin", "https://evil.example")], br#"{"name":"a"}"#);
    assert_eq!((made.status, made.json()["code"].as_str()), (403, Some("origin")));
    let made = request(&s.addr, "POST", "/api/v1/tokens", &[("Cookie", &jar), ("Origin", ORIGIN)], br#"{"name":"agent"}"#);
    assert_eq!(made.status, 201, "{}", made.text());
    let pat = format!("Bearer {}", made.json()["token"].as_str().unwrap());
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("Authorization", &pat)], b"").json()["user"]["id"], "ann");

    // Signing out is a post from this server's own page; a link or another site can't do it.
    for path in ["/auth/logout", "/oauth2/sign_out"] {
        let page = request(&s.addr, "GET", path, &[("Cookie", &jar)], b"");
        assert!(page.status == 200 && page.text().contains("method=\"post\""), "{path}: {}", page.text());
    }
    assert_eq!(request(&s.addr, "POST", "/auth/logout", &[("Cookie", &jar), ("Origin", "https://evil.example")], b"").status, 403);
    assert_eq!(me(&s, &jar).status, 200, "still signed in");
    let out = request(&s.addr, "POST", "/auth/logout", &[("Cookie", &jar), ("Origin", ORIGIN)], b"");
    assert_eq!((out.status, out.cookie("solidcraft_session").as_deref()), (200, Some("")));
    assert_eq!(me(&s, &jar).status, 401);
}

#[test]
fn a_known_email_links_once_and_anything_unclear_waits_for_an_admin() {
    let idp = Idp::start();
    let directory = "version = 1\n\
        [users.ann]\nemails = [\"ann@example.com\"]\nhome = \"users/ann\"\n\
        [users.dis]\nemails = [\"dis@example.com\"]\nhome = \"users/dis\"\nstate = \"disabled\"\n";
    let s = start(&idp, Some(directory));
    // The provider vouches for the email of one active person: linked, and written down.
    let jar = sign_in(&s, &idp, "s-ann", "ann@example.com");
    assert_eq!(me(&s, &jar).json()["id"], "ann");
    assert!(audit(&s).contains("\"user.link\""), "{}", audit(&s));

    let attempt = |sub: &str, email: &str, verified: Option<bool>| {
        let mut started = begin(&s, sub, email);
        started.plan.verified = verified;
        finish(&s, &idp, &started, None)
    };
    // Another sign-in at the same provider with ann's email: maybe a reused address, so it waits.
    let r = attempt("s-ann-2", "ann@example.com", Some(true));
    refused(&r, "a second sign-in at this provider");
    assert!(r.text().contains("ask an admin to link it"), "{}", r.text());
    assert!(audit(&s).contains("\"user.link_refused\""));
    refused(&attempt("s-x", "ann@example.com", None), "an email the provider doesn't vouch for");
    refused(&attempt("s-x", "ann@example.com", Some(false)), "an email the provider says is unverified");
    refused(&attempt("s-dis", "dis@example.com", Some(true)), "a disabled account");
    // No one has the email: a new account only for an email the provider vouches for.
    let r = attempt("s-new", "new@example.com", None);
    refused(&r, "a new account from an unverified email");
    assert!(r.text().contains("confirmed your email"), "{}", r.text());

    // An admin links the second sign-in; then it is ann.
    let bearer = format!("Bearer {ADMIN_TOKEN}");
    let logins = json!({"logins": [{"issuer": idp.issuer, "sub": "s-ann"}, {"issuer": idp.issuer, "sub": "s-ann-2"}]});
    let r = request(&s.addr, "PATCH", "/api/v1/admin/users/ann", &[("Authorization", &bearer)], logins.to_string().as_bytes());
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["logins"].as_array().map(Vec::len), Some(2), "{}", r.text());
    let jar = session(&attempt("s-ann-2", "ann@example.com", Some(true)));
    assert_eq!(me(&s, &jar).json()["id"], "ann");
    // A sign-in belongs to one person.
    let taken = json!({"logins": [{"issuer": idp.issuer, "sub": "s-ann"}]});
    let r = request(&s.addr, "PATCH", "/api/v1/admin/users/dis", &[("Authorization", &bearer)], taken.to_string().as_bytes());
    assert_eq!(r.status, 409, "{}", r.text());
}

#[test]
fn the_first_admin_signs_in_through_the_provider_and_claims_the_role() {
    let idp = Idp::start();
    // Approval needed for everyone: the first person waits, like everyone on a new server.
    let s = start(&idp, None);
    let code = s.code.clone().expect("serve prints a first-admin code while no one is an admin");
    let jar = sign_in(&s, &idp, "s-boss", "boss@example.org");
    let waiting = me(&s, &jar);
    assert_eq!((waiting.status, waiting.json()["code"].as_str()), (403, Some("pending")), "{}", waiting.text());
    let body = json!({"code": code}).to_string();
    let r = request(&s.addr, "POST", "/api/v1/first-admin", &[("Cookie", &jar), ("Origin", ORIGIN)], body.as_bytes());
    assert_eq!(r.status, 200, "{}", r.text());
    let boss = me(&s, &jar).json();
    assert_eq!((boss["state"].as_str(), boss["roles"][0].as_str()), (Some("active"), Some("admin")), "{boss}");
}

#[test]
fn bad_sign_ins_are_refused() {
    let idp = Idp::start();
    let s = start(&idp, Some(AUTO_ACCEPT));
    let case = |change: &dyn Fn(&mut Plan), why: &str| {
        let mut started = begin(&s, "s-ann", "ann@example.com");
        change(&mut started.plan);
        refused(&finish(&s, &idp, &started, None), why);
    };
    case(&|p| p.forged = true, "an ID token signed with another key");
    case(&|p| p.expires_in = -600, "an expired ID token");
    case(&|p| p.audience = "someone-else".into(), "an ID token for another client");
    case(&|p| p.issuer = Some("http://evil.example".into()), "an ID token from another issuer");
    case(&|p| p.nonce = "not-the-nonce".into(), "a nonce from another sign-in");

    // The state works once, in the browser that started it.
    let started = begin(&s, "s-ann", "ann@example.com");
    refused(&finish(&s, &idp, &started, Some("another-browsers-state")), "a state cookie from another sign-in");
    let started = begin(&s, "s-ann", "ann@example.com");
    assert_eq!(finish(&s, &idp, &started, None).status, 302);
    refused(&finish(&s, &idp, &started, None), "a replayed state");
    refused(
        &request(&s.addr, "GET", "/auth/callback?code=x&state=never-made", &[("Cookie", "solidcraft_signin=never-made")], b""),
        "an unknown state",
    );
    refused(&request(&s.addr, "GET", "/auth/callback?error=access_denied", &[], b""), "the provider said no");
    // Changes from a browser need this server's own origin, even signed in.
    let jar = sign_in(&s, &idp, "s-ann", "ann@example.com");
    let put = request(&s.addr, "PUT", "/api/v1/folder/users/ann/new", &[("Cookie", &jar)], b"");
    assert_eq!(put.status, 403, "no Origin and no Sec-Fetch-Site");
    let put = request(&s.addr, "PUT", "/api/v1/folder/users/ann/new", &[("Cookie", &jar), ("Origin", ORIGIN)], b"");
    assert_eq!(put.status / 100, 2, "{}", put.text());
    // A session id nobody was given.
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("Cookie", "solidcraft_session=0000")], b"").status, 401);
}

#[test]
fn oidc_settings_are_checked_at_start() {
    let bin = env!("CARGO_BIN_EXE_solidcraft-cli");
    let dir = TempDir::new("settings");
    let run = |args: &[&str]| {
        let out = Command::new(bin).arg("serve").args(args).env_remove("SOLIDCRAFT_SERVE_TOKEN").env_remove("SOLIDCRAFT_PDM").output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let d = dir.0.to_str().unwrap();
    let state = format!("{d}/state");
    let base = ["--dir", d, "--state", &state, "--pdm", "on", "--auth", "oidc", "--oidc-issuer", "http://127.0.0.1:9", "--oidc-client-id", "x"];
    let (ok, err) = run(&base);
    assert!(!ok && err.contains("--public-origin"), "{err}");
    let with = |more: &[&'static str]| [base.as_slice(), &["--public-origin", "https://cad.example.org"], more].concat();
    let (ok, err) = run(&with(&["--no-teams"]));
    assert!(!ok && err.contains("--no-teams"), "{err}");
    let (ok, err) = run(&with(&["--proxy-secret-file", "f"]));
    assert!(!ok && err.contains("--auth proxy"), "{err}");
    let (ok, err) = run(&["--dir", d, "--auth", "oidc"]);
    assert!(!ok && err.contains("--pdm on"), "{err}");
    let (ok, err) = run(&["--dir", d, "--state", &state, "--pdm", "on", "--auth", "proxy", "--oidc-issuer", "http://x"]);
    assert!(!ok && err.contains("--auth oidc"), "{err}");
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn form_body(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&").into_bytes()
}

fn token_call(s: &Server, pairs: &[(&str, &str)]) -> Reply {
    request(&s.addr, "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], &form_body(pairs))
}

/// The desktop app signs in, approved in the browser session `jar`: its refresh token.
fn desktop_sign_in(s: &Server, jar: &str) -> String {
    let ask = [
        ("response_type", "code"),
        ("client_id", "solidcraft-native"),
        ("redirect_uri", REDIRECT),
        ("state", "state-0123456789abcdef"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("device_name", "test laptop"),
    ];
    let page = request(&s.addr, "GET", &format!("/oauth/authorize?{}", String::from_utf8(form_body(&ask)).unwrap()), &[("Cookie", jar)], b"");
    assert_eq!(page.status, 200, "{}", page.text());
    let html = page.text();
    let id = html.split("name=\"request\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let headers = [("Cookie", jar), ("Origin", ORIGIN), ("Content-Type", "application/x-www-form-urlencoded")];
    let r = request(&s.addr, "POST", "/oauth/authorize", &headers, &form_body(&[("request", &id), ("decision", "allow")]));
    assert_eq!(r.status, 303, "{}", r.text());
    let code = r.header("location").unwrap().split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();
    let pairs = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", REDIRECT),
        ("client_id", "solidcraft-native"),
        ("code_verifier", VERIFIER),
    ];
    let r = token_call(s, &pairs);
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["refresh_token"].as_str().unwrap().to_string()
}

/// A device refresh that works: the next refresh token.
fn refreshed(s: &Server, refresh: &str) -> String {
    let r = token_call(s, &[("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", "solidcraft-native")]);
    assert_eq!(r.status, 200, "a refresh stands whatever the provider says: {}", r.text());
    r.json()["refresh_token"].as_str().unwrap().to_string()
}

#[test]
fn groups_are_checked_with_the_provider_at_every_device_refresh() {
    let idp = Idp::start();
    let s = start(&idp, Some(AUTO_ACCEPT));
    let jar = sign_in(&s, &idp, "s-ann", "ann@example.com");
    let refresh = desktop_sign_in(&s, &jar);
    let bearer = format!("Bearer {ADMIN_TOKEN}");
    let ann = || {
        let r = request(&s.addr, "GET", "/api/v1/admin/users/ann", &[("Authorization", &bearer)], b"");
        assert_eq!(r.status, 200, "{}", r.text());
        r.json()
    };
    let first = ann();
    assert_eq!(first["groups"], json!(["cad", "everyone"]), "the browser sign-in's groups: {first}");
    assert!(first["groups_checked"].as_u64().unwrap() > 0 && first["groups_unconfirmed_since"].is_null(), "{first}");

    // The person moved teams at the provider: the next refresh brings it in.
    idp.groups.lock().unwrap().insert("s-ann".into(), vec!["eng".into()]);
    let refresh = refreshed(&s, &refresh);
    assert_eq!(ann()["groups"], json!(["eng"]));

    // The provider refuses: the last confirmed groups stand, and admins see since when.
    idp.refusing.store(true, Ordering::SeqCst);
    let refresh = refreshed(&s, &refresh);
    let stale = ann();
    assert_eq!(stale["groups"], json!(["eng"]), "{stale}");
    assert!(stale["groups_unconfirmed_since"].as_u64().is_some(), "{stale}");
    let refresh = refreshed(&s, &refresh);
    assert_eq!(audit(&s).matches("\"groups.unconfirmed\"").count(), 1, "one line when it starts, not one a refresh");

    // The provider answers again: confirmed, with what it says now.
    idp.refusing.store(false, Ordering::SeqCst);
    idp.groups.lock().unwrap().insert("s-ann".into(), vec!["cad".into()]);
    refreshed(&s, &refresh);
    let back = ann();
    assert_eq!((back["groups"].clone(), back["groups_unconfirmed_since"].is_null()), (json!(["cad"]), true), "{back}");

    // The provider's refresh tokens are kept readable by serve's account only, and logged nowhere.
    let file = s.dir.0.join("state/oidc-refresh.json");
    assert!(std::fs::read_to_string(&file).unwrap().contains("rt-"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!audit(&s).contains("\"rt-"), "{}", audit(&s));
}
