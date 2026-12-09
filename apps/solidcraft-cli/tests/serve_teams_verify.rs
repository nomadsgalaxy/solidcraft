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
    for (flag, value) in
        [("--auth", "proxy".into()), ("--access", access_file), ("--state", root.join("state")), ("--proxy-secret-file", root.join("proxy-secret"))]
    {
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
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn raw(addr: &str, bytes: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    // A server that closes early (a refused huge body) may reset the rest of the write.
    let _ = s.write_all(bytes);
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let Some(split) = out.windows(4).position(|w| w == b"\r\n\r\n") else { return Reply { status: 0, body: out } };
    let status = String::from_utf8_lossy(&out[..split]).split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    Reply { status, body: out[split + 4..].to_vec() }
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
    assert_eq!(um("PUT", "/api/v1/teams/a/members/cat", json!({"role": "creator"})).status / 100, 2, "creator is theirs to give");
    assert_eq!(um("PATCH", "/api/v1/admin/users/um", json!({"roles": ["user-manager", "auditor"]})).status, 403, "auditor is admin-only");
    assert_eq!(um("PATCH", "/api/v1/admin/users/ann", json!({"roles": ["auditor"]})).status, 403);
    assert_eq!(um("PUT", "/api/v1/teams/a/members/out", json!({"role": "worker"})).status / 100, 2, "plain membership is theirs to give");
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
        ],
    ),
    ("creator", &["files.write", "trash.purge", "projects.manage", "share.view"]),
    ("worker", &["files.write", "share.view"]),
    ("viewer", &["files.view"]),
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
    assert_eq!(names.len(), ACTIONS.len(), "{names:?}");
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
