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
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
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

/// A JSON call as the sign-in proxy sends it for `email`, from the server's own origin: (status, body).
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
