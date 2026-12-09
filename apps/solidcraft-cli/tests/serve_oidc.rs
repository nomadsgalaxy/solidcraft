//! `serve --auth oidc` against a mock OpenID Connect provider on loopback (no network): the whole
//! sign-in, and the ways it must fail (a forged, expired or misaddressed ID token, a replayed or
//! foreign state, a wrong nonce, a domain or address that isn't allowed, a cross-site change).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use openidconnect::core::{CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{Audience, EndUserEmail, IssuerUrl, Nonce, PrivateSigningKey, StandardClaims, SubjectIdentifier};
use serde_json::{Value, json};
use sha2::Digest;

const CLIENT_ID: &str = "solidcraft-test";
const CLIENT_SECRET: &str = "the-client-secret";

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
    email: String,
    verified: bool,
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

impl Idp {
    fn start() -> Idp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let codes: Arc<Mutex<HashMap<String, Plan>>> = Arc::default();
        let (key, forged) = (rsa_key(), rsa_key());
        let (iss, plans) = (issuer.clone(), Arc::clone(&codes));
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
                        let plan = f.get("code").and_then(|c| plans.lock().unwrap().remove(c));
                        let pkce_ok = |p: &Plan| {
                            let v = f.get("code_verifier").cloned().unwrap_or_default();
                            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(v.as_bytes())) == p.challenge
                        };
                        match plan {
                            Some(p) if headers.get("authorization") == Some(&basic) && pkce_ok(&p) => {
                                let now = chrono::Utc::now();
                                let claims = openidconnect::IdTokenClaims::new(
                                    IssuerUrl::new(p.issuer.clone().unwrap_or_else(|| iss.clone())).unwrap(),
                                    vec![Audience::new(p.audience.clone())],
                                    now + chrono::TimeDelta::seconds(p.expires_in),
                                    now - chrono::TimeDelta::seconds(5),
                                    StandardClaims::new(SubjectIdentifier::new(p.email.clone()))
                                        .set_email(Some(EndUserEmail::new(p.email.clone())))
                                        .set_email_verified(Some(p.verified)),
                                    Groups { groups: p.groups.clone() },
                                )
                                .set_nonce(Some(Nonce::new(p.nonce.clone())));
                                let signer = if p.forged { &forged } else { &key };
                                let token = Token::new(claims, signer, CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256, None, None).unwrap();
                                (200, json!({"access_token": "at", "token_type": "Bearer", "expires_in": 300, "id_token": token}))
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
        Idp { issuer, codes }
    }
}

struct Server {
    child: Child,
    addr: String,
    _dir: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// serve with `--auth oidc` against `idp`; `access`: an access file (Teams off), else Teams.
fn start(idp: &Idp, access: Option<&str>, more: &[&str]) -> Server {
    let dir = TempDir::new("serve");
    let (data, state, secret) = (dir.0.join("data"), dir.0.join("state"), dir.0.join("client-secret"));
    std::fs::create_dir_all(data.join("shop")).unwrap();
    std::fs::write(&secret, format!("{CLIENT_SECRET}\n")).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"));
    cmd.args(["serve", "--listen", "127.0.0.1:0", "--auth", "oidc", "--dir"]).arg(&data).arg("--state").arg(&state);
    cmd.args(["--oidc-issuer", &idp.issuer, "--oidc-client-id", CLIENT_ID, "--oidc-client-secret-file"]).arg(&secret);
    cmd.args(["--oidc-redirect-url", "http://cad.test/auth/callback", "--oidc-email-domain", "example.com"]);
    if let Some(a) = access {
        let file = dir.0.join("access.toml");
        std::fs::write(&file, a).unwrap();
        cmd.arg("--no-teams").arg("--access").arg(file);
    }
    cmd.args(more);
    let mut child = cmd
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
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
    std::thread::spawn(move || {
        let mut sink = Vec::new();
        let _ = err.read_to_end(&mut sink);
    });
    Server { child, addr, _dir: dir }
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
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

fn request(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut r = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n", body.len());
    for (n, v) in headers {
        r.push_str(&format!("{n}: {v}\r\n"));
    }
    r.push_str("\r\n");
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(r.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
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

fn begin(s: &Server, email: &str) -> Started {
    let r = request(&s.addr, "GET", "/auth/login?rd=/teams", &[], b"");
    assert_eq!(r.status, 302, "{}", String::from_utf8_lossy(&r.body));
    let to = openidconnect::url::Url::parse(r.header("location").unwrap()).unwrap();
    let q: HashMap<String, String> = to.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["code_challenge_method"], "S256", "PKCE");
    assert!(q["scope"].split(' ').any(|s| s == "openid"));
    let cookie = r.cookie("solidcraft_signin").unwrap();
    assert_eq!(cookie, q["state"], "the state is tied to this browser");
    let plan = Plan {
        nonce: q["nonce"].clone(),
        challenge: q["code_challenge"].clone(),
        email: email.into(),
        verified: true,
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
    let code = format!("code-{}", started.state.get(..8).unwrap());
    idp.codes.lock().unwrap().insert(code.clone(), started.plan.clone());
    let jar = format!("solidcraft_signin={}", cookie.unwrap_or(&started.cookie));
    request(&s.addr, "GET", &format!("/auth/callback?code={code}&state={}", started.state), &[("Cookie", &jar)], b"")
}

fn sign_in(s: &Server, idp: &Idp, email: &str) -> String {
    let r = finish(s, idp, &begin(s, email), None);
    assert_eq!(r.status, 302, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.header("location"), Some("/teams"), "back where the sign-in started");
    let set = r.headers.iter().find(|(n, v)| n.eq_ignore_ascii_case("set-cookie") && v.starts_with("solidcraft_session=")).unwrap();
    assert!(set.1.contains("HttpOnly") && set.1.contains("SameSite=Lax"), "{}", set.1);
    format!("solidcraft_session={}", r.cookie("solidcraft_session").unwrap())
}

const ACCESS: &str = r#"
[[grant]]
path = "shop"
who = ["group:cad"]
can = "write"
"#;

#[test]
fn a_person_signs_in_through_the_provider_and_gets_the_proxys_identity() {
    let idp = Idp::start();
    let s = start(&idp, Some(ACCESS), &[]);
    assert_eq!(request(&s.addr, "GET", "/api/v1/health", &[], b"").json(), json!({"ok": true, "auth": "proxy", "sign_in": "oidc"}));
    // Pages need a sign-in, and come back where they started.
    let page = request(&s.addr, "GET", "/teams/x?a=1", &[], b"");
    assert_eq!((page.status, page.header("location")), (302, Some("/auth/login?rd=/teams/x%3Fa%3D1")));
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[], b"").status, 401);

    let jar = sign_in(&s, &idp, "Ann@Example.com");
    let me = request(&s.addr, "GET", "/api/v1/info", &[("Cookie", &jar)], b"").json();
    assert_eq!(me["user"]["id"], "ann@example.com", "{me}");
    assert_eq!(me["user"]["source"], "proxy", "the same identity proxy mode gives");
    assert!(me["user"]["write"].as_array().unwrap().iter().any(|p| p == "shop"), "the groups claim reaches the access file: {me}");

    // Tokens for agents, made from the session; a change from another site is refused.
    let made = request(&s.addr, "POST", "/api/v1/tokens", &[("Cookie", &jar), ("Origin", "https://evil.example")], br#"{"name":"a"}"#);
    assert_eq!((made.status, made.json()["code"].as_str()), (403, Some("origin")));
    let origin = format!("http://{}", s.addr);
    let made = request(&s.addr, "POST", "/api/v1/tokens", &[("Cookie", &jar), ("Origin", &origin)], br#"{"name":"agent"}"#);
    assert_eq!(made.status, 201);
    let pat = format!("Bearer {}", made.json()["token"].as_str().unwrap());
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("Authorization", &pat)], b"").json()["user"]["id"], "ann@example.com");

    // A proxy's header means nothing here.
    let spoof = request(&s.addr, "GET", "/api/v1/info", &[("X-Forwarded-Email", "boss@example.com")], b"");
    assert_eq!(spoof.status, 401);

    // Signing out ends the session for good.
    let out = request(&s.addr, "GET", "/auth/logout", &[("Cookie", &jar)], b"");
    assert_eq!((out.status, out.cookie("solidcraft_session").as_deref()), (200, Some("")));
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("Cookie", &jar)], b"").status, 401);
}

#[test]
fn a_signed_in_person_is_a_teams_user() {
    let idp = Idp::start();
    // The deployment's config accepts its own domain: no PATCH after the first start.
    let s = start(&idp, None, &["--signup-domain", "example.com"]);
    let jar = sign_in(&s, &idp, "bob@example.com");
    let me = request(&s.addr, "GET", "/api/v1/info", &[("Cookie", &jar)], b"").json();
    assert_eq!((me["teams"].as_bool(), me["user"]["email"].as_str()), (Some(true), Some("bob@example.com")), "{me}");
    let teams_me = request(&s.addr, "GET", "/api/v1/me", &[("Cookie", &jar)], b"").json();
    assert_eq!((teams_me["id"].as_str(), teams_me["state"].as_str()), (Some("bob"), Some("active")), "{teams_me}");
    let kept = std::fs::read_to_string(s._dir.0.join("state/oidc-sessions.json")).unwrap();
    assert!(!kept.contains(jar.trim_start_matches("solidcraft_session=")), "only the session's digest is kept");
}

#[test]
fn bad_sign_ins_are_refused() {
    let idp = Idp::start();
    let s = start(&idp, Some(ACCESS), &[]);
    let refused = |r: Reply, why: &str| {
        assert_eq!(r.status, 403, "{why}: {}", String::from_utf8_lossy(&r.body));
        assert!(r.cookie("solidcraft_session").is_none(), "{why}: no session");
    };
    let case = |change: &dyn Fn(&mut Plan), why: &str| {
        let mut started = begin(&s, "ann@example.com");
        change(&mut started.plan);
        refused(finish(&s, &idp, &started, None), why);
    };
    case(&|p| p.forged = true, "an ID token signed with another key");
    case(&|p| p.expires_in = -600, "an expired ID token");
    case(&|p| p.audience = "someone-else".into(), "an ID token for another client");
    case(&|p| p.issuer = Some("http://evil.example".into()), "an ID token from another issuer");
    case(&|p| p.nonce = "not-the-nonce".into(), "a nonce from another sign-in");
    case(&|p| p.email = "eve@evil.example".into(), "an email domain the server doesn't take");
    case(&|p| p.verified = false, "an unverified email");

    // The state works once, in the browser that started it.
    let started = begin(&s, "ann@example.com");
    refused(finish(&s, &idp, &started, Some("another-browsers-state")), "a state cookie from another sign-in");
    let started = begin(&s, "ann@example.com");
    assert_eq!(finish(&s, &idp, &started, None).status, 302);
    refused(finish(&s, &idp, &started, None), "a replayed state");
    refused(
        request(&s.addr, "GET", "/auth/callback?code=x&state=never-made", &[("Cookie", "solidcraft_signin=never-made")], b""),
        "an unknown state",
    );
    refused(request(&s.addr, "GET", "/auth/callback?error=access_denied", &[], b""), "the provider said no");
    // Changes from a browser need this server's own origin, even signed in.
    let jar = sign_in(&s, &idp, "ann@example.com");
    let put = request(&s.addr, "PUT", "/api/v1/folder/shop/new", &[("Cookie", &jar)], b"");
    assert_eq!(put.status, 403, "no Origin and no Sec-Fetch-Site");
    let origin = format!("http://{}", s.addr);
    assert_eq!(request(&s.addr, "PUT", "/api/v1/folder/shop/new", &[("Cookie", &jar), ("Origin", &origin)], b"").status, 201);
    // A session id nobody was given.
    assert_eq!(request(&s.addr, "GET", "/api/v1/info", &[("Cookie", "solidcraft_session=0000")], b"").status, 401);
}

#[test]
fn oidc_settings_are_checked_at_start() {
    let bin = env!("CARGO_BIN_EXE_solidcraft-cli");
    let dir = TempDir::new("settings");
    let run = |args: &[&str]| {
        let out = Command::new(bin).arg("serve").args(args).env_remove("SOLIDCRAFT_SERVE_TOKEN").output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let d = dir.0.to_str().unwrap();
    let state = format!("{d}/state");
    let base = ["--dir", d, "--state", &state, "--auth", "oidc", "--oidc-issuer", "http://127.0.0.1:9", "--oidc-client-id", "x"];
    let (ok, err) = run(&base);
    assert!(!ok && err.contains("--oidc-redirect-url"), "{err}");
    let mut more = base.to_vec();
    more.extend(["--oidc-redirect-url", "https://cad.example.com/elsewhere", "--oidc-email-domain", "example.com"]);
    let (ok, err) = run(&more);
    assert!(!ok && err.contains("/auth/callback"), "{err}");
    let (ok, err) = run(&["--dir", d, "--oidc-issuer", "http://x"]);
    assert!(!ok && err.contains("--auth oidc"), "{err}");
    let (ok, err) =
        run(&["--dir", d, "--auth", "oidc", "--state", &state, "--oidc-issuer", "http://x", "--oidc-client-id", "x", "--proxy-secret-file", "f"]);
    assert!(!ok && err.contains("--auth proxy"), "{err}");
}
