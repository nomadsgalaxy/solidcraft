//! Phase 3a of Teams (docs/teams-api.md, "Phase 3a"), from the outside: desktop sign-in with a
//! per-device token, and the Parts library's listing, Recent and attention calls. Each abuse case
//! the contract names has a check here: redirect URI spoofing, a replayed code, a PKCE mismatch, a
//! reused refresh token and a revoked device on its very next request.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROXY_SECRET: &str = "proxy-secret-proxy-secret-proxy-secret-0123";
const REDIRECT: &str = "http://127.0.0.1:53682/oauth/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const STATE: &str = "state-0123456789abcdef";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("solidcraft-p3a-{tag}-{}-{seed:x}", std::process::id()));
        std::fs::create_dir_all(d.join("data")).unwrap();
        TempDir(std::fs::canonicalize(&d).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    addr: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(root: &Path) -> Server {
    start_with(root, None)
}

/// The server's own (admin) token, for the servers that have one.
const SERVER_TOKEN: &str = "0123456789abcdef0123456789abcdef-test-token";

fn start_with(root: &Path, token: Option<&str>) -> Server {
    start_args(root, token, &[])
}

fn start_args(root: &Path, token: Option<&str>, extra: &[&str]) -> Server {
    std::fs::write(root.join("access.toml"), "admins = [\"boss@example.com\"]\n").unwrap();
    std::fs::write(root.join("proxy-secret"), format!("{PROXY_SECRET}\n")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
        .args(["serve", "--listen", "127.0.0.1:0", "--auth", "proxy"])
        .arg("--dir")
        .arg(root.join("data"))
        .arg("--access")
        .arg(root.join("access.toml"))
        .arg("--state")
        .arg(root.join("state"))
        .arg("--proxy-secret-file")
        .arg(root.join("proxy-secret"))
        .args(extra)
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
        .envs(token.map(|t| ("SOLIDCRAFT_SERVE_TOKEN", t)))
        .env("SOLIDCRAFT_GPU", "cpu")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let addr = loop {
        let mut line = String::new();
        assert_ne!(err.read_line(&mut line).unwrap(), 0, "serve stopped before listening");
        if let Some(rest) = line.split("listening on http://").nth(1) {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    std::thread::spawn(move || for _ in err.lines() {});
    Server { child, addr }
}

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn header(&self, name: &str) -> Option<String> {
        self.head
            .lines()
            .skip(1)
            .find_map(|l| l.split_once(':').filter(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    }
}

fn request(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut r = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n", body.len());
    for (n, v) in headers {
        r.push_str(&format!("{n}: {v}\r\n"));
    }
    r.push_str("\r\n");
    let mut bytes = r.into_bytes();
    bytes.extend_from_slice(body);
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    let _ = s.write_all(&bytes);
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(out.len());
    let head = String::from_utf8_lossy(&out[..split]).into_owned();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    Reply { status, head, body: out.get(split + 4..).unwrap_or(&[]).to_vec() }
}

/// A request as the sign-in proxy sends it for `user`, from the server's own origin.
fn as_person(addr: &str, user: &str, method: &str, path: &str, body: &[u8], content_type: &str) -> Reply {
    let origin = format!("http://{addr}");
    let email = format!("{user}@example.com");
    let headers =
        [("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email.as_str()), ("Origin", &origin), ("Content-Type", content_type)];
    request(addr, method, path, &headers, body)
}

fn call(addr: &str, user: &str, method: &str, path: &str, body: Value) -> Reply {
    let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    as_person(addr, user, method, path, &bytes, "application/json")
}

fn ok(r: &Reply, what: &str) {
    assert_eq!(r.status / 100, 2, "{what}: {} {}", r.status, r.text());
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&").into_bytes()
}

/// The app's call to `/oauth/token` or `/oauth/revoke`, from its own client address.
fn app_post(addr: &str, path: &str, pairs: &[(&str, &str)], client: &str) -> Reply {
    request(addr, "POST", path, &[("Content-Type", "application/x-www-form-urlencoded"), ("X-Forwarded-For", client)], &form(pairs))
}

fn fresh_client() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("10.9.{}.{}", (n >> 8) & 255, n & 255)
}

fn authorize_query(redirect: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs = vec![
        ("response_type", "code"),
        ("client_id", "solidcraft-native"),
        ("redirect_uri", redirect),
        ("state", STATE),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("device_name", "test laptop"),
    ];
    for (k, v) in extra {
        pairs.retain(|(n, _)| n != k);
        pairs.push((k, v));
    }
    format!("/oauth/authorize?{}", String::from_utf8(form(&pairs)).unwrap())
}

/// `user` approves a sign-in in the browser: the code the browser hands back to the app.
fn approve(addr: &str, user: &str, extra: &[(&str, &str)]) -> String {
    let page = call(addr, user, "GET", &authorize_query(REDIRECT, extra), Value::Null);
    assert_eq!(page.status, 200, "{}", page.text());
    assert_eq!(page.header("X-Frame-Options").as_deref(), Some("DENY"));
    let html = page.text();
    let id = html.split("name=\"request\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let r = as_person(addr, user, "POST", "/oauth/authorize", &form(&[("request", &id), ("decision", "allow")]), "application/x-www-form-urlencoded");
    assert_eq!(r.status, 303, "{}", r.text());
    let to = r.header("Location").unwrap();
    assert!(to.starts_with(&format!("{REDIRECT}?code=")), "{to}");
    assert!(to.ends_with(&format!("&state={}", enc(STATE))), "{to}");
    to.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string()
}

fn exchange(addr: &str, code: &str, redirect: &str, verifier: &str) -> Reply {
    let pairs = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", "solidcraft-native"),
        ("code_verifier", verifier),
    ];
    app_post(addr, "/oauth/token", &pairs, &fresh_client())
}

/// A full desktop sign-in for `user`: `(access, refresh, device id)`.
fn sign_in(addr: &str, user: &str) -> (String, String, String) {
    let r = exchange(addr, &approve(addr, user, &[]), REDIRECT, VERIFIER);
    assert_eq!(r.status, 200, "{}", r.text());
    let v = r.json();
    (v["access_token"].as_str().unwrap().into(), v["refresh_token"].as_str().unwrap().into(), v["device_id"].as_str().unwrap().into())
}

fn refresh(addr: &str, token: &str) -> Reply {
    app_post(addr, "/oauth/token", &[("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", "solidcraft-native")], &fresh_client())
}

fn bearer(addr: &str, token: &str, method: &str, path: &str) -> Reply {
    request(addr, method, path, &[("Authorization", &format!("Bearer {token}")), ("Content-Type", "application/json")], b"{\"name\":\"x\"}")
}

fn people(addr: &str) {
    ok(&call(addr, "boss", "POST", "/api/v1/teams", json!({"id": "alpha", "name": "Alpha Team"})), "alpha");
    ok(&call(addr, "boss", "POST", "/api/v1/teams", json!({"id": "bravo", "name": "Bravo"})), "bravo");
    for (id, teams) in [("ann", json!({"alpha": "worker"})), ("cat", json!({"alpha": "viewer"})), ("gus", json!({})), ("zed", json!({}))] {
        ok(
            &call(
                addr,
                "boss",
                "POST",
                "/api/v1/admin/users",
                json!({"id": id, "name": id.to_uppercase(), "emails": [format!("{id}@example.com")], "teams": teams}),
            ),
            id,
        );
    }
}

#[test]
fn desktop_sign_in_issues_a_device_that_acts_like_a_personal_token_and_dies_when_revoked() {
    let dir = TempDir::new("signin");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);

    // Discovery, with no sign-in.
    let meta = request(a, "GET", "/.well-known/oauth-authorization-server", &[], b"");
    assert_eq!(meta.status, 200, "{}", meta.text());
    let issuer = format!("http://{a}");
    assert_eq!(meta.json()["issuer"], json!(issuer));
    assert_eq!(meta.json()["token_endpoint"], json!(format!("{issuer}/oauth/token")));
    assert_eq!(meta.json()["code_challenge_methods_supported"], json!(["S256"]));
    let info = call(a, "ann", "GET", "/api/v1/info", Value::Null).json();
    assert_eq!((info["api"].clone(), info["capabilities"]["native_sign_in"].clone()), (json!(3), json!(true)));
    assert_eq!(info["capabilities"]["comments"]["max_reply"], json!(4000));

    // The approval page needs a browser sign-in, and never redirects for a bad client or address.
    let anon = request(a, "GET", &authorize_query(REDIRECT, &[]), &[], b"");
    assert_eq!((anon.status, anon.header("Location")), (401, None), "{}", anon.text());
    for spoof in [
        "http://localhost:53682/cb",
        "https://127.0.0.1:53682/cb",
        "http://evil.example/cb",
        "http://127.0.0.1:53682@evil.example/cb",
        "http://user@127.0.0.1:53682/cb",
        "http://127.0.0.1:53682/cb#frag",
        "http://127.0.0.1:53682/cb?next=http://evil.example",
        "http://127.0.0.1/cb",
        "http://10.0.0.1:53682/cb",
    ] {
        let r = call(a, "ann", "GET", &authorize_query(spoof, &[]), Value::Null);
        assert_eq!((r.status, r.header("Location")), (400, None), "{spoof}: {}", r.text());
    }
    let r = call(a, "ann", "GET", &authorize_query(REDIRECT, &[("client_id", "someone-else")]), Value::Null);
    assert_eq!((r.status, r.header("Location")), (400, None));
    // A plain challenge goes back to the app as an error, with the state.
    let r = call(a, "ann", "GET", &authorize_query(REDIRECT, &[("code_challenge_method", "plain")]), Value::Null);
    assert_eq!(r.status, 303);
    assert!(r.header("Location").unwrap().starts_with(&format!("{REDIRECT}?error=invalid_request")));
    // A bearer token isn't a browser sign-in.
    let token = call(a, "ann", "POST", "/api/v1/tokens", json!({"name": "agent"})).json()["token"].as_str().unwrap().to_string();
    let r = request(a, "GET", &authorize_query(REDIRECT, &[]), &[("Authorization", &format!("Bearer {token}"))], b"");
    assert_eq!(r.status, 403);

    // The approval: the same person, from the server's own page.
    let page = call(a, "ann", "GET", &authorize_query(REDIRECT, &[]), Value::Null);
    let id = page.text().split("name=\"request\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let answer = form(&[("request", &id), ("decision", "allow")]);
    let no_origin = request(
        a,
        "POST",
        "/oauth/authorize",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("Content-Type", "application/x-www-form-urlencoded")],
        &answer,
    );
    assert_eq!(no_origin.status, 403, "{}", no_origin.text());
    let other = as_person(a, "cat", "POST", "/oauth/authorize", &answer, "application/x-www-form-urlencoded");
    assert_eq!((other.status, other.header("Location")), (400, None), "someone else can't answer ann's sign-in");
    let denied =
        as_person(a, "ann", "POST", "/oauth/authorize", &form(&[("request", &id), ("decision", "deny")]), "application/x-www-form-urlencoded");
    assert_eq!(denied.header("Location").as_deref(), Some(format!("{REDIRECT}?error=access_denied&state={}", enc(STATE)).as_str()));

    // The code exchange: the redirect, the client and the verifier must all match.
    let code = approve(a, "ann", &[("nonce", "n-0S6_WzA2Mj")]);
    let r = exchange(a, &code, "http://127.0.0.1:53683/oauth/callback", VERIFIER);
    assert_eq!((r.status, r.json()["error"].clone()), (400, json!("invalid_grant")), "another redirect URI");
    let r = exchange(a, &code, REDIRECT, "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXX");
    assert_eq!((r.status, r.json()["error"].clone()), (400, json!("invalid_grant")), "a PKCE mismatch");
    let r = exchange(a, &code, REDIRECT, "too-short-for-a-verifier");
    assert_eq!((r.status, r.json()["error"].clone()), (400, json!("invalid_request")), "a verifier of the wrong shape");
    let r = app_post(
        a,
        "/oauth/token",
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", REDIRECT), ("client_id", "other"), ("code_verifier", VERIFIER)],
        &fresh_client(),
    );
    assert_eq!((r.status, r.json()["error"].clone()), (401, json!("invalid_client")));
    let r = exchange(a, &code, REDIRECT, VERIFIER);
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.header("Cache-Control").as_deref(), Some("no-store"));
    let v = r.json();
    assert_eq!(
        (v["token_type"].clone(), v["expires_in"].clone(), v["user"].clone(), v["nonce"].clone()),
        (json!("Bearer"), json!(300), json!("ann"), json!("n-0S6_WzA2Mj"))
    );
    let access = v["access_token"].as_str().unwrap().to_string();
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").json()["id"], json!("ann"));
    // A replayed code is refused, and the device its first use made is signed out.
    let r = exchange(a, &code, REDIRECT, VERIFIER);
    assert_eq!((r.status, r.json()["error"].clone()), (400, json!("invalid_grant")));
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401, "the replayed code's device is revoked");

    // A device acts like a personal token without admin tools.
    let (access, refresh_token, device) = sign_in(a, "ann");
    assert_eq!(bearer(a, &access, "GET", "/api/v1/library").status, 200);
    assert_eq!(bearer(a, &access, "POST", "/api/v1/tokens").status, 403, "a device can't make tokens");
    assert_eq!(bearer(a, &access, "GET", "/api/v1/admin/users").status, 403);
    let listed = call(a, "ann", "GET", "/api/v1/tokens", Value::Null).json();
    let mine = listed["tokens"].as_array().unwrap().iter().find(|t| t["id"] == json!(device)).cloned().unwrap();
    assert_eq!((mine["kind"].clone(), mine["name"].clone()), (json!("device"), json!("test laptop")));
    assert!(mine["last_used"].as_u64().is_some());
    let admin_view = call(a, "boss", "GET", "/api/v1/admin/users/ann/tokens", Value::Null).json();
    assert!(admin_view["tokens"].as_array().unwrap().iter().any(|t| t["id"] == json!(device)), "{admin_view}");

    // Refresh rotates both tokens; a reused refresh token ends the device.
    let r = refresh(a, &refresh_token);
    assert_eq!(r.status, 200, "{}", r.text());
    let (access2, refresh2) = (r.json()["access_token"].as_str().unwrap().to_string(), r.json()["refresh_token"].as_str().unwrap().to_string());
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401, "the old access token ends with the refresh");
    assert_eq!(bearer(a, &access2, "GET", "/api/v1/me").status, 200);
    let r = refresh(a, &refresh_token);
    assert_eq!((r.status, r.json()["error"].clone()), (400, json!("invalid_grant")), "a reused refresh token");
    assert_eq!(bearer(a, &access2, "GET", "/api/v1/me").status, 401, "reuse revokes the device");
    assert_eq!(refresh(a, &refresh2).status, 400, "the whole device");

    // Sign out from the app.
    let (access, refresh_token, _) = sign_in(a, "ann");
    let r = app_post(a, "/oauth/revoke", &[("token", &refresh_token)], &fresh_client());
    assert_eq!(r.status, 200);
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401);
    assert_eq!(app_post(a, "/oauth/revoke", &[("token", "scdrt_unknown")], &fresh_client()).status, 200, "unknown is fine too");

    // Revoked from the browser's token page: refused on the very next request.
    let (access, _, device) = sign_in(a, "ann");
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 200);
    assert_eq!(call(a, "ann", "DELETE", &format!("/api/v1/tokens/{device}"), Value::Null).status, 204);
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401);

    // Revoked by an admin.
    let (access, _, device) = sign_in(a, "ann");
    assert_eq!(call(a, "boss", "DELETE", &format!("/api/v1/admin/tokens/{device}"), Value::Null).status, 204);
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401);

    // Offboarding ends every device.
    let (access, refresh_token, _) = sign_in(a, "ann");
    let off = call(a, "boss", "POST", "/api/v1/admin/users/ann:disable", Value::Null);
    ok(&off, "disable");
    assert!(off.json()["pats_revoked"].as_u64().unwrap() >= 2, "{}", off.text());
    assert_eq!(bearer(a, &access, "GET", "/api/v1/me").status, 401);
    assert_eq!(refresh(a, &refresh_token).status, 400);
    let page = call(a, "ann", "GET", &authorize_query(REDIRECT, &[]), Value::Null);
    assert_eq!((page.status, page.header("Location")), (403, None), "a disabled person can't approve a device");

    // Guessing codes from one address gets slowed down.
    let mut last = 0;
    for _ in 0..22 {
        let pairs = [
            ("grant_type", "authorization_code"),
            ("code", "nope"),
            ("redirect_uri", REDIRECT),
            ("client_id", "solidcraft-native"),
            ("code_verifier", VERIFIER),
        ];
        last = app_post(a, "/oauth/token", &pairs, "10.200.0.1").status;
    }
    assert_eq!(last, 429);
    assert_eq!(bearer(a, &token, "GET", "/api/v1/health").status, 200, "the server still answers");
}

#[test]
fn the_library_lists_only_what_the_caller_reaches() {
    let dir = TempDir::new("library");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    for (id, private) in [("p1", false), ("priv", true)] {
        ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": id, "name": format!("Project {id}"), "private": private})), id);
    }
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {"ann": "worker"}})), "priv");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/p1", json!({"members": {"gus": "worker"}})), "guest");
    for file in [
        "teams/alpha/b.sc",
        "teams/alpha/a.sc",
        "teams/alpha/c.sc",
        "teams/alpha/p1/g.sc",
        "teams/alpha/priv/z.sc",
        "teams/bravo/hidden.sc",
        "teams/bravo/out/shared.sc",
    ] {
        ok(&call(a, "boss", "PUT", &format!("/api/v1/files/{file}"), json!(file)), file);
    }

    // Sources.
    let src = call(a, "ann", "GET", "/api/v1/library", Value::Null).json();
    let locs: Vec<&str> = src["sources"].as_array().unwrap().iter().map(|s| s["location"].as_str().unwrap()).collect();
    assert_eq!(locs, ["path:teams/alpha", "path:users/ann", "recent", "shared"], "{src}");
    let projects: Vec<&str> = src["sources"][0]["projects"].as_array().unwrap().iter().map(|p| p["location"].as_str().unwrap()).collect();
    assert_eq!(projects, ["path:teams/alpha/p1", "path:teams/alpha/priv"]);
    let cat = call(a, "cat", "GET", "/api/v1/library", Value::Null).json();
    assert_eq!(cat["sources"][0]["projects"].as_array().unwrap().len(), 1, "a private project cat isn't on: {cat}");
    let gus = call(a, "gus", "GET", "/api/v1/library", Value::Null).json();
    assert_eq!((gus["sources"][0]["location"].clone(), gus["sources"][0]["guest"].clone()), (json!("path:teams/alpha/p1"), json!(true)), "{gus}");
    assert!(!gus.to_string().contains("priv") && !gus.to_string().contains("bravo"));

    // A page, its cursor and its revision.
    let page = call(a, "ann", "GET", "/api/v1/library?location=path:teams/alpha&limit=3", Value::Null);
    ok(&page, "page 1");
    let v = page.json();
    let names: Vec<&str> = v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["p1", "priv", "a.sc"], "folders first, then by name");
    assert_eq!((v["total"].clone(), v["ancestors"][0]["name"].clone()), (json!(5), json!("Alpha Team")));
    assert_eq!(v["entries"][2]["can"]["edit"], json!(true));
    let tag = page.header("ETag").unwrap();
    assert_eq!(tag, format!("\"{}\"", v["revision"].as_str().unwrap()));
    let again = as_person(a, "ann", "GET", "/api/v1/library?location=path:teams/alpha&limit=3", b"", "application/json");
    assert_eq!(again.json()["revision"], v["revision"]);
    let not_modified = request(
        a,
        "GET",
        "/api/v1/library?location=path:teams/alpha&limit=3",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("If-None-Match", &tag)],
        b"",
    );
    assert_eq!(not_modified.status, 304);
    let cursor = v["next_cursor"].as_str().unwrap().to_string();
    let page2 = call(a, "ann", "GET", &format!("/api/v1/library?location=path:teams/alpha&limit=3&cursor={}", enc(&cursor)), Value::Null).json();
    let names: Vec<&str> = page2["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!((names, page2["next_cursor"].clone()), (vec!["b.sc", "c.sc"], Value::Null));
    let desc = call(a, "ann", "GET", "/api/v1/library?location=path:teams/alpha&order=desc&filter=B", Value::Null).json();
    assert_eq!(desc["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect::<Vec<_>>(), ["b.sc"]);
    // A change under the cursor: start again.
    ok(&call(a, "boss", "PUT", "/api/v1/files/teams/alpha/d.sc", json!("d")), "d");
    let stale = call(a, "ann", "GET", &format!("/api/v1/library?location=path:teams/alpha&limit=3&cursor={}", enc(&cursor)), Value::Null);
    assert_eq!((stale.status, stale.json()["code"].clone()), (409, json!("stale_cursor")));
    // Hidden places are 404, the same as missing ones.
    for (who, loc) in [
        ("ann", "path:teams/bravo"),
        ("cat", "path:teams/alpha/priv"),
        ("gus", "path:teams/alpha"),
        ("ann", "path:teams/nope"),
        ("ann", "path:../etc"),
    ] {
        let r = call(a, who, "GET", &format!("/api/v1/library?location={}", enc(loc)), Value::Null);
        assert!(r.status == 404 || r.status == 400, "{who} {loc}: {} {}", r.status, r.text());
        assert!(!r.text().contains("hidden.sc"));
    }
    let guest_page = call(a, "gus", "GET", "/api/v1/library?location=path:teams/alpha/p1", Value::Null).json();
    assert_eq!(guest_page["ancestors"].as_array().unwrap().len(), 1, "a guest's breadcrumbs start at their project: {guest_page}");
    assert_eq!(guest_page["ancestors"][0]["name"], json!("Project p1"));
    assert_eq!(call(a, "ann", "GET", "/api/v1/library?location=path:teams/alpha&limit=500", Value::Null).status, 400);

    // Shared with me: the item, never its parents.
    ok(&call(a, "boss", "POST", "/api/v1/teams/bravo/shares", json!({"path": "teams/bravo/out", "to": "user:zed", "can": "read"})), "share");
    let shared = call(a, "zed", "GET", "/api/v1/library?location=shared", Value::Null).json();
    assert_eq!(shared["entries"].as_array().unwrap().len(), 1, "{shared}");
    assert_eq!((shared["entries"][0]["path"].clone(), shared["entries"][0]["shared"]["by"].clone()), (json!("teams/bravo/out"), json!("boss")));
    let inside = call(a, "zed", "GET", "/api/v1/library?location=path:teams/bravo/out", Value::Null).json();
    assert_eq!(inside["entries"][0]["name"], json!("shared.sc"));
    let crumbs: Vec<&str> = inside["ancestors"].as_array().unwrap().iter().map(|c| c["location"].as_str().unwrap()).collect();
    assert_eq!(crumbs, ["path:teams/bravo/out"], "no team above the share");
    assert!(!inside.to_string().contains("hidden.sc"));

    // Recent: only what was opened, only while it's reachable.
    assert_eq!(call(a, "ann", "POST", "/api/v1/me/recent", json!({"path": "teams/alpha/a.sc"})).status, 204);
    assert_eq!(call(a, "ann", "POST", "/api/v1/me/recent", json!({"path": "teams/alpha/priv/z.sc"})).status, 204);
    assert_eq!(call(a, "ann", "POST", "/api/v1/me/recent", json!({"path": "teams/bravo/hidden.sc"})).status, 404);
    assert_eq!(call(a, "ann", "POST", "/api/v1/me/recent", json!({"path": "teams/alpha/nope.sc"})).status, 404);
    let recent = call(a, "ann", "GET", "/api/v1/library?location=recent", Value::Null).json();
    let paths: Vec<&str> = recent["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["teams/alpha/priv/z.sc", "teams/alpha/a.sc"], "newest first");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {}})), "ann off priv");
    let recent = call(a, "ann", "GET", "/api/v1/library?location=recent", Value::Null).json();
    assert_eq!(recent["entries"].as_array().unwrap().len(), 1, "a file ann can't see any more drops off: {recent}");
    assert_eq!(call(a, "ann", "DELETE", "/api/v1/me/recent", Value::Null).status, 204);
    assert_eq!(call(a, "ann", "GET", "/api/v1/library?location=recent", Value::Null).json()["total"], json!(0));

    // Attention: unread notifications by source, with a cheap poll.
    let quiet = call(a, "ann", "GET", "/api/v1/attention", Value::Null);
    assert_eq!(quiet.json()["unread"], json!(0));
    ok(&call(a, "boss", "POST", "/api/v1/comments/teams/alpha/a.sc", json!({"text": "look @ann"})), "comment");
    ok(&call(a, "boss", "POST", "/api/v1/comments/teams/bravo/hidden.sc", json!({"text": "@ann can't see this"})), "hidden comment");
    let att = call(a, "ann", "GET", "/api/v1/attention", Value::Null);
    let v = att.json();
    assert_eq!((v["unread"].clone(), v["locations"].clone()), (json!(1), json!([{"location": "path:teams/alpha", "unread": 1}])), "{v}");
    let tag = att.header("ETag").unwrap();
    let r = request(
        a,
        "GET",
        "/api/v1/attention",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("If-None-Match", &tag)],
        b"",
    );
    assert_eq!(r.status, 304);
    let seq = v["seq"].as_u64().unwrap();
    ok(&call(a, "ann", "POST", "/api/v1/notifications:read", json!({"seq": seq})), "read");
    assert_eq!(call(a, "ann", "GET", "/api/v1/attention", Value::Null).json()["unread"], json!(0));
    assert_eq!(call(a, "ann", "GET", "/api/v1/library", Value::Null).json()["unread"], json!(0));
}

#[test]
fn granted_folders_are_sources_with_the_access_they_give() {
    let dir = TempDir::new("grants");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    for file in ["standard/bolt.sc", "rnd/rig.sc"] {
        ok(&call(a, "boss", "PUT", &format!("/api/v1/files/{file}"), json!(file)), file);
    }
    let grants = json!({"grants": [
        {"path": "standard", "who": ["ann"], "can": "read"},
        {"path": "rnd", "who": ["gus"], "can": "write"},
        {"path": "teams/alpha", "who": ["gus"], "can": "read"},
    ]});
    ok(&call(a, "boss", "PUT", "/api/v1/admin/grants", grants), "grants");
    let grant_sources = |user: &str| -> Vec<Value> {
        let v = call(a, user, "GET", "/api/v1/library", Value::Null).json();
        v["sources"].as_array().unwrap().iter().filter(|s| s["kind"] == "grant").cloned().collect()
    };

    // A read grant: listed with its access, opens, never saves.
    assert_eq!(grant_sources("ann"), [json!({"location": "path:standard", "kind": "grant", "name": "standard", "can": "read"})]);
    let page = call(a, "ann", "GET", "/api/v1/library?location=path:standard", Value::Null).json();
    assert_eq!((page["can"]["save"].clone(), page["entries"][0]["name"].clone()), (json!(false), json!("bolt.sc")), "{page}");
    assert_eq!(call(a, "ann", "GET", "/api/v1/files/standard/bolt.sc", Value::Null).status, 200);
    assert_eq!(call(a, "ann", "PUT", "/api/v1/files/standard/bolt.sc", json!("changed")).status, 403);
    assert_eq!(call(a, "ann", "PUT", "/api/v1/files/standard/new.sc", json!("new")).status, 403);

    // A write grant saves; a grant inside a team stays the team's, not a source of its own.
    assert_eq!(grant_sources("gus"), [json!({"location": "path:rnd", "kind": "grant", "name": "rnd", "can": "write"})]);
    let page = call(a, "gus", "GET", "/api/v1/library?location=path:rnd", Value::Null).json();
    assert_eq!(page["can"]["save"], json!(true), "{page}");
    ok(&call(a, "gus", "PUT", "/api/v1/files/rnd/rig.sc", json!("saved")), "gus saves");
    ok(&call(a, "gus", "PUT", "/api/v1/files/rnd/new.sc", json!("new")), "gus saves a new file");

    // No grants: no grant sources.
    assert!(grant_sources("zed").is_empty());

    // A revoked grant disappears, and its folder with it.
    ok(&call(a, "boss", "PUT", "/api/v1/admin/grants", json!({"grants": [{"path": "rnd", "who": ["gus"], "can": "write"}]})), "revoke");
    assert!(grant_sources("ann").is_empty());
    assert_eq!(call(a, "ann", "GET", "/api/v1/library?location=path:standard", Value::Null).status, 404);
    assert_eq!(grant_sources("gus").len(), 1);
}

#[test]
fn a_call_for_another_account_changes_nothing() {
    let dir = TempDir::new("subject");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    let origin = format!("http://{a}");
    let as_ann_for = |subject: &str, method: &str, path: &str, body: &[u8]| {
        let headers = [
            ("X-Serve-Proxy-Secret", PROXY_SECRET),
            ("X-Forwarded-Email", "ann@example.com"),
            ("Origin", origin.as_str()),
            ("X-SolidCraft-Subject", subject),
        ];
        request(a, method, path, &headers, body)
    };
    let file = dir.0.join("data/teams/alpha/x.sc");
    for (method, path) in [("PUT", "/api/v1/files/teams/alpha/x.sc"), ("POST", "/api/v1/me/recent"), ("DELETE", "/api/v1/files/teams/alpha/x.sc")] {
        let r = as_ann_for("cat", method, path, b"{\"path\":\"teams/alpha/x.sc\"}");
        assert_eq!((r.status, r.json()["code"].clone()), (409, json!("account_changed")), "{method} {path}: {}", r.text());
        assert!(!r.text().contains("ann"), "the answer doesn't name who is signed in");
        assert!(!file.exists(), "{method} changed nothing");
    }
    let r = as_ann_for("ann", "PUT", "/api/v1/files/teams/alpha/x.sc", b"saved");
    assert_eq!(r.status / 100, 2, "the right account goes through: {}", r.text());
    let before = std::fs::read(&file).unwrap();
    assert_eq!(as_ann_for("cat", "DELETE", "/api/v1/files/teams/alpha/x.sc", b"").status, 409);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let audit = std::fs::read_to_string(dir.0.join("state/audit.log")).unwrap_or_default();
    assert!(!audit.lines().any(|l| l.contains("\"status\":409")), "no audit line for a refused call");
    // A device bearer is checked the same way.
    let (access, _, _) = sign_in(a, "ann");
    let r = request(a, "GET", "/api/v1/me", &[("Authorization", &format!("Bearer {access}")), ("X-SolidCraft-Subject", "cat")], b"");
    assert_eq!(r.status, 409);
}

/// The real reply the desktop app's tests read (`tests/fixtures/teams/`), so a change to what the
/// server sends shows up there too. Times, sizes and tags change from run to run and are left as
/// they were captured. `TEAMS_REPLIES_BLESS=1` writes the reply as it is now.
fn pinned_reply(name: &str, reply: &Value) {
    fn steady(v: &Value) -> Value {
        match v {
            Value::Object(o) => o
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        if matches!(k.as_str(), "since" | "modified" | "etag" | "size" | "time" | "job" | "elapsed" | "expires") && !v.is_null() {
                            json!(0)
                        } else {
                            steady(v)
                        },
                    )
                })
                .collect(),
            Value::Array(a) => a.iter().map(steady).collect(),
            other => other.clone(),
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/teams").join(name);
    if std::env::var_os("TEAMS_REPLIES_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(reply).unwrap() + "\n").unwrap();
    }
    let pinned: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        steady(reply),
        steady(&pinned),
        "{name}: the server's reply changed; run with TEAMS_REPLIES_BLESS=1 and check the desktop tests that read it"
    );
}

/// A design that inserts the team file `item`, as Insert into assembly saves it.
fn design_inserting(item: &str) -> String {
    design_inserting_at(item, "\"one\"")
}

/// [`design_inserting`] with the reference made from `revision` (the file's ETag then).
fn design_inserting_at(item: &str, revision: &str) -> String {
    let mut part = solidcraft_engine::Session::default();
    part.execute("solid.box", &json!({"length": 10, "width": 20, "height": 5})).unwrap();
    let document = part.doc.to_json_checked().unwrap();
    let mut assembly = solidcraft_engine::Session::default();
    let reference = json!({"backend": "solidcraft-server", "source": "https://cad.example.org", "item": item, "revision": revision});
    assembly.execute("component.insert_design", &json!({"document": document, "reference": reference, "structure": false})).unwrap();
    assembly.doc.to_json_checked().unwrap()
}

#[test]
fn the_hub_sees_who_has_a_file_open_and_which_designs_use_it() {
    let dir = TempDir::new("presence");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": "priv", "name": "Private", "private": true})), "priv");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {"ann": "worker"}})), "priv members");
    let bracket = "teams/alpha/bracket.solidcraft";
    let mut part = solidcraft_engine::Session::default();
    part.execute("solid.box", &json!({"length": 10, "width": 20, "height": 5})).unwrap();
    let put = |path: &str, text: &str| ok(&as_person(a, "boss", "PUT", &format!("/api/v1/files/{path}"), text.as_bytes(), "application/json"), path);
    put(bracket, &part.doc.to_json_checked().unwrap());
    put("teams/alpha/frame.solidcraft", &design_inserting(bracket));
    put("teams/alpha/priv/secret.solidcraft", &design_inserting(bracket));

    // Used in: cat sees the frame and only counts the private design; ann sees both.
    let cat = call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    let used: Vec<&str> = cat["used_in"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!((used, cat["used_in_hidden"].clone()), (vec!["teams/alpha/frame.solidcraft"], json!(1)), "{cat}");
    assert!(!cat.to_string().contains("secret"), "{cat}");
    assert_eq!(cat["used_in"][0]["can"]["view"], json!(true), "a linked design comes with what may be done with it");
    let ann = call(a, "ann", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((ann["used_in"].as_array().unwrap().len(), ann["used_in_hidden"].clone()), (2, json!(0)), "{ann}");
    let frame = call(a, "cat", "GET", "/api/v1/item/teams/alpha/frame.solidcraft", Value::Null).json();
    assert_eq!(frame["uses"][0]["path"], json!(bracket), "{frame}");

    // Opened by: ann opens it; cat sees her in the details and the listing, ann doesn't see herself.
    let opened = call(a, "ann", "POST", "/api/v1/presence", json!({"path": bracket, "open": true}));
    ok(&opened, "ann opens");
    assert_eq!(opened.json()["opened_by"], json!([]));
    let cat = call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((cat["opened_by"][0]["id"].clone(), cat["opened_by"][0]["name"].clone()), (json!("ann"), json!("ANN")), "{cat}");
    pinned_reply("item-reply.json", &cat);
    let listing = call(a, "cat", "GET", "/api/v1/library?location=path:teams/alpha", Value::Null).json();
    let row = listing["entries"].as_array().unwrap().iter().find(|e| e["path"] == json!(bracket)).unwrap().clone();
    assert_eq!(row["opened_by"][0]["id"], json!("ann"), "{row}");
    let mine = call(a, "ann", "POST", "/api/v1/presence", json!({"path": bracket, "open": true})).json();
    assert_eq!(mine["opened_by"], json!([]), "a heartbeat keeps ann's own entry out of her answer");
    // Someone who can't see the file can't say they have it open, or learn it's there.
    let zed = call(a, "zed", "POST", "/api/v1/presence", json!({"path": "teams/alpha/priv/secret.solidcraft", "open": true}));
    assert_eq!(zed.status, 404);
    let cat_secret = call(a, "cat", "POST", "/api/v1/presence", json!({"path": "teams/alpha/priv/secret.solidcraft", "open": true}));
    assert_eq!(cat_secret.status, 404);
    ok(&call(a, "ann", "POST", "/api/v1/presence", json!({"path": bracket, "open": false})), "ann closes");
    let cat = call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!(cat["opened_by"], json!([]), "{cat}");

    // A guest on one project has it open: team members see a count, not a name, and the guest
    // sees the team member the same way.
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": "p1", "name": "Project p1", "private": false})), "p1");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/p1", json!({"members": {"gus": "worker"}})), "gus on p1");
    let guest_file = "teams/alpha/p1/g.solidcraft";
    put(guest_file, &part.doc.to_json_checked().unwrap());
    ok(&call(a, "gus", "POST", "/api/v1/presence", json!({"path": guest_file, "open": true})), "gus opens");
    let seen = call(a, "ann", "POST", "/api/v1/presence", json!({"path": guest_file, "open": true})).json();
    assert_eq!((seen["opened_by"].clone(), seen["opened_by_hidden"].clone()), (json!([]), json!(1)), "{seen}");
    assert!(!seen.to_string().contains("gus") && !seen.to_string().contains("GUS"), "{seen}");
    let item = call(a, "cat", "GET", &format!("/api/v1/item/{guest_file}"), Value::Null).json();
    assert_eq!((item["opened_by"].as_array().unwrap().len(), item["opened_by_hidden"].clone()), (1, json!(1)), "cat sees ann, counts gus: {item}");
    assert_eq!(item["opened_by"][0]["id"], json!("ann"));
    let guest = call(a, "gus", "GET", &format!("/api/v1/item/{guest_file}"), Value::Null).json();
    assert_eq!((guest["opened_by"].clone(), guest["opened_by_hidden"].clone()), (json!([]), json!(1)), "{guest}");

    // A design saved outside the Hub (in a Git checkout, say) links its parts by a path next to
    // it: that resolves from where the design is on the server.
    let mut beside: Value = serde_json::from_str(&design_inserting(bracket)).unwrap();
    for link in beside["links"].as_object_mut().unwrap().values_mut() {
        link.as_object_mut().unwrap().remove("reference");
        link["path"] = json!("../bracket.solidcraft");
    }
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": "sub", "name": "Sub", "private": false})), "sub");
    put("teams/alpha/sub/frame-git.solidcraft", &beside.to_string());
    let frame = call(a, "cat", "GET", "/api/v1/item/teams/alpha/sub/frame-git.solidcraft", Value::Null).json();
    assert_eq!(frame["uses"][0]["path"], json!(bracket), "{frame}");

    // A save that drops the insert takes the frame out of Used in.
    put("teams/alpha/sub/frame-git.solidcraft", &part.doc.to_json_checked().unwrap());
    put("teams/alpha/frame.solidcraft", &part.doc.to_json_checked().unwrap());
    let cat = call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((cat["used_in"].clone(), cat["used_in_hidden"].clone()), (json!([]), json!(1)), "{cat}");
}

#[test]
fn shares_need_a_person_and_shared_with_me_lists_what_the_resolver_counts() {
    let dir = TempDir::new("shares");
    let s = start_with(&dir.0, Some(SERVER_TOKEN));
    let a = s.addr.as_str();
    people(a);
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": "priv", "name": "Private", "private": true})), "priv");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {"ann": "worker"}})), "priv members");
    let inside = "teams/alpha/priv/v.sc";
    ok(&call(a, "boss", "PUT", &format!("/api/v1/files/{inside}"), json!("v")), inside);
    let auth = format!("Bearer {SERVER_TOKEN}");
    let body = json!({"path": inside, "to": "user:cat", "can": "view"}).to_string();
    let token_share =
        request(a, "POST", "/api/v1/teams/alpha/shares", &[("Authorization", auth.as_str()), ("Content-Type", "application/json")], body.as_bytes());
    // The server's token isn't a person: its share would give nothing, so it's refused, saying why.
    assert_eq!((token_share.status, token_share.json()["code"].clone()), (403, json!("sharer_not_a_person")), "{}", token_share.text());
    assert!(token_share.text().contains("sign in as yourself"), "{}", token_share.text());
    let listed = call(a, "boss", "GET", "/api/v1/teams/alpha/shares", Value::Null).json();
    assert_eq!(listed, json!([]), "nothing was recorded: {listed}");

    // cat (a viewer in the team, not on the private project) gets a view share of a file inside
    // it from a signed-in admin. The resolver counts it, so Shared with me lists it.
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/shares", json!({"path": inside, "to": "user:cat", "can": "view"})), "boss shares");
    let shared = call(a, "cat", "GET", "/api/v1/library?location=shared", Value::Null).json();
    let paths: Vec<&str> = shared["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!(paths, [inside], "{shared}");
    let item = call(a, "cat", "GET", &format!("/api/v1/item/{inside}"), Value::Null);
    ok(&item, "cat sees the shared file");
    // The private project itself stays out of cat's team folder: opening it would be a 404 that
    // gives away its name. ann, who is on it, still sees it.
    let names =
        |v: &Value, key: &str| -> Vec<String> { v[key].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_string()).collect() };
    let library = call(a, "cat", "GET", "/api/v1/library?location=path:teams/alpha", Value::Null).json();
    assert!(!names(&library, "entries").iter().any(|p| p.contains("priv")), "{library}");
    let folder = call(a, "cat", "GET", "/api/v1/folder/teams/alpha", Value::Null);
    ok(&folder, "cat lists the team folder");
    assert!(!folder.text().contains("priv"), "{}", folder.text());
    let with_can = call(a, "cat", "GET", "/api/v1/folder/teams/alpha?with=can", Value::Null);
    assert!(!with_can.text().contains("priv"), "{}", with_can.text());
    assert_eq!(call(a, "cat", "GET", "/api/v1/library?location=path:teams/alpha/priv", Value::Null).status, 404);
    let ann = call(a, "ann", "GET", "/api/v1/folder/teams/alpha", Value::Null).json();
    assert!(names(&ann, "folders").contains(&"teams/alpha/priv".to_string()), "{ann}");
    // Someone the share isn't to sees nothing of it.
    let gus = call(a, "gus", "GET", "/api/v1/library?location=shared", Value::Null).json();
    assert_eq!(gus["entries"], json!([]), "{gus}");
}

/// Asks after compare `job` until it isn't running any more.
fn until_done(addr: &str, user: &str, job: &str) -> Value {
    for _ in 0..600 {
        let r = call(addr, user, "GET", &format!("/api/v1/compare/{job}"), Value::Null);
        ok(&r, "compare status");
        let v = r.json();
        if v["state"] != json!("running") {
            return v;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("compare {job} still running after 30 s");
}

fn put_file(addr: &str, user: &str, path: &str, bytes: &[u8]) -> Reply {
    as_person(addr, user, "PUT", &format!("/api/v1/files/{path}"), bytes, "application/octet-stream")
}

/// A design container with its display meshes, as the app's Save writes it: a box of `height`.
fn saved_box(height: f64) -> Vec<u8> {
    saved_box_with(height, true)
}

/// [`saved_box`], with or without the preview a compare reads.
/// `preview: false` also leaves out the saved model, which a reader would otherwise mesh as the preview.
fn saved_box_with(height: f64, preview: bool) -> Vec<u8> {
    let mut part = solidcraft_engine::Session::default();
    part.execute("solid.box", &json!({"length": 10, "width": 20, "height": height})).unwrap();
    // Tests run in parallel and may save the same box, so each save gets its own file.
    static SAVES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("solidcraft-p3a-box-{}-{n}.solidcraft", std::process::id()));
    part.execute("file.save", &json!({"path": path, "preview": preview, "cache": preview})).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}.bak", path.display()));
    bytes
}

#[test]
fn saves_keep_versions_and_a_reservation_keeps_others_from_saving_over_it() {
    let dir = TempDir::new("versions");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    for (id, role) in [("dan", "worker"), ("mia", "manager")] {
        ok(
            &call(a, "boss", "POST", "/api/v1/admin/users", json!({"id": id, "name": id.to_uppercase(), "emails": [format!("{id}@example.com")]})),
            id,
        );
        ok(&call(a, "boss", "PUT", &format!("/api/v1/teams/alpha/members/{id}"), json!({"role": role})), role);
    }
    let bracket = "teams/alpha/bracket.solidcraft";
    let (one, two) = (saved_box(5.0), saved_box(8.0));
    let put = |user: &str, bytes: &[u8], query: &str| {
        as_person(a, user, "PUT", &format!("/api/v1/files/{bracket}{query}"), bytes, "application/octet-stream")
    };

    // Every save is a version; saving the same bytes again isn't a new one.
    let first = put("ann", &one, "");
    ok(&first, "v1");
    assert_eq!(first.header("X-SolidCraft-Version").as_deref(), Some("1"));
    assert_eq!(put("ann", &two, "").header("X-SolidCraft-Version").as_deref(), Some("2"));
    let same = put("ann", &two, "");
    ok(&same, "same bytes");
    assert_eq!(same.header("X-SolidCraft-Version"), None, "no change, no version");

    // A viewer sees the list (newest first, who and when) but may not open an old one.
    let cat = call(a, "cat", "GET", &format!("/api/v1/versions/{bracket}"), Value::Null).json();
    let numbers: Vec<u64> = cat["versions"].as_array().unwrap().iter().map(|v| v["version"].as_u64().unwrap()).collect();
    assert_eq!(numbers, [2, 1], "{cat}");
    assert_eq!((cat["versions"][0]["current"].clone(), cat["versions"][0]["by"]["name"].clone()), (json!(true), json!("ANN")), "{cat}");
    assert_eq!((cat["version_can"]["list"].clone(), cat["version_can"]["open"].clone()), (json!(true), json!(false)), "{cat}");
    assert_eq!(as_person(a, "cat", "GET", &format!("/api/v1/files/{bracket}?version=1"), b"", "").status, 403);
    // Someone who can't see the file learns nothing.
    assert_eq!(call(a, "zed", "GET", &format!("/api/v1/versions/{bracket}"), Value::Null).status, 404);
    // A worker opens version 1 read-only: exactly the bytes saved then.
    let old = as_person(a, "dan", "GET", &format!("/api/v1/files/{bracket}?version=1"), b"", "");
    ok(&old, "open v1");
    assert_eq!(old.body, one, "version 1's bytes");

    // Ann reserves it: others see who and since when, in the details and in the listing.
    ok(&call(a, "ann", "POST", &format!("/api/v1/reservations/{bracket}"), Value::Null), "ann reserves");
    let item = call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((item["reserved_by"]["name"].clone(), item["reserved_by"]["mine"].clone()), (json!("ANN"), json!(false)), "{item}");
    pinned_reply("item-reserved-reply.json", &call(a, "cat", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json());
    pinned_reply("versions-reply.json", &call(a, "dan", "GET", &format!("/api/v1/versions/{bracket}"), Value::Null).json());
    let listing = call(a, "cat", "GET", "/api/v1/library?location=path:teams/alpha", Value::Null).json();
    let row = listing["entries"].as_array().unwrap().iter().find(|e| e["path"] == json!(bracket)).unwrap().clone();
    assert_eq!(row["reserved_by"]["id"], json!("ann"), "{row}");
    let mine = call(a, "ann", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((mine["reserved_by"]["mine"].clone(), mine["version_can"]["release"].clone()), (json!(true), json!(true)), "{mine}");

    // Nobody else saves, deletes, moves, restores or reserves it: not a worker, not an admin.
    let refused = put("dan", &one, "");
    assert_eq!((refused.status, refused.json()["code"].clone()), (423, json!("reserved")), "{}", refused.text());
    assert_eq!(put("boss", &one, "").status, 423, "admins break a reservation first, which is audited");
    assert_eq!(as_person(a, "dan", "DELETE", &format!("/api/v1/files/{bracket}"), b"", "").status, 423);
    assert_eq!(call(a, "dan", "POST", &format!("/api/v1/files/{bracket}:move"), json!({"to": "teams/alpha/b2.solidcraft"})).status, 423);
    assert_eq!(call(a, "dan", "POST", &format!("/api/v1/versions/{bracket}:promote"), json!({"version": 1})).status, 423);
    assert_eq!(call(a, "dan", "POST", &format!("/api/v1/reservations/{bracket}"), Value::Null).status, 423);
    // A worker can't break it; the details say so before anyone tries.
    let dan = call(a, "dan", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((dan["version_can"]["break"].clone(), dan["version_can"]["restore"].clone()), (json!(false), json!(false)), "{dan}");
    assert_eq!(call(a, "dan", "DELETE", &format!("/api/v1/reservations/{bracket}"), Value::Null).status, 403);

    // Ann saves and lets go in one step.
    let released = put("ann", &one, "?release=true");
    assert_eq!(released.header("X-SolidCraft-Version").as_deref(), Some("3"), "{}", released.text());
    let item = call(a, "dan", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((item["reserved_by"].clone(), item["version_can"]["reserve"].clone()), (Value::Null, json!(true)), "{item}");

    // A manager breaks Ann's reservation: allowed, audited, and Ann is told.
    ok(&call(a, "ann", "POST", &format!("/api/v1/reservations/{bracket}"), Value::Null), "ann reserves again");
    let mia = call(a, "mia", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!(mia["version_can"]["break"], json!(true), "{mia}");
    // Releasing only your own (what Save's "Release reservation" sends) never breaks someone else's.
    let kept = call(a, "mia", "DELETE", &format!("/api/v1/reservations/{bracket}?mine=true"), Value::Null);
    ok(&kept, "mine only");
    assert_eq!(kept.json()["reserved_by"]["id"], json!("ann"), "{}", kept.text());
    ok(&call(a, "mia", "DELETE", &format!("/api/v1/reservations/{bracket}"), Value::Null), "mia breaks it");
    let audit = call(a, "boss", "GET", "/api/v1/admin/audit?action=reservation.break", Value::Null).json();
    let line = audit.as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (line["actor"].clone(), line["target"].clone(), line["before"]["by"].clone()),
        (json!("mia"), json!(bracket), json!("ann")),
        "{audit}"
    );
    let told = call(a, "ann", "GET", "/api/v1/notifications", Value::Null).text();
    assert!(told.contains("reservation.break"), "{told}");

    // Version 1 made current again: a new version with its bytes, the later ones kept.
    let promoted = call(a, "dan", "POST", &format!("/api/v1/versions/{bracket}:promote"), json!({"version": 2, "note": "back to the tall one"}));
    ok(&promoted, "promote");
    assert_eq!((promoted.json()["version"].clone(), promoted.json()["restored_from"].clone()), (json!(4), json!(2)));
    assert_eq!(as_person(a, "dan", "GET", &format!("/api/v1/files/{bracket}"), b"", "").body, two);
    let list = call(a, "dan", "GET", &format!("/api/v1/versions/{bracket}"), Value::Null).json();
    assert_eq!(
        (list["versions"][0]["restored_from"].clone(), list["versions"][0]["note"].clone()),
        (json!(2), json!("back to the tall one")),
        "{list}"
    );
    assert_eq!(call(a, "cat", "POST", &format!("/api/v1/versions/{bracket}:promote"), json!({"version": 1})).status, 403, "a viewer can't");

    // A reservation lapses once its holder can't write the file any more.
    ok(&call(a, "dan", "POST", &format!("/api/v1/reservations/{bracket}"), Value::Null), "dan reserves");
    assert_eq!(put("ann", &one, "").status, 423);
    ok(&call(a, "boss", "PUT", "/api/v1/teams/alpha/members/dan", json!({"role": "viewer"})), "dan becomes a viewer");
    ok(&put("ann", &one, ""), "dan's reservation lapsed");

    // A move takes the history along.
    ok(&call(a, "ann", "POST", &format!("/api/v1/files/{bracket}:move"), json!({"to": "teams/alpha/moved.solidcraft"})), "move");
    let moved = call(a, "ann", "GET", "/api/v1/versions/teams/alpha/moved.solidcraft", Value::Null).json();
    assert_eq!(moved["versions"].as_array().map(Vec::len), Some(5), "{moved}");

    // Compare two versions: a job on its own thread, followed until it's done. The box grew, so its
    // body changed.
    let moved = "/api/v1/versions/teams/alpha/moved.solidcraft:compare";
    let started = call(a, "ann", "POST", moved, json!({"a": 1, "b": 2}));
    ok(&started, "compare");
    let started = started.json();
    assert_eq!((started["state"].clone(), started["a"].clone(), started["b"].clone()), (json!("running"), json!(1), json!(2)), "{started}");
    let job = started["job"].as_str().unwrap().to_string();
    // Someone else can't follow or cancel it.
    assert_eq!(call(a, "dan", "GET", &format!("/api/v1/compare/{job}"), Value::Null).status, 404);
    assert_eq!(call(a, "dan", "DELETE", &format!("/api/v1/compare/{job}"), Value::Null).status, 404);
    let done = until_done(a, "ann", &job);
    assert_eq!(done["state"], json!("done"), "{done}");
    let diff = done["result"].clone();
    assert_eq!(diff["bodies"].as_array().map(Vec::len), Some(1), "{}", diff["bodies"]);
    assert_eq!(diff["bodies"][0]["change"], json!("changed"));
    let changes: Vec<&str> = diff["pieces"].as_array().unwrap().iter().filter_map(|p| p["change"].as_str()).collect();
    assert!(changes.contains(&"changed") && changes.contains(&"unchanged"), "the top moved, the base didn't: {changes:?}");
    // A result is given once.
    assert_eq!(call(a, "ann", "GET", &format!("/api/v1/compare/{job}"), Value::Null).status, 404);
    let job = call(a, "ann", "POST", moved, json!({"a": 2, "b": 4})).json()["job"].as_str().unwrap().to_string();
    let mut same = until_done(a, "ann", &job);
    assert_eq!(same["result"]["bodies"][0]["change"], json!("unchanged"), "{}", same["result"]["bodies"]);
    pinned_reply("compare-reply.json", &same["result"]);
    same.as_object_mut().unwrap().remove("result");
    pinned_reply("compare-job-reply.json", &same);
    // Cancelled: it's gone.
    let job = call(a, "ann", "POST", moved, json!({"a": 1, "b": 4})).json()["job"].as_str().unwrap().to_string();
    let cancelled = call(a, "ann", "DELETE", &format!("/api/v1/compare/{job}"), Value::Null);
    ok(&cancelled, "cancel");
    assert_eq!(cancelled.json()["state"], json!("cancelled"));
    assert_eq!(call(a, "ann", "GET", &format!("/api/v1/compare/{job}"), Value::Null).status, 404);
    assert_eq!(call(a, "cat", "POST", moved, json!({"a": 1, "b": 2})).status, 403);
    // A version with nothing to compare (not a design the server can read): the job says which
    // one and what to do, not a bare error.
    ok(&put_file(a, "ann", "teams/alpha/moved.solidcraft", b"not a design"), "a save that isn't a design");
    let job = call(a, "ann", "POST", moved, json!({"a": 4, "b": 6})).json()["job"].as_str().unwrap().to_string();
    let failed = until_done(a, "ann", &job);
    assert_eq!((failed["state"].clone(), failed["error"]["code"].clone()), (json!("failed"), json!("no_preview")), "{failed}");
    assert!(failed["error"]["message"].as_str().unwrap().contains("Version 6 was saved without a preview"), "{failed}");
    pinned_reply("compare-no-preview-reply.json", &failed);
    // A design saved without a preview (too big for one, say) is evaluated on the server instead.
    ok(&put_file(a, "ann", "teams/alpha/moved.solidcraft", &saved_box_with(9.0, false)), "a save with no preview");
    let job = call(a, "ann", "POST", moved, json!({"a": 4, "b": 7})).json()["job"].as_str().unwrap().to_string();
    let done = until_done(a, "ann", &job);
    assert_eq!((done["state"].clone(), done["result"]["bodies"][0]["change"].clone()), (json!("done"), json!("changed")), "{done}");
    let info = call(a, "ann", "GET", "/api/v1/info", Value::Null).json();
    assert_eq!((info["capabilities"]["reservations"].clone(), info["capabilities"]["versions"]["compare"].clone()), (json!(true), json!(true)));
}

/// The server's `versions.json`, wherever under `--state` it lives.
fn versions_file(dir: &Path) -> PathBuf {
    fn find(d: &Path) -> Option<PathBuf> {
        for e in std::fs::read_dir(d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(f) = find(&p) {
                    return Some(f);
                }
            } else if p.file_name().is_some_and(|n| n == "versions.json") {
                return Some(p);
            }
        }
        None
    }
    find(&dir.join("state")).expect("versions.json under the state folder")
}

#[test]
fn opening_to_edit_reserves_where_the_team_says_and_old_reservations_end() {
    let dir = TempDir::new("reserve-open");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    ok(&call(a, "boss", "POST", "/api/v1/admin/users", json!({"id": "dan", "name": "DAN", "emails": ["dan@example.com"]})), "dan");
    ok(&call(a, "boss", "PUT", "/api/v1/teams/alpha/members/dan", json!({"role": "worker"})), "worker");
    let bracket = "teams/alpha/bracket.solidcraft";
    let open = |user: &str| call(a, user, "POST", &format!("/api/v1/reservations/{bracket}?open=true"), Value::Null);

    // A save with a note: the note is the version's.
    let saved = as_person(a, "ann", "PUT", &format!("/api/v1/files/{bracket}?note=Thicker%20flange"), &saved_box(5.0), "application/octet-stream");
    ok(&saved, "save with a note");
    let list = call(a, "ann", "GET", &format!("/api/v1/versions/{bracket}"), Value::Null).json();
    assert_eq!(list["versions"][0]["note"], json!("Thicker flange"), "{list}");

    // Off by default: opening reserves nothing.
    let team = call(a, "ann", "GET", "/api/v1/teams/alpha", Value::Null).json();
    assert_eq!((team["reserve_on_open"].clone(), team["reservation_days"].clone()), (json!(false), json!(7)), "{team}");
    let first = open("ann").json();
    assert_eq!(
        (first["opened"].clone(), first["reserved_by"].clone(), first["reserve_on_open"].clone()),
        (json!("edit"), Value::Null, json!(false)),
        "{first}"
    );

    // On: opening to edit reserves; someone else then opens it read-only, told who has it.
    assert_eq!(call(a, "ann", "PATCH", "/api/v1/teams/alpha", json!({"reserve_on_open": true})).status, 403, "a worker can't change it");
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha", json!({"reserve_on_open": true})), "turn it on");
    assert_eq!(call(a, "boss", "PATCH", "/api/v1/teams/alpha", json!({"reserve_on_open": "yes"})).status, 400);
    let mine = open("ann").json();
    assert_eq!((mine["opened"].clone(), mine["reserved_by"]["mine"].clone()), (json!("edit"), json!(true)), "{mine}");
    let theirs = open("dan").json();
    assert_eq!((theirs["opened"].clone(), theirs["reserved_by"]["name"].clone()), (json!("read_only"), json!("ANN")), "{theirs}");
    pinned_reply("reserve-on-open-reply.json", &theirs);
    // A viewer opens read-only and reserves nothing.
    assert_eq!(open("cat").json()["opened"], json!("read_only"));
    // Closing lets it go (what the app sends on close); then Dan gets it.
    ok(&call(a, "ann", "DELETE", &format!("/api/v1/reservations/{bracket}?mine=true"), Value::Null), "close");
    assert_eq!(open("dan").json()["reserved_by"]["mine"], json!(true));

    // Expiry: a reservation older than the team's days ends on the next call, audited, and the
    // holder is told; 0 keeps it for good.
    let set_since = |since: u64| {
        let f = versions_file(&dir.0);
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        v[bracket]["reservation"]["since"] = json!(since);
        std::fs::write(&f, v.to_string()).unwrap();
    };
    let expires = open("dan").json()["reserved_by"]["expires"].clone();
    assert!(expires.as_u64().is_some(), "the holder sees when it ends: {expires}");
    drop(s);
    set_since(1000);
    let s = start(&dir.0);
    let a = s.addr.as_str();
    let item = call(a, "ann", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!(item["reserved_by"], Value::Null, "8 days on, it's gone: {item}");
    let audit = call(a, "boss", "GET", "/api/v1/admin/audit?action=reservation.expire", Value::Null).json();
    assert_eq!(audit.as_array().map(Vec::len), Some(1), "{audit}");
    assert_eq!((audit[0]["target"].clone(), audit[0]["before"]["by"].clone()), (json!(bracket), json!("dan")), "{audit}");
    let told = call(a, "dan", "GET", "/api/v1/notifications", Value::Null).json();
    assert!(told.to_string().contains("reservation.expire"), "{told}");
    pinned_reply("reservation-expired-notifications-reply.json", &told);
    // 0 days: never.
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha", json!({"reservation_days": 0})), "never");
    assert_eq!(call(a, "boss", "PATCH", "/api/v1/teams/alpha", json!({"reservation_days": 99999})).status, 400);
    ok(&call(a, "dan", "POST", &format!("/api/v1/reservations/{bracket}"), Value::Null), "dan reserves");
    drop(s);
    set_since(1000);
    let s = start(&dir.0);
    let item = call(&s.addr, "ann", "GET", &format!("/api/v1/item/{bracket}"), Value::Null).json();
    assert_eq!((item["reserved_by"]["id"].clone(), item["reserved_by"]["expires"].clone()), (json!("dan"), Value::Null), "{item}");
}

/// Runs `git` in `dir` with a fixed identity and no user or system config.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Ann Example")
        .env("GIT_AUTHOR_EMAIL", "ann@example.com")
        .env("GIT_COMMITTER_NAME", "Ann Example")
        .env("GIT_COMMITTER_EMAIL", "ann@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_linked_project_syncs_with_plain_git_and_keeps_both_sides_of_a_conflict() {
    let dir = TempDir::new("git-file");
    // A host that's a folder of bare repositories: plain Git, no API, no LFS locks.
    let host = dir.0.join("host");
    let bare = host.join("acme/widget.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    let tool = dir.0.join("tool");
    git(&dir.0, &["clone", "-q", bare.to_str().unwrap(), tool.to_str().unwrap()]);
    let (one, two, three) = (saved_box(5.0), saved_box(8.0), saved_box(11.0));
    std::fs::write(tool.join("plate.solidcraft"), &one).unwrap();
    git(&tool, &["add", "."]);
    git(&tool, &["commit", "-qm", "Plate"]);
    git(&tool, &["push", "-q", "origin", "main"]);
    std::fs::write(
        dir.0.join("git.toml"),
        format!("pull_minutes = 0\n[[host]]\nid = \"local\"\nurl = \"file://{}\"\nname = \"Local Git\"\n", host.display()),
    )
    .unwrap();
    let git_toml = dir.0.join("git.toml");
    let s = start_args(&dir.0, None, &["--git", git_toml.to_str().unwrap()]);
    let a = s.addr.as_str();
    people(a);
    ok(&call(a, "boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": "widget", "name": "Widget", "private": false})), "project");
    let linked = call(a, "boss", "PUT", "/api/v1/teams/alpha/projects/widget/git", json!({"host": "local", "repo": "acme/widget"}));
    ok(&linked, "link");
    assert_eq!(linked.json()["git"]["branch"], json!("main"), "{}", linked.text());
    let plate = "teams/alpha/widget/plate.solidcraft";

    // Linking brought the file in as a version with its commit, by the matching Teams user.
    let v = call(a, "ann", "GET", &format!("/api/v1/versions/{plate}"), Value::Null).json();
    assert_eq!((v["versions"][0]["by"]["id"].clone(), v["versions"][0]["commit"].is_string()), (json!("ann"), true), "{v}");
    assert_eq!(as_person(a, "ann", "GET", &format!("/api/v1/files/{plate}"), b"", "").body, one);

    // A save is not a push; Sync sends it, with the note as the message and the saver as author.
    ok(&as_person(a, "ann", "PUT", &format!("/api/v1/files/{plate}?note=Taller%20plate"), &two, "application/octet-stream"), "save");
    git(&tool, &["fetch", "-q"]);
    assert_eq!(git(&tool, &["rev-list", "--count", "origin/main"]).trim(), "1", "saving pushes nothing");
    // The server makes a STEP beside the design, with its own engine, and keeps it with the version.
    let item = step_settled(a, plate);
    assert_eq!((item["step"]["state"].clone(), item["step"]["path"].clone()), (json!("ready"), json!("teams/alpha/widget/plate.step")), "{item}");
    let step = std::fs::read(dir.0.join("data/teams/alpha/widget/plate.step")).unwrap();
    assert!(step.starts_with(b"ISO-10303-21"), "a STEP file");
    let status = call(a, "ann", "GET", "/api/v1/git/status/teams/alpha/widget", Value::Null).json();
    let out: Vec<&str> = status["outgoing"].as_array().unwrap().iter().filter_map(|o| o["path"].as_str()).collect();
    assert_eq!(out, ["plate.solidcraft", "plate.step"], "{status}");
    assert_eq!(call(a, "cat", "POST", "/api/v1/git/sync/teams/alpha/widget", json!({})).status, 403, "a viewer can't sync");
    ok(&call(a, "ann", "POST", "/api/v1/git/sync/teams/alpha/widget", json!({})), "sync");
    git(&tool, &["pull", "-q", "--ff-only"]);
    assert_eq!(git(&tool, &["log", "-1", "--format=%an <%ae>|%s", "--", "plate.solidcraft"]).trim(), "ANN <ann@example.com>|Taller plate");
    let together = git(&tool, &["log", "-1", "--format=", "--name-only", "--full-diff", "--", "plate.solidcraft"]);
    assert_eq!(together.split_whitespace().collect::<Vec<_>>(), ["plate.solidcraft", "plate.step"], "the STEP goes in the design's commit");
    assert_eq!(std::fs::read(tool.join("plate.solidcraft")).unwrap(), two);

    // Someone pushes with plain Git: a pull makes it a version, with no conflict.
    std::fs::write(tool.join("plate.solidcraft"), &three).unwrap();
    std::fs::write(tool.join("plate.step"), b"ISO-10303-21;\n").unwrap();
    git(&tool, &["add", "."]);
    git(&tool, &["commit", "-qm", "Even taller"]);
    git(&tool, &["push", "-q", "origin", "main"]);
    ok(&call(a, "ann", "POST", "/api/v1/git/pull/teams/alpha/widget", json!({})), "pull");
    assert_eq!(as_person(a, "ann", "GET", &format!("/api/v1/files/{plate}"), b"", "").body, three);
    let v = call(a, "ann", "GET", &format!("/api/v1/versions/{plate}"), Value::Null).json();
    assert_eq!(v["versions"][0]["note"], json!("Even taller"), "{v}");
    assert!(dir.0.join("data/teams/alpha/widget/plate.step").is_file(), "the other tool's file comes along");

    // Both sides change it: the sync keeps both and marks a conflict; nothing is merged.
    ok(&as_person(a, "ann", "PUT", &format!("/api/v1/files/{plate}"), &one, "application/octet-stream"), "save again");
    std::fs::write(tool.join("plate.solidcraft"), &two).unwrap();
    git(&tool, &["commit", "-qam", "Back to eight"]);
    git(&tool, &["push", "-q", "origin", "main"]);
    let synced = call(a, "ann", "POST", "/api/v1/git/sync/teams/alpha/widget", json!({})).json();
    assert_eq!(synced["new_conflicts"], json!(["plate.solidcraft"]), "{synced}");
    assert_eq!(as_person(a, "ann", "GET", &format!("/api/v1/files/{plate}?version=theirs"), b"", "").body, two);
    assert_eq!(as_person(a, "ann", "GET", &format!("/api/v1/files/{plate}"), b"", "").body, one, "ours untouched");
    // Keep both: theirs lands next to ours, and both go out at the next sync.
    ok(&call(a, "ann", "POST", &format!("/api/v1/git/resolve/{plate}"), json!({"choice": "both"})), "keep both");
    ok(&call(a, "ann", "POST", "/api/v1/git/sync/teams/alpha/widget", json!({})), "sync both");
    git(&tool, &["pull", "-q", "--ff-only"]);
    assert_eq!(std::fs::read(tool.join("plate.solidcraft")).unwrap(), one);
    let names = git(&tool, &["ls-files"]);
    assert!(names.lines().any(|n| n.starts_with("plate (conflict") && n.ends_with(".solidcraft")), "{names}");
    assert_eq!(git(&tool, &["log", "-1", "--format=%P"]).split_whitespace().count(), 1, "no merge commits");
    // The other tool's STEP stays: the server never writes over a STEP it didn't make.
    assert_eq!(std::fs::read(dir.0.join("data/teams/alpha/widget/plate.step")).unwrap(), b"ISO-10303-21;\n");

    // A design that can't be exported still saves; its STEP is missing, and says why.
    let broken = "teams/alpha/widget/broken.solidcraft";
    ok(&as_person(a, "ann", "PUT", &format!("/api/v1/files/{broken}"), b"not a design", "application/octet-stream"), "a save that can't export");
    let item = step_settled(a, broken);
    assert_eq!(item["step"]["state"], json!("missing"), "{item}");
    assert!(item["step"]["error"].as_str().is_some_and(|e| !e.is_empty()), "{item}");
    // A team can turn it off.
    ok(&call(a, "boss", "PATCH", "/api/v1/teams/alpha", json!({"step_beside": false})), "off");
    assert_eq!(call(a, "ann", "GET", "/api/v1/teams/alpha", Value::Null).json()["step_beside"], json!(false));
    assert_eq!(call(a, "ann", "GET", &format!("/api/v1/item/{plate}"), Value::Null).json()["step"]["state"], json!("off"));
}

/// The item reply for `rel` once its STEP is made or has failed (each call moves the export on).
fn step_settled(a: &str, rel: &str) -> Value {
    for _ in 0..240 {
        let item = call(a, "ann", "GET", &format!("/api/v1/item/{rel}"), Value::Null).json();
        if item["step"]["state"] != json!("pending") {
            return item;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    panic!("{rel}: the STEP export never finished");
}

#[test]
fn retention_lets_old_versions_go_but_keeps_the_current_an_open_and_a_pinned_one() {
    let dir = TempDir::new("retention");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    people(a);
    let part = "teams/alpha/plate.solidcraft";
    // Five saves; the reference an assembly keeps was made right after the second.
    let mut etags = Vec::new();
    for h in 1..=5 {
        let r = put_file(a, "ann", part, &saved_box(f64::from(h)));
        ok(&r, "save");
        etags.push(r.header("ETag").unwrap());
    }
    ok(&put_file(a, "ann", "teams/alpha/frame.solidcraft", design_inserting_at(part, &etags[1]).as_bytes()), "an assembly pins version 2");
    // Ann has version 3 open read-only.
    ok(&call(a, "ann", "POST", "/api/v1/presence", json!({"path": part, "open": true, "version": 3})), "open v3");

    // Out of range, and not for anyone but an admin.
    assert_eq!(call(a, "boss", "PATCH", "/api/v1/admin/settings", json!({"versions": {"keep": 20000}})).status, 400);
    assert_eq!(call(a, "boss", "PATCH", "/api/v1/admin/settings", json!({"versions": {"compare_seconds": 1}})).status, 400);
    assert_eq!(call(a, "ann", "PATCH", "/api/v1/admin/settings", json!({"versions": {"keep": 1}})).status, 403);
    let before = call(a, "boss", "GET", "/api/v1/admin/settings", Value::Null).json();
    assert_eq!(before["versions"], json!({"keep": 0, "days": 0, "compare_seconds": 60}), "keep all by default: {before}");

    // Keep one: 1 and 4 go; 5 is current, 3 is open, 2 is pinned.
    let set = call(a, "boss", "PATCH", "/api/v1/admin/settings", json!({"versions": {"keep": 1}}));
    ok(&set, "keep 1");
    assert_eq!(set.json()["versions"], json!({"keep": 1, "days": 0, "compare_seconds": 60}), "a partial change keeps the rest");
    let left = call(a, "ann", "GET", &format!("/api/v1/versions/{part}"), Value::Null).json();
    let numbers: Vec<u64> = left["versions"].as_array().unwrap().iter().map(|v| v["version"].as_u64().unwrap()).collect();
    assert_eq!(numbers, [5, 3, 2], "{left}");
    let audit = call(a, "boss", "GET", "/api/v1/admin/audit?action=versions.prune", Value::Null).json();
    let line = audit.as_array().unwrap().iter().find(|l| l["target"] == json!(part)).cloned().unwrap_or_default();
    assert_eq!(
        (line["before"]["versions"].clone(), line["after"]["held"].clone(), line["rule"]["keep"].clone(), line["team"].clone()),
        (json!([1, 4]), json!(2), json!(1), json!("alpha")),
        "{audit}"
    );
    // The setting is in the server's TOML, where an admin can also set it by hand.
    let toml = std::fs::read_to_string(dir.0.join("state/directory.toml")).unwrap();
    assert!(toml.contains("[settings.versions]") && toml.contains("keep = 1"), "{toml}");

    // Once closed and no longer pinned, the next save lets them go too.
    ok(&call(a, "ann", "POST", "/api/v1/presence", json!({"path": part, "open": false, "version": 3})), "close v3");
    ok(&put_file(a, "ann", "teams/alpha/frame.solidcraft", design_inserting_at(part, &etags[4]).as_bytes()), "the assembly moves on to 5");
    ok(&put_file(a, "ann", part, &saved_box(6.0)), "save 6");
    let left = call(a, "ann", "GET", &format!("/api/v1/versions/{part}"), Value::Null).json();
    let numbers: Vec<u64> = left["versions"].as_array().unwrap().iter().map(|v| v["version"].as_u64().unwrap()).collect();
    assert_eq!(numbers, [6, 5], "{left}");
}
