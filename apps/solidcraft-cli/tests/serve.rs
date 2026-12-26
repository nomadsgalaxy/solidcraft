//! `solidcraft-cli serve` over real HTTP: the token is required, files stay in the data folder,
//! MCP tools run over the streamable-HTTP transport, and the file API saves and loads.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const TOKEN: &str = "0123456789abcdef0123456789abcdef-test-token";

/// A server on a free loopback port over a fresh data folder; killed when dropped.
struct Server {
    child: Child,
    addr: String,
    data: PathBuf,
    _dir: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("solidcraft-serve-test-{tag}-{}-{seed:x}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        TempDir(std::fs::canonicalize(&d).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(tag: &str, extra: &[&str]) -> Server {
    start_with(tag, extra, |_| None, Some(TOKEN))
}

/// `start`, with `prepare` making the data folder's files first and naming what `--dir` gets
/// (`None`: the folder), and `token` in the environment (`None`: no token given).
fn start_with(tag: &str, extra: &[&str], prepare: impl FnOnce(&std::path::Path) -> Option<PathBuf>, token: Option<&str>) -> Server {
    let dir = TempDir::new(tag);
    let data = dir.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = prepare(&data).unwrap_or_else(|| data.clone());
    let args: Vec<std::ffi::OsString> = extra.iter().map(|a| a.into()).collect();
    launch(dir, data, target, &args, token)
}

/// Run serve over `target` (in `data`, in `dir`) with `args`.
fn launch(dir: TempDir, data: PathBuf, target: PathBuf, args: &[std::ffi::OsString], token: Option<&str>) -> Server {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"));
    cmd.args(["serve", "--listen", "127.0.0.1:0", "--dir"]).arg(&target).args(args);
    match token {
        Some(t) => cmd.env("SOLIDCRAFT_SERVE_TOKEN", t),
        None => cmd.env_remove("SOLIDCRAFT_SERVE_TOKEN"),
    };
    let mut child = cmd.env("SOLIDCRAFT_GPU", "cpu").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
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
    // Keep reading stderr so the server never blocks on a full pipe.
    std::thread::spawn(move || {
        let mut sink = Vec::new();
        let _ = err.read_to_end(&mut sink);
    });
    Server { child, addr, data, _dir: dir }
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
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// Send raw request bytes and read the whole reply (the server closes after each one).
fn raw(addr: &str, request: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr).unwrap();
    // serve may refuse and close before reading a big body (413): the reply still comes.
    let _ = s.write_all(request);
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").expect("a reply head");
    let head = String::from_utf8_lossy(&out[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    Reply { status, headers, body: out[split + 4..].to_vec() }
}

fn request(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut r = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n", body.len());
    for (n, v) in headers {
        r.push_str(&format!("{n}: {v}\r\n"));
    }
    r.push_str("\r\n");
    let mut bytes = r.into_bytes();
    bytes.extend_from_slice(body);
    raw(addr, &bytes)
}

fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

fn authed(addr: &str, method: &str, path: &str, extra: &[(&str, &str)], body: &[u8]) -> Reply {
    let auth = bearer();
    let mut headers = vec![("Authorization", auth.as_str())];
    headers.extend_from_slice(extra);
    request(addr, method, path, &headers, body)
}

/// One MCP message in, its reply out.
fn mcp(addr: &str, session: Option<&str>, msg: &Value) -> Reply {
    mcp_as(addr, &bearer(), session, msg)
}

/// [`mcp`] with `auth` as the Authorization header.
fn mcp_as(addr: &str, auth: &str, session: Option<&str>, msg: &Value) -> Reply {
    let mut extra = vec![("Authorization", auth), ("Content-Type", "application/json"), ("Accept", "application/json, text/event-stream")];
    if let Some(s) = session {
        extra.push(("Mcp-Session-Id", s));
    }
    request(addr, "POST", "/mcp", &extra, msg.to_string().as_bytes())
}

/// An initialized MCP session's id.
fn initialize(addr: &str) -> String {
    initialize_as(addr, &bearer())
}

fn initialize_as(addr: &str, auth: &str) -> String {
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}});
    let r = mcp_as(addr, auth, None, &init);
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(r.json()["result"]["serverInfo"]["name"].is_string(), "{}", r.json());
    let id = r.header("Mcp-Session-Id").expect("a session id").to_string();
    let note = mcp_as(addr, auth, Some(&id), &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(note.status, 202);
    id
}

fn tool(addr: &str, session: &str, name: &str, args: Value) -> Value {
    tool_as(addr, &bearer(), session, name, args)
}

fn tool_as(addr: &str, auth: &str, session: &str, name: &str, args: Value) -> Value {
    let r =
        mcp_as(addr, auth, Some(session), &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args}}));
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()["result"].clone()
}

fn tool_text(result: &Value) -> String {
    result["content"].as_array().map(|c| c.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

#[test]
fn requests_without_the_token_are_refused() {
    let s = start("auth", &[]);
    for (method, path) in [("GET", "/api/v1/files"), ("GET", "/api/v1/info"), ("PUT", "/api/v1/files/a.sc"), ("POST", "/mcp")] {
        let none = request(&s.addr, method, path, &[], b"{}");
        assert_eq!(none.status, 401, "{method} {path} without a token");
        assert_eq!(none.header("WWW-Authenticate"), Some("Bearer"));
        let wrong = request(&s.addr, method, path, &[("Authorization", "Bearer 0123456789abcdef0123456789abcdef-test-tokeX")], b"{}");
        assert_eq!(wrong.status, 401, "{method} {path} with a wrong token");
        let basic = request(&s.addr, method, path, &[("Authorization", &format!("Basic {TOKEN}"))], b"{}");
        assert_eq!(basic.status, 401, "{method} {path} with another scheme");
    }
    assert!(!s.data.join("a.sc").exists(), "a refused PUT wrote nothing");
    // The health check needs none, and says nothing else.
    let health = request(&s.addr, "GET", "/api/v1/health", &[], b"");
    assert_eq!((health.status, health.json()), (200, json!({"ok": true})));
    // A page from another site can't use the API from a browser, even with the token.
    let cross = authed(&s.addr, "GET", "/api/v1/files", &[("Origin", "https://elsewhere.example")], b"");
    assert_eq!(cross.status, 403);
    let same = authed(&s.addr, "GET", "/api/v1/files", &[("Origin", &format!("http://{}", s.addr))], b"");
    assert_eq!(same.status, 200);
}

#[test]
fn the_server_will_not_start_without_a_good_token() {
    let dir = TempDir::new("start");
    let run = |token: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"));
        c.args(["serve", "--listen", "127.0.0.1:0", "--dir"]).arg(&dir.0).env_remove("SOLIDCRAFT_SERVE_TOKEN");
        if let Some(t) = token {
            c.env("SOLIDCRAFT_SERVE_TOKEN", t);
        }
        let out = c.output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let (ok, err) = run(None);
    assert!(!ok && err.contains("a token is required"), "{err}");
    let (ok, err) = run(Some("short"));
    assert!(!ok && err.contains("too short"), "{err}");
    let out = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli")).args(["serve", "--dir"]).arg(&dir.0).args(["--token", TOKEN]).output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("not on the command line"));
}

/// The app's files need no token, so the server won't start when designs could be among them.
#[test]
fn the_browser_app_and_the_designs_need_separate_folders() {
    let dir = TempDir::new("overlap");
    let at = |p: &str| dir.0.join(p);
    for folder in ["site/designs", "designs/site", "apart"] {
        std::fs::create_dir_all(at(folder)).unwrap();
    }
    for site in ["site", "designs/site", "designs", "apart"] {
        std::fs::write(at(site).join("index.html"), b"app").unwrap();
    }
    let mut cases = vec![("site/designs", "site"), ("designs", "designs/site"), ("designs", "designs")];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(at("site/designs"), at("designs-link")).unwrap();
        std::os::unix::fs::symlink(at("designs/site"), at("site-link")).unwrap();
        cases.extend([("designs-link", "site"), ("designs", "site-link")]);
    }
    // The bad upload size, judged later, stops a server that would not refuse the folders.
    let run = |designs: &str, site: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
            .args(["serve", "--listen", "127.0.0.1:0", "--max-upload", "nonsense", "--dir"])
            .arg(at(designs))
            .arg("--web")
            .arg(at(site))
            .env("SOLIDCRAFT_SERVE_TOKEN", TOKEN)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    for (designs, site) in cases {
        let err = run(designs, site);
        assert!(err.contains("one is inside the other"), "--dir {designs} --web {site}: {err}");
    }
    let err = run("designs", "apart");
    assert!(err.contains("--max-upload"), "two separate folders are fine: {err}");
}

#[test]
fn files_outside_the_data_folder_are_refused() {
    let s = start("escape", &[]);
    let outside = s.data.parent().unwrap().join("secret.sc");
    std::fs::write(&outside, b"secret").unwrap();
    for path in [
        "/api/v1/files/../secret.sc",
        "/api/v1/files/%2e%2e/secret.sc",
        "/api/v1/files/a/%2E%2E/%2E%2E/secret.sc",
        "/api/v1/files/%2Fetc%2Fpasswd.sc",
        "/api/v1/files//etc/passwd.sc",
        "/api/v1/files/..%5Csecret.sc",
        "/api/v1/files/.hidden.sc",
    ] {
        let get = authed(&s.addr, "GET", path, &[], b"");
        assert!(matches!(get.status, 400 | 404), "GET {path}: {}", get.status);
        assert!(!String::from_utf8_lossy(&get.body).contains("secret\""), "GET {path} leaked the file");
        let put = authed(&s.addr, "PUT", path, &[], b"overwritten");
        assert!(matches!(put.status, 400 | 404), "PUT {path}: {}", put.status);
    }
    assert_eq!(authed(&s.addr, "GET", "/api/v1/files/notes.txt", &[], b"").status, 415);
    assert_eq!(std::fs::read(&outside).unwrap(), b"secret", "nothing outside was written");

    #[cfg(unix)]
    {
        // A link inside the data folder that leads out is refused, both ways.
        std::os::unix::fs::symlink(&outside, s.data.join("link.sc")).unwrap();
        std::os::unix::fs::symlink(s.data.parent().unwrap(), s.data.join("up")).unwrap();
        for path in ["/api/v1/files/link.sc", "/api/v1/files/up/secret.sc", "/api/v1/files/up/new.sc"] {
            assert_eq!(authed(&s.addr, "GET", path, &[], b"").status, 400, "GET {path}");
            assert_eq!(authed(&s.addr, "PUT", path, &[], b"overwritten").status, 400, "PUT {path}");
            assert_eq!(authed(&s.addr, "DELETE", path, &[], b"").status, 400, "DELETE {path}");
        }
        assert_eq!(std::fs::read(&outside).unwrap(), b"secret", "nothing was written through a link");
        assert!(!s.data.parent().unwrap().join("new.sc").exists());
        let listed = authed(&s.addr, "GET", "/api/v1/files", &[], b"").json();
        assert_eq!(listed["files"], json!([]), "links are not listed: {listed}");

        // A link to something hidden in the folder is judged by what it leads to.
        std::fs::create_dir(s.data.join(".git")).unwrap();
        for hidden in [".env", ".git/config", ".git/old.sc"] {
            std::fs::write(s.data.join(hidden), b"secret").unwrap();
        }
        for (target, link) in [(".env", "env.sc"), (".git/config", "config.sc"), (".git", "shown")] {
            std::os::unix::fs::symlink(s.data.join(target), s.data.join(link)).unwrap();
        }
        for path in ["/api/v1/files/env.sc", "/api/v1/files/config.sc", "/api/v1/files/shown/old.sc", "/api/v1/files/shown/new.sc"] {
            for method in ["GET", "PUT", "DELETE"] {
                assert_eq!(authed(&s.addr, method, path, &[], b"overwritten").status, 400, "{method} {path}");
            }
        }
        assert_eq!(authed(&s.addr, "GET", "/api/v1/folder/shown", &[], b"").status, 400, "its names are not listed either");
        assert_eq!(authed(&s.addr, "PUT", "/api/v1/folder/shown/made", &[], b"").status, 400);
        assert!(!s.data.join(".git/new.sc").exists() && !s.data.join(".git/made").exists());
        for hidden in [".env", ".git/config", ".git/old.sc"] {
            assert_eq!(std::fs::read(s.data.join(hidden)).unwrap(), b"secret", "{hidden}");
        }
        assert!(s.data.join("env.sc").is_symlink(), "the link itself is left alone");

        // MCP tools reach only the data folder too.
        let session = initialize(&s.addr);
        let opened = tool(&s.addr, &session, "open", json!({"path": outside.to_string_lossy()}));
        assert_eq!(opened["isError"], true, "{opened}");
        assert!(tool_text(&opened).contains("outside the folders"), "{opened}");
        tool(&s.addr, &session, "execute", json!({"command": "solid.box", "params": {"length": 5, "width": 5, "height": 5}}));
        for path in [outside.parent().unwrap().join("escaped.sc"), s.data.join("up/escaped.sc")] {
            let saved = tool(&s.addr, &session, "save", json!({"path": path.to_string_lossy()}));
            assert_eq!(saved["isError"], true, "save to {}: {saved}", path.display());
        }
        assert!(!outside.parent().unwrap().join("escaped.sc").exists());
    }
}

#[test]
fn an_mcp_tool_call_over_http_saves_into_the_data_folder() {
    let s = start("mcp", &[]);
    // Not initialized: no session.
    let early = mcp(&s.addr, None, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(early.status, 400);
    let gone = mcp(&s.addr, Some("no-such-session"), &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(gone.status, 404);

    let session = initialize(&s.addr);
    let tools = mcp(&s.addr, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).json();
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    // The core tools (docs/mcp.md); `execute`, `save` and the rest still answer when called.
    assert!(names.contains(&"find_commands") && names.contains(&"call_command"), "{names:?}");

    let made = tool(
        &s.addr,
        &session,
        "execute",
        json!({"command": "solid.box", "params": {"length": 30, "width": 20, "height": 10, "body_name": "Served"}}),
    );
    assert_ne!(made["isError"], true, "{made}");
    // Relative to the data folder.
    let saved = tool(&s.addr, &session, "save", json!({"path": "served.sc"}));
    assert_ne!(saved["isError"], true, "{saved}");
    assert!(s.data.join("served.sc").is_file());

    // Hidden folders are out of an agent's reach, as they are out of the API's.
    std::fs::create_dir(s.data.join(".git")).unwrap();
    let hidden = tool(&s.addr, &session, "save", json!({"path": ".git/served.sc"}));
    assert_eq!(hidden["isError"], true, "{hidden}");
    assert!(!s.data.join(".git/served.sc").exists());

    // The browser's API sees it.
    let listed = authed(&s.addr, "GET", "/api/v1/files", &[], b"").json();
    assert_eq!(listed["files"][0]["path"], "served.sc", "{listed}");

    // Plugins are off unless the server allows them.
    for id in ["plugin.list", "Plugin.List"] {
        let plugin = tool(&s.addr, &session, "execute", json!({"command": id, "params": {}}));
        assert_eq!(plugin["isError"], true, "{plugin}");
        assert!(tool_text(&plugin).contains("plugins are off"), "{plugin}");
    }

    // A second session is a design of its own.
    let other = initialize(&s.addr);
    let inspected = tool(&s.addr, &other, "measure", json!({}));
    assert!(!inspected.to_string().contains("Served"), "{inspected}");

    // Ending a session ends it.
    let auth = bearer();
    let ended = request(&s.addr, "DELETE", "/mcp", &[("Authorization", &auth), ("Mcp-Session-Id", &session)], b"");
    assert_eq!(ended.status, 204);
    let after = mcp(&s.addr, Some(&session), &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}));
    assert_eq!(after.status, 404);
    assert_eq!(authed(&s.addr, "GET", "/mcp", &[], b"").status, 405);
}

#[test]
fn a_saved_file_loads_back_and_a_stale_save_is_refused() {
    let s = start("files", &["--max-upload", "1MB"]);
    let bytes = b"a design's bytes \x00\x01\x02";
    let put = authed(&s.addr, "PUT", "/api/v1/files/Parts/bracket%20v1.sc", &[("If-None-Match", "*")], bytes);
    assert_eq!(put.status, 200, "{}", String::from_utf8_lossy(&put.body));
    let etag = put.header("ETag").unwrap().to_string();
    assert_eq!(std::fs::read(s.data.join("Parts/bracket v1.sc")).unwrap(), bytes);

    let get = authed(&s.addr, "GET", "/api/v1/files/Parts/bracket%20v1.sc", &[], b"");
    assert_eq!((get.status, get.body.as_slice()), (200, &bytes[..]));
    assert_eq!(get.header("ETag"), Some(etag.as_str()));

    let listed = authed(&s.addr, "GET", "/api/v1/files", &[], b"").json();
    assert_eq!(listed["files"][0]["path"], "Parts/bracket v1.sc");
    assert_eq!(listed["files"][0]["size"], bytes.len());

    // Saved over with the version read: fine. With that version again: someone saved meanwhile.
    let second = authed(&s.addr, "PUT", "/api/v1/files/Parts/bracket%20v1.sc", &[("If-Match", &etag)], b"second");
    assert_eq!(second.status, 200);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let stale = authed(&s.addr, "PUT", "/api/v1/files/Parts/bracket%20v1.sc", &[("If-Match", &etag)], b"third");
    assert_eq!(stale.status, 412);
    assert_eq!(std::fs::read(s.data.join("Parts/bracket v1.sc")).unwrap(), b"second");
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/files/Parts/bracket%20v1.sc", &[("If-None-Match", "*")], b"x").status, 412);

    // Too large, and chunked, are refused without writing.
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/files/big.sc", &[], &vec![b'x'; (1 << 20) + 1]).status, 413);
    let chunked = raw(
        &s.addr,
        format!(
            "PUT /api/v1/files/chunked.sc HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
            s.addr,
            bearer()
        )
        .as_bytes(),
    );
    assert_eq!(chunked.status, 411);
    assert!(!s.data.join("big.sc").exists() && !s.data.join("chunked.sc").exists());
    let leftovers: Vec<_> = std::fs::read_dir(s.data.join("Parts")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers.len(), 1, "no temporary files are left behind: {leftovers:?}");

    let deleted = authed(&s.addr, "DELETE", "/api/v1/files/Parts/bracket%20v1.sc", &[], b"");
    assert_eq!(deleted.status, 204);
    assert!(!s.data.join("Parts/bracket v1.sc").exists());
    assert!(s.data.join("Parts").is_dir(), "folders stay");
}

/// The longest name a disk takes (255 bytes) saves too: the temporary file's name is no longer.
#[test]
fn the_longest_file_name_saves() {
    let s = start("long-name", &[]);
    let path = format!("/api/v1/files/{}.sc", "n".repeat(252));
    let saved = authed(&s.addr, "PUT", &path, &[], b"design");
    assert_eq!(saved.status, 200, "{}", String::from_utf8_lossy(&saved.body));
    assert_eq!(authed(&s.addr, "GET", &path, &[], b"").body, b"design");
    assert_eq!(std::fs::read_dir(&s.data).unwrap().count(), 1, "no temporary file is left");
}

/// A save answers with the version it wrote, also when another program replaces the file at once.
#[test]
fn a_save_never_answers_with_another_writers_version() {
    let s = start("receipt", &[]);
    let (file, other) = (s.data.join("a.sc"), s.data.join("other.tmp"));
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                std::fs::write(&other, b"another writer's longer design").unwrap();
                // Windows may refuse while the server has the file open.
                let _ = std::fs::rename(&other, &file);
            }
        });
        let sizes: Vec<_> = (0..300).map(|_| authed(&s.addr, "PUT", "/api/v1/files/a.sc", &[], b"mine")).collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        for r in sizes.iter().filter(|r| r.status == 200) {
            assert_eq!(r.json()["size"], 4, "{}", r.json());
        }
        assert!(sizes.iter().any(|r| r.status == 200));
    });
    let r = authed(&s.addr, "PUT", "/api/v1/files/a.sc", &[], b"mine");
    assert_eq!(r.header("ETag"), authed(&s.addr, "GET", "/api/v1/files/a.sc", &[], b"").header("ETag"), "it is the version a read gives");
}

#[test]
fn the_browser_app_is_served_with_its_caching_rules() {
    let web = TempDir::new("web");
    std::fs::write(web.0.join("index.html"), "<canvas id=solidcraft_canvas>").unwrap();
    std::fs::write(web.0.join("solidcraft-web-0123456789abcdef_bg.wasm"), b"\0asm").unwrap();
    std::fs::write(web.0.join(".env"), "SECRET=1").unwrap();
    let s = start("web", &["--web", web.0.to_str().unwrap()]);
    let index = request(&s.addr, "GET", "/", &[], b"");
    assert_eq!(index.status, 200);
    assert_eq!(index.header("Cache-Control"), Some("no-cache"));
    assert!(String::from_utf8_lossy(&index.body).contains("solidcraft_canvas"));
    let wasm = request(&s.addr, "GET", "/solidcraft-web-0123456789abcdef_bg.wasm", &[], b"");
    assert_eq!(wasm.header("Content-Type"), Some("application/wasm"));
    assert!(wasm.header("Cache-Control").unwrap().contains("immutable"));
    for path in ["/.env", "/../data", "/%2e%2e/", "/no-such-file"] {
        assert_eq!(request(&s.addr, "GET", path, &[], b"").status, 404, "{path}");
    }
}

#[test]
fn the_folder_browser_lists_one_folder_without_git_or_dotfiles() {
    let s = start_with(
        "browse",
        &[],
        |data| {
            // A git checkout, as the server is often pointed at one.
            std::fs::create_dir_all(data.join(".git/objects")).unwrap();
            std::fs::write(data.join(".git/config"), "[core]").unwrap();
            std::fs::write(data.join(".env"), "SECRET=1").unwrap();
            std::fs::create_dir_all(data.join("mechanical/old")).unwrap();
            std::fs::write(data.join("mechanical/case.sc"), b"case").unwrap();
            std::fs::write(data.join("mechanical/notes.txt"), b"not a design").unwrap();
            std::fs::write(data.join("README.md"), b"readme").unwrap();
            None
        },
        Some(TOKEN),
    );
    let root = authed(&s.addr, "GET", "/api/v1/folder", &[], b"").json();
    assert_eq!(root["folders"], json!([{"name": "mechanical", "path": "mechanical"}]), "{root}");
    assert_eq!(root["files"], json!([]), "{root}");
    let mech = authed(&s.addr, "GET", "/api/v1/folder/mechanical", &[], b"").json();
    assert_eq!(mech["folders"], json!([{"name": "old", "path": "mechanical/old"}]), "{mech}");
    assert_eq!(mech["files"].as_array().unwrap().len(), 1, "{mech}");
    assert_eq!(mech["files"][0]["path"], "mechanical/case.sc");
    for hidden in ["/api/v1/folder/.git", "/api/v1/folder/..", "/api/v1/files/.git/config.sc"] {
        assert_eq!(authed(&s.addr, "GET", hidden, &[], b"").status, 400, "{hidden}");
    }
    // New folder, then a save in it.
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/folder/mechanical/v2", &[], b"").status, 201);
    assert!(s.data.join("mechanical/v2").is_dir());
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/folder/mechanical/v2", &[], b"").status, 200, "making it again is fine");
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/folder/no/such/parent", &[], b"").status, 404);
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/folder/.hidden", &[], b"").status, 400);

    // Saved in place over the checkout's file: the same file, no temporary files beside it.
    let read = authed(&s.addr, "GET", "/api/v1/files/mechanical/case.sc", &[], b"");
    let etag = read.header("ETag").unwrap().to_string();
    assert_eq!(authed(&s.addr, "PUT", "/api/v1/files/mechanical/case.sc", &[("If-Match", &etag)], b"case v2").status, 200);
    assert_eq!(std::fs::read(s.data.join("mechanical/case.sc")).unwrap(), b"case v2");
    let mut names: Vec<String> =
        std::fs::read_dir(s.data.join("mechanical")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["case.sc", "notes.txt", "old", "v2"]);
}

#[test]
fn dir_naming_a_design_serves_its_folder_and_opens_it() {
    let s = start_with(
        "design",
        &[],
        |data| {
            let script = data.join("make.json");
            std::fs::write(
                &script,
                json!([{"command": "solid.box", "params": {"length": 12, "width": 8, "height": 4, "body_name": "Opened"}}]).to_string(),
            )
            .unwrap();
            let saved =
                Command::new(env!("CARGO_BIN_EXE_solidcraft-cli")).arg("run").arg(&script).arg("--save").arg(data.join("case.sc")).output().unwrap();
            assert!(saved.status.success(), "{}", String::from_utf8_lossy(&saved.stderr));
            std::fs::remove_file(&script).unwrap();
            Some(data.join("case.sc"))
        },
        Some(TOKEN),
    );
    let info = authed(&s.addr, "GET", "/api/v1/info", &[], b"").json();
    assert_eq!(info["open"], "case.sc", "{info}");
    let listed = authed(&s.addr, "GET", "/api/v1/files", &[], b"").json();
    assert_eq!(listed["files"][0]["path"], "case.sc", "the design's folder is served: {listed}");
    let session = initialize(&s.addr);
    let measured = tool(&s.addr, &session, "measure", json!({}));
    assert!(measured.to_string().contains("Opened"), "the session starts with the design open: {measured}");
}

#[test]
fn no_token_is_only_for_this_computer() {
    let s = start_with("notoken", &["--no-token"], |_| None, None);
    let ok = request(&s.addr, "GET", "/api/v1/files", &[], b"");
    assert_eq!(ok.status, 200, "{}", String::from_utf8_lossy(&ok.body));
    // A page that reached it through another name (DNS rebinding) is refused.
    let mut r = raw(&s.addr, b"GET /api/v1/files HTTP/1.1\r\nHost: attacker.example:8787\r\n\r\n");
    assert_eq!(r.status, 401);
    r = raw(&s.addr, format!("GET /api/v1/files HTTP/1.1\r\nHost: {}\r\nOrigin: http://attacker.example\r\n\r\n", s.addr).as_bytes());
    assert_eq!(r.status, 403);

    let dir = TempDir::new("notoken-wide");
    let out = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
        .args(["serve", "--no-token", "--listen", "0.0.0.0:0", "--dir"])
        .arg(&dir.0)
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("only for --listen on 127.0.0.1"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Behind a TLS reverse proxy that serves the app under two names: a proxy that passes `Host` on
/// needs nothing more, and one that rewrites it to the upstream needs each name as `--allow-origin`.
#[test]
fn a_reverse_proxy_may_serve_it_under_several_names() {
    let get = |addr: &str, host: &str, origin: &str| {
        let req =
            format!("GET /api/v1/folder HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nAuthorization: {}\r\nContent-Length: 0\r\n\r\n", bearer());
        raw(addr, req.as_bytes()).status
    };
    let names = ["https://solidcraft.example.org", "https://cad.example.org"];
    let plain = start("proxy-host", &[]);
    for origin in names {
        let host = origin.trim_start_matches("https://");
        assert_eq!(get(&plain.addr, host, origin), 200, "Host passed on: {origin} is the server's own origin");
        assert_eq!(get(&plain.addr, &plain.addr, origin), 403, "Host rewritten: {origin} is another site without --allow-origin");
    }
    let allowed = start("proxy-origin", &["--allow-origin", names[0], "--allow-origin", "https://cad.example.org/"]);
    for origin in names {
        assert_eq!(get(&allowed.addr, &allowed.addr, origin), 200, "{origin} allowed by --allow-origin");
    }
    assert_eq!(get(&allowed.addr, &allowed.addr, "https://evil.example"), 403, "an origin not named is still refused");
}

const PROXY_SECRET: &str = "fedcba9876543210fedcba9876543210-proxy-secret";

/// serve with several people (`--auth proxy`) over a data folder `prepare` fills, with `access`
/// as the access file and `more` arguments; the proxy's files sit beside the data folder.
fn start_people(tag: &str, access: &str, more: &[&str], prepare: impl FnOnce(&std::path::Path)) -> Server {
    // The users branch's behaviour, without Teams (tested below with `start_teams`).
    let mut more = more.to_vec();
    more.push("--no-teams");
    start_people_with(tag, access, &more, prepare, None)
}

fn start_people_with(tag: &str, access: &str, more: &[&str], prepare: impl FnOnce(&std::path::Path), token: Option<&str>) -> Server {
    let dir = TempDir::new(tag);
    let data = dir.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    prepare(&data);
    let (access_file, secret, state) = (dir.0.join("access.toml"), dir.0.join("proxy-secret"), dir.0.join("state"));
    std::fs::write(&access_file, access).unwrap();
    std::fs::write(&secret, format!("{PROXY_SECRET}\n")).unwrap();
    let mut args: Vec<std::ffi::OsString> = ["--pdm", "on", "--auth", "proxy", "--access"].iter().map(|a| a.into()).collect();
    args.push(access_file.into());
    args.push("--state".into());
    args.push(state.into());
    args.push("--proxy-secret-file".into());
    args.push(secret.into());
    args.extend(more.iter().map(|a| a.into()));
    launch(dir, data.clone(), data, &args, token)
}

/// A request as the proxy sends it for `user` (in `groups`).
fn as_person(addr: &str, user: &str, groups: &str, method: &str, path: &str, body: &[u8]) -> Reply {
    request(addr, method, path, &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", user), ("X-Forwarded-Groups", groups)], body)
}

const PEOPLE_ACCESS: &str = r#"
[[grant]]
path = "library"
who = ["*"]
can = "read"

[[grant]]
path = "projects/shop"
who = ["group:sop:shop"]
can = "write"
"#;

#[test]
fn the_proxy_is_believed_only_with_its_secret_from_its_address() {
    let s = start_people("people-auth", PEOPLE_ACCESS, &[], |_| {});
    let info = |headers: &[(&str, &str)]| request(&s.addr, "GET", "/api/v1/info", headers, b"").status;
    assert_eq!(info(&[]), 401, "nobody named");
    assert_eq!(info(&[("X-Forwarded-Email", "ann@example.com")]), 403, "a name without the proxy's secret");
    assert_eq!(info(&[("X-Forwarded-Email", "ann@example.com"), ("X-Serve-Proxy-Secret", "wrong-secret-wrong-secret-wrong-secret")]), 403);
    assert_eq!(info(&[("X-Forwarded-Email", "ann/../bob@example.com"), ("X-Serve-Proxy-Secret", PROXY_SECRET)]), 403, "a name no folder can have");
    let me = as_person(&s.addr, "Ann@Example.com", "", "GET", "/api/v1/info", b"").json();
    assert_eq!(me["user"]["id"], "ann@example.com", "{me}");
    assert_eq!(me["user"]["home"], "users/ann@example.com");
    assert_eq!(me["auth"], "proxy");
    assert!(s.data.join("users/ann@example.com").is_dir(), "a person's own folder is made at sign-in");
    // Agents need a token: the proxy's word is not enough on /mcp.
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    assert_eq!(as_person(&s.addr, "ann@example.com", "", "POST", "/mcp", init.to_string().as_bytes()).status, 401);
    assert_eq!(request(&s.addr, "GET", "/api/v1/health", &[], b"").json()["auth"], "proxy");

    // A request with an Authorization header is its token's, whatever identity headers came
    // with it: a proxy route that passes bearer calls straight through can't be used to name
    // someone else, and a bad token never falls back to the name.
    let made = as_person(&s.addr, "ann@example.com", "", "POST", "/api/v1/tokens", br#"{"name": "agent"}"#);
    let ann = format!("Bearer {}", made.json()["token"].as_str().unwrap());
    let named = |authorization: &str| {
        request(
            &s.addr,
            "GET",
            "/api/v1/info",
            &[("Authorization", authorization), ("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "boss@example.com")],
            b"",
        )
    };
    let me = named(&ann).json();
    assert_eq!((me["user"]["id"].as_str(), me["user"]["source"].as_str()), (Some("ann@example.com"), Some("personal-token")), "{me}");
    assert_eq!(named("Bearer scpat_not-a-real-token").status, 401);
    assert_eq!(named("Basic Ym9zczpib3Nz").status, 401);
    assert_eq!(named("").status, 401);

    // From an address that isn't the proxy's, even the right secret is refused.
    let elsewhere = start_people("people-elsewhere", PEOPLE_ACCESS, &["--trusted-proxy", "10.255.255.1"], |_| {});
    assert_eq!(as_person(&elsewhere.addr, "ann@example.com", "", "GET", "/api/v1/info", b"").status, 403);
}

#[test]
fn people_reach_their_own_folder_and_what_they_are_granted() {
    let s = start_people("people-folders", PEOPLE_ACCESS, &[], |data| {
        for (path, text) in [("library/part.sc", "part"), ("users/bob@example.com/secret.sc", "bob's"), ("projects/shop/jig.sc", "jig")] {
            std::fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            std::fs::write(data.join(path), text).unwrap();
        }
    });
    let ann = |method: &str, path: &str, body: &[u8]| as_person(&s.addr, "ann@example.com", "", method, path, body);
    let names = |r: &Reply, key: &str| r.json()[key].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let top = ann("GET", "/api/v1/folder", b"");
    assert_eq!(names(&top, "folders"), ["library", "users"], "projects/shop isn't Ann's: {}", top.json());
    assert_eq!(names(&ann("GET", "/api/v1/folder/users", b""), "folders"), ["ann@example.com"], "nobody else's folder shows");
    assert_eq!(ann("GET", "/api/v1/folder/users/bob@example.com", b"").status, 403);
    assert_eq!(ann("GET", "/api/v1/files/users/bob@example.com/secret.sc", b"").status, 403);
    assert_eq!(ann("GET", "/api/v1/files/library/part.sc", b"").body, b"part");
    assert_eq!(ann("PUT", "/api/v1/files/library/part.sc", b"changed").status, 403, "the library is read only");
    assert_eq!(ann("PUT", "/api/v1/files/library/new.sc", b"new").status, 403);
    assert_eq!(ann("DELETE", "/api/v1/files/library/part.sc", b"").status, 403);
    assert_eq!(ann("PUT", "/api/v1/folder/library/sub", b"").status, 403);
    assert_eq!(ann("PUT", "/api/v1/files/users/ann@example.com/mine.sc", b"mine").status, 200);
    assert_eq!(ann("PUT", "/api/v1/files/mine.sc", b"top").status, 403, "the top of the folder isn't hers");
    let listed: Vec<String> =
        ann("GET", "/api/v1/files", b"").json()["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(listed, ["library/part.sc", "users/ann@example.com/mine.sc"]);
    assert_eq!(std::fs::read(s.data.join("library/part.sc")).unwrap(), b"part");
    assert!(!s.data.join("library/new.sc").exists() && !s.data.join("mine.sc").exists());

    // Groups sent as the header repeated, one line each, count as well as a comma list.
    let repeated = request(
        &s.addr,
        "PUT",
        "/api/v1/files/projects/shop/jig.sc",
        &[
            ("X-Serve-Proxy-Secret", PROXY_SECRET),
            ("X-Forwarded-Email", "yan@example.com"),
            ("X-Forwarded-Groups", "sop:all"),
            ("X-Forwarded-Groups", "sop:shop"),
        ],
        b"jig 1",
    );
    assert_eq!(repeated.status, 200, "{}", String::from_utf8_lossy(&repeated.body));
    // Two names: refused rather than guessed.
    let two = request(
        &s.addr,
        "GET",
        "/api/v1/info",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("X-Forwarded-Email", "boss@example.com")],
        b"",
    );
    assert_eq!(two.status, 403);
    // A team from the provider's groups claim opens its project.
    let shop = |method: &str, path: &str, body: &[u8]| as_person(&s.addr, "zoe@example.com", "sop:shop, sop:all", method, path, body);
    assert_eq!(names(&shop("GET", "/api/v1/folder", b""), "folders"), ["library", "projects", "users"]);
    assert_eq!(shop("PUT", "/api/v1/files/projects/shop/jig.sc", b"jig 2").status, 200);
    assert_eq!(ann("GET", "/api/v1/files/projects/shop/jig.sc", b"").status, 403);
}

#[test]
fn agents_use_personal_tokens_confined_like_their_person() {
    let s = start_people("people-agents", PEOPLE_ACCESS, &["--all-tools"], |data| {
        std::fs::create_dir_all(data.join("library")).unwrap();
    });
    // A library design to open, made by an agent of the operator's would be the same; write it directly.
    let token_for = |user: &str| {
        let made = as_person(&s.addr, user, "", "POST", "/api/v1/tokens", br#"{"name": "agent"}"#);
        assert_eq!(made.status, 201, "{}", String::from_utf8_lossy(&made.body));
        format!("Bearer {}", made.json()["token"].as_str().unwrap())
    };
    let ann = token_for("ann@example.com");
    let bob = token_for("bob@example.com");
    // A token can't make, list or revoke tokens.
    assert_eq!(request(&s.addr, "GET", "/api/v1/tokens", &[("Authorization", &ann)], b"").status, 403);
    let listed = as_person(&s.addr, "ann@example.com", "", "GET", "/api/v1/tokens", b"").json();
    assert_eq!(listed["tokens"].as_array().unwrap().len(), 1, "{listed}");
    assert!(!listed.to_string().contains("scpat_"), "the secret is shown only once");

    let session = initialize_as(&s.addr, &ann);
    let made = tool_as(&s.addr, &ann, &session, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
    assert_ne!(made["isError"], true, "{made}");
    let home = s.data.join("users/ann@example.com");
    let saved = tool_as(&s.addr, &ann, &session, "save", json!({"path": home.join("box.sc")}));
    assert_ne!(saved["isError"], true, "{saved}");
    assert!(home.join("box.sc").is_file());
    let refused = tool_as(&s.addr, &ann, &session, "save", json!({"path": s.data.join("library/box.sc")}));
    assert_eq!(refused["isError"], true, "the library is read only: {refused}");
    assert!(!s.data.join("library/box.sc").exists());
    let other = tool_as(&s.addr, &ann, &session, "save", json!({"path": s.data.join("users/bob@example.com/box.sc")}));
    assert_eq!(other["isError"], true, "{other}");
    // The library opens read only.
    std::fs::copy(home.join("box.sc"), s.data.join("library/shared.sc")).unwrap();
    let opened = tool_as(&s.addr, &ann, &session, "open", json!({"path": s.data.join("library/shared.sc")}));
    assert_ne!(opened["isError"], true, "{opened}");
    let back = tool_as(&s.addr, &ann, &session, "save", json!({}));
    assert_eq!(back["isError"], true, "saving the opened library design in place is refused: {back}");
    let beside = tool_as(&s.addr, &ann, &session, "save", json!({"path": s.data.join("library/copy.sc")}));
    assert_eq!(beside["isError"], true, "{beside}");
    assert!(!s.data.join("library/copy.sc").exists());

    // Bob can't use Ann's session, and a revoked token stops working.
    let peek = mcp_as(&s.addr, &bob, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert_eq!(peek.status, 404);
    let id = listed["tokens"][0]["id"].as_str().unwrap();
    assert_eq!(as_person(&s.addr, "ann@example.com", "", "DELETE", &format!("/api/v1/tokens/{id}"), b"").status, 204);
    assert_eq!(mcp_as(&s.addr, &ann, Some(&session), &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"})).status, 401);
}

const ALIAS_ACCESS: &str = r#"
[users.carol]
name = "Carol"
emails = ["carol@example.org", "carol@example.com", "carol@example.net"]

[groups]
shop = ["user:carol"]

[[grant]]
path = "library"
who = ["*"]
can = "read"

[[grant]]
path = "projects/shop"
who = ["group:shop"]
can = "write"
"#;

#[test]
fn several_emails_sign_in_as_one_person() {
    let s = start_people("people-aliases", ALIAS_ACCESS, &[], |data| std::fs::create_dir_all(data.join("projects/shop")).unwrap());
    let as_carol = |email: &str, method: &str, path: &str, body: &[u8]| as_person(&s.addr, email, "", method, path, body);
    // Each alias, in any case, is user `carol` with one home and the same grants.
    for email in ["carol@example.org", "Carol@Example.com", "CAROL@example.net"] {
        let me = as_carol(email, "GET", "/api/v1/info", b"").json();
        assert_eq!(me["user"]["id"], "carol", "{me}");
        assert_eq!(me["user"]["email"], email.to_lowercase());
        assert_eq!(me["user"]["name"], "Carol");
        assert_eq!(me["user"]["home"], "users/carol");
        assert_eq!(me["user"]["write"], json!(["users/carol", "projects/shop"]), "a group naming user:carol: {me}");
    }
    assert_eq!(as_carol("carol@example.org", "PUT", "/api/v1/files/users/carol/a.sc", b"a").status, 200);
    assert_eq!(as_carol("carol@example.net", "GET", "/api/v1/files/users/carol/a.sc", b"").body, b"a");
    assert_eq!(as_carol("carol@example.com", "PUT", "/api/v1/files/projects/shop/jig.sc", b"jig").status, 200);
    let users: Vec<_> = std::fs::read_dir(s.data.join("users")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(users, ["carol"], "one folder, not one per email");
    // An email listed nowhere is its own person, as before.
    let ann = as_person(&s.addr, "ann@example.com", "", "GET", "/api/v1/info", b"").json();
    assert_eq!((&ann["user"]["id"], &ann["user"]["home"]), (&json!("ann@example.com"), &json!("users/ann@example.com")));
    assert_eq!(as_person(&s.addr, "ann@example.com", "", "PUT", "/api/v1/files/projects/shop/x.sc", b"x").status, 403);

    // A token made signed in with one email belongs to carol, so the others list and revoke it.
    let made = as_carol("carol@example.com", "POST", "/api/v1/tokens", br#"{"name": "agent"}"#);
    assert_eq!(made.status, 201);
    let bearer = format!("Bearer {}", made.json()["token"].as_str().unwrap());
    let me = request(&s.addr, "GET", "/api/v1/info", &[("Authorization", &bearer)], b"").json();
    assert_eq!((&me["user"]["id"], &me["user"]["home"]), (&json!("carol"), &json!("users/carol")), "{me}");
    let session = initialize_as(&s.addr, &bearer);
    let tools = mcp_as(&s.addr, &bearer, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert_eq!(tools.status, 200);
    let listed = as_carol("carol@example.org", "GET", "/api/v1/tokens", b"").json();
    let id = listed["tokens"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(as_carol("carol@example.net", "DELETE", &format!("/api/v1/tokens/{id}"), b"").status, 204);

    // The audit log names the person and the email they signed in with.
    let log = std::fs::read_to_string(s.data.parent().unwrap().join("state/audit.log")).unwrap();
    let first: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!((&first["user"], &first["email"], &first["method"]), (&json!("carol"), &json!("carol@example.org"), &json!("PUT")), "{log}");
    assert_eq!(first["path"], "/api/v1/files/users/carol/a.sc");
    assert!(log.contains(r#""email":"ann@example.com""#) && log.contains(r#""status":403"#), "refusals are logged too: {log}");
}

#[test]
fn an_email_under_two_users_stops_the_start() {
    let dir = TempDir::new("people-dup");
    let (access, secret) = (dir.0.join("access.toml"), dir.0.join("secret"));
    std::fs::write(&access, "[users.a]\nemails = [\"x@e.com\"]\n[users.b]\nemails = [\"X@E.com\"]\n").unwrap();
    std::fs::write(&secret, PROXY_SECRET).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
        .args(["serve", "--listen", "127.0.0.1:0", "--pdm", "on", "--auth", "proxy", "--dir"])
        .arg(&dir.0)
        .arg("--access")
        .arg(&access)
        .arg("--state")
        .arg(dir.0.join("state"))
        .arg("--proxy-secret-file")
        .arg(&secret)
        .env_remove("SOLIDCRAFT_SERVE_TOKEN")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("`x@e.com` is listed under user"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn several_people_need_the_proxys_settings() {
    let dir = TempDir::new("people-flags");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
            .args(["serve", "--listen", "127.0.0.1:0", "--dir"])
            .arg(&dir.0)
            .args(args)
            .env_remove("SOLIDCRAFT_SERVE_TOKEN")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} started");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(run(&["--pdm", "on"]).contains("--proxy-secret-file"));
    assert!(run(&["--auth", "proxy"]).contains("the PDM is off"));
    assert!(run(&["--access", "x.toml"]).contains("--pdm on"));
    assert!(run(&["--pdm", "on", "--no-token"]).contains("--no-token"));
    assert!(run(&["--auth", "magic"]).contains("--auth magic"));
}

// SolidCraft Teams (docs/teams-api.md, docs/teams-permissions.md).

const TEAMS_ACCESS: &str = r#"
admins = ["user:alice"]

[users.alice]
name = "Alice"
emails = ["alice@example.com", "alice@example.org"]

[users.carol]
emails = ["carol@example.org"]

[users.ann]
emails = ["ann@example.com"]

[users.bob]
emails = ["bob@example.com"]

[users.vic]
emails = ["vic@example.com"]

[users.um]
emails = ["um@example.com"]

[users.aud]
emails = ["aud@example.com"]

[[grant]]
path = "library"
who = ["*"]
can = "read"
"#;

fn start_teams(tag: &str, prepare: impl FnOnce(&std::path::Path)) -> Server {
    start_people_with(tag, TEAMS_ACCESS, &["--all-tools"], prepare, None)
}

/// A request from a signed-in browser: the proxy's headers and this server's own Origin.
fn web(s: &Server, email: &str, method: &str, path: &str, body: &Value) -> Reply {
    web_groups(s, email, "", method, path, body)
}

fn web_groups(s: &Server, email: &str, groups: &str, method: &str, path: &str, body: &Value) -> Reply {
    let origin = format!("http://{}", s.addr);
    let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    request(
        &s.addr,
        method,
        path,
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email), ("X-Forwarded-Groups", groups), ("Origin", &origin)],
        &bytes,
    )
}

/// A raw-bytes save from a browser.
fn web_put(s: &Server, email: &str, path: &str, bytes: &[u8]) -> Reply {
    let origin = format!("http://{}", s.addr);
    request(&s.addr, "PUT", path, &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email), ("Origin", &origin)], bytes)
}

fn ok(r: Reply, want: u16) -> Value {
    assert_eq!(r.status, want, "{}", String::from_utf8_lossy(&r.body));
    if r.body.is_empty() { Value::Null } else { r.json() }
}

const ADMIN: &str = "alice@example.com";

/// Team `fixtures` with ann a worker, vic a viewer and carol its manager; `teams/fixtures/a.sc`.
fn fixtures(s: &Server) {
    ok(web(s, ADMIN, "POST", "/api/v1/teams", &json!({"id": "fixtures", "name": "Fixtures"})), 201);
    for (user, role) in [("ann", "worker"), ("vic", "viewer"), ("carol", "manager")] {
        ok(web(s, ADMIN, "PUT", &format!("/api/v1/teams/fixtures/members/{user}"), &json!({"role": role})), 200);
    }
    ok(web_put(s, "ann@example.com", "/api/v1/files/teams/fixtures/a.sc", b"design a"), 200);
}

/// A personal token for `email`, with admin tools or not.
fn pat(s: &Server, email: &str, admin_tools: bool) -> String {
    let made = ok(web(s, email, "POST", "/api/v1/tokens", &json!({"name": "agent", "admin_tools": admin_tools})), 201);
    format!("Bearer {}", made["token"].as_str().unwrap())
}

fn audit_lines(s: &Server) -> Vec<Value> {
    std::fs::read_to_string(s.data.parent().unwrap().join("state/audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn teams_aliases_resolve_to_one_user() {
    let s = start_teams("teams-alias", |_| {});
    for email in ["alice@example.com", "Alice@Example.org"] {
        let me = ok(web(&s, email, "GET", "/api/v1/me", &Value::Null), 200);
        assert_eq!((&me["id"], &me["roles"]), (&json!("alice"), &json!(["admin"])), "{me}");
    }
    let taken = web(&s, ADMIN, "PATCH", "/api/v1/admin/users/ann", &json!({"emails": ["ann@example.com", "alice@example.org"]}));
    assert_eq!((taken.status, taken.json()["code"].as_str()), (409, Some("conflict")));
    let pre = ok(web(&s, ADMIN, "POST", "/api/v1/admin/users", &json!({"id": "zed", "emails": ["zed@example.org"]})), 201);
    assert_eq!(pre["id"], "zed");
    assert_eq!(ok(web(&s, "zed@example.org", "GET", "/api/v1/me", &Value::Null), 200)["id"], "zed", "pre-provisioned, so active at once");
    // Imported from the access file with nothing saved yet, so no folder on disk: their own still
    // lists (empty), someone else's doesn't.
    assert!(!s.data.join("users/bob").exists());
    let mine = ok(web(&s, "bob@example.com", "GET", "/api/v1/folder/users/bob", &Value::Null), 200);
    assert_eq!((&mine["folders"], &mine["files"]), (&json!([]), &json!([])), "{mine}");
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/folder/users/ann", &Value::Null).status, 403);
    assert!(!s.data.join("users/ann").exists());
}

#[test]
fn teams_sign_up_by_domain() {
    let s = start_teams("teams-signup", |_| {});
    // No domain is accepted until the site says so.
    let first = web(&s, "first@example.org", "GET", "/api/v1/me", &Value::Null);
    assert_eq!((first.status, first.json()["code"].as_str()), (403, Some("pending")));
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/settings", &json!({"signup": {"auto_accept_domains": ["example.org"], "mode": "approve"}})), 200);
    let me = ok(web(&s, "new.person@example.org", "GET", "/api/v1/me", &Value::Null), 200);
    assert_eq!((&me["id"], &me["state"]), (&json!("new.person"), &json!("active")));
    let pending = web(&s, "stranger@example.com", "GET", "/api/v1/me", &Value::Null);
    assert_eq!((pending.status, pending.json()["code"].as_str()), (403, Some("pending")));
    assert_eq!(web(&s, "stranger@example.com", "GET", "/api/v1/files/library/x.sc", &Value::Null).status, 403);
    assert_eq!(web(&s, "stranger@example.com", "GET", "/api/v1/folder", &Value::Null).status, 403);
    let users = ok(web(&s, ADMIN, "GET", "/api/v1/admin/users?state=pending", &Value::Null), 200);
    assert!(users["users"].as_array().unwrap().iter().any(|u| u["id"] == "stranger"), "{users}");
    ok(web(&s, ADMIN, "POST", "/api/v1/admin/users/stranger:approve", &json!({"new_id": "stan"})), 200);
    assert_eq!(ok(web(&s, "stranger@example.com", "GET", "/api/v1/me", &Value::Null), 200)["id"], "stan");
    // Closed: refused, and no record.
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/settings", &json!({"signup": {"auto_accept_domains": ["example.com"], "mode": "closed"}})), 200);
    let closed = web(&s, "other@example.org", "GET", "/api/v1/me", &Value::Null);
    assert_eq!((closed.status, closed.json()["code"].as_str()), (403, Some("closed")));
    let all = ok(web(&s, ADMIN, "GET", "/api/v1/admin/users?q=other", &Value::Null), 200);
    assert_eq!(all["users"], json!([]));
}

#[test]
fn teams_disable_revokes_everything_at_once() {
    let s = start_teams("teams-disable", |_| {});
    fixtures(&s);
    let ann_pat = pat(&s, "ann@example.com", false);
    let session = initialize_as(&s.addr, &ann_pat);
    ok(
        web(&s, "ann@example.com", "POST", "/api/v1/teams/fixtures/shares", &json!({"path": "teams/fixtures/a.sc", "to": "user:bob", "can": "view"})),
        201,
    );
    assert_eq!(ok(web(&s, "bob@example.com", "GET", "/api/v1/item/teams/fixtures/a.sc", &Value::Null), 200)["can"]["view"], true);
    let effects = ok(web(&s, ADMIN, "POST", "/api/v1/admin/users/ann:disable", &Value::Null), 200);
    assert_eq!(effects, json!({"pats_revoked": 1, "sessions_ended": 1, "shares_revoked": 1}));
    let refused = web(&s, "ann@example.com", "GET", "/api/v1/me", &Value::Null);
    assert_eq!((refused.status, refused.json()["code"].as_str()), (403, Some("disabled")), "the very next request, cookie or not");
    assert_eq!(request(&s.addr, "GET", "/api/v1/me", &[("Authorization", &ann_pat)], b"").status, 401);
    assert_eq!(mcp_as(&s.addr, &ann_pat, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).status, 401);
    assert_eq!(ok(web(&s, ADMIN, "GET", "/api/v1/admin/sessions", &Value::Null), 200), json!([]), "her session ended");
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/item/teams/fixtures/a.sc", &Value::Null).status, 404, "her share stopped working");
    let line = audit_lines(&s).into_iter().find(|l| l["action"] == "user.disable").unwrap();
    assert_eq!(line["effects"], effects);
    assert_eq!((&line["actor"], &line["target"]), (&json!("alice"), &json!("ann")));
    // Enabling gives the login back, not the tokens.
    ok(web(&s, ADMIN, "POST", "/api/v1/admin/users/ann:enable", &Value::Null), 200);
    assert_eq!(web(&s, "ann@example.com", "GET", "/api/v1/me", &Value::Null).status, 200);
    assert_eq!(request(&s.addr, "GET", "/api/v1/me", &[("Authorization", &ann_pat)], b"").status, 401);
}

#[test]
fn teams_delete_moves_the_home_and_never_reuses_the_id() {
    let s = start_teams("teams-delete", |_| {});
    for (who, email) in [("ann", "ann@example.com"), ("bob", "bob@example.com"), ("vic", "vic@example.com")] {
        ok(web_put(&s, email, &format!("/api/v1/files/users/{who}/mine.sc"), who.as_bytes()), 200);
        assert_eq!(web(&s, ADMIN, "DELETE", &format!("/api/v1/admin/users/{who}?home=archive"), &Value::Null).status, 409, "disable first");
        ok(web(&s, ADMIN, "POST", &format!("/api/v1/admin/users/{who}:disable"), &Value::Null), 200);
    }
    // A home choice that's missing, unreadable or unknown moves nothing.
    for bad in ["", "?home=transfer:a%00b", "?home=elsewhere", "?home=transfer:nobody"] {
        let r = web(&s, ADMIN, "DELETE", &format!("/api/v1/admin/users/ann{bad}"), &Value::Null);
        assert!(r.status == 400 || r.status == 404, "{bad}: {}", r.status);
        assert!(s.data.join("users/ann/mine.sc").is_file(), "{bad}");
    }
    ok(web(&s, ADMIN, "DELETE", "/api/v1/admin/users/ann?home=transfer:carol", &Value::Null), 200);
    assert_eq!(std::fs::read(s.data.join("users/carol/from-ann/mine.sc")).unwrap(), b"ann");
    ok(web(&s, ADMIN, "DELETE", "/api/v1/admin/users/bob?home=archive", &Value::Null), 200);
    assert_eq!(std::fs::read(s.data.join("archive/users/bob/mine.sc")).unwrap(), b"bob");
    ok(web(&s, ADMIN, "DELETE", "/api/v1/admin/users/vic?home=trash", &Value::Null), 200);
    assert!(!s.data.join("users/vic").exists());
    let trash = ok(web(&s, ADMIN, "GET", "/api/v1/trash", &Value::Null), 200);
    assert!(trash.as_array().unwrap().iter().any(|t| t["path"] == "users/vic"), "{trash}");
    let again = web(&s, ADMIN, "POST", "/api/v1/admin/users", &json!({"id": "ann", "emails": ["ann2@example.com"]}));
    assert_eq!(again.status, 409, "ids are never reused");
    // The tombstone's emails are free; signing in with one makes a new person.
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/settings", &json!({"signup": {"auto_accept_domains": ["example.com"]}})), 200);
    let me = ok(web(&s, "ann@example.com", "GET", "/api/v1/me", &Value::Null), 200);
    assert_eq!(me["id"], "ann2");
}

#[test]
fn teams_last_admin_and_own_roles_are_protected() {
    let s = start_teams("teams-last-admin", |_| {});
    let me = web(&s, ADMIN, "PATCH", "/api/v1/admin/users/alice", &json!({"roles": []}));
    assert_eq!(me.status, 409, "{}", String::from_utf8_lossy(&me.body));
    assert_eq!(web(&s, ADMIN, "POST", "/api/v1/admin/users/alice:disable", &Value::Null).status, 409);
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/users/carol", &json!({"roles": ["admin", "auditor"]})), 200);
    // With two admins, one may demote the other, but nobody their own.
    assert_eq!(web(&s, ADMIN, "PATCH", "/api/v1/admin/users/alice", &json!({"roles": []})).status, 409);
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/admin/users/alice", &json!({"roles": ["auditor"]})), 200);
    assert_eq!(web(&s, "carol@example.org", "POST", "/api/v1/admin/users/carol:disable", &Value::Null).status, 409);
}

#[test]
fn teams_user_manager_cannot_escalate() {
    let s = start_teams("teams-um", |_| {});
    fixtures(&s);
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/users/um", &json!({"roles": ["user-manager"]})), 200);
    let um = |method: &str, path: &str, body: Value| web(&s, "um@example.com", method, path, &body);
    assert_eq!(um("PUT", "/api/v1/teams/fixtures/members/um", json!({"role": "worker"})).status, 403, "not themselves");
    assert_eq!(um("PUT", "/api/v1/teams/fixtures/members/bob", json!({"role": "manager"})).status, 403, "not a managing role");
    // A user-manager adds people to a team only where they manage its people: otherwise a new
    // account under an email they control would be their way into the team's files.
    assert_eq!(um("PUT", "/api/v1/teams/fixtures/members/bob", json!({"role": "worker"})).status, 403, "not without members.manage");
    assert_eq!(um("PATCH", "/api/v1/admin/users/alice", json!({"emails": ["um2@example.com"]})).status, 403, "not an admin's emails");
    assert_eq!(um("POST", "/api/v1/admin/users/alice:disable", Value::Null).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/users/um", json!({"roles": ["user-manager", "auditor"]})).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/users/bob", json!({"roles": ["auditor"]})).status, 403);
    assert_eq!(um("POST", "/api/v1/admin/users", json!({"id": "x", "emails": ["x@example.com"], "roles": ["admin"]})).status, 403);
    assert_eq!(um("POST", "/api/v1/admin/users", json!({"id": "y", "emails": ["y@example.com"], "teams": {"fixtures": "manager"}})).status, 403);
    assert_eq!(um("POST", "/api/v1/admin/users", json!({"id": "z", "emails": ["z@example.com"], "teams": {"fixtures": "viewer"}})).status, 403);
    ok(um("POST", "/api/v1/admin/users", json!({"id": "z", "emails": ["z@example.com"]})), 201);
    ok(um("DELETE", "/api/v1/teams/fixtures/members/vic", Value::Null), 200);
    // No files from the role.
    assert_eq!(um("GET", "/api/v1/files/teams/fixtures/a.sc", Value::Null).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/settings", json!({"default_others": "read"})).status, 403);
    // A token without admin tools can't reach the admin calls, over REST or MCP.
    let plain = pat(&s, "um@example.com", false);
    assert_eq!(request(&s.addr, "GET", "/api/v1/admin/users", &[("Authorization", &plain)], b"").status, 403);
    let session = initialize_as(&s.addr, &plain);
    let listed = tool_as(&s.addr, &plain, &session, "users_list", json!({}));
    assert_eq!(listed["isError"], true, "{listed}");
    let tools = mcp_as(&s.addr, &plain, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).json();
    assert!(tools["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "teams_list"), "{tools}");
    let admin_tools = pat(&s, "um@example.com", true);
    assert_eq!(request(&s.addr, "GET", "/api/v1/admin/users", &[("Authorization", &admin_tools)], b"").status, 200);
    let session = initialize_as(&s.addr, &admin_tools);
    let whoami = tool_as(&s.addr, &admin_tools, &session, "teams_whoami", json!({}));
    assert!(tool_text(&whoami).contains("\"id\":\"um\""), "{whoami}");
    let listed = tool_as(&s.addr, &admin_tools, &session, "users_list", json!({}));
    assert_ne!(listed["isError"], true, "{listed}");
    let line = audit_lines(&s).into_iter().rev().find(|l| l["action"] == "user.create").unwrap();
    assert_eq!(line["via"], "web");
}

#[test]
fn teams_auditor_reads_everything_and_writes_nothing() {
    let s = start_teams("teams-auditor", |_| {});
    fixtures(&s);
    ok(web(&s, ADMIN, "PATCH", "/api/v1/admin/users/aud", &json!({"roles": ["auditor"]})), 200);
    assert_eq!(web(&s, "aud@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).body, b"design a");
    assert_eq!(web_put(&s, "aud@example.com", "/api/v1/files/teams/fixtures/a.sc", b"x").status, 403);
    assert_eq!(web(&s, "aud@example.com", "GET", "/api/v1/admin/audit?action=team.create", &Value::Null).json().as_array().unwrap().len(), 1);
    let token = pat(&s, "aud@example.com", false);
    let session = initialize_as(&s.addr, &token);
    tool_as(&s.addr, &token, &session, "execute", json!({"command": "solid.box", "params": {"length": 5, "width": 5, "height": 5}}));
    let saved = tool_as(&s.addr, &token, &session, "save", json!({"path": s.data.join("teams/fixtures/aud.sc")}));
    assert_eq!(saved["isError"], true, "{saved}");
    assert!(!s.data.join("teams/fixtures/aud.sc").exists());
}

#[test]
fn teams_roles_over_http_and_mcp() {
    let s = start_teams("teams-roles", |_| {});
    fixtures(&s);
    // The admin saves a real design (with a preview) into the team over MCP.
    let admin = pat(&s, ADMIN, true);
    let session = initialize_as(&s.addr, &admin);
    tool_as(&s.addr, &admin, &session, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
    let saved = tool_as(&s.addr, &admin, &session, "save", json!({"path": s.data.join("teams/fixtures/box.sc")}));
    assert_ne!(saved["isError"], true, "{saved}");
    // A worker saves into the team folder.
    ok(web_put(&s, "ann@example.com", "/api/v1/files/teams/fixtures/b.sc", b"b"), 200);
    // A viewer lists and previews, never reads.
    assert_eq!(web(&s, "vic@example.com", "GET", "/api/v1/files/teams/fixtures/box.sc", &Value::Null).status, 403);
    let listed = ok(web(&s, "vic@example.com", "GET", "/api/v1/folder/teams/fixtures", &Value::Null), 200);
    assert!(listed["files"].as_array().unwrap().iter().any(|f| f["name"] == "box.sc"), "{listed}");
    let preview = web(&s, "vic@example.com", "GET", "/api/v1/preview/teams/fixtures/box.sc", &Value::Null);
    assert_eq!(preview.status, 200, "{}", String::from_utf8_lossy(&preview.body));
    assert!(preview.json()["meshes"].is_array());
    let thumb = web(&s, "vic@example.com", "GET", "/api/v1/thumbnail/teams/fixtures/box.sc", &Value::Null);
    assert!(thumb.status == 200 || thumb.status == 404, "{}", thumb.status);
    if thumb.status == 200 {
        assert_eq!(thumb.header("Content-Type"), Some("image/png"));
    }
    let vic = pat(&s, "vic@example.com", false);
    let vs = initialize_as(&s.addr, &vic);
    let opened = tool_as(&s.addr, &vic, &vs, "open", json!({"path": s.data.join("teams/fixtures/box.sc")}));
    assert_eq!(opened["isError"], true, "a viewer can't open the design: {opened}");
    // Outsiders: hidden by default, and a hidden item is 404, not 403.
    let teams = ok(web(&s, "bob@example.com", "GET", "/api/v1/teams", &Value::Null), 200);
    assert_eq!(teams, json!([]));
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/teams/fixtures", &Value::Null).status, 404);
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/thumbnail/teams/fixtures/box.sc", &Value::Null).status, 404);
    let top = ok(web(&s, "bob@example.com", "GET", "/api/v1/folder", &Value::Null), 200);
    assert!(!top["folders"].as_array().unwrap().iter().any(|f| f["name"] == "teams"), "{top}");
    // others = read: an outsider opens but can't save.
    ok(web(&s, ADMIN, "PATCH", "/api/v1/teams/fixtures", &json!({"others": "read"})), 200);
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).body, b"design a");
    assert_eq!(web_put(&s, "bob@example.com", "/api/v1/files/teams/fixtures/a.sc", b"x").status, 403);
    // A private project hides from the team and from outsiders.
    ok(web(&s, "carol@example.org", "POST", "/api/v1/teams/fixtures/projects", &json!({"id": "secret", "private": true})), 201);
    ok(web_put(&s, ADMIN, "/api/v1/files/teams/fixtures/secret/x.sc", b"x"), 200);
    for who in ["ann@example.com", "bob@example.com"] {
        assert_eq!(web(&s, who, "GET", "/api/v1/files/teams/fixtures/secret/x.sc", &Value::Null).status, 403, "{who}");
        let listed = ok(web(&s, who, "GET", "/api/v1/folder/teams/fixtures", &Value::Null), 200);
        assert!(!listed["folders"].as_array().unwrap().iter().any(|f| f["name"] == "secret"), "{who}: {listed}");
    }
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures/projects/secret", &json!({"members": {"ann": "worker"}})), 200);
    ok(web_put(&s, "ann@example.com", "/api/v1/files/teams/fixtures/secret/y.sc", b"y"), 200);
    // Back to none: the team hides from listings again.
    ok(web(&s, ADMIN, "PATCH", "/api/v1/teams/fixtures", &json!({"others": "none"})), 200);
    assert_eq!(ok(web(&s, "bob@example.com", "GET", "/api/v1/teams", &Value::Null), 200), json!([]));
}

#[test]
fn teams_group_linked_roles_follow_the_header() {
    let s = start_teams("teams-groups", |_| {});
    fixtures(&s);
    ok(web(&s, ADMIN, "PATCH", "/api/v1/teams/fixtures", &json!({"link_group": "cad:fixtures", "link_role": "worker"})), 200);
    let put = |groups: &str| {
        let origin = format!("http://{}", s.addr);
        request(
            &s.addr,
            "PUT",
            "/api/v1/files/teams/fixtures/g.sc",
            &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "bob@example.com"), ("X-Forwarded-Groups", groups), ("Origin", &origin)],
            b"g",
        )
        .status
    };
    assert_eq!(put("cad:fixtures"), 200);
    assert_eq!(put("cad:other"), 403, "out of the group, out of the team on the next request");
    assert_eq!(web(&s, ADMIN, "PATCH", "/api/v1/admin/settings", &json!({"group_roles": {"cad:admins": "admin"}})).status, 400);
    assert_eq!(
        web_groups(&s, "bob@example.com", "cad:admins", "GET", "/api/v1/me", &Value::Null).json()["roles"],
        json!([]),
        "a group gives team roles only"
    );
}

/// A server with no admin: the operator names the first with `serve admin grant` and the server's
/// token, and the browser's first-admin call takes neither a wrong code nor a token.
#[test]
fn teams_the_operator_grants_the_first_admin() {
    let s = start_people_with("first-admin", "", &[], |_| {}, Some(TOKEN));
    let origin = format!("http://{}", s.addr);
    let person = [("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("Origin", origin.as_str())];
    assert_eq!(request(&s.addr, "POST", "/api/v1/first-admin", &person, br#"{"code":"not-the-code"}"#).status, 403);
    let bearer = format!("Bearer {TOKEN}");
    assert_eq!(request(&s.addr, "POST", "/api/v1/first-admin", &[("Authorization", bearer.as_str())], br#"{"code":"x"}"#).status, 400);
    let grant = |token: &str| {
        Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
            .args(["serve", "admin", "grant", "ann@example.com", "--listen", &s.addr])
            .env("SOLIDCRAFT_SERVE_TOKEN", token)
            .output()
            .unwrap()
    };
    assert!(!grant("someone-elses-token-someone-elses-token").status.success(), "only this server's token");
    let out = grant(TOKEN);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(web(&s, "ann@example.com", "GET", "/api/v1/me", &Value::Null).json()["roles"], json!(["admin"]));
}

#[test]
fn teams_import_keeps_the_access_files_reach() {
    let access = r#"
admins = ["boss@example.com"]
[users.carol]
emails = ["carol@example.org", "carol@example.com"]
[groups]
editors = ["ed@example.com", "user:carol"]
[[grant]]
path = "library"
who = ["*"]
can = "read"
[[grant]]
path = "library"
who = ["group:editors"]
can = "write"
[[grant]]
path = "projects/case"
who = ["ann@example.com"]
can = "write"
"#;
    let prepare = |data: &std::path::Path| {
        for path in ["library/part.sc", "projects/case/c.sc", "users/ann@example.com/a.sc", "users/carol/m.sc", "users/ed@example.com/e.sc"] {
            std::fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            std::fs::write(data.join(path), path).unwrap();
        }
    };
    let before = start_people("teams-import-before", access, &[], prepare);
    let after = start_people_with("teams-import-after", access, &[], prepare, None);
    let people = ["boss@example.com", "carol@example.com", "carol@example.org", "ed@example.com", "ann@example.com"];
    let paths = ["library/part.sc", "projects/case/c.sc", "users/ann@example.com/a.sc", "users/carol/m.sc", "users/ed@example.com/e.sc", "top.sc"];
    for who in people {
        for path in paths {
            let get = |s: &Server| as_person(&s.addr, who, "", "GET", &format!("/api/v1/files/{path}"), b"").status;
            assert_eq!(get(&before), get(&after), "GET {path} as {who}");
            let put = |s: &Server| web_put(s, who, &format!("/api/v1/files/{path}.new.sc"), b"x").status;
            assert_eq!(put(&before), put(&after), "PUT {path} as {who}");
        }
    }
    // Someone who signed in before Teams, named nowhere, keeps their folder.
    ok(web(&after, "boss@example.com", "PATCH", "/api/v1/admin/settings", &json!({"signup": {"auto_accept_domains": ["example.com"]}})), 200);
    std::fs::create_dir_all(after.data.join("users/zoe@example.com")).unwrap();
    std::fs::write(after.data.join("users/zoe@example.com/z.sc"), b"z").unwrap();
    let zoe = ok(web(&after, "zoe@example.com", "GET", "/api/v1/me", &Value::Null), 200);
    assert_eq!((&zoe["id"], &zoe["home"]), (&json!("zoe"), &json!("users/zoe@example.com")));
    assert_eq!(web(&after, "zoe@example.com", "GET", "/api/v1/files/users/zoe@example.com/z.sc", &Value::Null).body, b"z");
    let me = ok(web(&after, "boss@example.com", "GET", "/api/v1/me", &Value::Null), 200);
    assert_eq!((&me["id"], &me["roles"], &me["home"]), (&json!("boss"), &json!(["admin"]), &json!("users/boss@example.com")));
    assert!(audit_lines(&after).iter().any(|l| l["action"] == "directory.import" && l["via"] == "import"));
    // A changed access file isn't applied: a second server on the same state keeps the directory.
    let state = after.data.parent().unwrap().join("state");
    let changed = after.data.parent().unwrap().join("access2.toml");
    std::fs::write(&changed, "admins = [\"ann@example.com\"]\n").unwrap();
    let secret = after.data.parent().unwrap().join("proxy-secret");
    let args: Vec<std::ffi::OsString> = vec![
        "--pdm".into(),
        "on".into(),
        "--auth".into(),
        "proxy".into(),
        "--access".into(),
        changed.into(),
        "--state".into(),
        state.into(),
        "--proxy-secret-file".into(),
        secret.into(),
    ];
    let second = launch(TempDir::new("teams-import-second"), after.data.clone(), after.data.clone(), &args, None);
    assert_eq!(ok(web(&second, "ann@example.com", "GET", "/api/v1/me", &Value::Null), 200)["roles"], json!([]));
    assert_eq!(ok(web(&second, "boss@example.com", "GET", "/api/v1/me", &Value::Null), 200)["roles"], json!(["admin"]));
}

#[test]
fn teams_audit_chain_shows_an_edit() {
    let s = start_teams("teams-audit", |_| {});
    fixtures(&s);
    assert_eq!(ok(web(&s, ADMIN, "GET", "/api/v1/admin/audit/verify", &Value::Null), 200)["ok"], true);
    let state = s.data.parent().unwrap().join("state");
    let verify = || {
        Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
            .args(["serve", "admin", "verify-audit", "--state"])
            .arg(&state)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(verify());
    let file = state.join("audit.jsonl");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replacen("\"vic\"", "\"bob\"", 1)).unwrap();
    assert!(!verify(), "an edited line breaks the chain");
    assert_eq!(ok(web(&s, ADMIN, "GET", "/api/v1/admin/audit/verify", &Value::Null), 200)["ok"], false);
    let lines: Vec<&str> = text.lines().collect();
    std::fs::write(&file, lines.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, l)| format!("{l}\n")).collect::<String>()).unwrap();
    assert!(!verify(), "a removed line breaks the chain");
}

#[test]
fn teams_changes_from_a_browser_need_its_origin() {
    let s = start_teams("teams-csrf", |_| {});
    let body = json!({"id": "csrf"}).to_string();
    let send = |extra: &[(&str, &str)]| {
        let mut headers = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", ADMIN)];
        headers.extend_from_slice(extra);
        request(&s.addr, "POST", "/api/v1/teams", &headers, body.as_bytes())
    };
    let none = send(&[]);
    assert_eq!((none.status, none.json()["code"].as_str()), (403, Some("origin")));
    let foreign = send(&[("Origin", "https://evil.example")]);
    assert_eq!((foreign.status, foreign.json()["code"].as_str()), (403, Some("origin")));
    assert_eq!(send(&[("Sec-Fetch-Site", "same-origin")]).status, 201);
    // A bearer token isn't sent by a browser on its own: no Origin needed.
    let token = pat(&s, ADMIN, true);
    assert_eq!(request(&s.addr, "POST", "/api/v1/teams", &[("Authorization", &token)], br#"{"id": "agents"}"#).status, 201);
}

#[test]
fn teams_trash_restore_and_purge() {
    let s = start_teams("teams-trash", |_| {});
    fixtures(&s);
    ok(web(&s, "ann@example.com", "DELETE", "/api/v1/files/teams/fixtures/a.sc", &Value::Null), 204);
    assert!(!s.data.join("teams/fixtures/a.sc").exists());
    let trash = ok(web(&s, "ann@example.com", "GET", "/api/v1/trash", &Value::Null), 200);
    let id = trash[0]["id"].as_str().unwrap().to_string();
    assert_eq!(trash[0]["path"], "teams/fixtures/a.sc");
    assert_eq!(ok(web(&s, "bob@example.com", "GET", "/api/v1/trash", &Value::Null), 200), json!([]), "not his");
    assert_eq!(web(&s, "ann@example.com", "DELETE", &format!("/api/v1/trash/{id}"), &Value::Null).status, 403, "a worker can't purge");
    let back = ok(web(&s, "ann@example.com", "POST", &format!("/api/v1/trash/{id}:restore"), &Value::Null), 200);
    assert_eq!(back["path"], "teams/fixtures/a.sc");
    assert_eq!(std::fs::read(s.data.join("teams/fixtures/a.sc")).unwrap(), b"design a");
    // Restoring onto a taken name puts it beside.
    ok(web(&s, "ann@example.com", "DELETE", "/api/v1/files/teams/fixtures/a.sc", &Value::Null), 204);
    ok(web_put(&s, "ann@example.com", "/api/v1/files/teams/fixtures/a.sc", b"new a"), 200);
    let id = ok(web(&s, "ann@example.com", "GET", "/api/v1/trash", &Value::Null), 200)[0]["id"].as_str().unwrap().to_string();
    let back = ok(web(&s, "ann@example.com", "POST", &format!("/api/v1/trash/{id}:restore"), &Value::Null), 200);
    assert_eq!(back["path"], "teams/fixtures/a (restored).sc");
    assert_eq!(std::fs::read(s.data.join("teams/fixtures/a (restored).sc")).unwrap(), b"design a");
    // A folder, renamed, moved, deleted and purged by the manager.
    ok(web_put(&s, "ann@example.com", "/api/v1/files/teams/fixtures/sub/p.sc", b"p"), 200);
    ok(web(&s, "ann@example.com", "POST", "/api/v1/files/teams/fixtures/sub:move", &json!({"to": "teams/fixtures/renamed"})), 200);
    assert!(s.data.join("teams/fixtures/renamed/p.sc").is_file());
    assert_eq!(web(&s, "ann@example.com", "POST", "/api/v1/files/teams/fixtures/renamed:move", &json!({"to": "users/bob/x"})).status, 403);
    ok(web(&s, "carol@example.org", "POST", "/api/v1/teams/fixtures/projects", &json!({"id": "proj"})), 201);
    assert_eq!(web(&s, "ann@example.com", "DELETE", "/api/v1/folder/teams/fixtures/proj", &Value::Null).status, 403, "a project's folder stays");
    // A writer adds to a team root, a home and a project folder, but doesn't move or remove them.
    for path in ["teams/fixtures", "users/ann", "teams/fixtures/proj"] {
        let can = ok(web(&s, "ann@example.com", "GET", &format!("/api/v1/item/{path}"), &Value::Null), 200)["can"].clone();
        assert_eq!((&can["edit"], &can["move"], &can["delete"]), (&json!(true), &json!(false), &json!(false)), "{path}: {can}");
    }
    ok(web(&s, "ann@example.com", "DELETE", "/api/v1/folder/teams/fixtures/renamed", &Value::Null), 204);
    assert_eq!(web(&s, "ann@example.com", "DELETE", "/api/v1/folder/teams/fixtures", &Value::Null).status, 403, "the team's folder stays");
    let id = ok(web(&s, "carol@example.org", "GET", "/api/v1/trash", &Value::Null), 200)
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["path"] == "teams/fixtures/renamed")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    ok(web(&s, "carol@example.org", "DELETE", &format!("/api/v1/trash/{id}"), &Value::Null), 204);
    assert!(audit_lines(&s).iter().any(|l| l["action"] == "trash.purge" && l["actor"] == "carol"));
}

#[test]
fn teams_share_rules() {
    let s = start_teams("teams-shares", |_| {});
    fixtures(&s);
    let share = |who: &str, body: Value| web(&s, who, "POST", "/api/v1/teams/fixtures/shares", &body);
    let a = |to: &str, can: &str| json!({"path": "teams/fixtures/a.sc", "to": to, "can": can});
    assert_eq!(share("vic@example.com", a("user:bob", "view")).status, 403, "a viewer can't share");
    assert_eq!(share("ann@example.com", a("user:bob", "read")).status, 403, "a worker shares view only");
    assert_eq!(share("ann@example.com", a("user:bob", "write")).status, 403);
    let item = ok(web(&s, "ann@example.com", "GET", "/api/v1/item/teams/fixtures/a.sc", &Value::Null), 200);
    assert_eq!((&item["owner"], &item["can"]["share_view"], &item["can"]["share_read"]), (&json!("ann"), &json!(true), &json!(false)));
    assert_eq!(ok(web(&s, "vic@example.com", "GET", "/api/v1/item/teams/fixtures/a.sc", &Value::Null), 200)["can"]["share_view"], false);
    let made = ok(share("ann@example.com", a("user:bob", "view")), 201);
    assert_eq!(made["state"], "active", "open is the new team's policy");
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).status, 403, "view, not read");
    assert_eq!(ok(web(&s, "bob@example.com", "GET", "/api/v1/me", &Value::Null), 200)["shared"][0]["path"], "teams/fixtures/a.sc");
    // The manager shares at any level.
    let read = ok(share("carol@example.org", a("user:bob", "read")), 201);
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).body, b"design a");
    // An agent's session ends when its person's reach narrows: a revoked share stops it at once.
    let bob = pat(&s, "bob@example.com", false);
    let session = initialize_as(&s.addr, &bob);
    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    assert_eq!(mcp_as(&s.addr, &bob, Some(&session), &list).status, 200);
    ok(web(&s, "carol@example.org", "DELETE", &format!("/api/v1/teams/fixtures/shares/{}", read["id"].as_str().unwrap()), &Value::Null), 200);
    assert_eq!(mcp_as(&s.addr, &bob, Some(&session), &list).status, 404);
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).status, 403);
    ok(share("carol@example.org", a("user:bob", "read")), 201);
    // A plain token can't give access away.
    let given = request(&s.addr, "POST", "/api/v1/teams/fixtures/shares", &[("Authorization", &bob)], a("user:vic", "view").to_string().as_bytes());
    assert_eq!(given.status, 403);
    // Paths outside the team, and hidden teams, are refused the same as missing ones.
    let out = share("carol@example.org", json!({"path": "library", "to": "user:bob", "can": "view"}));
    assert_eq!(out.status, 400);
    let dots = share("carol@example.org", json!({"path": "teams/fixtures/../other", "to": "user:bob", "can": "view"}));
    assert_eq!(dots.status, 400);
    ok(web(&s, ADMIN, "POST", "/api/v1/teams", &json!({"id": "hidden"})), 201);
    let hidden = share("carol@example.org", a("team:hidden", "view"));
    let nothing = share("carol@example.org", a("team:nothing", "view"));
    assert_eq!((hidden.status, nothing.status), (404, 404));
    assert_eq!(hidden.json()["error"].as_str().unwrap().replace("hidden", "X"), nothing.json()["error"].as_str().unwrap().replace("nothing", "X"));
    let probe =
        |path: &str| web(&s, "bob@example.com", "POST", "/api/v1/teams/hidden/shares", &json!({"path": path, "to": "user:vic", "can": "view"}));
    let (there, absent) = (probe("teams/hidden"), probe("teams/hidden/nope.sc"));
    assert_eq!((there.status, there.body), (absent.status, absent.body), "a hidden team's file names don't leak");
    // Ownership moves with owner.transfer only.
    assert_eq!(web(&s, "ann@example.com", "PUT", "/api/v1/owners/teams/fixtures/a.sc", &json!({"user": "carol"})).status, 403);
    ok(web(&s, "carol@example.org", "PUT", "/api/v1/owners/teams/fixtures/a.sc", &json!({"user": "vic"})), 200);
    assert_eq!(ok(web(&s, "vic@example.com", "GET", "/api/v1/item/teams/fixtures/a.sc", &Value::Null), 200)["owner"], "vic");
    // The manager's settings change what a role may do.
    let team = ok(web(&s, "carol@example.org", "GET", "/api/v1/teams/fixtures", &Value::Null), 200);
    assert!(team["effective_abilities"].as_array().unwrap().contains(&json!("shares.approve")), "{team}");
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures", &json!({"abilities": {"worker": ["files.write"]}})), 200);
    assert_eq!(share("ann@example.com", a("user:bob", "view")).status, 403);
    assert_eq!(web(&s, "ann@example.com", "PATCH", "/api/v1/teams/fixtures", &json!({"name": "Mine"})).status, 403, "settings.manage only");
}

#[test]
fn teams_share_approval() {
    let s = start_teams("teams-approval", |_| {});
    fixtures(&s);
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures", &json!({"share_policy": "approval"})), 200);
    ok(web(&s, ADMIN, "PUT", "/api/v1/teams/fixtures/members/bob", &json!({"role": "worker"})), 200);
    let made = ok(
        web(&s, "ann@example.com", "POST", "/api/v1/teams/fixtures/shares", &json!({"path": "teams/fixtures/a.sc", "to": "user:vic", "can": "view"})),
        201,
    );
    assert_eq!(made["state"], "pending");
    let id = made["id"].as_str().unwrap().to_string();
    // Another worker doesn't see it, nor in the activity.
    assert_eq!(ok(web(&s, "bob@example.com", "GET", "/api/v1/teams/fixtures/shares", &Value::Null), 200), json!([]));
    let activity = ok(web(&s, "bob@example.com", "GET", "/api/v1/teams/fixtures/activity", &Value::Null), 200);
    assert!(!activity.as_array().unwrap().iter().any(|l| l["action"].as_str().unwrap().starts_with("share.")), "{activity}");
    assert_eq!(web(&s, "ann@example.com", "POST", &format!("/api/v1/teams/fixtures/shares/{id}:approve"), &Value::Null).status, 403);
    let queue = ok(web(&s, "carol@example.org", "GET", "/api/v1/shares/pending", &Value::Null), 200);
    assert_eq!(queue[0]["id"], json!(id));
    ok(web(&s, "carol@example.org", "POST", &format!("/api/v1/teams/fixtures/shares/{id}:approve"), &Value::Null), 200);
    let listed = ok(web(&s, "carol@example.org", "GET", "/api/v1/teams/fixtures/shares?state=active", &Value::Null), 200);
    assert_eq!((listed[0]["decided_by"].as_str(), listed[0]["by"].as_str()), (Some("carol"), Some("ann")));
    ok(web(&s, "carol@example.org", "DELETE", &format!("/api/v1/teams/fixtures/shares/{id}"), &Value::Null), 200);
    let actions: Vec<String> =
        audit_lines(&s).iter().filter_map(|l| l["action"].as_str().filter(|a| a.starts_with("share.")).map(str::to_string)).collect();
    assert_eq!(actions, ["share.request", "share.approve", "share.revoke"]);
    // Off: nobody but an admin shares.
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures", &json!({"share_policy": "off"})), 200);
    let off = web(
        &s,
        "carol@example.org",
        "POST",
        "/api/v1/teams/fixtures/shares",
        &json!({"path": "teams/fixtures/a.sc", "to": "user:bob", "can": "view"}),
    );
    assert_eq!(off.status, 403);
}

#[test]
fn teams_hostile_input_never_panics() {
    let s = start_teams("teams-hostile", |_| {});
    fixtures(&s);
    let long = "a".repeat(10_000);
    let bad_ids = ["..", "a/b", "a\u{0}b", "../../etc", long.as_str(), "", " ", "UPPER/..", "x@y"];
    for id in bad_ids {
        for (method, path, body) in [
            ("POST", "/api/v1/teams".to_string(), json!({"id": id, "name": id})),
            ("POST", "/api/v1/admin/users".to_string(), json!({"id": id, "emails": [id]})),
            ("POST", "/api/v1/teams/fixtures/projects".to_string(), json!({"id": id})),
            ("POST", "/api/v1/teams/fixtures/shares".to_string(), json!({"path": id, "to": format!("user:{id}"), "can": "view"})),
            ("PATCH", "/api/v1/teams/fixtures".to_string(), json!({"link_group": id, "abilities": {"worker": [id]}})),
            ("PUT", "/api/v1/admin/grants".to_string(), json!({"grants": [{"path": id, "who": [id], "can": "read"}]})),
        ] {
            let r = web(&s, ADMIN, method, &path, &body);
            // `x@y` is a fine grant (a user and a folder name); everything else is refused.
            let fine = path.ends_with("grants") && id == "x@y";
            assert!(fine || (400..500).contains(&r.status), "{method} {path} {id:?}: {}", r.status);
        }
    }
    let many: Vec<String> = (0..10_000).map(|n| format!("user{n}")).collect();
    let r = web(
        &s,
        ADMIN,
        "PATCH",
        "/api/v1/teams/fixtures/projects/none",
        &json!({"members": many.iter().map(|u| (u.clone(), json!("worker"))).collect::<serde_json::Map<_, _>>()}),
    );
    assert!(r.status == 400 || r.status == 404 || r.status == 413, "{}", r.status);
    let big_grants: Vec<Value> = (0..5000).map(|n| json!({"path": format!("g{n}"), "who": ["*"], "can": "read"})).collect();
    let r = web(&s, ADMIN, "PUT", "/api/v1/admin/grants", &json!({"grants": big_grants}));
    assert!(r.status == 400 || r.status == 413, "{}", r.status);
    for path in ["/api/v1/teams/..", "/api/v1/teams/%00", "/api/v1/admin/users/..:disable", "/api/v1/trash/../x:restore", "/api/v1/files/a.sc:move"] {
        let r = web(&s, ADMIN, "POST", path, &json!({"to": "../x"}));
        assert!(r.status >= 400 && r.status < 500, "{path}: {}", r.status);
    }
    assert_eq!(request(&s.addr, "GET", "/api/v1/health", &[], b"").status, 200, "still up");
}

#[test]
fn teams_pages_answer_the_apps_index() {
    let dir = TempDir::new("teams-web");
    let web_dir = dir.0.join("web");
    std::fs::create_dir_all(&web_dir).unwrap();
    std::fs::write(web_dir.join("index.html"), "<!doctype html><html><head><title>x</title></head></html>").unwrap();
    let w = web_dir.to_string_lossy().to_string();
    let s = start_people_with("teams-web-run", TEAMS_ACCESS, &["--web", &w], |_| {}, None);
    for path in ["/teams", "/teams/fixtures/a/b"] {
        let r = request(&s.addr, "GET", path, &[], b"");
        assert_eq!(r.status, 200, "{path}");
        let page = String::from_utf8_lossy(&r.body);
        assert!(page.contains("<head>\n  <base href=\"/\"><title>"), "{page}");
    }
    let plain = start_people("teams-web-off", TEAMS_ACCESS, &["--web", &w], |_| {});
    assert_eq!(request(&plain.addr, "GET", "/teams", &[], b"").status, 404, "no Teams, no pages");
}

// Teams phase 2 (docs/teams-api.md, "Phase 2: collaboration").

/// A real design with a preview at `rel`, saved by the admin over MCP.
fn box_design(s: &Server, rel: &str) {
    let admin = pat(s, ADMIN, true);
    let session = initialize_as(&s.addr, &admin);
    tool_as(&s.addr, &admin, &session, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
    let saved = tool_as(&s.addr, &admin, &session, "save", json!({"path": s.data.join(rel)}));
    assert_ne!(saved["isError"], true, "{saved}");
}

/// A request with no sign-in at all, from client `from` (an `X-Forwarded-For` behind loopback).
fn anon(s: &Server, path: &str, from: &str, extra: &[(&str, &str)]) -> Reply {
    let mut headers = vec![("X-Forwarded-For", from)];
    headers.extend_from_slice(extra);
    request(&s.addr, "GET", path, &headers, b"")
}

fn make_link(s: &Server, who: &str, body: Value) -> (String, Value) {
    let made = ok(web(s, who, "POST", "/api/v1/teams/fixtures/links", &body), 201);
    let url = made["url"].as_str().unwrap().to_string();
    assert_eq!(url.len(), "/s/".len() + 64, "{made}");
    (url, made["link"].clone())
}

fn link_count(s: &Server) -> usize {
    ok(web(s, "carol@example.org", "GET", "/api/v1/teams/fixtures/links", &Value::Null), 200).as_array().unwrap().len()
}

#[test]
fn teams_links_reach_only_their_target_and_never_give_a_view_link_the_file() {
    let s = start_teams("teams-links", |_| {});
    fixtures(&s);
    box_design(&s, "teams/fixtures/box.sc");
    std::fs::create_dir_all(s.data.join("teams/fixtures/kit/inner")).unwrap();
    std::fs::copy(s.data.join("teams/fixtures/box.sc"), s.data.join("teams/fixtures/kit/inner/part.sc")).unwrap();
    std::fs::write(s.data.join("teams/fixtures/kit/a\"é.sc"), b"odd name").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(s.data.join("teams/fixtures/a.sc"), s.data.join("teams/fixtures/kit/out.sc")).unwrap();
        std::os::unix::fs::symlink(s.data.join("teams/fixtures"), s.data.join("teams/fixtures/kit/up")).unwrap();
    }
    // Reading never makes a link: only an explicit create does.
    let before = link_count(&s);
    ok(web(&s, "ann@example.com", "GET", "/api/v1/item/teams/fixtures/box.sc", &Value::Null), 200);
    ok(web(&s, "ann@example.com", "GET", "/api/v1/teams/fixtures/links?path=teams/fixtures/box.sc", &Value::Null), 200);
    ok(web(&s, "ann@example.com", "GET", "/api/v1/folder/teams/fixtures?with=can", &Value::Null), 200);
    assert_eq!(link_count(&s), before);
    // Who may make what.
    let view = json!({"path": "teams/fixtures/box.sc", "mode": "view"});
    assert_eq!(web(&s, "vic@example.com", "POST", "/api/v1/teams/fixtures/links", &view).status, 403, "a viewer makes no links");
    let dl = json!({"path": "teams/fixtures/box.sc", "mode": "download"});
    assert_eq!(web(&s, "ann@example.com", "POST", "/api/v1/teams/fixtures/links", &dl).status, 403, "a worker shares view only");
    assert_eq!(web(&s, "bob@example.com", "POST", "/api/v1/teams/fixtures/links", &view).status, 404, "a hidden team");
    let plain = pat(&s, "ann@example.com", false);
    assert_eq!(request(&s.addr, "POST", "/api/v1/teams/fixtures/links", &[("Authorization", &plain)], view.to_string().as_bytes()).status, 403);
    let item = ok(web(&s, "ann@example.com", "GET", "/api/v1/item/teams/fixtures/box.sc", &Value::Null), 200);
    assert_eq!((&item["can"]["link_view"], &item["can"]["link_download"], &item["can"]["comment"]), (&json!(true), &json!(false), &json!(true)));
    let (url, link) = make_link(&s, "ann@example.com", view);
    assert_eq!(link["state"], "active");
    assert_eq!(link_count(&s), before + 1);
    let item = ok(web(&s, "ann@example.com", "GET", "/api/v1/item/teams/fixtures/box.sc", &Value::Null), 200);
    assert_eq!(item["links"][0]["id"], link["id"]);
    assert!(!item.to_string().contains(&url[3..]), "a link's token is shown once");
    // The holder: anonymous, the target only, meshes only.
    let from = "203.0.113.1, 127.0.0.1";
    let info = anon(&s, &format!("{url}/info"), from, &[]);
    assert_eq!(info.status, 200, "{}", String::from_utf8_lossy(&info.body));
    assert_eq!((info.header("Cache-Control"), info.header("Referrer-Policy")), (Some("no-store"), Some("no-referrer")));
    assert_eq!(info.json()["name"], "box.sc");
    assert!(!String::from_utf8_lossy(&info.body).contains("teams/"), "no layout above the target");
    let preview = anon(&s, &format!("{url}/preview"), from, &[]);
    assert_eq!((preview.status, preview.header("Content-Type")), (200, Some("application/json")));
    assert!(!preview.body.starts_with(b"PK") && preview.json()["meshes"].is_array());
    let thumb = anon(&s, &format!("{url}/thumbnail"), from, &[]);
    assert!(thumb.status == 404 || thumb.header("Content-Type") == Some("image/png"));
    let dl = anon(&s, &format!("{url}/download"), from, &[]);
    assert_eq!((dl.status, dl.json()["code"].as_str()), (403, Some("view_only")));
    for p in ["a.sc", "../a.sc", "..%2Fa.sc", "%2e%2e/a.sc", "/etc/passwd", "..\\a.sc"] {
        let r = anon(&s, &format!("{url}/preview?path={p}"), from, &[]);
        assert_eq!(r.status, 404, "{p}");
        assert!(!String::from_utf8_lossy(&r.body).contains("fixtures"), "{p}: no path in the answer");
    }
    // A Viewer gets the same meshes and never the file.
    assert_eq!(web(&s, "vic@example.com", "GET", "/api/v1/files/teams/fixtures/box.sc", &Value::Null).status, 403);
    let vp = web(&s, "vic@example.com", "GET", "/api/v1/preview/teams/fixtures/box.sc", &Value::Null);
    assert_eq!((vp.status, vp.json()["meshes"].clone()), (200, preview.json()["meshes"].clone()));
    // A folder link with download: inside it only.
    let (kit, _) = make_link(&s, "carol@example.org", json!({"path": "teams/fixtures/kit", "mode": "download"}));
    let listed = anon(&s, &format!("{kit}/folder"), from, &[]).json();
    assert_eq!(listed["folders"][0]["path"], "inner", "{listed}");
    let inner = anon(&s, &format!("{kit}/folder?path=inner"), from, &[]).json();
    assert_eq!(inner["files"][0]["path"], "inner/part.sc", "{inner}");
    let got = anon(&s, &format!("{kit}/download?path=inner/part.sc"), from, &[]);
    assert_eq!(got.status, 200);
    assert_eq!(got.body, std::fs::read(s.data.join("teams/fixtures/box.sc")).unwrap());
    assert!(got.header("Content-Disposition").unwrap().starts_with("attachment; filename=\"part.sc\""));
    let odd = anon(&s, &format!("{kit}/download?path=a%22%C3%A9.sc"), from, &[]);
    assert_eq!(odd.status, 200, "{}", String::from_utf8_lossy(&odd.body));
    assert_eq!(odd.header("Content-Disposition"), Some("attachment; filename=\"a__.sc\"; filename*=UTF-8''a%22%C3%A9.sc"));
    for p in ["../a.sc", "inner/../../a.sc", "out.sc", "up/a.sc", "up", "../box.sc"] {
        let file = anon(&s, &format!("{kit}/download?path={p}"), from, &[]);
        let folder = anon(&s, &format!("{kit}/folder?path={p}"), from, &[]);
        assert_eq!((file.status, folder.status), (404, 404), "{p}");
    }
    // Only `/s/<token>…` is a link; the rest is an ordinary request.
    let token = &url[3..];
    assert_eq!(request(&s.addr, "GET", &format!("/api/v1/s/{token}/info"), &[], b"").status, 401);
    for p in [format!("/S/{token}/info"), format!("//s/{token}/info"), format!("/sx/{token}/info"), "/s".into(), "/s/".into()] {
        let r = request(&s.addr, "GET", &p, &[], b"");
        assert_ne!(r.status, 200, "{p}");
    }
    // A signed-in person opening a link is still only the link's holder.
    let as_vic = request(
        &s.addr,
        "GET",
        &format!("{kit}/download?path=../a.sc"),
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", ADMIN)],
        b"",
    );
    assert_eq!(as_vic.status, 404);
    // Made, then revoked: gone on the very next request.
    ok(web(&s, "ann@example.com", "DELETE", &format!("/api/v1/teams/fixtures/links/{}", link["id"].as_str().unwrap()), &Value::Null), 204);
    assert_eq!(anon(&s, &format!("{url}/preview"), from, &[]).status, 404);
    let actions: Vec<String> =
        audit_lines(&s).iter().filter_map(|l| l["action"].as_str().filter(|a| a.starts_with("link.")).map(str::to_string)).collect();
    assert_eq!(actions, ["link.create", "link.create", "link.revoke"]);
}

#[test]
fn teams_refused_links_look_alike_and_wait() {
    let s = start_teams("teams-link-refusals", |_| {});
    fixtures(&s);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let body = |extra: Value| {
        let mut b = json!({"path": "teams/fixtures/a.sc", "mode": "view"});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    let create = |who: &str, extra: Value| web(&s, who, "POST", "/api/v1/teams/fixtures/links", &body(extra));
    assert_eq!(create("ann@example.com", json!({"expires": now - 1})).status, 400, "in the past");
    assert_eq!(create("ann@example.com", json!({"expires": now})).status, 400, "now");
    assert_eq!(create("ann@example.com", json!({"expires": now + 91 * 86_400})).status, 400, "past 90 days");
    assert_eq!(create("ann@example.com", json!({"password": "short"})).status, 400);
    let (soon, _) = make_link(&s, "ann@example.com", body(json!({"expires": now + 2})));
    let (revoked, r) = make_link(&s, "ann@example.com", body(json!({})));
    ok(web(&s, "carol@example.org", "DELETE", &format!("/api/v1/teams/fixtures/links/{}", r["id"].as_str().unwrap()), &Value::Null), 204);
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures", &json!({"share_policy": "approval"})), 200);
    let (pending, p) = make_link(&s, "ann@example.com", body(json!({})));
    assert_eq!(p["state"], "pending");
    let queue = ok(web(&s, "carol@example.org", "GET", "/api/v1/shares/pending", &Value::Null), 200);
    assert!(queue.as_array().unwrap().iter().any(|q| q["kind"] == "link" && q["id"] == p["id"]), "{queue}");
    let (denied, d) = make_link(&s, "ann@example.com", body(json!({})));
    ok(web(&s, "carol@example.org", "POST", &format!("/api/v1/teams/fixtures/links/{}:deny", d["id"].as_str().unwrap()), &Value::Null), 200);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let unknown = format!("/s/{}", "ab".repeat(32));
    let mut answers = Vec::new();
    for (n, url) in [&unknown, &soon, &revoked, &pending, &denied].iter().enumerate() {
        let started = std::time::Instant::now();
        let r = anon(&s, &format!("{url}/info"), &format!("198.51.100.{n}"), &[]);
        assert!(started.elapsed() >= std::time::Duration::from_millis(250), "{url}: the wait");
        answers.push((r.status, r.body));
    }
    assert!(answers.iter().all(|a| a == &answers[0]), "unknown, expired, revoked, pending and denied look the same");
    assert_eq!(answers[0].0, 404);
    // Approved, it works; its maker removed from the team, it stops; back, it works again.
    ok(web(&s, "carol@example.org", "POST", &format!("/api/v1/teams/fixtures/links/{}:approve", p["id"].as_str().unwrap()), &Value::Null), 200);
    assert_eq!(anon(&s, &format!("{pending}/info"), "198.51.100.9", &[]).status, 200);
    let removed = ok(web(&s, ADMIN, "DELETE", "/api/v1/teams/fixtures/members/ann", &Value::Null), 200);
    assert_eq!(removed["links_suspended"], 1, "{removed}");
    assert_eq!(anon(&s, &format!("{pending}/info"), "198.51.100.9", &[]).status, 404);
    ok(web(&s, ADMIN, "PUT", "/api/v1/teams/fixtures/members/ann", &json!({"role": "viewer"})), 200);
    assert_eq!(anon(&s, &format!("{pending}/info"), "198.51.100.9", &[]).status, 404, "a viewer can't make links");
    ok(web(&s, ADMIN, "PUT", "/api/v1/teams/fixtures/members/ann", &json!({"role": "worker"})), 200);
    assert_eq!(anon(&s, &format!("{pending}/info"), "198.51.100.9", &[]).status, 200);
    ok(web(&s, ADMIN, "POST", "/api/v1/admin/users/ann:disable", &Value::Null), 200);
    assert_eq!(anon(&s, &format!("{pending}/info"), "198.51.100.9", &[]).status, 404, "a disabled maker");
    // A password: asked for, refused with the wait, and locked after ten wrong ones.
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures", &json!({"share_policy": "open"})), 200);
    let (locked, _) = make_link(&s, "carol@example.org", body(json!({"password": "correct horse"})));
    let pw = |p: &str| anon(&s, &format!("{locked}/info"), "198.51.100.20", &[("X-Link-Password", p)]);
    let none = anon(&s, &format!("{locked}/info"), "198.51.100.20", &[]);
    assert_eq!((none.status, none.json()["code"].as_str()), (401, Some("password")));
    assert_eq!(pw("correct horse").status, 200);
    for _ in 0..10 {
        let started = std::time::Instant::now();
        assert_eq!(pw("wrong horse").status, 401);
        assert!(started.elapsed() >= std::time::Duration::from_millis(250));
    }
    let held = pw("correct horse");
    assert_eq!(held.status, 429, "locked, even for the right password");
    assert!(held.header("Retry-After").is_some());
    // Any password a link takes can be sent: percent-encoded UTF-8, said so in a header.
    let (odd, _) = make_link(&s, "carol@example.org", body(json!({"password": " pässwörd 🔒 "})));
    let enc = |p: &str, how: Option<&str>| {
        let mut h = vec![("X-Link-Password", p)];
        h.extend(how.map(|e| ("X-Link-Password-Encoding", e)));
        anon(&s, &format!("{odd}/info"), "198.51.100.30", &h).status
    };
    let encoded = "%20p%C3%A4ssw%C3%B6rd%20%F0%9F%94%92%20";
    assert_eq!(enc(encoded, Some("percent")), 200);
    assert_eq!(enc(encoded, None), 401, "without the header it's the password as sent");
    assert_eq!(enc("%20p%C3%A4ssw%C3%B6rd%F0%9F%94%92", Some("percent")), 401, "the spaces count");
    assert_eq!(enc("%zz", Some("percent")), 401);
    assert_eq!(enc(encoded, Some("base64")), 401);
}

#[test]
fn teams_link_abuse_is_limited_and_never_blocks_a_real_link() {
    let s = start_teams("teams-link-abuse", |_| {});
    fixtures(&s);
    let (url, _) = make_link(&s, "ann@example.com", json!({"path": "teams/fixtures/a.sc", "mode": "view"}));
    // Guessing: 20 refusals, then unknown tokens get 429; the real link from the same address works.
    let from = "192.0.2.7, 127.0.0.1";
    let mut statuses = Vec::new();
    for n in 0..25 {
        statuses.push(anon(&s, &format!("/s/{n:064x}/info"), from, &[]).status);
    }
    assert!(statuses[..20].iter().all(|st| *st == 404), "{statuses:?}");
    assert!(statuses[20..].iter().all(|st| *st == 429), "{statuses:?}");
    assert_eq!(anon(&s, &format!("{url}/info"), from, &[]).status, 200, "a token that resolves isn't held up");
    assert_eq!(anon(&s, &format!("/s/{}/info", "0".repeat(64)), "192.0.2.8", &[]).status, 404, "another visitor isn't held up");
    // A flood from one address is cut off; others and signed-in people carry on.
    let mut last = 0;
    for _ in 0..305 {
        last = anon(&s, &format!("{url}/info"), "192.0.2.9", &[]).status;
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429);
    assert_eq!(anon(&s, &format!("{url}/info"), "192.0.2.10", &[]).status, 200);
    ok(web(&s, "ann@example.com", "GET", "/api/v1/me", &Value::Null), 200);
}

#[test]
fn teams_comments_are_text_and_follow_reach() {
    let s = start_teams("teams-comments", |_| {});
    fixtures(&s);
    let url = "/api/v1/comments/teams/fixtures/a.sc";
    let html = "<img src=x onerror=alert(1)> <script>alert(2)</script> & \"quotes\"";
    let made = ok(web(&s, "ann@example.com", "POST", url, &json!({"text": html, "pin": {"point": [1.0, 2.0, 3.0]}})), 201);
    let got = web(&s, "vic@example.com", "GET", url, &Value::Null);
    assert_eq!((got.status, got.header("Content-Type"), got.header("X-Content-Type-Options")), (200, Some("application/json"), Some("nosniff")));
    assert_eq!(got.json()[0]["text"], html, "the exact text, never rendered or cleaned");
    assert_eq!(got.json()[0]["pin"]["point"], json!([1.0, 2.0, 3.0]));
    // A viewer comments; an outsider sees nothing.
    let id = made["id"].as_str().unwrap();
    ok(web(&s, "vic@example.com", "POST", url, &json!({"text": "looks fine @ann @bob", "parent": id})), 201);
    assert_eq!(web(&s, "bob@example.com", "GET", url, &Value::Null).status, 404);
    assert_eq!(web(&s, "bob@example.com", "POST", url, &json!({"text": "hi"})).status, 404);
    assert_eq!(web(&s, "ann@example.com", "POST", url, &json!({"text": "x".repeat(4001)})).status, 400);
    assert_eq!(web(&s, "ann@example.com", "POST", url, &json!({"text": "x", "pin": {"point": [1e300, 0, 0]}})).status, 400);
    let thread = ok(web(&s, "ann@example.com", "GET", url, &Value::Null), 200);
    assert_eq!(thread[1]["mentions"], json!(["ann"]), "bob can't see the file, so isn't told it exists");
    ok(web(&s, "vic@example.com", "POST", &format!("{url}/{id}:resolve"), &Value::Null), 200);
    assert_eq!(ok(web(&s, "ann@example.com", "GET", url, &Value::Null), 200)[0]["resolved"], true);
    // Only its author or comments.manage edits or deletes.
    let reply = thread[1]["id"].as_str().unwrap();
    assert_eq!(web(&s, "ann@example.com", "PATCH", &format!("{url}/{reply}"), &json!({"text": "changed"})).status, 403);
    assert_eq!(web(&s, "ann@example.com", "DELETE", &format!("{url}/{reply}"), &Value::Null).status, 403);
    ok(web(&s, "carol@example.org", "DELETE", &format!("{url}/{reply}"), &Value::Null), 204);
    assert!(audit_lines(&s).iter().any(|l| l["action"] == "comment.delete" && l["actor"] == "carol"));
    // Comments follow a move, and the same calls work over MCP.
    ok(web(&s, "ann@example.com", "POST", "/api/v1/files/teams/fixtures/a.sc:move", &json!({"to": "teams/fixtures/b.sc"})), 200);
    assert_eq!(ok(web(&s, "ann@example.com", "GET", "/api/v1/comments/teams/fixtures/b.sc", &Value::Null), 200)[0]["id"], json!(id));
    let ann = pat(&s, "ann@example.com", false);
    let session = initialize_as(&s.addr, &ann);
    let added = tool_as(&s.addr, &ann, &session, "comments_add", json!({"path": "teams/fixtures/b.sc", "text": "from an agent"}));
    assert_ne!(added["isError"], true, "{added}");
    let listed = tool_as(&s.addr, &ann, &session, "comments_list", json!({"path": "teams/fixtures/b.sc"}));
    assert!(tool_text(&listed).contains("from an agent"));
    let link = tool_as(&s.addr, &ann, &session, "links_create", json!({"team": "fixtures", "path": "teams/fixtures/b.sc", "mode": "view"}));
    assert_eq!(link["isError"], true, "a plain token makes no links: {link}");
}

#[test]
fn teams_activity_and_notifications_never_leak() {
    let s = start_teams("teams-activity", |_| {});
    fixtures(&s);
    ok(web(&s, ADMIN, "POST", "/api/v1/teams", &json!({"id": "hidden", "name": "Hidden"})), 201);
    ok(web_put(&s, ADMIN, "/api/v1/files/teams/hidden/plan.sc", b"plan"), 200);
    ok(web(&s, ADMIN, "POST", "/api/v1/comments/teams/hidden/plan.sc", &json!({"text": "secret @ann"})), 201);
    ok(web(&s, "vic@example.com", "POST", "/api/v1/comments/teams/fixtures/a.sc", &json!({"text": "@ann have a look"})), 201);
    let feed = |who: &str| ok(web(&s, who, "GET", "/api/v1/activity", &Value::Null), 200).to_string();
    let ann = feed("ann@example.com");
    assert!(ann.contains("teams/fixtures/a.sc") && !ann.contains("hidden") && !ann.contains("plan"), "{ann}");
    let bob = feed("bob@example.com");
    assert!(!bob.contains("fixtures") && !bob.contains("hidden"), "{bob}");
    assert!(feed(ADMIN).contains("teams/hidden/plan.sc"));
    let notes = ok(web(&s, "ann@example.com", "GET", "/api/v1/notifications", &Value::Null), 200);
    assert_eq!(notes["unread"], 1, "{notes}");
    assert!(!notes.to_string().contains("hidden"));
    ok(web(&s, "ann@example.com", "POST", "/api/v1/notifications:read", &json!({})), 200);
    assert_eq!(ok(web(&s, "ann@example.com", "GET", "/api/v1/notifications", &Value::Null), 200)["unread"], 0);
    // Reach lost: the lines go with it.
    ok(web(&s, ADMIN, "DELETE", "/api/v1/teams/fixtures/members/ann", &Value::Null), 200);
    let after = feed("ann@example.com");
    assert!(!after.contains("fixtures"), "{after}");
    let all = ok(web(&s, "ann@example.com", "GET", "/api/v1/notifications?all=true", &Value::Null), 200);
    assert_eq!(all["notifications"], json!([]), "{all}");
    // MCP reads the same feed.
    let vic = pat(&s, "vic@example.com", false);
    let session = initialize_as(&s.addr, &vic);
    let got = tool_text(&tool_as(&s.addr, &vic, &session, "activity", json!({"team": "fixtures"})));
    assert!(got.contains("comment") && !got.contains("hidden"), "{got}");
}

#[test]
fn teams_guests_see_one_project() {
    let s = start_teams("teams-guests", |_| {});
    fixtures(&s);
    for p in ["jig", "other"] {
        ok(web(&s, "carol@example.org", "POST", "/api/v1/teams/fixtures/projects", &json!({"id": p})), 201);
    }
    ok(web_put(&s, ADMIN, "/api/v1/files/teams/fixtures/jig/j.sc", b"j"), 200);
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures/projects/jig", &json!({"members": {"bob": "worker"}})), 200);
    let second = web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures/projects/other", &json!({"members": {"bob": "viewer"}}));
    assert_eq!((second.status, second.json()["code"].as_str()), (409, Some("guest_limit")));
    let teams = ok(web(&s, "bob@example.com", "GET", "/api/v1/teams", &Value::Null), 200);
    assert_eq!(teams, json!([{"id": "fixtures", "name": "Fixtures", "role": null, "guest": true}]));
    let team = ok(web(&s, "bob@example.com", "GET", "/api/v1/teams/fixtures", &Value::Null), 200);
    assert_eq!(team["project"]["id"], "jig");
    assert!(team.get("members").is_none() && team.get("projects").is_none(), "{team}");
    for p in [
        "/api/v1/teams/fixtures/members/effective",
        "/api/v1/teams/fixtures/activity",
        "/api/v1/teams/fixtures/links",
        "/api/v1/teams/fixtures/shares",
    ] {
        assert_eq!(web(&s, "bob@example.com", "GET", p, &Value::Null).status, 403, "{p}");
    }
    let listed = ok(web(&s, "bob@example.com", "GET", "/api/v1/folder/teams/fixtures", &Value::Null), 200);
    assert_eq!(listed["folders"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["files"], json!([]));
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/a.sc", &Value::Null).status, 403);
    assert_eq!(web(&s, "bob@example.com", "GET", "/api/v1/files/teams/fixtures/jig/j.sc", &Value::Null).body, b"j");
    ok(web(&s, "bob@example.com", "POST", "/api/v1/comments/teams/fixtures/jig/j.sc", &json!({"text": "guest note"})), 201);
}

#[test]
fn teams_effective_roles_say_where_they_come_from() {
    let s = start_teams("teams-effective", |_| {});
    fixtures(&s);
    ok(web(&s, ADMIN, "PATCH", "/api/v1/teams/fixtures", &json!({"link_group": "cad:fixtures", "link_role": "viewer"})), 200);
    ok(web_groups(&s, "bob@example.com", "cad:fixtures", "GET", "/api/v1/me", &Value::Null), 200);
    ok(web(&s, "carol@example.org", "POST", "/api/v1/teams/fixtures/projects", &json!({"id": "jig"})), 201);
    ok(web(&s, "carol@example.org", "PATCH", "/api/v1/teams/fixtures/projects/jig", &json!({"members": {"vic": "creator"}})), 200);
    let rows = ok(web(&s, "ann@example.com", "GET", "/api/v1/teams/fixtures/members/effective", &Value::Null), 200);
    let row = |u: &str| rows.as_array().unwrap().iter().find(|r| r["user"] == u).cloned().unwrap_or_else(|| panic!("{u}: {rows}"));
    assert_eq!(row("bob")["from"][0]["kind"], "group");
    assert_eq!(row("bob")["from"][0]["group"], "cad:fixtures");
    let vic = row("vic");
    assert_eq!((vic["role"].as_str(), vic["guest"].as_bool()), (Some("creator"), Some(false)));
    assert_eq!(vic["abilities"]["files.view"], json!(["direct"]));
    assert_eq!(vic["abilities"]["files.write"], json!(["project"]));
    let jig = ok(web(&s, "ann@example.com", "GET", "/api/v1/teams/fixtures/members/effective?project=jig", &Value::Null), 200);
    assert!(jig.to_string().contains("\"project\":\"jig\""));
}

/// A subfolder the server may not read: the listing says that it isn't whole.
#[cfg(unix)]
#[test]
fn a_listing_with_an_unreadable_folder_says_so() {
    use std::os::unix::fs::PermissionsExt as _;
    let s = start("closed", &[]);
    let closed = s.data.join("closed");
    std::fs::create_dir(&closed).unwrap();
    std::fs::write(s.data.join("open.sc"), b"x").unwrap();
    assert_eq!(authed(&s.addr, "GET", "/api/v1/files", &[], b"").json()["truncated"], false);
    assert_eq!(authed(&s.addr, "GET", "/api/v1/folder", &[], b"").json()["truncated"], false);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it all the same.
    if std::fs::read_dir(&closed).is_err() {
        let listed = authed(&s.addr, "GET", "/api/v1/files", &[], b"").json();
        assert_eq!((&listed["files"][0]["path"], &listed["truncated"]), (&json!("open.sc"), &json!(true)), "{listed}");
    }
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
}
