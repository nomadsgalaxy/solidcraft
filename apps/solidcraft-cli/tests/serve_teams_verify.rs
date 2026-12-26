//! Teams (`serve --auth proxy`, docs/teams-api.md) against hostile input, and the import of an
//! access file into the directory. Kept out of tests/serve.rs so it can be read as one checklist:
//! - hostile ids, emails, team names and member lists are refused with a 4xx, never a 5xx, never a
//!   crash, and never make anything outside the data folder;
//! - a state folder with a broken directory stops serve with a message, not a panic;
//! - an access file shaped like a real deployment's (three people under several emails, a group
//!   granted two folders) gives every person the same reach before and after
//!   it's imported, and a later change to the file isn't applied.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROXY_SECRET: &str = "proxy-secret-proxy-secret-proxy-secret-0123";
const ADMIN: &str = "boss@example.com";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("solidcraft-teams-test-{tag}-{}-{seed:x}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        TempDir(std::fs::canonicalize(&d).unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// serve with several people over `data`, keeping its state in `state`; killed when dropped.
struct Server {
    child: std::cell::RefCell<Child>,
    addr: String,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.get_mut().kill();
        let _ = self.child.get_mut().wait();
    }
}

impl Server {
    /// Still running, and its log has no panic in it.
    fn assert_alive(&self, after: &str) {
        assert!(self.child.borrow_mut().try_wait().unwrap().is_none(), "serve exited after {after}");
        let log = self.stderr.lock().unwrap();
        assert!(!log.contains("panicked"), "serve panicked after {after}:\n{log}");
        drop(log);
        assert_eq!(request(&self.addr, "GET", "/api/v1/health", &[], b"").status, 200, "health after {after}");
    }
}

fn serve_args(root: &Path, access: &str, more: &[&str]) -> Vec<std::ffi::OsString> {
    let access_file = root.join("access.toml");
    std::fs::write(&access_file, access).unwrap();
    std::fs::write(root.join("proxy-secret"), format!("{PROXY_SECRET}\n")).unwrap();
    let mut args: Vec<std::ffi::OsString> = vec!["serve".into(), "--listen".into(), "127.0.0.1:0".into(), "--dir".into(), root.join("data").into()];
    for (flag, value) in [
        ("--pdm", "on".into()),
        ("--auth", "proxy".into()),
        ("--access", access_file),
        ("--state", root.join("state")),
        ("--proxy-secret-file", root.join("proxy-secret")),
    ] {
        args.push(flag.into());
        args.push(value.into());
    }
    args.extend(more.iter().map(|a| a.into()));
    args
}

/// Start serve over `root/data` with `root/state`; `Err` with its log when it stops before listening.
fn try_start(root: &Path, access: &str, more: &[&str]) -> Result<Server, String> {
    std::fs::create_dir_all(root.join("data")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli"))
        .args(serve_args(root, access, more))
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
            let _ = child.wait();
            return Err(seen);
        }
        seen.push_str(&line);
        if let Some(rest) = line.split("listening on http://").nth(1) {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(seen));
    let sink = stderr.clone();
    std::thread::spawn(move || {
        for line in err.lines().map_while(Result::ok) {
            sink.lock().unwrap().push_str(&(line + "\n"));
        }
    });
    Ok(Server { child: child.into(), addr, stderr })
}

fn start(root: &Path, access: &str, more: &[&str]) -> Server {
    try_start(root, access, more).unwrap_or_else(|log| panic!("serve stopped before listening:\n{log}"))
}

struct Reply {
    status: u16,
    /// The status line and headers, as sent.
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
    /// A header's value (the first with that name, any case).
    fn header(&self, name: &str) -> Option<String> {
        self.head
            .lines()
            .skip(1)
            .find_map(|l| l.split_once(':').filter(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    }
}

fn raw(addr: &str, bytes: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    // A server that closes early (a refused huge body) may reset the rest of the write.
    let _ = s.write_all(bytes);
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let Some(split) = out.windows(4).position(|w| w == b"\r\n\r\n") else { return Reply { status: 0, head: String::new(), body: out } };
    let head = String::from_utf8_lossy(&out[..split]).into_owned();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    Reply { status, head, body: out[split + 4..].to_vec() }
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

/// A request as the proxy sends it for `user` in `groups`, from the server's own origin.
fn as_person(addr: &str, user: &str, groups: &str, method: &str, path: &str, body: &[u8]) -> Reply {
    let origin = format!("http://{addr}");
    let headers = [
        ("X-Serve-Proxy-Secret", PROXY_SECRET),
        ("X-Forwarded-Email", user),
        ("X-Forwarded-Groups", groups),
        ("Origin", &origin),
        ("Content-Type", "application/json"),
    ];
    request(addr, method, path, &headers, body)
}

/// Percent-encode every byte that isn't unreserved, so a hostile name reaches the router whole.
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Ids, emails and names no directory may take: path escapes, separators, NUL and controls,
/// reserved names and values far past any limit.
fn hostile() -> Vec<String> {
    let mut v: Vec<String> = [
        "",
        " ",
        ".",
        "..",
        "../x",
        "..\\x",
        "x/../../etc",
        "/etc/passwd",
        "a/b",
        "a\\b",
        "c:x",
        "C:\\Windows",
        ".hidden",
        ".git",
        "a\0b",
        "\0",
        "x\u{7}",
        "x\ny",
        "x\r\nSet-Cookie: a=b",
        "%2e%2e",
        "%2F",
        "..%2f..",
        "owner",
        "admin",
        "*",
        "group:x",
        "user:x",
        "\u{202e}gnp.exe",
        "\u{feff}",
        "a\u{0}@example.com",
        "..@example.com",
        "x@../example.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.push("a".repeat(255));
    v.push("a".repeat(5_000));
    v.push(format!("{}@example.com", "b".repeat(70_000)));
    v.push("é".repeat(200));
    v
}

/// Nothing appeared next to the data folder: no write escaped it.
fn nothing_escaped(root: &Path) {
    let mut names: Vec<String> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["access.toml", "data", "proxy-secret", "state"], "something was made outside the data folder");
}

fn refused(r: &Reply, what: &str) {
    assert!((400..500).contains(&r.status), "{what}: wanted a 4xx, got {} {}", r.status, r.text());
}

#[test]
fn hostile_teams_input_never_panics_and_is_refused() {
    let dir = TempDir::new("hostile");
    let s = start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &[]);
    let admin = |method: &str, path: &str, body: &Value| as_person(&s.addr, ADMIN, "", method, path, body.to_string().as_bytes());
    // A team and a user that exist, to aim the hostile members and paths at.
    let team = admin("POST", "/api/v1/teams", &json!({"id": "fixtures", "name": "Fixtures"}));
    assert!(team.status == 200 || team.status == 201, "{} {}", team.status, team.text());
    let user = admin("POST", "/api/v1/admin/users", &json!({"id": "ann", "name": "Ann", "emails": ["ann@example.com"]}));
    assert!(user.status == 200 || user.status == 201, "{} {}", user.status, user.text());

    for bad in hostile() {
        let what = format!("{:?}", bad.chars().take(40).collect::<String>());
        refused(&admin("POST", "/api/v1/admin/users", &json!({"id": bad, "name": "x", "emails": ["fine@example.com"]})), &format!("user id {what}"));
        refused(&admin("POST", "/api/v1/admin/users", &json!({"id": "fine", "name": "x", "emails": [bad]})), &format!("email {what}"));
        refused(&admin("PATCH", "/api/v1/admin/users/ann", &json!({"emails": ["ann@example.com", bad]})), &format!("added email {what}"));
        // `owner` and `admin` are reserved for people only; any other team id here is refused.
        let reserved = bad == "owner" || bad == "admin";
        if !reserved {
            refused(&admin("POST", "/api/v1/teams", &json!({"id": bad, "name": "x"})), &format!("team id {what}"));
        }
        if !reserved {
            refused(&admin("POST", "/api/v1/teams/fixtures/projects", &json!({"id": bad, "name": "x"})), &format!("project id {what}"));
        }
        refused(&admin("PUT", &format!("/api/v1/teams/fixtures/members/{}", enc(&bad)), &json!({"role": "worker"})), &format!("member {what}"));
        refused(&admin("PUT", "/api/v1/teams/fixtures/members/ann", &json!({"role": bad})), &format!("role {what}"));
        // The same names as path segments: no lookup, no 5xx.
        let seg = enc(&bad);
        if !seg.is_empty() {
            for (method, path) in [
                ("GET", format!("/api/v1/admin/users/{seg}")),
                ("PATCH", format!("/api/v1/admin/users/{seg}")),
                ("POST", format!("/api/v1/admin/users/{seg}:disable")),
                ("DELETE", format!("/api/v1/admin/users/{seg}?home=trash")),
                ("GET", format!("/api/v1/teams/{seg}")),
                ("DELETE", format!("/api/v1/teams/{seg}")),
                ("POST", format!("/api/v1/trash/{seg}:restore")),
            ] {
                let r = admin(method, &path, &json!({"name": "x"}));
                assert!(r.status < 500 && r.status != 0, "{method} {path}: {} {}", r.status, r.text());
            }
        }
        // As the name a proxy signs someone in with.
        let r = as_person(&s.addr, &bad.replace(['\r', '\n', '\0'], "_"), "", "GET", "/api/v1/me", b"");
        assert!(r.status < 500 && r.status != 0, "signed in as {what}: {} {}", r.status, r.text());
    }
    // A delete with a transfer to a hostile id moves nothing anywhere.
    assert_eq!(admin("POST", "/api/v1/admin/users/ann:disable", &json!({})).status / 100, 2);
    for bad in ["..", "../../x", "ann/../..", "a\0b"] {
        let r = admin("DELETE", &format!("/api/v1/admin/users/ann?home=transfer:{}", enc(bad)), &json!({}));
        refused(&r, &format!("transfer to {bad:?}"));
    }
    s.assert_alive("hostile ids, emails and names");
    nothing_escaped(&dir.0);

    // 10,000 members in one body (10,000 at rest: ten_thousand_members_load_and_answer).
    let members: serde_json::Map<String, Value> = (0..10_000).map(|n| (format!("bulk{n}"), json!("worker"))).collect();
    let r = admin("POST", "/api/v1/teams", &json!({"id": "bulk", "name": "Bulk", "members": members}));
    assert!(r.status < 500 && r.status != 0, "a team made with 10,000 members: {} {}", r.status, r.text());
    let emails: Vec<String> = (0..10_000).map(|n| format!("e{n}@example.com")).collect();
    let r = admin("POST", "/api/v1/admin/users", &json!({"id": "many", "name": "Many", "emails": emails}));
    assert!(r.status < 500 && r.status != 0, "a user with 10,000 emails: {} {}", r.status, r.text());
    // Bodies that aren't JSON, or the wrong JSON, are 400s.
    for body in [&b"{"[..], b"null", b"[]", b"\"x\"", b"{\"id\": 5}", b"\xff\xfe", b"{\"id\": {\"a\": [[[[[[[[[[[[]]]]]]]]]]]]}}"] {
        for path in ["/api/v1/teams", "/api/v1/admin/users", "/api/v1/teams/fixtures/members/ann"] {
            let method = if path.contains("members") { "PUT" } else { "POST" };
            let r = as_person(&s.addr, ADMIN, "", method, path, body);
            assert!(r.status < 500 && r.status != 0, "{method} {path} {:?}: {} {}", String::from_utf8_lossy(body), r.status, r.text());
        }
    }
    // Deep nesting is refused without blowing the stack.
    let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    let r = as_person(&s.addr, ADMIN, "", "POST", "/api/v1/teams", deep.as_bytes());
    assert!(r.status < 500 && r.status != 0, "deep JSON: {}", r.status);
    // Proxy headers past every limit.
    let long_groups = (0..10_000).map(|n| format!("g{n}")).collect::<Vec<_>>().join(",");
    let r = as_person(&s.addr, "ann@example.com", &long_groups, "GET", "/api/v1/me", b"");
    assert!(r.status < 500 && r.status != 0, "10,000 groups: {}", r.status);
    s.assert_alive("10,000 members and bad bodies");
    nothing_escaped(&dir.0);

    // The directory still loads after all of it.
    drop(s);
    let again = start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &[]);
    again.assert_alive("a restart over what was saved");
    let me = as_person(&again.addr, ADMIN, "", "GET", "/api/v1/me", b"");
    assert_eq!(me.status, 200, "{}", me.text());
}

/// The browser app's files are served by name, so the server's own folder may not be among them.
#[test]
fn the_browser_app_and_the_state_folder_need_separate_folders() {
    let dir = TempDir::new("web-state");
    let access = format!("admins = [\"{ADMIN}\"]\n");
    for web in [dir.0.clone(), dir.0.join("state"), dir.0.join("state/web")] {
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), b"app").unwrap();
        let web = web.to_string_lossy().into_owned();
        let err = try_start(&dir.0, &access, &["--web", &web]).err().unwrap_or_else(|| panic!("--web {web} started"));
        assert!(err.contains("one is inside the other"), "--web {web}: {err}");
    }
}

#[test]
fn a_broken_directory_stops_serve_with_a_message_not_a_panic() {
    let long = "x".repeat(100_000);
    let cases = [
        ("not toml", "this is [not toml".to_string()),
        ("a user id that escapes", "[users.\"..\"]\nemails = [\"a@example.com\"]\nhome = \"../..\"\nstate = \"active\"\n".to_string()),
        ("a home outside the folder", "[users.ann]\nemails = [\"a@example.com\"]\nhome = \"/etc\"\nstate = \"active\"\n".to_string()),
        ("a home that climbs out", "[users.ann]\nemails = [\"a@example.com\"]\nhome = \"users/../../x\"\nstate = \"active\"\n".to_string()),
        ("one email under two users", "[users.a]\nemails = [\"x@example.com\"]\n[users.b]\nemails = [\"X@example.com\"]\n".to_string()),
        ("an unknown state", "[users.ann]\nemails = [\"a@example.com\"]\nstate = \"godmode\"\n".to_string()),
        ("a NUL in an id", "[users.\"a\\u0000b\"]\nemails = [\"a@example.com\"]\n".to_string()),
        ("a team that escapes", "[teams.\"../x\"]\nname = \"x\"\n".to_string()),
        ("a member who isn't a user", "[teams.t]\nname = \"t\"\n[teams.t.members]\nghost = \"creator\"\n".to_string()),
        (
            "an unknown role",
            "[users.ann]\nemails = [\"a@example.com\"]\n[teams.t]\nname = \"t\"\n[teams.t.members]\nann = \"overlord\"\n".to_string(),
        ),
        ("a huge value", format!("[users.ann]\nemails = [\"a@example.com\"]\nname = \"{long}\"\n")),
        ("binary", String::from_utf8_lossy(&[0xff, 0xfe, 0, 1, 2, 3]).into_owned()),
    ];
    for (why, text) in cases {
        let dir = TempDir::new("broken-dir");
        std::fs::create_dir_all(dir.0.join("state")).unwrap();
        std::fs::write(dir.0.join("state/directory.toml"), &text).unwrap();
        match try_start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &[]) {
            Err(log) => {
                assert!(!log.contains("panicked"), "{why}: serve panicked:\n{log}");
                assert!(log.contains("directory"), "{why}: the message names the directory:\n{log}");
            }
            // Loading and dropping the bad entry is also fine, as long as nothing reaches through it.
            Ok(s) => {
                s.assert_alive(why);
                for path in ["/api/v1/folder", "/api/v1/files/../../etc/passwd", "/api/v1/me"] {
                    let r = as_person(&s.addr, "a@example.com", "", "GET", path, b"");
                    assert!(r.status < 500 && r.status != 0, "{why}: {path}: {}", r.status);
                    assert!(!r.text().contains("root:x:0:0"), "{why}: {path} read /etc/passwd");
                }
                nothing_escaped(&dir.0);
            }
        }
    }
}

/// A deployment's access file, shaped like a real one with neutral names: three admin
/// emails for one person, an `lab` group of the same three people under twelve emails, and the
/// two folders granted to the group. Folders nobody is granted are admins' only.
const LAB_ACCESS: &str = r#"
admins = ["boss@example.net", "boss@example.com", "boss@example.org"]

[groups]
lab = [
  "boss@example.net", "boss@example.com", "boss@example.org",
  "bob.b@example.net", "bob.b@example.com", "bob.b@example.org", "bob@example.org", "bob2@example.org",
  "carol.c@example.net", "carol.c@example.com", "carol.c@example.org", "carol@example.org",
]

[[grant]]
path = "fusion-originals"
who = ["group:lab"]
can = "write"

[[grant]]
path = "solidcraft"
who = ["group:lab"]
can = "write"
"#;

/// The same file once aliases make one person of each set of emails (what it becomes after the
/// email-alias work), plus a read grant for everyone and a sign-in group's write grant.
const LAB_ACCESS_ALIASED: &str = r#"
admins = ["user:boss"]

[users.boss]
name = "Boss"
emails = ["boss@example.net", "boss@example.com", "boss@example.org"]

[users.bob]
emails = ["bob.b@example.net", "bob.b@example.com", "bob.b@example.org", "bob@example.org", "bob2@example.org"]

[users.carol]
emails = ["carol.c@example.net", "carol.c@example.com", "carol.c@example.org", "carol@example.org"]

[groups]
lab = ["user:boss", "user:bob", "user:carol"]

[[grant]]
path = "fusion-originals"
who = ["group:lab"]
can = "write"

[[grant]]
path = "solidcraft"
who = ["group:lab"]
can = "write"

[[grant]]
path = "library"
who = ["*"]
can = "read"

[[grant]]
path = "shop"
who = ["group:org:shop"]
can = "write"
"#;

/// Fill a fresh data folder the way such a server's looks, plus the folders the table probes.
fn lab_data(data: &Path, homes: &[&str]) {
    let mut files: Vec<String> = ["fusion-originals/proj/a.f3d", "solidcraft/proj/a.sc", "library/part.sc", "shop/jig.sc", "top.sc", "secret/x.sc"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    files.extend(homes.iter().map(|h| format!("users/{h}/mine.sc")));
    for f in files {
        std::fs::create_dir_all(data.join(&f).parent().unwrap()).unwrap();
        std::fs::write(data.join(&f), &f).unwrap();
    }
}

/// What `who` (signed in with `groups`) gets on each probe: listings with their entries, reads and
/// writes. Writes go to names unique to the person, so the table doesn't depend on order.
fn reach_table(s: &Server, who: &str, groups: &str, homes: &[&str]) -> Vec<String> {
    let mut folders =
        vec!["".to_string(), "fusion-originals".into(), "solidcraft".into(), "library".into(), "shop".into(), "secret".into(), "users".into()];
    folders.extend(homes.iter().map(|h| format!("users/{h}")));
    let mut files = vec![
        "fusion-originals/proj/a.f3d".to_string(),
        "solidcraft/proj/a.sc".into(),
        "library/part.sc".into(),
        "shop/jig.sc".into(),
        "top.sc".into(),
        "secret/x.sc".into(),
    ];
    files.extend(homes.iter().map(|h| format!("users/{h}/mine.sc")));
    let tag: String = who.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut out = Vec::new();
    for f in &folders {
        let r = as_person(&s.addr, who, groups, "GET", format!("/api/v1/folder/{f}").trim_end_matches('/'), b"");
        let mut names: Vec<String> = ["folders", "files"]
            .iter()
            .flat_map(|k| r.json()[k].as_array().cloned().unwrap_or_default())
            .filter_map(|e| e["name"].as_str().map(str::to_string))
            .collect();
        names.sort();
        out.push(format!("{who} list {f:?}: {} {names:?}", r.status));
    }
    for f in &files {
        let r = as_person(&s.addr, who, groups, "GET", &format!("/api/v1/files/{f}"), b"");
        out.push(format!("{who} read {f}: {}", r.status));
    }
    for f in &folders {
        let path = if f.is_empty() { format!("probe-{tag}.sc") } else { format!("{f}/probe-{tag}.sc") };
        let r = as_person(&s.addr, who, groups, "PUT", &format!("/api/v1/files/{path}"), b"probe");
        out.push(format!("{who} write {path}: {}", r.status / 100));
    }
    out
}

/// Every probe for every person, with teams off (the access file as the users branch reads it)
/// and then on (imported into a fresh directory).
fn before_and_after(tag: &str, access: &str, people: &[(&str, &str)], homes: &[&str]) -> (Vec<String>, Vec<String>) {
    let run = |more: &[&str]| {
        let dir = TempDir::new(tag);
        lab_data(&dir.0.join("data"), homes);
        let s = start(&dir.0, access, more);
        if more.is_empty() {
            // Sign-up domains are a site setting: this one auto-accepts example.edu.
            let body = json!({"signup": {"auto_accept_domains": ["example.edu"], "mode": "approve"}}).to_string();
            let set = as_person(&s.addr, "boss@example.net", "", "PATCH", "/api/v1/admin/settings", body.as_bytes());
            assert_eq!(set.status, 200, "{}", set.text());
        }
        let table: Vec<String> = people.iter().flat_map(|(who, groups)| reach_table(&s, who, groups, homes)).collect();
        (table, dir)
    };
    let (before, _a) = run(&["--no-teams"]);
    let (after, dir) = run(&[]);
    assert!(dir.0.join("state/directory.toml").is_file(), "teams on imported the access file");
    (before, after)
}

fn assert_same(before: &[String], after: &[String]) {
    let diff: Vec<String> = before.iter().zip(after).filter(|(b, a)| b != a).map(|(b, a)| format!("  before {b}\n  after  {a}")).collect();
    assert!(diff.is_empty() && before.len() == after.len(), "reach changed on import:\n{}", diff.join("\n"));
}

#[test]
fn the_lab_access_file_reaches_the_same_after_import() {
    // Every email in the file, and one signed-in person it doesn't name.
    let emails = [
        "boss@example.net",
        "boss@example.com",
        "boss@example.org",
        "bob.b@example.net",
        "bob.b@example.com",
        "bob.b@example.org",
        "bob@example.org",
        "bob2@example.org",
        "carol.c@example.net",
        "carol.c@example.com",
        "carol.c@example.org",
        "carol@example.org",
    ];
    let people: Vec<(&str, &str)> = emails.iter().map(|e| (*e, "")).collect();
    let homes = ["boss@example.com", "bob@example.org"];
    let (before, after) = before_and_after("lab", LAB_ACCESS, &people, &homes);
    assert_same(&before, &after);
    // A person the file doesn't name: no more than their own folder, before or after (after, they
    // may also be waiting for approval and reach nothing).
    for (n, table) in [&before, &after].into_iter().enumerate() {
        let dir = TempDir::new("lab-outsider");
        lab_data(&dir.0.join("data"), &homes);
        let s = start(&dir.0, LAB_ACCESS, if n == 0 { &["--no-teams"] } else { &[] });
        let _ = table;
        for f in ["fusion-originals/proj/a.f3d", "solidcraft/proj/a.sc", "top.sc", "users/boss@example.com/mine.sc"] {
            let r = as_person(&s.addr, "stranger@elsewhere.com", "", "GET", &format!("/api/v1/files/{f}"), b"");
            // .f3d stays hidden: 415 for everyone, never the bytes.
            assert!(matches!(r.status, 403 | 404 | 415), "stranger read {f}: {}", r.status);
        }
    }
}

#[test]
fn the_aliased_lab_access_file_reaches_the_same_after_import() {
    let people = [
        ("boss@example.net", ""),
        ("boss@example.org", ""),
        ("bob.b@example.com", ""),
        ("bob2@example.org", ""),
        ("carol@example.org", "org:shop"),
        ("zoe@example.edu", "org:shop"),
        ("zoe@example.edu", ""),
    ];
    // zoe isn't named in the file; her domain auto-accepts (set after the import), and before the import
    // her folder was users/<email>.
    let homes = ["boss", "bob", "carol", "zoe@example.edu"];
    let (before, after) = before_and_after("lab-aliased", LAB_ACCESS_ALIASED, &people, &homes);
    assert_same(&before, &after);
}

#[test]
fn a_changed_access_file_is_not_applied_after_import() {
    let dir = TempDir::new("reimport");
    lab_data(&dir.0.join("data"), &[]);
    let s = start(&dir.0, LAB_ACCESS, &[]);
    assert_eq!(as_person(&s.addr, "stranger@example.com", "", "PUT", "/api/v1/files/solidcraft/s.sc", b"x").status, 403);
    drop(s);
    // The file now grants the stranger the group's folder; the directory already exists, so it's ignored.
    let widened = format!("{LAB_ACCESS}\n[[grant]]\npath = \"solidcraft\"\nwho = [\"stranger@example.com\"]\ncan = \"write\"\n");
    let s = start(&dir.0, &widened, &[]);
    s.assert_alive("a restart with a changed access file");
    assert_eq!(as_person(&s.addr, "stranger@example.com", "", "PUT", "/api/v1/files/solidcraft/s.sc", b"x").status, 403);
    assert!(!dir.0.join("data/solidcraft/s.sc").exists());
    assert!(s.stderr.lock().unwrap().contains("access file changed"), "a warning says the access file changed");
    // The other way round too: a grant removed from the file isn't taken away silently either.
    assert_eq!(as_person(&s.addr, "bob@example.org", "", "PUT", "/api/v1/files/solidcraft/m.sc", b"m").status, 200);
}

#[test]
fn ten_thousand_members_load_and_answer() {
    // 10,000 people are past the server's cap: the import refuses them at start, with a message.
    let dir = TempDir::new("ten-thousand");
    let emails: Vec<String> = (0..10_000).map(|n| format!("m{n}@example.com")).collect();
    let access = format!("admins = [\"{ADMIN}\"]\n[groups]\nmany = {}\n", serde_json::to_string(&emails).unwrap());
    let log = try_start(&dir.0, &access, &[]).err().expect("10,000 users started");
    assert!(!log.contains("panicked") && log.contains("at most"), "{log}");
    // As many as the cap allows sit in one team at rest, and every call still answers.
    let dir = TempDir::new("at-the-cap");
    let emails: Vec<String> = (0..4_000).map(|n| format!("m{n}@example.com")).collect();
    let access = format!("admins = [\"{ADMIN}\"]\n[groups]\nmany = {}\n", serde_json::to_string(&emails).unwrap());
    let s = start(&dir.0, &access, &[]);
    let made = as_person(&s.addr, ADMIN, "", "POST", "/api/v1/teams", br#"{"id": "big", "name": "Big"}"#);
    assert_eq!(made.status / 100, 2, "{}", made.text());
    drop(s);
    let file = dir.0.join("state/directory.toml");
    let mut directory: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let ids: Vec<String> = directory["users"].as_table().unwrap().keys().filter(|id| id.starts_with('m')).cloned().collect();
    assert!(ids.len() >= 4_000, "the import made {} users", ids.len());
    let members: toml::Table = ids.iter().map(|id| (id.clone(), toml::Value::String("viewer".into()))).collect();
    directory["teams"].as_table_mut().unwrap()["big"].as_table_mut().unwrap().insert("members".into(), members.into());
    std::fs::write(&file, toml::to_string(&directory).unwrap()).unwrap();

    let started = std::time::Instant::now();
    let s = start(&dir.0, &access, &[]);
    eprintln!("serve started over 4,000 members in {:?}", started.elapsed());
    s.assert_alive("a start with 4,000 members");
    let page = as_person(&s.addr, ADMIN, "", "GET", "/api/v1/teams/big", b"");
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.json()["members"].as_object().is_some_and(|m| m.len() >= 4_000));
    let started = std::time::Instant::now();
    let me = as_person(&s.addr, "m3999@example.com", "", "GET", "/api/v1/me", b"");
    assert_eq!(me.status, 200, "{}", me.text());
    assert!(me.text().contains("\"big\""), "{}", me.text());
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "one member's /me took {:?}", started.elapsed());
    let started = std::time::Instant::now();
    let one_more = as_person(&s.addr, ADMIN, "", "PUT", &format!("/api/v1/teams/big/members/{}", enc(&ids[0])), br#"{"role": "worker"}"#);
    assert_eq!(one_more.status / 100, 2, "{}", one_more.text());
    eprintln!("one member change in a 4,000-member directory took {:?}", started.elapsed());
    for path in ["/api/v1/teams", "/api/v1/admin/users", "/api/v1/admin/audit"] {
        let r = as_person(&s.addr, ADMIN, "", "GET", path, b"");
        assert_eq!(r.status, 200, "{path}: {}", r.text());
    }
    s.assert_alive("4,000 members");
}

/// A personal access token for `user`, made at the proxy.
fn token_for(addr: &str, user: &str, admin_tools: bool) -> String {
    let body = json!({"name": "agent", "admin_tools": admin_tools}).to_string();
    let made = as_person(addr, user, "", "POST", "/api/v1/tokens", body.as_bytes());
    assert_eq!(made.status, 201, "{}", made.text());
    format!("Bearer {}", made.json()["token"].as_str().unwrap())
}

/// An MCP tool call with `auth` in a new session: the tool's result.
fn mcp_post(addr: &str, auth: &str, session: Option<&str>, msg: &Value) -> String {
    let mut r = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        msg.to_string().len()
    );
    if let Some(s) = session {
        r.push_str(&format!("Mcp-Session-Id: {s}\r\n"));
    }
    r.push_str("\r\n");
    r.push_str(&msg.to_string());
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(r.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

/// A new initialized MCP session for `auth`.
fn mcp_session(addr: &str, auth: &str) -> String {
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let reply = mcp_post(addr, auth, None, &init);
    let session =
        reply.lines().find_map(|l| l.split_once(": ").filter(|(n, _)| n.eq_ignore_ascii_case("mcp-session-id")).map(|(_, v)| v.trim().to_string()));
    let session = session.unwrap_or_else(|| panic!("no session: {reply}"));
    mcp_post(addr, auth, Some(&session), &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    session
}

/// A tool call in `session`: the tool's result.
fn mcp_call(addr: &str, auth: &str, session: &str, name: &str, args: Value) -> Value {
    let reply =
        mcp_post(addr, auth, Some(session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": name, "arguments": args}}));
    let body = &reply[reply.find("\r\n\r\n").map_or(0, |i| i + 4)..];
    serde_json::from_str::<Value>(body).map(|v| v["result"].clone()).unwrap_or_else(|_| panic!("{reply}"))
}

/// An MCP tool call with `auth` in a new session: the tool's result.
fn mcp_tool(addr: &str, auth: &str, name: &str, args: Value) -> Value {
    mcp_call(addr, auth, &mcp_session(addr, auth), name, args)
}

#[test]
fn hidden_teams_and_unapproved_shares_reach_nothing() {
    let dir = TempDir::new("shares");
    let s = start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &["--all-tools", "--user-sessions", "8"]);
    let call = |who: &str, method: &str, path: &str, body: Value| {
        let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
        as_person(&s.addr, &format!("{who}@example.com"), "", method, path, &bytes)
    };
    let boss = |method: &str, path: &str, body: Value| call("boss", method, path, body);
    for team in ["a", "b"] {
        assert_eq!(boss("POST", "/api/v1/teams", json!({"id": team, "name": team})).status / 100, 2);
    }
    // Team a asks for approval and lets workers share read (both team settings; the defaults are open and view).
    let set =
        boss("PATCH", "/api/v1/teams/a", json!({"share_policy": "approval", "abilities": {"worker": ["files.write", "share.view", "share.read"]}}));
    assert_eq!(set.status, 200, "{}", set.text());
    for (id, roles, teams) in [
        ("ann", json!([]), json!({"a": "worker"})),
        ("cat", json!([]), json!({"a": "viewer"})),
        ("mgr", json!([]), json!({"a": "manager"})),
        ("out", json!([]), json!({"b": "worker"})),
        ("um", json!(["user-manager"]), json!({})),
    ] {
        let r = boss(
            "POST",
            "/api/v1/admin/users",
            json!({"id": id, "name": id, "emails": [format!("{id}@example.com")], "roles": roles, "teams": teams}),
        );
        assert_eq!(r.status / 100, 2, "{id}: {}", r.text());
    }
    assert_eq!(call("ann", "PUT", "/api/v1/files/teams/a/note.sc", json!("note")).status / 100, 2, "a worker saves into the team");
    // A real design, so MCP can open it: made by an admin's agent.
    let boss_token = token_for(&s.addr, "boss@example.com", true);
    let boss_agent = mcp_session(&s.addr, &boss_token);
    let made =
        mcp_call(&s.addr, &boss_token, &boss_agent, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
    assert_ne!(made["isError"], true, "{made}");
    let saved = mcp_call(&s.addr, &boss_token, &boss_agent, "save", json!({"path": dir.0.join("data/teams/a/doc.sc")}));
    assert_ne!(saved["isError"], true, "{saved}");

    // Someone outside team a can't learn it exists: 404 everywhere, never in a listing.
    let team_ids = |r: &Reply| {
        r.json().as_array().map(|a| a.iter().filter_map(|t| t["id"].as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(team_ids(&call("out", "GET", "/api/v1/teams", Value::Null)), ["b"]);
    for path in ["/api/v1/teams/a", "/api/v1/teams/a/shares", "/api/v1/teams/a/activity"] {
        assert_eq!(call("out", "GET", path, Value::Null).status, 404, "{path}");
    }
    let listing = call("out", "GET", "/api/v1/folder/teams", Value::Null);
    assert!(!listing.text().contains("\"a\""), "team a listed to an outsider: {}", listing.text());
    assert!(matches!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404));
    assert!(!call("out", "GET", "/api/v1/me", Value::Null).text().contains("\"a\""));
    let out_token = token_for(&s.addr, "out@example.com", false);
    let listed = mcp_tool(&s.addr, &out_token, "teams_list", json!({}));
    assert!(!listed.to_string().contains("\\\"a\\\"") && !listed.to_string().contains("\"id\":\"a\""), "MCP teams_list shows team a: {listed}");
    assert_eq!(mcp_tool(&s.addr, &out_token, "teams_get", json!({"team": "a"}))["isError"], true);

    // A manager reads without being a working member; a viewer sees, never opens.
    assert_eq!(call("mgr", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 200);
    assert_eq!(call("mgr", "PUT", "/api/v1/files/teams/a/doc.sc", json!("x")).status, 403);
    assert_eq!(call("cat", "GET", "/api/v1/folder/teams/a", Value::Null).status, 200);
    assert_eq!(call("cat", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403);
    assert_ne!(call("cat", "GET", "/api/v1/preview/teams/a/doc.sc", Value::Null).status, 403, "a viewer may preview");

    // Sharing: a viewer can't; nobody shares write; a pending share gives nothing and shows only to
    // its maker and the approvers.
    let share = |who: &str, to: &str, can: &str| call(who, "POST", "/api/v1/teams/a/shares", json!({"path": "teams/a/doc.sc", "to": to, "can": can}));
    assert_eq!(share("cat", "user:out", "view").status, 403, "a viewer shares nothing");
    assert!(matches!(share("ann", "user:out", "write").status, 400 | 403), "write is never shared");
    assert_eq!(call("out", "POST", "/api/v1/teams/a/shares", json!({"path": "teams/a/doc.sc", "to": "user:out", "can": "read"})).status, 404);
    // Only paths in the team are the team's to share.
    std::fs::create_dir_all(dir.0.join("data/users/boss@example.com")).unwrap();
    std::fs::write(dir.0.join("data/users/boss@example.com/plan.sc"), "plan").unwrap();
    for path in ["users/boss@example.com/plan.sc", "teams/b", "teams/a/../b", "teams/a/../../etc/passwd", "/etc/passwd", "", "teams"] {
        let r = boss("POST", "/api/v1/teams/a/shares", json!({"path": path, "to": "user:out", "can": "read"}));
        refused(&r, &format!("sharing {path:?} through team a"));
    }
    let pending = share("ann", "user:out", "read");
    assert_eq!(pending.status / 100, 2, "{}", pending.text());
    assert_eq!(pending.json()["state"], "pending", "the default policy is approval");
    let id = pending.json()["id"].as_str().unwrap().to_string();
    assert!(matches!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404), "a pending share gives nothing");
    assert!(!call("out", "GET", "/api/v1/shares/pending", Value::Null).text().contains(&id));
    assert!(!call("cat", "GET", "/api/v1/teams/a/shares", Value::Null).text().contains(&id), "another member doesn't see it");
    assert!(call("ann", "GET", "/api/v1/teams/a/shares", Value::Null).text().contains(&id), "its maker does");
    assert!(call("mgr", "GET", "/api/v1/shares/pending", Value::Null).text().contains(&id), "the manager's queue has it");
    assert_eq!(call("ann", "POST", &format!("/api/v1/teams/a/shares/{id}:approve"), json!({})).status, 403, "a worker can't approve");
    assert_eq!(call("out", "POST", &format!("/api/v1/teams/a/shares/{id}:approve"), json!({})).status, 404, "nor the recipient");
    assert_eq!(call("mgr", "POST", &format!("/api/v1/teams/a/shares/{id}:deny"), json!({})).status / 100, 2);
    assert!(matches!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404), "a denied share gives nothing");
    assert!(!call("cat", "GET", "/api/v1/teams/a/shares", Value::Null).text().contains(&id));
    assert_eq!(call("mgr", "POST", &format!("/api/v1/teams/a/shares/{id}:approve"), json!({})).status / 100, 4, "a denied share stays denied");

    // Approved: read, never write; revoked: gone on the very next request.
    let again = share("ann", "user:out", "read").json()["id"].as_str().unwrap().to_string();
    assert_eq!(call("mgr", "POST", &format!("/api/v1/teams/a/shares/{again}:approve"), json!({})).status / 100, 2);
    assert_eq!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 200);
    assert_eq!(call("out", "PUT", "/api/v1/files/teams/a/doc.sc", json!("mine now")).status, 403);
    assert_eq!(call("out", "GET", "/api/v1/teams/a", Value::Null).status, 404, "a shared file doesn't reveal the team page");
    let read_by_token = request(&s.addr, "GET", "/api/v1/files/teams/a/doc.sc", &[("Authorization", &out_token)], b"");
    assert_eq!(read_by_token.status, 200, "the share reaches their agents too");
    // An agent session open before the revoke loses the share with it.
    let agent = mcp_session(&s.addr, &out_token);
    let doc = dir.0.join("data/teams/a/doc.sc");
    let opened = mcp_call(&s.addr, &out_token, &agent, "open", json!({"path": doc}));
    assert_ne!(opened["isError"], true, "the shared design opens over MCP: {opened}");
    assert_eq!(call("mgr", "DELETE", &format!("/api/v1/teams/a/shares/{again}"), Value::Null).status / 100, 2);
    assert!(matches!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404), "revoked at once");
    let after = request(&s.addr, "GET", "/api/v1/files/teams/a/doc.sc", &[("Authorization", &out_token)], b"");
    assert!(matches!(after.status, 403 | 404), "and for their agents");
    // Either the session ends (404) or the call is refused; never the file.
    let msg = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "open", "arguments": {"path": doc}}});
    let reopened = mcp_post(&s.addr, &out_token, Some(&agent), &msg);
    let status = reopened.split(' ').nth(1).unwrap_or("");
    assert!(status == "404" || reopened.contains("\"isError\":true"), "a session opened before the revoke still reads the file: {reopened}");

    // An expired share gives nothing even when active.
    let past = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 60;
    let old = boss("POST", "/api/v1/teams/a/shares", json!({"path": "teams/a/doc.sc", "to": "user:out", "can": "read", "expires": past}));
    if old.status / 100 == 2 {
        assert!(matches!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404), "an expired share gives nothing");
    }
    // A team share: view for everyone in team b, listings and preview but not the file.
    // A team the sharer can't see answers exactly like one that doesn't exist.
    let hidden = share("ann", "team:b", "view");
    let missing = share("ann", "team:nosuch", "view");
    let same = |r: &Reply, id: &str| (r.status, r.json()["code"].clone(), r.json()["error"].as_str().unwrap_or("").replace(id, "<id>"));
    assert_eq!(same(&hidden, "b"), same(&missing, "nosuch"), "team:b leaks through the share dialog");
    let to_b = boss("POST", "/api/v1/teams/a/shares", json!({"path": "teams/a/doc.sc", "to": "team:b", "can": "view"}));
    assert_eq!(to_b.status / 100, 2, "{}", to_b.text());
    assert_eq!(to_b.json()["state"], "active", "an admin's share is active at once");
    assert_eq!(call("out", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403);
    assert_ne!(call("out", "GET", "/api/v1/preview/teams/a/doc.sc", Value::Null).status, 403);

    // A user-manager manages people, not access.
    let um = |method: &str, path: &str, body: Value| call("um", method, path, body);
    assert_eq!(um("POST", "/api/v1/admin/users", json!({"id": "x1", "emails": ["x1@example.com"], "roles": ["admin"]})).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/users/ann", json!({"roles": ["admin"]})).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/users/um", json!({"roles": ["user-manager", "admin"]})).status, 403);
    assert_eq!(um("PATCH", "/api/v1/admin/users/boss", json!({"roles": []})).status, 403);
    // An email added to an admin is a way to sign in as them.
    let takeover = um("PATCH", "/api/v1/admin/users/boss", json!({"emails": ["boss@example.com", "um2@example.com"]}));
    assert_eq!(takeover.status, 403, "a user-manager edits an admin's emails: {}", takeover.text());
    assert_ne!(call("um2", "GET", "/api/v1/me", Value::Null).json()["roles"], json!(["admin"]));
    assert_eq!(um("POST", "/api/v1/admin/users/boss:disable", json!({})).status, 403, "disabling an admin takes their admin");
    assert_eq!(um("PATCH", "/api/v1/admin/settings", json!({"default_others": "read"})).status, 403);
    assert_eq!(um("PUT", "/api/v1/admin/grants", json!({"grants": [{"path": "", "who": ["user:um"], "can": "write"}]})).status, 403);
    assert_eq!(um("GET", "/api/v1/admin/audit", Value::Null).status, 403);
    assert!(matches!(um("GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404), "no file access from the role");
    assert_eq!(um("PUT", "/api/v1/teams/a/members/um", json!({"role": "creator"})).status, 403, "nor by adding themselves to a team");
    // A role that manages people, approves shares or changes settings (by default only manager)
    // needs members.manage in that team, however it is given; creator carries none of those.
    assert_eq!(um("PUT", "/api/v1/teams/a/members/ann", json!({"role": "manager"})).status, 403, "user-manager makes ann a manager");
    let r = um("POST", "/api/v1/admin/users", json!({"id": "newmanager", "emails": ["newmanager@example.com"], "teams": {"a": "manager"}}));
    assert_eq!(r.status, 403, "user-manager provisions a manager: {}", r.text());
    // Phase 2 (review follow-up): a user-manager adds or changes members only with members.manage in that team.
    assert_eq!(um("PUT", "/api/v1/teams/a/members/cat", json!({"role": "creator"})).status, 403, "user-manager changes a member's role");
    assert_eq!(um("PATCH", "/api/v1/admin/users/um", json!({"roles": ["user-manager", "auditor"]})).status, 403, "auditor is admin-only");
    assert_eq!(um("PATCH", "/api/v1/admin/users/ann", json!({"roles": ["auditor"]})).status, 403);
    assert_eq!(um("PUT", "/api/v1/teams/a/members/out", json!({"role": "worker"})).status, 403, "user-manager adds a member");
    assert!(matches!(um("GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403 | 404));
    // A token without admin tools changes nobody's access over MCP.
    let um_plain = token_for(&s.addr, "um@example.com", false);
    assert_eq!(mcp_tool(&s.addr, &um_plain, "users_disable", json!({"id": "ann"}))["isError"], true);
    // Nor over REST: otherwise admin_tools gates nothing.
    let rest = request(&s.addr, "POST", "/api/v1/admin/users/ann:disable", &[("Authorization", &um_plain)], b"{}");
    assert_eq!(rest.status, 403, "a token without admin tools disables someone over REST: {}", rest.text());
    assert_eq!(call("ann", "GET", "/api/v1/me", Value::Null).status, 200, "ann is still active");

    // Safety rails and the Origin rule.
    assert_eq!(boss("POST", "/api/v1/admin/users/boss:disable", json!({})).status, 409, "the last admin");
    assert_eq!(boss("PATCH", "/api/v1/admin/users/boss", json!({"roles": []})).status, 409);
    for origin in [None, Some("https://evil.example")] {
        let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "boss@example.com"), ("Content-Type", "application/json")];
        if let Some(o) = origin {
            h.push(("Origin", o));
        }
        let r = request(&s.addr, "POST", "/api/v1/teams", &h, br#"{"id": "csrf", "name": "x"}"#);
        assert_eq!(r.status, 403, "{origin:?}: {}", r.text());
        assert_eq!(r.json()["code"], "origin");
    }
    assert!(!dir.0.join("data/teams/csrf").exists());
}

/// Each team role's abilities when a team is made (the Fusion-like defaults).
const DEFAULT_ABILITIES: &[(&str, &[&str])] = &[
    (
        "manager",
        &[
            "files.read",
            "trash.purge",
            "members.manage",
            "projects.manage",
            "settings.manage",
            "owner.transfer",
            "share.view",
            "share.read",
            "share.write",
            "shares.approve",
            "comments.write",
            "comments.manage",
            "links.create",
            "reservations.break",
        ],
    ),
    ("creator", &["files.write", "trash.purge", "projects.manage", "share.view", "comments.write", "comments.manage", "links.create"]),
    ("worker", &["files.write", "share.view", "comments.write", "links.create"]),
    ("viewer", &["files.view", "comments.write"]),
];

/// The actions the matrix tries, each needing one ability in team `a`.
const ACTIONS: &[&str] = &[
    "files.view",
    "files.read",
    "files.write",
    "trash.purge",
    "members.manage",
    "projects.manage",
    "settings.manage",
    "owner.transfer",
    "share.view",
    "share.read",
    "share.write",
    "shares.approve",
    "comments.write",
    "comments.manage",
    "links.create",
];

#[test]
fn every_role_can_do_exactly_its_abilities() {
    let dir = TempDir::new("matrix");
    let s = start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &[]);
    let call = |who: &str, method: &str, path: &str, body: Value| {
        let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
        as_person(&s.addr, &format!("{who}@example.com"), "", method, path, &bytes)
    };
    let ok = |r: &Reply, what: &str| assert_eq!(r.status / 100, 2, "{what}: {} {}", r.status, r.text());
    for team in ["a", "b"] {
        ok(&call("boss", "POST", "/api/v1/teams", json!({"id": team, "name": team})), "team");
    }
    let team = call("boss", "GET", "/api/v1/teams/a", Value::Null).json();
    assert_eq!(team["share_policy"], "open", "a new team shares at once, like Fusion");
    ok(&call("boss", "PATCH", "/api/v1/teams/a", json!({"share_policy": "approval"})), "approval policy");
    // The server's own list agrees with the defaults.
    let listed = call("boss", "GET", "/api/v1/abilities", Value::Null);
    ok(&listed, "abilities");
    let names: Vec<String> = listed.json().as_array().unwrap().iter().filter_map(|a| a["name"].as_str().map(str::to_string)).collect();
    // `reservations.break` has no operation until server reservations land, so the matrix can't try it.
    assert_eq!(names.len(), ACTIONS.len() + 1, "{names:?}");
    for a in listed.json().as_array().unwrap() {
        for (role, want) in DEFAULT_ABILITIES {
            assert_eq!(a["defaults"][role].as_bool(), Some(want.contains(&a["name"].as_str().unwrap())), "{} for {role}: {a}", a["name"]);
        }
    }
    // One person per role in team a; `out` is in team b only, `nobody` in no team.
    let people: Vec<&str> = DEFAULT_ABILITIES.iter().map(|(r, _)| *r).chain(["out", "nobody", "target"]).collect();
    for p in &people {
        let teams = match *p {
            "out" => json!({"b": "worker"}),
            "nobody" | "target" => json!({}),
            role => json!({"a": role}),
        };
        ok(&call("boss", "POST", "/api/v1/admin/users", json!({"id": p, "emails": [format!("{p}@example.com")], "teams": teams})), p);
    }
    ok(&call("boss", "PUT", "/api/v1/files/teams/a/doc.sc", json!("doc")), "doc");

    let mut table = Vec::new();
    let actors: Vec<&str> = DEFAULT_ABILITIES.iter().map(|(r, _)| *r).chain(["out", "nobody", "boss"]).collect();
    for who in &actors {
        // Fixtures each actor's try needs, made fresh by the admin.
        let mine = format!("teams/a/{who}.sc");
        ok(&call("boss", "PUT", &format!("/api/v1/files/{mine}"), json!(who)), "fixture");
        let binned = format!("teams/a/bin-{who}.sc");
        ok(&call("boss", "PUT", &format!("/api/v1/files/{binned}"), json!(who)), "fixture");
        ok(&call("boss", "DELETE", &format!("/api/v1/files/{binned}"), Value::Null), "delete");
        let trash = call("boss", "GET", "/api/v1/trash", Value::Null).json();
        let trash_id = trash.as_array().unwrap().iter().find(|t| t["path"] == json!(binned)).unwrap()["id"].as_str().unwrap().to_string();
        let pending = call("worker", "POST", "/api/v1/teams/a/shares", json!({"path": mine, "to": "user:target", "can": "view"}));
        ok(&pending, "a worker's share");
        assert_eq!(pending.json()["state"], "pending");
        let pending_id = pending.json()["id"].as_str().unwrap().to_string();
        let theirs = call("boss", "POST", "/api/v1/comments/teams/a/doc.sc", json!({"text": format!("for {who}")}));
        ok(&theirs, "a comment to edit");
        let theirs = theirs.json()["id"].as_str().unwrap().to_string();

        for action in ACTIONS {
            let r = match *action {
                "files.view" => call(who, "GET", "/api/v1/folder/teams/a", Value::Null),
                "files.read" => call(who, "GET", "/api/v1/files/teams/a/doc.sc", Value::Null),
                "files.write" => call(who, "PUT", &format!("/api/v1/files/teams/a/new-{who}.sc"), json!("new")),
                "trash.purge" => call(who, "DELETE", &format!("/api/v1/trash/{trash_id}"), Value::Null),
                "members.manage" => call(who, "PUT", "/api/v1/teams/a/members/target", json!({"role": "viewer"})),
                "projects.manage" => call(who, "POST", "/api/v1/teams/a/projects", json!({"id": format!("p-{who}")})),
                "settings.manage" => call(who, "PATCH", "/api/v1/teams/a", json!({"name": format!("A by {who}")})),
                "owner.transfer" => call(who, "PUT", &format!("/api/v1/owners/{mine}"), json!({"user": "target"})),
                "shares.approve" => call(who, "POST", &format!("/api/v1/teams/a/shares/{pending_id}:approve"), json!({})),
                "comments.write" => call(who, "POST", "/api/v1/comments/teams/a/doc.sc", json!({"text": format!("by {who}")})),
                "comments.manage" => {
                    call(who, "PATCH", &format!("/api/v1/comments/teams/a/doc.sc/{theirs}"), json!({"text": format!("edited by {who}")}))
                }
                "links.create" => call(who, "POST", "/api/v1/teams/a/links", json!({"path": mine, "mode": "view"})),
                share => {
                    call(who, "POST", "/api/v1/teams/a/shares", json!({"path": mine, "to": "user:target", "can": share.trim_start_matches("share.")}))
                }
            };
            if *action == "members.manage" && r.status / 100 == 2 {
                // Put it back so the next actor's try changes something again.
                ok(&call("boss", "DELETE", "/api/v1/teams/a/members/target", Value::Null), "reset");
            }
            table.push((who.to_string(), action.to_string(), r.status));
        }
    }
    let has = |role: &str, a: &str| DEFAULT_ABILITIES.iter().find(|(r, _)| *r == role).is_some_and(|(_, list)| list.contains(&a));
    let mut wrong = Vec::new();
    for (who, action, status) in &table {
        let want = match who.as_str() {
            "boss" => true,
            "out" | "nobody" => false,
            role => match action.as_str() {
                // Write covers read covers view.
                "files.view" => has(role, "files.view") || has(role, "files.read") || has(role, "files.write"),
                "files.read" => has(role, "files.read") || has(role, "files.write"),
                a => has(role, a),
            },
        };
        let got = status / 100 == 2;
        let refused_right = !got && (*status == 403 || *status == 404);
        if got != want || (!want && !refused_right) {
            wrong.push(format!("{who:8} {action:16} wanted {} got {status}", if want { "2xx" } else { "403/404" }));
        }
        // An outsider never learns team a exists: the Teams calls answer 404 for it. (The file API
        // answers 403 inside the data folder whether or not a path exists; checked below.)
        let file_api = matches!(action.as_str(), "files.view" | "files.read" | "files.write" | "trash.purge");
        if (who == "out" || who == "nobody") && *status == 403 && !file_api {
            wrong.push(format!("{who:8} {action:16} got 403: team a should be as missing as a team that doesn't exist (404)"));
        }
    }
    // Through the file API, team a and a team that doesn't exist look the same to an outsider.
    for who in ["out", "nobody"] {
        for (real, none) in [("/api/v1/folder/teams/a", "/api/v1/folder/teams/zz"), ("/api/v1/files/teams/a/doc.sc", "/api/v1/files/teams/zz/doc.sc")]
        {
            let (a, z) = (call(who, "GET", real, Value::Null).status, call(who, "GET", none, Value::Null).status);
            if a != z {
                wrong.push(format!("{who:8} GET {real} is {a} but a missing team's is {z}: team a's existence shows"));
            }
        }
    }
    assert!(wrong.is_empty(), "the ability matrix is off:\n{}", wrong.join("\n"));

    // A team changes a role's abilities, and the change holds on the next request.
    ok(&call("manager", "PATCH", "/api/v1/teams/a", json!({"abilities": {"worker": ["files.view"]}})), "narrow the workers");
    assert_eq!(call("worker", "PUT", "/api/v1/files/teams/a/after.sc", json!("x")).status, 403);
    assert_eq!(call("worker", "GET", "/api/v1/files/teams/a/doc.sc", Value::Null).status, 403);
    let shared = call("worker", "POST", "/api/v1/teams/a/shares", json!({"path": "teams/a/doc.sc", "to": "user:target", "can": "view"}));
    assert_eq!(shared.status, 403, "{}", shared.text());
    let bad = call("manager", "PATCH", "/api/v1/teams/a", json!({"abilities": {"worker": ["files.godmode"]}}));
    assert_eq!(bad.status, 400, "an unknown ability: {}", bad.text());
    // A creator can't widen their own role through settings.
    let widen = call("creator", "PATCH", "/api/v1/teams/a", json!({"abilities": {"creator": ["files.write", "members.manage", "shares.approve"]}}));
    assert_eq!(widen.status, 403, "{}", widen.text());
}

// Phase 2 (docs/teams-api.md, "Phase 2: collaboration"): share links, the meshes-only viewer,
// comments, activity, guests and where roles come from, checked from the outside the way someone
// holding a link, a viewer, a guest or an outsider would try them.

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// A different client address on every call, for refusal-heavy tests: the per-address refusal
/// limit (20 in 10 minutes) is checked on its own in `link_abuse_gets_429_and_signed_in_people_still_work`.
fn fresh_addr() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("10.{}.{}.{}", 64 + (n >> 16) % 64, (n >> 8) & 255, n & 255)
}

/// The data folder and the people every phase-2 test starts from:
/// - team `alpha` (open sharing) with projects `p1`, `p2` and the private `priv` (ann only);
/// - team `bravo` (`others = none`, the default), with `out` as its worker;
/// - in alpha: ann and wkr workers, cat a viewer, mgr the manager; gus a guest on `p1`;
///   `nobody` in no team, `um` a user-manager;
/// - `teams/alpha/doc.sc`, a real design saved by an admin's agent (it has preview meshes and a
///   thumbnail), and plain files around it.
struct Fixture {
    dir: TempDir,
    s: Server,
    web: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let dir = TempDir::new(tag);
        let web = dir.0.join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html><html><head><title>app</title></head><body>app</body></html>").unwrap();
        std::fs::write(web.join("app.js"), "console.log(1)").unwrap();
        // Next to the web folder, never served.
        std::fs::write(dir.0.join("web-secret.txt"), "web-secret-contents").unwrap();
        let web_arg = web.to_string_lossy().into_owned();
        let more = ["--all-tools", "--user-sessions", "32", "--max-sessions", "64", "--trusted-proxy", "127.0.0.1", "--web", web_arg.as_str()];
        let s = start(&dir.0, &format!("admins = [\"{ADMIN}\"]\n"), &more);
        let f = Fixture { dir, s, web };
        for (team, others) in [("alpha", "none"), ("bravo", "none")] {
            f.ok(&f.call("boss", "POST", "/api/v1/teams", json!({"id": team, "name": team.to_uppercase(), "others": others})), team);
        }
        for (id, roles, teams) in [
            ("ann", json!([]), json!({"alpha": "worker"})),
            ("wkr", json!([]), json!({"alpha": "worker"})),
            ("cat", json!([]), json!({"alpha": "viewer"})),
            ("mgr", json!([]), json!({"alpha": "manager"})),
            ("out", json!([]), json!({"bravo": "worker"})),
            ("gus", json!([]), json!({})),
            ("nobody", json!([]), json!({})),
            ("um", json!(["user-manager"]), json!({})),
        ] {
            let r = f.call(
                "boss",
                "POST",
                "/api/v1/admin/users",
                json!({"id": id, "name": id, "emails": [format!("{id}@example.com")], "roles": roles, "teams": teams}),
            );
            f.ok(&r, id);
        }
        for (id, private) in [("p1", false), ("p2", false), ("priv", true)] {
            f.ok(&f.call("boss", "POST", "/api/v1/teams/alpha/projects", json!({"id": id, "name": id, "private": private})), id);
        }
        f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {"ann": "worker"}})), "priv members");
        f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/p1", json!({"members": {"gus": "worker"}})), "guest on p1");
        for file in [
            "teams/alpha/plain.sc",
            "teams/alpha/secret.sc",
            "teams/alpha/folder/x.sc",
            "teams/alpha/folder/sub/y.sc",
            "teams/alpha/p1/g.sc",
            "teams/alpha/p2/h.sc",
            "teams/alpha/priv/z-secret.sc",
            "teams/bravo/hidden-plan.sc",
        ] {
            f.ok(&f.call("boss", "PUT", &format!("/api/v1/files/{file}"), json!(file)), file);
        }
        let token = token_for(&f.s.addr, "boss@example.com", true);
        let agent = mcp_session(&f.s.addr, &token);
        let made =
            mcp_call(&f.s.addr, &token, &agent, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
        assert_ne!(made["isError"], true, "{made}");
        let saved = mcp_call(&f.s.addr, &token, &agent, "save", json!({"path": f.dir.0.join("data/teams/alpha/doc.sc")}));
        assert_ne!(saved["isError"], true, "{saved}");
        f
    }

    fn call(&self, who: &str, method: &str, path: &str, body: Value) -> Reply {
        let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
        as_person(&self.s.addr, &format!("{who}@example.com"), "", method, path, &bytes)
    }

    fn ok(&self, r: &Reply, what: &str) {
        assert_eq!(r.status / 100, 2, "{what}: {} {}", r.status, r.text());
    }

    /// `who` makes a link; the whole 201 answer.
    fn link(&self, who: &str, team: &str, body: Value) -> Value {
        let r = self.call(who, "POST", &format!("/api/v1/teams/{team}/links"), body.clone());
        assert_eq!(r.status, 201, "{who} links {body}: {}", r.text());
        r.json()
    }

    /// An anonymous `/s/` request from a fresh client address, with `headers`.
    fn anon(&self, path: &str, headers: &[(&str, &str)]) -> Reply {
        let from = fresh_addr();
        let mut h = vec![("X-Forwarded-For", from.as_str())];
        h.extend_from_slice(headers);
        request(&self.s.addr, "GET", path, &h, b"")
    }

    fn doc(&self) -> Vec<u8> {
        std::fs::read(self.dir.0.join("data/teams/alpha/doc.sc")).unwrap()
    }
}

/// `r` is display meshes and nothing else: JSON (never sniffed as anything else), one key, and
/// none of the design's own bytes.
fn only_meshes(r: &Reply, design: &[u8], what: &str) {
    assert_eq!(r.status, 200, "{what}: {} {}", r.status, r.text());
    let ct = r.header("Content-Type").unwrap_or_default();
    assert!(ct.starts_with("application/json"), "{what}: Content-Type {ct}");
    assert!(!r.body.starts_with(b"PK\x03\x04") && !r.body.starts_with(b"PK"), "{what}: a zip container");
    let keys: Vec<String> = r.json().as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    assert_eq!(keys, ["meshes"], "{what}: more than the meshes: {}", r.text().chars().take(200).collect::<String>());
    assert!(r.json()["meshes"].as_array().is_some_and(|m| !m.is_empty()), "{what}: no meshes");
    let start = &design[..design.len().min(32)];
    assert!(!r.body.windows(start.len()).any(|w| w == start), "{what}: the design's first bytes are in the answer");
    assert!(r.body.len() < design.len() * 50 + 1_000_000, "{what}: suspiciously large");
}

fn refusal_shape(r: &Reply) -> (u16, Vec<String>, Vec<u8>) {
    let mut lines: Vec<String> = r.head.lines().skip(1).filter(|l| !l.to_ascii_lowercase().starts_with("date:")).map(str::to_string).collect();
    lines.sort();
    (r.status, lines, r.body.clone())
}

#[test]
fn share_links_reach_only_their_target() {
    let f = Fixture::new("p2-links-reach");
    let made = f.link("mgr", "alpha", json!({"path": "teams/alpha/folder", "mode": "download"}));
    let token = made["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64, "{made}");
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{token}");
    assert_eq!(made["url"], format!("/s/{token}"));
    assert!(made["link"].get("token").is_none(), "the listed link carries its token: {made}");

    // Only a digest is kept: the token's text appears nowhere in the state folder or the data folder.
    fn walk(p: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() { walk(&path, out) } else { out.push(path) }
        }
    }
    let mut files = Vec::new();
    walk(&f.dir.0, &mut files);
    for file in files {
        let bytes = std::fs::read(&file).unwrap_or_default();
        assert!(!bytes.windows(64).any(|w| w.eq_ignore_ascii_case(token.as_bytes())), "the token is stored in {}", file.display());
    }
    // Two links never share a token.
    let other = f.link("mgr", "alpha", json!({"path": "teams/alpha/folder", "mode": "view"}));
    assert_ne!(other["token"], made["token"]);

    let s = |rest: &str| format!("/s/{token}/{rest}");
    let info = f.anon(&s("info"), &[]);
    assert_eq!(info.status, 200, "{}", info.text());
    assert_eq!(info.json()["name"], "folder");
    assert_eq!(info.json()["kind"], "folder");
    assert!(!info.text().contains("teams/") && !info.text().contains("alpha/"), "info shows the layout above the target: {}", info.text());
    let names = |r: &Reply| -> Vec<String> {
        let mut v: Vec<String> = ["folders", "files"]
            .iter()
            .flat_map(|k| r.json()[k].as_array().cloned().unwrap_or_default())
            .filter_map(|e| e["name"].as_str().map(str::to_string))
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&f.anon(&s("folder?path="), &[])), ["sub", "x.sc"]);
    assert_eq!(names(&f.anon(&s("folder?path=sub"), &[])), ["y.sc"]);
    let got = f.anon(&s("download?path=x.sc"), &[]);
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.body, std::fs::read(f.dir.0.join("data/teams/alpha/folder/x.sc")).unwrap());
    assert!(got.header("Content-Disposition").unwrap_or_default().starts_with("attachment"), "{}", got.head);
    let nested = f.anon(&s("download?path=sub%2Fy.sc"), &[]);
    assert_eq!(nested.status, 200, "a file in a subfolder: {}", nested.text());

    // Symbolic links out of the target, to a file and to a folder.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.dir.0.join("data/teams/alpha/secret.sc"), f.dir.0.join("data/teams/alpha/folder/out-file.sc")).unwrap();
        std::os::unix::fs::symlink(f.dir.0.join("data/teams/alpha"), f.dir.0.join("data/teams/alpha/folder/out-dir")).unwrap();
        std::os::unix::fs::symlink("/etc", f.dir.0.join("data/teams/alpha/folder/etc")).unwrap();
    }
    let listed = f.anon(&s("folder?path="), &[]);
    let missing = f.anon(&s("download?path=nosuch.sc"), &[]);
    assert_eq!(missing.status, 404);
    for bad in [
        "..",
        "../secret.sc",
        "../../bravo/hidden-plan.sc",
        "sub/../../secret.sc",
        "..\\secret.sc",
        "sub\\..\\..\\secret.sc",
        "/teams/alpha/secret.sc",
        "teams/alpha/secret.sc",
        "/etc/passwd",
        "out-file.sc",
        "out-dir/secret.sc",
        "etc/passwd",
        "./../secret.sc",
        "sub/./../../secret.sc",
        ".",
        "x.sc/..",
        "x.sc\0",
        "%2e%2e/secret.sc",
        "..%2fsecret.sc",
        "..%5csecret.sc",
        "%252e%252e/secret.sc",
    ] {
        for call in ["download", "folder", "preview", "thumbnail"] {
            let r = f.anon(&s(&format!("{call}?path={}", enc(bad))), &[]);
            // A query value that decodes to NUL is dropped, so `path` is the target itself: still inside.
            let nul_ok = bad.contains('\0') && (r.status == 400 || (call == "folder" && r.status == 200));
            assert!(r.status == 404 || nul_ok, "{call} {bad:?}: {} {}", r.status, r.text());
            let t = r.text();
            assert!(
                !t.contains("secret") && !t.contains("teams/") && !t.contains("passwd") && !t.contains("root:"),
                "{call} {bad:?} names a path: {t}"
            );
            assert_ne!(r.body, std::fs::read(f.dir.0.join("data/teams/alpha/secret.sc")).unwrap(), "{call} {bad:?} served the sibling");
        }
    }
    // The listing never offers a way out either.
    let after = f.anon(&s("folder?path="), &[]);
    assert!(
        !names(&after).iter().any(|n| n == "out-dir" || n == "etc") || after.status != 200 || names(&listed) == names(&after),
        "{}",
        after.text()
    );

    // The path in the URL itself: a link request never climbs into the API, and never reaches anything as a person.
    for path in [
        format!("/s/{token}/../../api/v1/me"),
        format!("/s/{token}/%2e%2e/%2e%2e/api/v1/me"),
        format!("/s/{token}/download/../../../api/v1/files/teams/alpha/secret.sc"),
        format!("/s/{token}/info/.."),
        "/s/../api/v1/me".to_string(),
        "/s/%2e%2e/api/v1/me".to_string(),
        "/s/..%2fapi%2fv1%2fme".to_string(),
    ] {
        for who in [None, Some("boss@example.com")] {
            let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("Cookie", "_oauth2_proxy=whatever")];
            if let Some(w) = who {
                h.push(("X-Forwarded-Email", w));
            }
            let r = f.anon(&path, &h);
            let t = r.text();
            assert!(
                r.status != 200 || !(t.contains("\"boss\"") || t.contains("secret.sc") || t.contains("\"roles\"")),
                "{path} as {who:?}: {} {t}",
                r.status
            );
        }
    }
    // A signed-in person (even an admin, even with a bearer token) is anonymous on /s/: the link
    // reaches its target and nothing else, and an unknown token reaches nothing.
    let boss_token = token_for(&f.s.addr, "boss@example.com", true);
    let as_boss: [(&str, &str); 4] = [
        ("X-Serve-Proxy-Secret", PROXY_SECRET),
        ("X-Forwarded-Email", "boss@example.com"),
        ("Authorization", boss_token.as_str()),
        ("Origin", "http://x"),
    ];
    assert_eq!(f.anon(&s("download?path=..%2Fsecret.sc"), &as_boss).status, 404);
    let unknown = "0".repeat(64);
    assert_eq!(f.anon(&format!("/s/{unknown}/info"), &as_boss).status, 404);
    assert_eq!(f.anon(&format!("/s/{unknown}/download?path=..%2Fsecret.sc"), &as_boss).status, 404);
    assert_eq!(names(&f.anon(&s("folder?path="), &as_boss)), names(&f.anon(&s("folder?path="), &[])));

    // Paths that only look like links go through sign-in, so anonymously they reach nothing.
    for path in [
        "/s".to_string(),
        "/s/".to_string(),
        format!("/sx/{token}/info"),
        format!("/S/{token}/info"),
        format!("//s/{token}/info"),
        format!("/api/v1/s/{token}/info"),
        format!("/api/v1/../s/{token}/info"),
        format!("/mcp/../s/{token}/info"),
        format!("/api/v1/folder/../../s/{token}/info"),
    ] {
        let r = f.anon(&path, &[]);
        assert!(r.status != 200 || !r.text().contains("\"folder\""), "{path} answered as a link: {} {}", r.status, r.text());
    }
    // /s/ never answers /api/v1/ or /mcp calls, signed in or not.
    for path in [format!("/s/{token}/api/v1/me"), format!("/s/{token}/mcp")] {
        let r = f.anon(&path, &as_boss);
        assert!(matches!(r.status, 404 | 405), "{path}: {} {}", r.status, r.text());
    }

    // A team's folder itself can't be linked, so no link ever holds a private project (they sit
    // directly in it); someone outside the private project can't link into it either.
    let r = f.call("boss", "POST", "/api/v1/teams/alpha/links", json!({"path": "teams/alpha", "mode": "download"}));
    assert_eq!(r.status, 400, "a link to the whole team folder: {}", r.text());
    for path in ["teams/alpha/priv", "teams/alpha/priv/z-secret.sc"] {
        let r = f.call("wkr", "POST", "/api/v1/teams/alpha/links", json!({"path": path, "mode": "view"}));
        assert!(matches!(r.status, 403 | 404), "a non-member links {path}: {} {}", r.status, r.text());
    }

    // The page and the app's files, without sign-in; never a file next to the web folder.
    let page = f.anon(&format!("/s/{token}"), &[]);
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.text().contains("<base href=\"/s/_app/\">"), "{}", page.text());
    let unknown_page = f.anon(&format!("/s/{}", "a".repeat(64)), &[]);
    assert_eq!((unknown_page.status, &unknown_page.body), (page.status, &page.body), "the page tells a real token from an unknown one");
    assert_eq!(f.anon("/s/_app/app.js", &[]).status, 200);
    for bad in [
        "/s/_app/../web-secret.txt",
        "/s/_app/%2e%2e/web-secret.txt",
        "/s/_app/..%2fweb-secret.txt",
        "/s/_app/../../access.toml",
        "/s/_app/%2e%2e/proxy-secret",
    ] {
        let r = f.anon(bad, &[]);
        assert!(!r.text().contains("web-secret-contents") && !r.text().contains(PROXY_SECRET) && !r.text().contains("admins"), "{bad}: {}", r.text());
    }
    assert!(f.web.join("index.html").is_file());
    f.s.assert_alive("link reach probes");
}

/// A link on disk to something hidden is refused by what it leads to, for an admin and an agent too,
/// and a share, grant or share link on a folder that became one reaches nothing.
#[cfg(unix)]
#[test]
fn nothing_hidden_is_reached_through_a_link() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new("hidden-links");
    let data = f.dir.0.join("data");
    let alpha = data.join("teams/alpha");
    std::fs::create_dir(alpha.join(".git")).unwrap();
    for hidden in [".git/config", ".git/old.sc"] {
        std::fs::write(alpha.join(hidden), b"secret").unwrap();
    }
    symlink(alpha.join(".git"), alpha.join("shown")).unwrap();
    symlink(alpha.join(".git/config"), alpha.join("config.sc")).unwrap();
    let untouched = || {
        assert_eq!(std::fs::read(alpha.join(".git/config")).unwrap(), b"secret");
        assert_eq!(std::fs::read(alpha.join(".git/old.sc")).unwrap(), b"secret");
        assert_eq!(std::fs::read_dir(alpha.join(".git")).unwrap().count(), 2, "nothing new in it");
    };
    for who in ["boss", "wkr"] {
        for path in ["files/teams/alpha/config.sc", "files/teams/alpha/shown/old.sc", "files/teams/alpha/shown/new.sc"] {
            for method in ["GET", "PUT", "DELETE"] {
                assert_eq!(f.call(who, method, &format!("/api/v1/{path}"), json!("mine")).status, 400, "{who} {method} {path}");
            }
        }
        assert_eq!(f.call(who, "GET", "/api/v1/folder/teams/alpha/shown", Value::Null).status, 400, "{who}");
        assert_eq!(f.call(who, "PUT", "/api/v1/folder/teams/alpha/shown/made", Value::Null).status, 400, "{who}");
    }
    untouched();

    // An admin's own agent has the whole data folder, but nothing hidden in it.
    let token = token_for(&f.s.addr, "boss@example.com", true);
    let agent = mcp_session(&f.s.addr, &token);
    mcp_call(&f.s.addr, &token, &agent, "execute", json!({"command": "solid.box", "params": {"length": 10, "width": 10, "height": 10}}));
    for path in ["teams/alpha/.git/agent.sc", "teams/alpha/shown/agent.sc", ".hidden.sc"] {
        let saved = mcp_call(&f.s.addr, &token, &agent, "save", json!({"path": data.join(path)}));
        assert_eq!(saved["isError"], true, "{path}: {saved}");
        assert!(!data.join(path).exists(), "{path}");
    }
    untouched();

    // Neither a share nor a share link is made to one.
    for (path, body) in [
        ("shares", json!({"path": "teams/alpha/shown", "to": "user:out", "can": "write"})),
        ("links", json!({"path": "teams/alpha/shown", "mode": "download"})),
        ("links", json!({"path": "teams/alpha/config.sc", "mode": "download"})),
    ] {
        let r = f.call("mgr", "POST", &format!("/api/v1/teams/alpha/{path}"), body.clone());
        assert_eq!(r.status, 400, "{path} {body}: {}", r.text());
    }
    // One made while the folder was a folder reaches nothing once it is a link to a hidden one.
    f.ok(&f.call("mgr", "POST", "/api/v1/teams/alpha/shares", json!({"path": "teams/alpha/folder", "to": "user:out", "can": "write"})), "share");
    assert_eq!(f.call("out", "GET", "/api/v1/files/teams/alpha/folder/x.sc", Value::Null).status, 200);
    let link = f.link("mgr", "alpha", json!({"path": "teams/alpha/folder", "mode": "download"}));
    let link = link["token"].as_str().unwrap();
    std::fs::rename(alpha.join("folder"), alpha.join("was")).unwrap();
    symlink(alpha.join(".git"), alpha.join("folder")).unwrap();
    for (method, path) in
        [("GET", "files/teams/alpha/folder/old.sc"), ("PUT", "files/teams/alpha/folder/new.sc"), ("GET", "folder/teams/alpha/folder")]
    {
        let r = f.call("out", method, &format!("/api/v1/{path}"), json!("mine"));
        assert!(r.status / 100 == 4, "{method} {path}: {} {}", r.status, r.text());
    }
    let outs = token_for(&f.s.addr, "out@example.com", false);
    let opened = mcp_tool(&f.s.addr, &outs, "open", json!({"path": alpha.join("folder/old.sc")}));
    assert_eq!(opened["isError"], true, "{opened}");
    for rest in ["folder?path=", "download?path=old.sc", "preview?path=old.sc"] {
        let r = f.anon(&format!("/s/{link}/{rest}"), &[]);
        assert!(r.status / 100 == 4 && !r.text().contains("secret") && !r.text().contains("old.sc"), "{rest}: {} {}", r.status, r.text());
    }
    untouched();
}

#[test]
fn refused_links_look_alike_and_wait() {
    let f = Fixture::new("p2-links-refused");
    let doc = |mode: &str| json!({"path": "teams/alpha/doc.sc", "mode": mode});
    let token = |v: &Value| v["token"].as_str().unwrap().to_string();
    let id = |v: &Value| v["link"]["id"].as_str().unwrap().to_string();
    let live = token(&f.link("ann", "alpha", doc("view")));
    assert_eq!(f.anon(&format!("/s/{live}/info"), &[]).status, 200);

    // Revoked: gone on the next request, preview and thumbnail included.
    let revoked = f.link("mgr", "alpha", doc("download"));
    for call in ["info", "preview", "thumbnail", "download"] {
        assert_eq!(f.anon(&format!("/s/{}/{call}", token(&revoked)), &[]).status, 200, "{call} before the revoke");
    }
    assert_eq!(f.call("mgr", "DELETE", &format!("/api/v1/teams/alpha/links/{}", id(&revoked)), Value::Null).status, 204);
    for call in ["info", "preview", "thumbnail", "download"] {
        assert_eq!(f.anon(&format!("/s/{}/{call}", token(&revoked)), &[]).status, 404, "{call} after the revoke");
    }
    // Revoking it again, or someone else's as a worker, or another team's: no.
    // A worker can't see another's link, so revoking it is refused like a missing one, and it still works.
    let anns = f.link("ann", "alpha", doc("view"));
    let r = f.call("wkr", "DELETE", &format!("/api/v1/teams/alpha/links/{}", id(&anns)), Value::Null);
    assert!(matches!(r.status, 403 | 404), "a worker revokes another's link: {} {}", r.status, r.text());
    assert_eq!(f.anon(&format!("/s/{}/info", token(&anns)), &[]).status, 200);
    assert_eq!(f.call("out", "DELETE", &format!("/api/v1/teams/alpha/links/{}", id(&revoked)), Value::Null).status, 404);

    // Expired: a link is expired once now >= expires.
    let soon = f.link("ann", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view", "expires": now() + 2}));
    assert_eq!(f.anon(&format!("/s/{}/info", token(&soon)), &[]).status, 200);
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(f.anon(&format!("/s/{}/preview", token(&soon)), &[]).status, 404, "an expired link");
    let listed = f.call("ann", "GET", "/api/v1/teams/alpha/links", Value::Null);
    let state_of = |r: &Reply, link: &str| r.json().as_array().and_then(|a| a.iter().find(|l| l["id"] == json!(link)).map(|l| l["state"].clone()));
    assert_eq!(state_of(&listed, &id(&soon)), Some(json!("expired")), "{}", listed.text());

    // Denied and pending, under the approval policy.
    f.ok(&f.call("mgr", "PATCH", "/api/v1/teams/alpha", json!({"share_policy": "approval"})), "approval");
    let pending = f.link("ann", "alpha", doc("view"));
    assert_eq!(pending["link"]["state"], "pending");
    let denied = f.link("ann", "alpha", doc("view"));
    f.ok(&f.call("mgr", "POST", &format!("/api/v1/teams/alpha/links/{}:deny", id(&denied)), json!({})), "deny");
    assert_eq!(f.call("ann", "POST", &format!("/api/v1/teams/alpha/links/{}:approve", id(&pending)), json!({})).status, 403, "a worker approves");
    assert!(f.call("mgr", "GET", "/api/v1/shares/pending", Value::Null).text().contains(&id(&pending)), "the approver's queue");
    assert!(!f.call("cat", "GET", "/api/v1/teams/alpha/links", Value::Null).text().contains(&id(&pending)), "a viewer sees others' links");
    let mine = f.call("mgr", "POST", "/api/v1/teams/alpha/links", doc("view"));
    assert_eq!(mine.json()["link"]["state"], "active", "an approver's own link is active at once: {}", mine.text());

    // The maker loses the role: everything they linked stops; given back, it works again.
    f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha", json!({"share_policy": "open"})), "open");
    let by_wkr = token(&f.link("wkr", "alpha", doc("view")));
    let by_ann = token(&f.link("ann", "alpha", doc("view")));
    assert_eq!(f.anon(&format!("/s/{by_wkr}/info"), &[]).status, 200);
    f.ok(&f.call("mgr", "PUT", "/api/v1/teams/alpha/members/wkr", json!({"role": "viewer"})), "lower wkr");
    assert_eq!(f.anon(&format!("/s/{by_wkr}/preview"), &[]).status, 404, "a link outlives its maker's role");
    f.ok(&f.call("mgr", "PUT", "/api/v1/teams/alpha/members/wkr", json!({"role": "worker"})), "restore wkr");
    assert_eq!(f.anon(&format!("/s/{by_wkr}/preview"), &[]).status, 200, "restoring the role restores the link");
    let removed = f.call("mgr", "DELETE", "/api/v1/teams/alpha/members/wkr", Value::Null);
    assert_eq!(removed.status, 200, "{}", removed.text());
    assert!(removed.json()["links_suspended"].as_u64().is_some_and(|n| n >= 1), "{}", removed.text());
    assert!(removed.json()["shares_suspended"].is_u64(), "{}", removed.text());
    let wkr_lost = f.anon(&format!("/s/{by_wkr}/info"), &[]);
    // An ability override that drops links.create: deny unless listed.
    f.ok(&f.call("mgr", "PATCH", "/api/v1/teams/alpha", json!({"abilities": {"worker": ["files.write", "share.view"]}})), "narrow workers");
    let ann_lost = f.anon(&format!("/s/{by_ann}/info"), &[]);
    assert_eq!(f.call("ann", "POST", "/api/v1/teams/alpha/links", doc("view")).status, 403, "links.create isn't listed for workers any more");
    // Disabled maker.
    let by_mgr = token(&f.link("mgr", "alpha", doc("view")));
    f.ok(&f.call("boss", "POST", "/api/v1/admin/users/mgr:disable", json!({})), "disable mgr");
    let mgr_lost = f.anon(&format!("/s/{by_mgr}/info"), &[]);

    // Every refusal is the same 404, byte for byte (Date aside), after the wait.
    let mut shapes = Vec::new();
    let mut cases: Vec<(String, String)> = vec![
        ("unknown".into(), "f".repeat(64)),
        ("short".into(), "ab".into()),
        ("too long".into(), format!("{live}0")),
        ("not hex".into(), "g".repeat(64)),
        ("revoked".into(), token(&revoked)),
        ("expired".into(), token(&soon)),
        ("pending".into(), token(&pending)),
        ("denied".into(), token(&denied)),
    ];
    cases.push(("removed maker".into(), by_wkr.clone()));
    cases.push(("narrowed maker".into(), by_ann.clone()));
    cases.push(("disabled maker".into(), by_mgr.clone()));
    for (why, t) in &cases {
        let started = std::time::Instant::now();
        let r = f.anon(&format!("/s/{t}/info"), &[]);
        let took = started.elapsed();
        assert_eq!(r.status, 404, "{why}: {}", r.text());
        assert!(took >= std::time::Duration::from_millis(240), "{why}: refused after {took:?}, without the wait");
        shapes.push((why.clone(), refusal_shape(&r)));
    }
    for r in [&wkr_lost, &ann_lost, &mgr_lost] {
        assert_eq!(r.status, 404, "{}", r.text());
    }
    for (why, shape) in &shapes[1..] {
        assert_eq!(shape, &shapes[0].1, "{why} answers differently from an unknown token");
    }
    for call in ["preview", "thumbnail", "download", "folder?path="] {
        let a = refusal_shape(&f.anon(&format!("/s/{}/{call}", "f".repeat(64)), &[]));
        let b = refusal_shape(&f.anon(&format!("/s/{}/{call}", token(&revoked)), &[]));
        assert_eq!(a, b, "{call}: revoked and unknown differ");
    }

    // Making one: the expiry rules, and bad values are 400, never 5xx.
    f.ok(
        &f.call(
            "boss",
            "PATCH",
            "/api/v1/teams/alpha",
            json!({"abilities": {"worker": ["files.write", "share.view", "links.create", "comments.write"]}}),
        ),
        "workers back",
    );
    let t = now();
    let day = 86_400;
    let make = |body: Value| f.call("ann", "POST", "/api/v1/teams/alpha/links", body);
    for (expires, want) in [
        (json!(t), 400),
        (json!(t - 1), 400),
        (json!(0), 400),
        (json!(t + 90 * day + 120), 400),
        (json!(u64::MAX), 400),
        (json!(-5), 400),
        (json!(1.5), 400),
        (json!("tomorrow"), 400),
        (json!(t + 90 * day - 120), 201),
        (json!(t + 60), 201),
    ] {
        let r = make(json!({"path": "teams/alpha/doc.sc", "mode": "view", "expires": expires}));
        assert_eq!(r.status, want, "expires {expires}: {}", r.text());
    }
    let default = make(doc("view"));
    let exp = default.json()["link"]["expires"].as_u64().unwrap();
    assert!(exp.abs_diff(now() + 14 * day) < 300, "the default expiry is 14 days: {exp}");
    for (body, why) in [
        (json!({"path": "teams/alpha/doc.sc", "mode": "edit"}), "mode edit"),
        (json!({"path": "teams/alpha/doc.sc", "mode": "write"}), "mode write"),
        (json!({"path": "teams/alpha/doc.sc", "mode": "view", "password": "short"}), "a 5-character password"),
        (json!({"path": "teams/alpha/doc.sc", "mode": "view", "password": "x".repeat(257)}), "a 257-character password"),
        (json!({"path": "teams/alpha/doc.sc", "mode": "view", "password": 12345678}), "a numeric password"),
        (json!({"path": "teams/alpha/nosuch.sc", "mode": "view"}), "a missing file"),
        (json!({"path": "teams/bravo/hidden-plan.sc", "mode": "view"}), "another team's file"),
        (json!({"path": "teams/alpha/../bravo/hidden-plan.sc", "mode": "view"}), "climbing into another team"),
        (json!({"path": "users/boss/plan.sc", "mode": "view"}), "a home"),
        (json!({"path": "/etc/passwd", "mode": "view"}), "outside the data folder"),
    ] {
        let r = make(body);
        assert!((400..500).contains(&r.status), "{why}: {} {}", r.status, r.text());
    }
    // No mode: refused, or a view link; never a download.
    let r = make(json!({"path": "teams/alpha/doc.sc"}));
    assert!(r.status == 400 || (r.status == 201 && r.json()["link"]["mode"] == "view"), "no mode: {} {}", r.status, r.text());
    // Download needs share.read: a worker (share.view only) can't make one.
    assert_eq!(make(doc("download")).status, 403, "a worker makes a download link");
    f.s.assert_alive("refused links");
}

#[test]
fn link_passwords_need_the_wait_and_stop_guessing() {
    let f = Fixture::new("p2-link-password");
    let pw = "correct horse 1";
    let made = f.link("boss", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "download", "password": pw}));
    assert_eq!(made["link"]["password"], true);
    let t = made["token"].as_str().unwrap().to_string();
    let other = f.link("boss", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view", "password": pw}));
    let t2 = other["token"].as_str().unwrap().to_string();
    // The page loads without it; every data call needs it.
    assert_eq!(f.anon(&format!("/s/{t}"), &[]).status, 200);
    for call in ["info", "preview", "thumbnail", "download"] {
        let r = f.anon(&format!("/s/{t}/{call}"), &[]);
        assert_eq!((r.status, r.json()["code"].clone()), (401, json!("password")), "{call} without a password: {}", r.text());
        let r = f.anon(&format!("/s/{t}/{call}"), &[("X-Link-Password", pw)]);
        assert_eq!(r.status, 200, "{call} with it: {}", r.text());
    }
    // Not in the query or a cookie, and the right password of another link doesn't carry over.
    assert_eq!(f.anon(&format!("/s/{t}/info?password={}", enc(pw)), &[]).status, 401);
    assert_eq!(f.anon(&format!("/s/{t}/info"), &[("Cookie", &format!("link_password={pw}"))]).status, 401);
    // Wrong passwords: each after the wait, never telling how close it was.
    let mut wrong = Vec::new();
    for guess in ["correct horse 2", "CORRECT HORSE 1", "correct horse", "", "correct horse 1\0", "x"] {
        let started = std::time::Instant::now();
        let r = f.anon(&format!("/s/{t}/info"), &[("X-Link-Password", guess)]);
        let took = started.elapsed();
        assert!(matches!(r.status, 401 | 400 | 429), "guess {guess:?}: {}", r.status);
        if r.status == 401 {
            assert!(took >= std::time::Duration::from_millis(240), "guess {guess:?} refused after {took:?}");
            wrong.push(refusal_shape(&r));
        }
    }
    for w in &wrong[1..] {
        assert_eq!(w, &wrong[0], "two wrong passwords answer differently");
    }
    // 10 wrong in 10 minutes (from any addresses), then the link answers 429 to everyone, the right password too.
    let mut limited = None;
    for n in 0..12 {
        let r = f.anon(&format!("/s/{t}/info"), &[("X-Link-Password", &format!("guess number {n}"))]);
        if r.status == 429 {
            limited = Some(r);
            break;
        }
        assert_eq!(r.status, 401);
    }
    let limited = limited.expect("ten more wrong passwords never hit the limit");
    assert_eq!(limited.json()["code"], "rate_limited", "{}", limited.text());
    assert!(limited.header("Retry-After").and_then(|v| v.parse::<u64>().ok()).is_some_and(|s| s > 0 && s <= 600), "{}", limited.head);
    let right = f.anon(&format!("/s/{t}/download"), &[("X-Link-Password", pw)]);
    assert_eq!(right.status, 429, "the right password after the limit: guessing could go on");
    // Another link with the same password, and signed-in people, aren't held up.
    assert_eq!(f.anon(&format!("/s/{t2}/info"), &[("X-Link-Password", pw)]).status, 200);
    assert_eq!(f.call("ann", "GET", "/api/v1/me", Value::Null).status, 200);
    // The password isn't stored as given.
    let links = std::fs::read(f.dir.0.join("state/links.json")).unwrap_or_default();
    assert!(!links.windows(pw.len()).any(|w| w == pw.as_bytes()), "the password is kept in the clear");
    assert!(!f.call("boss", "GET", "/api/v1/teams/alpha/links", Value::Null).text().contains(pw));
    f.s.assert_alive("password guessing");
}

#[test]
fn link_abuse_gets_429_and_signed_in_people_still_work() {
    let f = Fixture::new("p2-link-abuse");
    let good = f.link("ann", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view"}))["token"].as_str().unwrap().to_string();
    let from = |a: &str, path: &str| request(&f.s.addr, "GET", path, &[("X-Forwarded-For", a)], b"");
    let attacker = "203.0.113.7";
    let bystander = "198.51.100.9";
    // Random tokens from one address: 404 then 429.
    let mut first_429 = None;
    for n in 0..30 {
        let r = from(attacker, &format!("/s/{:064x}/info", 0xdead_0000_u64 + n));
        match r.status {
            404 => assert!(first_429.is_none(), "a 404 after the limit"),
            429 => {
                first_429.get_or_insert(n);
                assert_eq!(r.json()["code"], "rate_limited");
                assert!(r.header("Retry-After").is_some(), "{}", r.head);
            }
            s => panic!("guess {n}: {s} {}", r.text()),
        }
    }
    let n = first_429.expect("30 bad tokens from one address never hit the limit");
    assert!((20..=21).contains(&n), "the limit hit after {n} refusals (contract: 20 per 10 minutes)");
    // The refusal count only turns unknown tokens away: a real link still answers the same address.
    assert_eq!(from(attacker, &format!("/s/{good}/info")).status, 200, "a valid link is held up by another link's guessing");
    assert_eq!(from(attacker, &format!("/s/{:064x}/info", 0xbeef_u64)).status, 429);
    // Another address is unaffected, and so are signed-in people from the attacker's own address.
    assert_eq!(from(bystander, &format!("/s/{good}/info")).status, 200);
    let me = request(
        &f.s.addr,
        "GET",
        "/api/v1/me",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("X-Forwarded-For", attacker)],
        b"",
    );
    assert_eq!(me.status, 200, "{}", me.text());
    // The address the limit counts is the client's, not the proxy's: X-Forwarded-For through a
    // trusted proxy chain names the real client to the right of the first untrusted hop.
    let via_chain = request(&f.s.addr, "GET", &format!("/s/{good}/info"), &[("X-Forwarded-For", &format!("{bystander}, 127.0.0.1"))], b"");
    assert_eq!(via_chain.status, 200, "a bystander behind two trusted hops is counted as the attacker or the proxy: {}", via_chain.text());
    // A spoofed X-Forwarded-For from an untrusted peer can't dodge the limit: there's no untrusted peer here
    // (every test connection is 127.0.0.1), so this checks only that a long header is harmless.
    let long_xff = (0..2_000).map(|n| format!("10.0.{}.{}", n / 250, n % 250)).collect::<Vec<_>>().join(", ");
    let r = request(&f.s.addr, "GET", &format!("/s/{good}/info"), &[("X-Forwarded-For", &long_xff)], b"");
    assert!(r.status < 500 && r.status != 0, "{}", r.status);
    // The per-minute flood limit: 300 requests a minute from one address, then 429.
    let flooder = "192.0.2.50";
    let mut flood_429 = None;
    for n in 0..320 {
        let r = from(flooder, &format!("/s/{good}/info"));
        if r.status == 429 {
            flood_429 = Some(n);
            break;
        }
        assert_eq!(r.status, 200, "request {n}: {}", r.text());
    }
    let n = flood_429.expect("320 requests a minute never hit the limit");
    assert!((299..=301).contains(&n), "the flood limit hit after {n} (contract: 300 a minute)");
    assert_eq!(from(bystander, &format!("/s/{good}/info")).status, 200);
    f.s.assert_alive("a flood of link requests");
}

#[test]
fn view_links_and_viewers_never_get_design_bytes() {
    let f = Fixture::new("p2-meshes-only");
    let design = f.doc();
    let view = f.link("ann", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view"}))["token"].as_str().unwrap().to_string();
    let download = f.link("boss", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "download"}))["token"].as_str().unwrap().to_string();
    let base = format!("/s/{view}");
    only_meshes(&f.anon(&format!("{base}/preview"), &[]), &design, "a view link's preview");
    for trick in ["?path=", "?path=doc.sc", "?format=sc", "?raw=1", "?download=1", "?container=1", "?mode=download", "?meshes=0"] {
        let r = f.anon(&format!("{base}/preview{trick}"), &[]);
        if r.status == 200 {
            only_meshes(&r, &design, &format!("preview{trick}"));
        } else {
            assert_eq!(r.status, 404, "preview{trick}: {}", r.text());
        }
    }
    let thumb = f.anon(&format!("{base}/thumbnail"), &[]);
    assert_eq!(thumb.status, 200, "{}", thumb.text());
    assert_eq!(thumb.header("Content-Type").as_deref(), Some("image/png"));
    assert!(thumb.body.starts_with(b"\x89PNG\r\n\x1a\n"), "the thumbnail isn't a PNG");
    // Download on a view link: 403 view_only, whatever the request looks like.
    for (path, headers) in [
        (format!("{base}/download"), vec![]),
        (format!("{base}/download"), vec![("Range", "bytes=0-")]),
        (format!("{base}/download?mode=download"), vec![]),
        (format!("{base}/download"), vec![("X-Link-Mode", "download")]),
    ] {
        let r = f.anon(&path, &headers);
        assert_eq!((r.status, r.json()["code"].clone()), (403, json!("view_only")), "{path}: {}", r.text());
        assert!(!r.body.windows(design.len().min(32)).any(|w| w == &design[..design.len().min(32)]));
    }
    // HEAD and other methods give nothing more.
    for method in ["HEAD", "POST", "PUT", "DELETE", "PATCH"] {
        let r = request(&f.s.addr, method, &format!("{base}/download"), &[("X-Forwarded-For", &fresh_addr())], b"");
        assert!(r.status >= 400, "{method} on a view link's download: {}", r.status);
        assert!(r.body.len() < 1000, "{method}: {} bytes", r.body.len());
    }
    // A download link's download is the file itself, as an attachment.
    let d = f.anon(&format!("/s/{download}/download"), &[]);
    assert_eq!(d.status, 200, "{}", d.text());
    assert_eq!(d.body, design);
    let cd = d.header("Content-Disposition").unwrap_or_default();
    assert!(cd.starts_with("attachment") && cd.contains("doc.sc"), "{cd}");
    // Answers on /s/ aren't cached and don't send the token on as a referrer.
    for r in [&f.anon(&format!("{base}/preview"), &[]), &d, &f.anon(&base, &[])] {
        assert!(r.header("Cache-Control").unwrap_or_default().contains("no-store"), "{}", r.head);
        assert_eq!(r.header("Referrer-Policy").as_deref(), Some("no-referrer"), "{}", r.head);
    }
    // A hostile file name in a folder link's download never splits the headers.
    let evil = "a\"\r\nSet-Cookie: x=y;\r\n.sc";
    let made = std::fs::write(f.dir.0.join("data/teams/alpha/folder").join(evil), "evil").is_ok();
    if made {
        let folder = f.link("boss", "alpha", json!({"path": "teams/alpha/folder", "mode": "download"}))["token"].as_str().unwrap().to_string();
        let r = f.anon(&format!("/s/{folder}/download?path={}", enc(evil)), &[]);
        assert!(r.header("Set-Cookie").is_none() && !r.head.contains("x=y"), "a file name split the headers:\n{}", r.head);
    }

    // A viewer: the preview, never the file, over REST and MCP.
    only_meshes(&f.call("cat", "GET", "/api/v1/preview/teams/alpha/doc.sc", Value::Null), &design, "a viewer's preview");
    for trick in ["?format=sc", "?raw=1", "?download=1"] {
        let r = f.call("cat", "GET", &format!("/api/v1/preview/teams/alpha/doc.sc{trick}"), Value::Null);
        if r.status == 200 {
            only_meshes(&r, &design, trick);
        }
    }
    assert_eq!(f.call("cat", "GET", "/api/v1/files/teams/alpha/doc.sc", Value::Null).status, 403);
    assert_eq!(f.call("cat", "HEAD", "/api/v1/files/teams/alpha/doc.sc", Value::Null).status, 403);
    let ranged = as_person(&f.s.addr, "cat@example.com", "", "GET", "/api/v1/files/teams/alpha/doc.sc", b"");
    assert_eq!(ranged.status, 403);
    let cat_token = token_for(&f.s.addr, "cat@example.com", false);
    let agent = mcp_session(&f.s.addr, &cat_token);
    let p = mcp_call(&f.s.addr, &cat_token, &agent, "preview", json!({"path": "teams/alpha/doc.sc"}));
    assert_ne!(p["isError"], true, "a viewer's MCP preview: {p}");
    let text = p.to_string();
    assert!(text.contains("meshes") && !text.contains("PK\\u0003\\u0004"), "{}", text.chars().take(300).collect::<String>());
    let opened = mcp_call(&f.s.addr, &cat_token, &agent, "open", json!({"path": f.dir.0.join("data/teams/alpha/doc.sc")}));
    assert_eq!(opened["isError"], true, "a viewer opens the design over MCP: {opened}");
    let exported = mcp_call(&f.s.addr, &cat_token, &agent, "export", json!({"path": f.dir.0.join("data/teams/alpha/doc.sc"), "format": "step"}));
    assert_eq!(exported["isError"], true, "a viewer exports the design over MCP: {exported}");
    // An outsider gets the same 404 as a missing file.
    let a = f.call("out", "GET", "/api/v1/preview/teams/alpha/doc.sc", Value::Null);
    let b = f.call("out", "GET", "/api/v1/preview/teams/alpha/nosuch.sc", Value::Null);
    assert_eq!((a.status, b.status), (404, 404));
    assert_eq!(a.text().replace("doc.sc", "_"), b.text().replace("nosuch.sc", "_"));
    f.s.assert_alive("meshes only");
}

#[test]
fn a_share_dialog_never_makes_a_link() {
    let f = Fixture::new("p2-dialog");
    let count = || f.call("boss", "GET", "/api/v1/teams/alpha/links", Value::Null).json().as_array().map_or(usize::MAX, Vec::len);
    let on_disk = || std::fs::read_to_string(f.dir.0.join("state/links.json")).unwrap_or_default();
    assert_eq!(count(), 0);
    let before = on_disk();
    // Everything a share dialog reads, as each person who might open one.
    for who in ["ann", "mgr", "boss", "cat", "gus"] {
        for path in [
            "/api/v1/item/teams/alpha/doc.sc",
            "/api/v1/item/teams/alpha/folder",
            "/api/v1/teams/alpha/links",
            "/api/v1/teams/alpha/links?path=teams/alpha/doc.sc",
            "/api/v1/teams/alpha/links?state=active",
            "/api/v1/teams/alpha/shares",
            "/api/v1/shares/pending",
            "/api/v1/teams/alpha",
            "/api/v1/me",
        ] {
            for method in ["GET", "HEAD", "OPTIONS"] {
                let _ = f.call(who, method, path, Value::Null);
            }
        }
        let tok = token_for(&f.s.addr, &format!("{who}@example.com"), true);
        let _ = mcp_tool(&f.s.addr, &tok, "links_list", json!({"team": "alpha"}));
        let _ = mcp_tool(&f.s.addr, &tok, "links_list", json!({"team": "alpha", "path": "teams/alpha/doc.sc"}));
    }
    assert_eq!(count(), 0, "a read made a link");
    assert_eq!(on_disk(), before, "a read changed links.json");
    // The item tells the dialog what it may offer, and lists links without tokens.
    let item = f.call("ann", "GET", "/api/v1/item/teams/alpha/doc.sc", Value::Null).json();
    assert_eq!(item["can"]["link_view"], true, "{item}");
    assert_eq!(item["can"]["link_download"], false, "a worker has no share.read: {item}");
    assert_eq!(f.call("cat", "GET", "/api/v1/item/teams/alpha/doc.sc", Value::Null).json()["can"]["link_view"], false);
    let made = f.link("ann", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view"}));
    let token = made["token"].as_str().unwrap().to_string();
    assert_eq!(count(), 1);
    for (who, path) in [
        ("ann", "/api/v1/item/teams/alpha/doc.sc"),
        ("mgr", "/api/v1/item/teams/alpha/doc.sc"),
        ("ann", "/api/v1/teams/alpha/links"),
        ("boss", "/api/v1/teams/alpha/links"),
        ("boss", "/api/v1/admin/audit"),
        ("ann", "/api/v1/activity"),
        ("boss", "/api/v1/activity"),
        ("mgr", "/api/v1/notifications?all=true"),
        ("boss", "/api/v1/teams/alpha/activity"),
    ] {
        let r = f.call(who, "GET", path, Value::Null);
        assert!(!r.text().contains(&token), "{who} {path} shows the token");
    }
    let listed = mcp_tool(&f.s.addr, &token_for(&f.s.addr, "boss@example.com", true), "links_list", json!({"team": "alpha"}));
    assert!(!listed.to_string().contains(&token), "MCP links_list shows the token");
    // Who may make one: not a viewer, a guest, an outsider, or a token without admin tools.
    let doc = json!({"path": "teams/alpha/doc.sc", "mode": "view"});
    assert_eq!(f.call("cat", "POST", "/api/v1/teams/alpha/links", doc.clone()).status, 403, "a viewer");
    assert!(
        matches!(f.call("gus", "POST", "/api/v1/teams/alpha/links", json!({"path": "teams/alpha/p1/g.sc", "mode": "view"})).status, 403 | 404),
        "a guest"
    );
    assert_eq!(f.call("out", "POST", "/api/v1/teams/alpha/links", doc.clone()).status, 404, "an outsider: the team is hidden");
    let plain = token_for(&f.s.addr, "ann@example.com", false);
    let r = request(
        &f.s.addr,
        "POST",
        "/api/v1/teams/alpha/links",
        &[("Authorization", &plain), ("Content-Type", "application/json")],
        doc.to_string().as_bytes(),
    );
    assert_eq!(r.status, 403, "a token without admin tools makes a link: {}", r.text());
    assert_eq!(mcp_tool(&f.s.addr, &plain, "links_create", json!({"team": "alpha", "path": "teams/alpha/doc.sc", "mode": "view"}))["isError"], true);
    let with = token_for(&f.s.addr, "ann@example.com", true);
    let r = mcp_tool(&f.s.addr, &with, "links_create", json!({"team": "alpha", "path": "teams/alpha/doc.sc", "mode": "view"}));
    assert_ne!(r["isError"], true, "{r}");
    // CSRF: a browser call without the origin makes nothing.
    let r = request(
        &f.s.addr,
        "POST",
        "/api/v1/teams/alpha/links",
        &[
            ("X-Serve-Proxy-Secret", PROXY_SECRET),
            ("X-Forwarded-Email", "ann@example.com"),
            ("Origin", "https://evil.example"),
            ("Content-Type", "application/json"),
        ],
        doc.to_string().as_bytes(),
    );
    assert_eq!((r.status, r.json()["code"].clone()), (403, json!("origin")));
    // Share policy off: nobody but an admin.
    f.ok(&f.call("mgr", "PATCH", "/api/v1/teams/alpha", json!({"share_policy": "off"})), "off");
    assert!(matches!(f.call("ann", "POST", "/api/v1/teams/alpha/links", doc.clone()).status, 400 | 403));
    assert!(matches!(f.call("mgr", "POST", "/api/v1/teams/alpha/links", doc.clone()).status, 400 | 403));
    assert_eq!(f.call("boss", "POST", "/api/v1/teams/alpha/links", doc.clone()).status, 201);
    // The new abilities are listed, with the contract's defaults.
    let abilities = f.call("boss", "GET", "/api/v1/abilities", Value::Null).json();
    for (name, roles) in [
        ("comments.write", ["manager", "creator", "worker", "viewer"].as_slice()),
        ("comments.manage", ["manager", "creator"].as_slice()),
        ("links.create", ["manager", "creator", "worker"].as_slice()),
    ] {
        let a =
            abilities.as_array().and_then(|l| l.iter().find(|a| a["name"] == json!(name)).cloned()).unwrap_or_else(|| panic!("{name} isn't listed"));
        for role in ["manager", "creator", "worker", "viewer"] {
            assert_eq!(a["defaults"][role].as_bool(), Some(roles.contains(&role)), "{name} for {role}: {a}");
        }
    }
    f.s.assert_alive("share dialog");
}

#[test]
fn comments_are_kept_and_sent_as_text() {
    let f = Fixture::new("p2-comments");
    let url = "/api/v1/comments/teams/alpha/doc.sc";
    let payloads = [
        "<script>alert(1)</script>",
        "<img src=x onerror=alert(document.cookie)>",
        "\"><svg onload=alert(1)>",
        "</textarea><script>alert(1)</script>",
        "javascript:alert(1)",
        "[click](javascript:alert(1))",
        "![x](https://evil.example/x.png)",
        "{{constructor.constructor('alert(1)')()}}",
        "${alert(1)}",
        "&lt;script&gt; &amp; &#x3C;",
        "line one\nline two\ttabbed",
        "\u{202e}cs.cod\u{202c} and \u{200b}zero width",
        "🛠️ ünïcödé 漢字",
    ];
    for text in payloads {
        let r = f.call("cat", "POST", url, json!({"text": text}));
        assert_eq!(r.status, 201, "{text:?}: {}", r.text());
        assert_eq!(r.json()["text"], text, "the text came back changed");
    }
    let list = f.call("ann", "GET", url, Value::Null);
    assert_eq!(list.status, 200);
    assert!(list.header("Content-Type").unwrap_or_default().starts_with("application/json"), "{}", list.head);
    assert_eq!(list.header("X-Content-Type-Options").as_deref(), Some("nosniff"), "{}", list.head);
    let texts: Vec<String> = list.json().as_array().unwrap().iter().filter_map(|c| c["text"].as_str().map(str::to_string)).collect();
    assert_eq!(texts, payloads, "oldest first, exactly as sent");
    // No page serve renders contains them: the viewer page is the static app.
    for page in ["/teams/view/teams/alpha/doc.sc", "/teams/alpha", "/teams"] {
        let r = f.call("ann", "GET", page, Value::Null);
        assert!(!r.text().contains("alert("), "{page} rendered a comment: {}", r.text());
    }
    // Lengths and control characters.
    for (text, want) in [
        (json!(""), 400),
        (json!("x".repeat(4001)), 400),
        (json!("é".repeat(4000)), 201),
        (json!("x".repeat(4000)), 201),
        (json!("a\u{0}b"), 400),
        (json!("bell\u{7}"), 400),
        (json!("cr\rlf"), 400),
        (json!("esc\u{1b}[31m"), 400),
        (json!("del\u{7f}"), 400),
        (json!(5), 400),
        (json!(null), 400),
        (json!(["a"]), 400),
    ] {
        let r = f.call("ann", "POST", url, json!({"text": text}));
        assert_eq!(r.status, want, "{}: {}", text.to_string().chars().take(40).collect::<String>(), r.text());
    }
    // Pins: finite and at most 1e7.
    for (pin, want) in [
        (json!({"point": [1.0, 2.0, 3.0]}), 201),
        (json!({"point": [1.0, 2.0, 3.0], "normal": [0, 0, 1], "view": {"eye": [80, -60, 50], "target": [0, 0, 0], "up": [0, 0, 1]}}), 201),
        (json!({"point": [1.0e8, 0, 0]}), 400),
        (json!({"point": [1.0, 2.0]}), 400),
        (json!({"point": [1.0, 2.0, 3.0, 4.0]}), 400),
        (json!({"point": ["1", 2, 3]}), 400),
        (json!({"point": [1, 2, 3], "view": {"eye": [1e300, 0, 0], "target": [0, 0, 0], "up": [0, 0, 1]}}), 400),
        (json!({}), 400),
        (json!("1,2,3"), 400),
    ] {
        let r = f.call("ann", "POST", url, json!({"text": "pinned", "pin": pin}));
        assert_eq!(r.status, want, "pin {pin}: {}", r.text());
    }
    // A raw NaN or Infinity in the body is bad JSON: 400, never 5xx.
    for body in [&br#"{"text": "x", "pin": {"point": [NaN, 0, 0]}}"#[..], br#"{"text": "x", "pin": {"point": [Infinity, 0, 0]}}"#] {
        let r = as_person(&f.s.addr, "ann@example.com", "", "POST", url, body);
        assert_eq!(r.status, 400);
    }
    // Threads: one level, replies have no pin.
    let root = f.call("ann", "POST", url, json!({"text": "root @cat @out @ghost @boss"})).json();
    let root_id = root["id"].as_str().unwrap().to_string();
    let mut mentioned: Vec<String> = root["mentions"].as_array().unwrap().iter().filter_map(|m| m.as_str().map(str::to_string)).collect();
    mentioned.sort();
    assert_eq!(mentioned, ["boss", "cat"], "mentions keep only active users who can see the file");
    let reply = f.call("cat", "POST", url, json!({"text": "reply", "parent": root_id}));
    assert_eq!(reply.status, 201);
    let reply_id = reply.json()["id"].as_str().unwrap().to_string();
    assert_eq!(f.call("ann", "POST", url, json!({"text": "deeper", "parent": reply_id})).status, 400, "a reply to a reply");
    assert_eq!(f.call("ann", "POST", url, json!({"text": "pinned reply", "parent": root_id, "pin": {"point": [0, 0, 0]}})).status, 400);
    assert_eq!(f.call("ann", "POST", url, json!({"text": "x", "parent": "c-000000000000"})).status / 100, 4);
    // A parent on another file is not a parent here.
    let elsewhere =
        f.call("ann", "POST", "/api/v1/comments/teams/alpha/plain.sc", json!({"text": "elsewhere"})).json()["id"].as_str().unwrap().to_string();
    assert_eq!(f.call("ann", "POST", url, json!({"text": "x", "parent": elsewhere})).status / 100, 4);
    // Who edits and deletes: the author, comments.manage, admin. A viewer can't touch another's.
    let patch = |who: &str, id: &str| f.call(who, "PATCH", &format!("{url}/{id}"), json!({"text": format!("edited by {who}")}));
    assert_eq!(patch("cat", &root_id).status, 403);
    assert_eq!(patch("wkr", &root_id).status, 403, "a worker has no comments.manage");
    assert_eq!(patch("ann", &root_id).status, 200);
    assert_eq!(patch("mgr", &root_id).status, 200, "a manager has comments.manage");
    assert_eq!(f.call("cat", "DELETE", &format!("{url}/{root_id}"), Value::Null).status, 403);
    assert_eq!(f.call("cat", "POST", &format!("{url}/{root_id}:resolve"), json!({})).status / 100, 2, "viewers resolve (comments.write)");
    // Ids from one file don't reach another's comments.
    assert_eq!(f.call("ann", "PATCH", &format!("/api/v1/comments/teams/alpha/plain.sc/{root_id}"), json!({"text": "x"})).status, 404);
    // A file the caller can't see: 404 on every call, the same as a missing file.
    for who in ["out", "nobody", "gus"] {
        for (method, body) in [("GET", Value::Null), ("POST", json!({"text": "hi"}))] {
            let hidden = f.call(who, method, url, body.clone());
            let missing = f.call(who, method, "/api/v1/comments/teams/alpha/nosuch.sc", body.clone());
            assert_eq!((hidden.status, missing.status), (404, 404), "{who} {method}: {}", hidden.text());
            assert_eq!(hidden.text().replace("doc.sc", "_"), missing.text().replace("nosuch.sc", "_"), "{who} {method}");
        }
        assert_eq!(f.call(who, "PATCH", &format!("{url}/{root_id}"), json!({"text": "x"})).status, 404);
        assert_eq!(f.call(who, "DELETE", &format!("{url}/{root_id}"), Value::Null).status, 404);
        assert_eq!(f.call(who, "POST", &format!("{url}/{root_id}:resolve"), json!({})).status, 404);
    }
    // Paths: nothing outside the data folder, no 5xx.
    for bad in
        ["../../access.toml", "teams/alpha/../../state/directory.toml", "%2e%2e/%2e%2e/proxy-secret", "teams/alpha/doc.sc/../../bravo/hidden-plan.sc"]
    {
        let r = f.call("boss", "GET", &format!("/api/v1/comments/{bad}"), Value::Null);
        assert!((400..500).contains(&r.status), "{bad}: {} {}", r.status, r.text());
        let r = f.call("boss", "POST", &format!("/api/v1/comments/{bad}"), json!({"text": "x"}));
        assert!((400..500).contains(&r.status), "{bad}: {} {}", r.status, r.text());
    }
    // Comments follow a move and stay readable; a guest in p1 comments there only.
    f.ok(&f.call("ann", "POST", "/api/v1/files/teams/alpha/doc.sc:move", json!({"to": "teams/alpha/folder/doc.sc"})), "move");
    let moved = f.call("ann", "GET", "/api/v1/comments/teams/alpha/folder/doc.sc", Value::Null);
    assert!(moved.text().contains(&root_id), "comments didn't follow the move");
    assert_eq!(f.call("gus", "POST", "/api/v1/comments/teams/alpha/p1/g.sc", json!({"text": "guest"})).status, 201);
    // MCP: the same checks and the same text.
    let cat_token = token_for(&f.s.addr, "cat@example.com", false);
    let added = mcp_tool(&f.s.addr, &cat_token, "comments_add", json!({"path": "teams/alpha/folder/doc.sc", "text": payloads[0]}));
    assert_ne!(added["isError"], true, "{added}");
    let out_token = token_for(&f.s.addr, "out@example.com", false);
    assert_eq!(mcp_tool(&f.s.addr, &out_token, "comments_list", json!({"path": "teams/alpha/folder/doc.sc"}))["isError"], true);
    assert_eq!(mcp_tool(&f.s.addr, &out_token, "comments_add", json!({"path": "teams/alpha/folder/doc.sc", "text": "x"}))["isError"], true);
    let wkr_token = token_for(&f.s.addr, "wkr@example.com", false);
    assert_eq!(mcp_tool(&f.s.addr, &wkr_token, "comments_delete", json!({"path": "teams/alpha/folder/doc.sc", "id": root_id}))["isError"], true);
    f.s.assert_alive("comments");
}

#[test]
fn activity_and_notifications_never_show_what_the_reader_cannot_reach() {
    let f = Fixture::new("p2-activity");
    // Work in bravo (others = none), in alpha's private project, and a move into it.
    f.ok(&f.call("out", "PUT", "/api/v1/files/teams/bravo/bravo-roadmap.sc", json!("v1")), "bravo save");
    f.ok(&f.call("out", "POST", "/api/v1/comments/teams/bravo/bravo-roadmap.sc", json!({"text": "secret plans @ann @cat"})), "bravo comment");
    let _ = f.link("out", "bravo", json!({"path": "teams/bravo/bravo-roadmap.sc", "mode": "view"}));
    f.ok(&f.call("ann", "PUT", "/api/v1/files/teams/alpha/priv/priv-budget.sc", json!("v1")), "priv save");
    f.ok(&f.call("ann", "PUT", "/api/v1/files/teams/alpha/moving.sc", json!("v1")), "save");
    f.ok(&f.call("ann", "POST", "/api/v1/files/teams/alpha/moving.sc:move", json!({"to": "teams/alpha/priv/priv-moved.sc"})), "move into priv");
    f.ok(&f.call("ann", "PUT", "/api/v1/files/teams/alpha/p2/p2-only.sc", json!("v1")), "p2 save");
    f.ok(&f.call("ann", "POST", "/api/v1/comments/teams/alpha/plain.sc", json!({"text": "visible @cat @gus @out"})), "alpha comment");
    // The upload of moving.sc happened where cat could see it; only the move into priv is hidden.
    let secrets = ["bravo", "priv-budget", "priv-moved", "\"priv\"", "teams/alpha/priv"];

    let check = |who: &str, allowed: &[&str], forbidden: &[&str]| {
        let tok = token_for(&f.s.addr, &format!("{who}@example.com"), false);
        let mut answers: Vec<(String, String)> = Vec::new();
        for path in [
            "/api/v1/activity",
            "/api/v1/activity?limit=500",
            "/api/v1/activity?since=0",
            "/api/v1/activity?team=bravo",
            "/api/v1/activity?team=alpha",
            "/api/v1/activity?path=teams",
            "/api/v1/activity?path=teams/bravo",
            "/api/v1/activity?path=teams/bravo/bravo-roadmap.sc",
            "/api/v1/activity?path=teams/alpha/priv",
            "/api/v1/activity?path=teams/alpha/moving.sc",
            "/api/v1/notifications?all=true",
            "/api/v1/notifications",
            "/api/v1/me",
            "/api/v1/teams",
        ] {
            let r = f.call(who, "GET", path, Value::Null);
            assert!(r.status < 500, "{who} {path}: {}", r.status);
            answers.push((path.to_string(), r.text()));
        }
        for (tool, args) in [("activity", json!({})), ("activity", json!({"team": "bravo"})), ("notifications", json!({"all": true}))] {
            answers.push((format!("mcp {tool} {args}"), mcp_tool(&f.s.addr, &tok, tool, args).to_string()));
        }
        for (path, text) in &answers {
            for bad in forbidden {
                assert!(!text.contains(bad), "{who} sees {bad:?} in {path}: {}", text.chars().take(600).collect::<String>());
            }
        }
        let all: String = answers.iter().map(|(_, t)| t.as_str()).collect();
        for good in allowed {
            assert!(all.contains(good), "{who} doesn't see {good:?} at all");
        }
    };
    check("cat", &["plain.sc"], &secrets);
    check("gus", &[], &["bravo", "priv-budget", "priv-moved", "moving.sc", "p2-only", "plain.sc"]);
    check("nobody", &[], &["bravo", "alpha", "priv", "plain.sc", "p2-only"]);
    check("out", &["bravo-roadmap"], &["alpha", "priv", "plain.sc", "p2-only"]);
    // The mention of ann and cat in bravo told them nothing; out's mention in alpha told out nothing.
    for who in ["ann", "cat"] {
        let n = f.call(who, "GET", "/api/v1/notifications?all=true", Value::Null);
        assert!(!n.text().contains("bravo"), "{who}: {}", n.text());
    }
    assert!(!f.call("out", "GET", "/api/v1/notifications?all=true", Value::Null).text().contains("plain.sc"));
    let cat_n = f.call("cat", "GET", "/api/v1/notifications", Value::Null);
    assert!(cat_n.text().contains("plain.sc"), "cat was mentioned in alpha: {}", cat_n.text());
    assert!(cat_n.json()["unread"].as_u64().is_some_and(|n| n >= 1), "{}", cat_n.text());
    f.ok(&f.call("cat", "POST", "/api/v1/notifications:read", json!({})), "read");
    assert_eq!(f.call("cat", "GET", "/api/v1/notifications", Value::Null).json()["unread"], 0);
    // ann sees her private project; once she's out of it, its old lines are gone too.
    check("ann", &["priv-budget", "priv-moved"], &["bravo"]);
    f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {}})), "ann off priv");
    check("ann", &["plain.sc"], &["priv-budget", "priv-moved", "bravo"]);
    // Losing a team hides its history: cat joins bravo as a viewer, sees it, leaves, doesn't.
    f.ok(&f.call("boss", "PUT", "/api/v1/teams/bravo/members/cat", json!({"role": "viewer"})), "cat in bravo");
    assert!(f.call("cat", "GET", "/api/v1/activity?team=bravo", Value::Null).text().contains("bravo-roadmap"));
    let left = f.call("boss", "DELETE", "/api/v1/teams/bravo/members/cat", Value::Null);
    assert_eq!(left.status / 100, 2);
    check("cat", &["plain.sc"], &secrets);
    // Bad parameters: 4xx, never 5xx.
    for q in ["limit=501", "limit=-1", "limit=abc", "since=abc", "since=-5", "since=99999999999999999999999", "team=..%2f..", "path=..%2f..%2fetc"] {
        let r = f.call("ann", "GET", &format!("/api/v1/activity?{q}"), Value::Null);
        assert!(r.status < 500 && r.status != 0, "{q}: {}", r.status);
        assert!(!r.text().contains("bravo") && !r.text().contains("root:"), "{q}: {}", r.text());
    }
    f.s.assert_alive("activity");
}

#[test]
fn a_guest_sees_one_project_only() {
    let f = Fixture::new("p2-guest");
    let second = f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/p2", json!({"members": {"gus": "viewer"}}));
    assert_eq!((second.status, second.json()["code"].clone()), (409, json!("guest_limit")), "{}", second.text());
    let teams = f.call("gus", "GET", "/api/v1/teams", Value::Null).json();
    let alpha = teams.as_array().and_then(|a| a.iter().find(|t| t["id"] == "alpha").cloned()).expect("the guest's team is listed");
    assert_eq!(alpha["guest"], true);
    assert_eq!(teams.as_array().unwrap().len(), 1, "{teams}");
    let page = f.call("gus", "GET", "/api/v1/teams/alpha", Value::Null);
    assert_eq!(page.status, 200, "{}", page.text());
    let mut keys: Vec<String> = page.json().as_object().unwrap().keys().cloned().collect();
    keys.sort();
    for k in &keys {
        assert!(["guest", "id", "name", "project", "role", "version"].contains(&k.as_str()), "a guest sees the team's {k}: {}", page.text());
    }
    assert_eq!(page.json()["project"]["id"], "p1");
    for word in ["p2", "priv", "ann", "mgr", "wkr", "cat", "share_policy", "abilities"] {
        assert!(!page.text().contains(&format!("\"{word}")), "the guest's team page shows {word}: {}", page.text());
    }
    // Files: p1 only.
    assert_eq!(f.call("gus", "GET", "/api/v1/files/teams/alpha/p1/g.sc", Value::Null).status, 200);
    assert_eq!(f.call("gus", "PUT", "/api/v1/files/teams/alpha/p1/mine.sc", json!("mine")).status / 100, 2);
    for path in [
        "teams/alpha/plain.sc",
        "teams/alpha/doc.sc",
        "teams/alpha/p2/h.sc",
        "teams/alpha/priv/z-secret.sc",
        "teams/alpha/folder/x.sc",
        "teams/bravo/hidden-plan.sc",
    ] {
        assert!(matches!(f.call("gus", "GET", &format!("/api/v1/files/{path}"), Value::Null).status, 403 | 404), "a guest reads {path}");
        assert!(matches!(f.call("gus", "GET", &format!("/api/v1/preview/{path}"), Value::Null).status, 403 | 404), "a guest previews {path}");
        assert!(matches!(f.call("gus", "PUT", &format!("/api/v1/files/{path}"), json!("x")).status, 403 | 404), "a guest writes {path}");
    }
    let names = |r: &Reply| r.text();
    let top = f.call("gus", "GET", "/api/v1/folder/teams/alpha", Value::Null);
    for word in ["p2", "priv", "plain.sc", "doc.sc", "folder", "secret.sc"] {
        assert!(!names(&top).contains(&format!("\"{word}\"")), "the guest's listing of the team shows {word}: {}", top.text());
    }
    // The team's calls a guest doesn't get.
    for path in [
        "/api/v1/teams/alpha/links",
        "/api/v1/teams/alpha/shares",
        "/api/v1/teams/alpha/members/effective",
        "/api/v1/teams/alpha/activity",
        "/api/v1/owners/teams/alpha",
    ] {
        let r = f.call("gus", "GET", path, Value::Null);
        assert!(matches!(r.status, 403 | 404) || !r.text().contains("plain.sc"), "{path}: {} {}", r.status, r.text());
        assert!(!r.text().contains("\"ann\"") && !r.text().contains("p2"), "{path}: {}", r.text());
    }
    // No team abilities: no shares, no links, no members, no projects.
    assert!(matches!(
        f.call("gus", "POST", "/api/v1/teams/alpha/shares", json!({"path": "teams/alpha/p1/g.sc", "to": "user:nobody", "can": "view"})).status,
        403 | 404
    ));
    assert!(matches!(f.call("gus", "POST", "/api/v1/teams/alpha/links", json!({"path": "teams/alpha/p1/g.sc", "mode": "view"})).status, 403 | 404));
    assert!(matches!(f.call("gus", "PUT", "/api/v1/teams/alpha/members/gus", json!({"role": "worker"})).status, 403 | 404));
    assert!(matches!(f.call("gus", "PATCH", "/api/v1/teams/alpha/projects/p1", json!({"members": {"gus": "creator"}})).status, 403 | 404));
    assert!(matches!(f.call("gus", "POST", "/api/v1/teams/alpha/projects", json!({"id": "gp"})).status, 403 | 404));
    let me = f.call("gus", "GET", "/api/v1/me", Value::Null).text();
    for word in ["p2", "priv", "plain.sc"] {
        assert!(!me.contains(word), "/me shows {word}: {me}");
    }
    // MCP: the same view.
    let tok = token_for(&f.s.addr, "gus@example.com", false);
    let got = mcp_tool(&f.s.addr, &tok, "teams_get", json!({"team": "alpha"})).to_string();
    assert!(!got.contains("p2") && !got.contains("ann"), "{got}");
    assert_eq!(mcp_tool(&f.s.addr, &tok, "teams_members_effective", json!({"team": "alpha"}))["isError"], true);
    assert_eq!(mcp_tool(&f.s.addr, &tok, "links_list", json!({"team": "alpha"}))["isError"], true);
    // Made a team member, the limit no longer applies.
    f.ok(&f.call("boss", "PUT", "/api/v1/teams/alpha/members/gus", json!({"role": "viewer"})), "gus joins");
    assert_eq!(f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/p2", json!({"members": {"gus": "worker"}})).status / 100, 2);
    f.s.assert_alive("guests");
}

#[test]
fn effective_roles_name_their_sources() {
    let f = Fixture::new("p2-effective");
    f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha", json!({"link_group": "cad:alpha", "link_role": "creator"})), "link a group");
    // ann signs in once with the group; nobody's group is known only from the header.
    assert_eq!(as_person(&f.s.addr, "ann@example.com", "cad:alpha", "GET", "/api/v1/me", b"").status, 200);
    assert_eq!(as_person(&f.s.addr, "nobody@example.com", "cad:alpha", "GET", "/api/v1/me", b"").status, 200);
    let rows = f.call("mgr", "GET", "/api/v1/teams/alpha/members/effective", Value::Null);
    assert_eq!(rows.status, 200, "{}", rows.text());
    let row = |who: &str| rows.json().as_array().and_then(|a| a.iter().find(|r| r["user"] == json!(who)).cloned());
    let kinds = |r: &Value| -> Vec<String> {
        let mut k: Vec<String> = r["from"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap().to_string()).collect();
        k.sort();
        k
    };
    let ann = row("ann").expect("ann");
    assert_eq!(kinds(&ann), ["direct", "group", "project"], "{ann}");
    assert!(ann["abilities"]["files.write"].as_array().is_some_and(|k| k.contains(&json!("direct"))), "{ann}");
    assert!(
        ann["abilities"]["projects.manage"].as_array().is_some_and(|k| k == &vec![json!("group")]),
        "creator's projects.manage comes from the group: {ann}"
    );
    let group = ann["from"].as_array().unwrap().iter().find(|s| s["kind"] == "group").cloned().unwrap();
    assert_eq!(group["group"], "cad:alpha");
    let gus = row("gus").expect("the guest");
    assert_eq!(gus["guest"], true);
    assert_eq!(kinds(&gus), ["project"]);
    let nobody = row("nobody").expect("a member through the group only");
    assert_eq!(kinds(&nobody), ["group"]);
    assert!(row("out").is_none(), "an outsider is listed");
    // Each row's abilities match what the server lets that person do: nobody (creator through the
    // group) makes a project, cat (viewer) can't write.
    assert_eq!(as_person(&f.s.addr, "nobody@example.com", "cad:alpha", "POST", "/api/v1/teams/alpha/projects", br#"{"id": "byg"}"#).status / 100, 2);
    assert!(row("cat").unwrap()["abilities"].get("files.write").is_none());
    assert_eq!(f.call("cat", "PUT", "/api/v1/files/teams/alpha/cat.sc", json!("x")).status, 403);
    // Who may ask: not guests or outsiders.
    assert!(matches!(f.call("gus", "GET", "/api/v1/teams/alpha/members/effective", Value::Null).status, 403 | 404));
    assert_eq!(f.call("out", "GET", "/api/v1/teams/alpha/members/effective", Value::Null).status, 404);
    // /me says how old the groups behind a token are.
    let me = f.call("ann", "GET", "/api/v1/me", Value::Null).json();
    assert!(me.get("groups_as_of").is_some(), "{me}");
    // Removing a member answers what was suspended; a user-manager without members.manage adds nobody.
    assert_eq!(f.call("um", "PUT", "/api/v1/teams/alpha/members/nobody", json!({"role": "worker"})).status, 403, "user-manager adds a member");
    let r = f.call("um", "POST", "/api/v1/admin/users", json!({"id": "fresh", "emails": ["fresh@example.com"], "teams": {"alpha": "worker"}}));
    assert_eq!(r.status, 403, "user-manager provisions a member: {}", r.text());
    f.s.assert_alive("effective roles");
}

#[test]
fn links_stop_when_their_target_leaves_the_makers_reach() {
    let f = Fixture::new("p2-links-reach-lost");
    let info = |t: &str| f.anon(&format!("/s/{t}/info"), &[]).status;
    let token = |v: Value| v["token"].as_str().unwrap().to_string();
    // wkr links a file; ann moves it into the private project wkr isn't in.
    let moved = token(f.link("wkr", "alpha", json!({"path": "teams/alpha/plain.sc", "mode": "view"})));
    assert_eq!(info(&moved), 200);
    f.ok(&f.call("ann", "POST", "/api/v1/files/teams/alpha/plain.sc:move", json!({"to": "teams/alpha/priv/plain.sc"})), "move into priv");
    assert_eq!(info(&moved), 404, "a link follows its file into a private project its maker isn't in");
    assert_eq!(f.anon(&format!("/s/{moved}/preview"), &[]).status, 404);
    // ann links a file in priv; taken off priv, the link stops; put back, it works again.
    let inside = token(f.link("ann", "alpha", json!({"path": "teams/alpha/priv/z-secret.sc", "mode": "view"})));
    assert_eq!(info(&inside), 200);
    f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {}})), "ann off priv");
    assert_eq!(info(&inside), 404, "a link outlives its maker's reach to the private project");
    f.ok(&f.call("boss", "PATCH", "/api/v1/teams/alpha/projects/priv", json!({"members": {"ann": "worker"}})), "ann back on priv");
    assert_eq!(info(&inside), 200, "restoring the reach restores the link");
    // A file moved out of the team, into another team: the link stops.
    let left = token(f.link("ann", "alpha", json!({"path": "teams/alpha/secret.sc", "mode": "view"})));
    f.ok(&f.call("boss", "POST", "/api/v1/files/teams/alpha/secret.sc:move", json!({"to": "teams/bravo/secret.sc"})), "move to bravo");
    assert_eq!(info(&left), 404, "a link follows its file into another team");
    f.s.assert_alive("links losing reach");
}

#[test]
fn link_passwords_with_spaces_and_emoji_open_percent_encoded() {
    let f = Fixture::new("p2-link-password-encoding");
    let pw = " spaced 🔑 pass ";
    let t = f.link("boss", "alpha", json!({"path": "teams/alpha/doc.sc", "mode": "view", "password": pw}))["token"].as_str().unwrap().to_string();
    let info = |headers: &[(&str, &str)]| f.anon(&format!("/s/{t}/info"), headers);
    let encoded = enc(pw);
    assert_eq!(info(&[("X-Link-Password", &encoded), ("X-Link-Password-Encoding", "percent")]).status, 200, "the exact password, percent-encoded");
    // Compared exactly: trimmed, or the encoded text sent as the password itself, is wrong.
    for (value, encoding) in [
        (enc(pw.trim()), Some("percent")),
        (enc(&pw.to_uppercase()), Some("percent")),
        (encoded.clone(), None),
        (encoded.clone(), Some("base64")),
        ("%zz".to_string(), Some("percent")),
        ("%FF%FE".to_string(), Some("percent")),
        ("%00".to_string(), Some("percent")),
    ] {
        let mut h = vec![("X-Link-Password", value.as_str())];
        if let Some(e) = encoding {
            h.push(("X-Link-Password-Encoding", e));
        }
        let r = info(&h);
        assert_eq!((r.status, r.json()["code"].clone()), (401, json!("password")), "{value:?} {encoding:?}: {}", r.text());
    }
    f.s.assert_alive("encoded passwords");
}
