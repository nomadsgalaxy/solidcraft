//! The plugin reference client (examples/plugin-client/solidcraft_client.py) against a real server:
//! runs its integration_test.py, which signs in with PKCE and with a device code as a member and
//! uses every call the client has. Skipped, with a note, when `python3` isn't on PATH.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const PROXY_SECRET: &str = "proxy-secret-proxy-secret-proxy-secret-0123";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("solidcraft-plugin-{tag}-{}-{seed:x}", std::process::id()));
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
    std::fs::write(root.join("access.toml"), "admins = [\"boss@example.org\"]\n").unwrap();
    std::fs::write(root.join("proxy-secret"), format!("{PROXY_SECRET}\n")).unwrap();
    let r = |n: &str| root.join(n).to_string_lossy().into_owned();
    let (access, state, secret) = (r("access.toml"), r("state"), r("proxy-secret"));
    spawn(root, &["--pdm", "on", "--access", &access, "--state", &state, "--proxy-secret-file", &secret], None).unwrap()
}

/// `serve` with `args` and `SOLIDCRAFT_PDM` set to `pdm`; `Err`: what it said when it stopped.
fn spawn(root: &Path, args: &[&str], pdm: Option<&str>) -> Result<Server, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
        .args(["serve", "--listen", "127.0.0.1:0"])
        .arg("--dir")
        .arg(root.join("data"))
        .args(args)
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
        .env_remove("SOLIDCRAFT_PDM")
        .envs(pdm.map(|p| ("SOLIDCRAFT_PDM", p)))
        .env("SOLIDCRAFT_GPU", "cpu")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut said = String::new();
    let addr = loop {
        let mut line = String::new();
        if err.read_line(&mut line).unwrap() == 0 {
            let _ = child.wait();
            return Err(said);
        }
        said.push_str(&line);
        if let Some(rest) = line.split("listening on http://").nth(1) {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    std::thread::spawn(move || for _ in err.lines() {});
    Ok(Server { child, addr })
}

fn as_person(addr: &str, email: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\
         X-Serve-Proxy-Secret: {PROXY_SECRET}\r\nX-Forwarded-Email: {email}\r\nOrigin: http://{addr}\r\n\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    let _ = s.write_all(req.as_bytes());
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, text)
}

#[test]
fn the_python_reference_client_works_against_a_real_server() {
    if Command::new("python3").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_err() {
        println!("skipped: python3 isn't on PATH");
        return;
    }
    let dir = TempDir::new("client");
    let s = start(&dir.0);
    let a = s.addr.as_str();
    // The member gets in (and a home, users/member) the way an admin adds anyone.
    let (status, text) = as_person(
        a,
        "boss@example.org",
        "POST",
        "/api/v1/admin/users",
        r#"{"id": "member", "name": "Member", "emails": ["member@example.org"], "teams": {}}"#,
    );
    assert_eq!(status / 100, 2, "adding the member: {text}");
    // Only listed apps sign in: the admin lists the two the script uses.
    let (status, text) = as_person(
        a,
        "boss@example.org",
        "PATCH",
        "/api/v1/admin/settings",
        r#"{"apps": {"listed": [{"id": "org.example.cad-sync", "name": "CAD sync"}, {"id": "org.example.cad-viewer", "name": "CAD viewer"}]}}"#,
    );
    assert_eq!(status / 100, 2, "listing the apps: {text}");

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugin-client/integration_test.py");
    let out = Command::new("python3")
        .arg(&script)
        .args(["--server", &format!("http://{a}"), "--proxy-secret", PROXY_SECRET, "--user", "member@example.org"])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    println!("{}", String::from_utf8_lossy(&out.stdout));
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "integration_test.py failed: {}", String::from_utf8_lossy(&out.stdout));
}

/// How the client connects by address: bare host:port, plain http asked about once on this
/// computer and every time elsewhere, the server's id checked before a token goes over http,
/// self-signed certificates pinned by fingerprint, no redirects (examples/plugin-client/trust_test.py).
#[test]
fn the_reference_client_connects_by_address_safely() {
    if Command::new("python3").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_err() {
        println!("skipped: python3 isn't on PATH");
        return;
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugin-client/trust_test.py");
    let out = Command::new("python3").arg(&script).env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap();
    println!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(out.status.success(), "trust_test.py failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// The PDM switch (docs/server-edition.md, "The PDM switch"): off, which is the default, serve is
/// the simple server with none of the PDM's calls; on, all of them, and both say which they are.
#[test]
fn the_pdm_switch_turns_every_pdm_piece_on_or_off_together() {
    let dir = TempDir::new("pdm");
    // Nothing said: off.
    let simple = spawn(&dir.0, &["--no-token"], None).unwrap();
    let (status, text) = as_person(&simple.addr, "nobody@example.org", "GET", "/api/v1/capabilities", "");
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("\"mode\":\"simple\""), "{text}");
    for (method, path) in [
        ("GET", "/api/v1/me"),
        ("GET", "/api/v1/library"),
        ("GET", "/api/v1/tokens"),
        ("POST", "/oauth/token"),
        ("POST", "/oauth/device_authorization"),
        ("GET", "/.well-known/oauth-authorization-server"),
    ] {
        let (status, text) = as_person(&simple.addr, "nobody@example.org", method, path, "");
        assert!(matches!(status, 404 | 405), "{method} {path} with the PDM off: {text}");
    }
    drop(simple);
    // Off refuses the PDM's own options rather than quietly running without them.
    for (args, pdm) in [(&["--auth", "proxy"][..], None), (&["--auth", "proxy"][..], Some("off")), (&["--teams"][..], None)] {
        let refused = spawn(&dir.0, args, pdm).err().unwrap_or_default();
        assert!(refused.contains("--pdm on"), "{args:?} {pdm:?}: {refused}");
    }
    let refused = spawn(&dir.0, &["--pdm", "on", "--auth", "token"], None).err().unwrap_or_default();
    assert!(refused.contains("--auth token"), "{refused}");

    let pdm = start(&dir.0);
    let (_, text) = as_person(&pdm.addr, "boss@example.org", "GET", "/api/v1/capabilities", "");
    assert!(text.contains("\"mode\":\"pdm\""), "{text}");
    let (status, text) = as_person(&pdm.addr, "boss@example.org", "GET", "/api/v1/me", "");
    assert_eq!(status, 200, "{text}");
    let (status, text) = as_person(&pdm.addr, "boss@example.org", "GET", "/.well-known/oauth-authorization-server", "");
    assert!(status == 200 && text.contains("device_authorization_endpoint"), "{text}");
}

/// Presence and reservations aren't part of the PDM (docs/writing-a-plugin.md, "Presence and
/// reservations without the PDM"): the simple server has them, and with several people signing in
/// but no Teams, one person's reservation keeps the others from saving over the file.
#[test]
fn presence_and_reservations_work_with_the_pdm_off() {
    let dir = TempDir::new("host");
    std::fs::write(dir.0.join("data/a.solidcraft"), "{}").unwrap();
    std::fs::create_dir_all(dir.0.join("data/shared")).unwrap();
    std::fs::write(dir.0.join("data/shared/a.solidcraft"), "{}").unwrap();
    let simple = spawn(&dir.0, &["--no-token"], None).unwrap();
    let (_, text) = as_person(&simple.addr, "", "GET", "/api/v1/capabilities", "");
    assert!(text.contains("\"presence\":true") && text.contains("\"reservations\":true"), "{text}");
    // The server's id stays the same across a restart, so a client can tell it's the same server.
    let id = |text: &str| {
        let body: serde_json::Value = serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap_or_default();
        body["server"]["id"].as_str().map(str::to_string)
    };
    let first = id(&text);
    assert!(first.as_ref().is_some_and(|i| i.len() == 32), "{text}");
    drop(simple);
    let simple = spawn(&dir.0, &["--no-token"], None).unwrap();
    let (_, text) = as_person(&simple.addr, "", "GET", "/api/v1/capabilities", "");
    assert_eq!(id(&text), first, "{text}");
    let (status, text) = as_person(&simple.addr, "", "POST", "/api/v1/presence", r#"{"path": "a.solidcraft", "open": true}"#);
    assert!(status == 200 && text.contains("\"opened_by\":[]"), "{text}");
    let (status, text) = as_person(&simple.addr, "", "POST", "/api/v1/presence", r#"{"path": "nope.solidcraft", "open": true}"#);
    assert_eq!(status, 404, "{text}");
    let (status, text) = as_person(&simple.addr, "", "POST", "/api/v1/reservations/a.solidcraft", "");
    assert!(status == 200 && text.contains("\"mine\":true"), "{text}");
    let (status, text) = as_person(&simple.addr, "", "DELETE", "/api/v1/reservations/a.solidcraft?mine=true", "");
    assert!(status == 200 && text.contains("\"reserved_by\":null"), "{text}");
    drop(simple);

    std::fs::write(
        dir.0.join("access.toml"),
        "[users.ann]\nemails = [\"ann@example.org\"]\n[users.bob]\nemails = [\"bob@example.org\"]\n\
         [[grant]]\npath = \"shared\"\nwho = [\"*\"]\ncan = \"write\"\n",
    )
    .unwrap();
    std::fs::write(dir.0.join("proxy-secret"), format!("{PROXY_SECRET}\n")).unwrap();
    let r = |n: &str| dir.0.join(n).to_string_lossy().into_owned();
    let (access, state, secret) = (r("access.toml"), r("state"), r("proxy-secret"));
    let people = spawn(&dir.0, &["--pdm", "on", "--no-teams", "--access", &access, "--state", &state, "--proxy-secret-file", &secret], None).unwrap();
    let a = people.addr.as_str();
    let (_, text) = as_person(a, "ann@example.org", "GET", "/api/v1/capabilities", "");
    assert!(text.contains("\"mode\":\"people\"") && text.contains("\"reservations\":true"), "{text}");
    as_person(a, "ann@example.org", "POST", "/api/v1/presence", r#"{"path": "shared/a.solidcraft", "open": true}"#);
    let (_, text) = as_person(a, "bob@example.org", "POST", "/api/v1/presence", r#"{"path": "shared/a.solidcraft", "open": true}"#);
    assert!(text.contains("\"id\":\"ann\""), "bob sees ann has it open: {text}");
    let (status, text) = as_person(a, "ann@example.org", "POST", "/api/v1/reservations/shared/a.solidcraft", "");
    assert_eq!(status, 200, "{text}");
    let (status, text) = as_person(a, "bob@example.org", "PUT", "/api/v1/files/shared/a.solidcraft", "{}");
    assert!(status == 423 && text.contains("\"code\":\"reserved\""), "bob can't save over ann's reservation: {text}");
    let (status, text) = as_person(a, "bob@example.org", "DELETE", "/api/v1/reservations/shared/a.solidcraft", "");
    assert_eq!(status, 403, "only ann or an admin lets go: {text}");
    as_person(a, "ann@example.org", "DELETE", "/api/v1/reservations/shared/a.solidcraft?mine=true", "");
    let (status, text) = as_person(a, "bob@example.org", "PUT", "/api/v1/files/shared/a.solidcraft", "{}");
    assert_eq!(status / 100, 2, "free again: {text}");
}
