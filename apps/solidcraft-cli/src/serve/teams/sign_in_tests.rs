//! Sign-in and account safety, against a real directory and token table: the lock order between
//! a device refresh and Disable, and who may change whose account.

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::serve::auth::{Identity, Source, Tokens};
use crate::serve::files::Store;
use crate::serve::mcp::{SessionConfig, Sessions};

struct Fixture {
    dir: PathBuf,
    teams: Teams,
    tokens: Tokens,
    sessions: Sessions,
    store: Store,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("solidcraft-teams-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let store = Store::new(&dir.join("data")).unwrap();
        let sessions = Sessions::new(SessionConfig {
            scope: store.scope().clone(),
            options: Default::default(),
            param_check: Default::default(),
            plugins: false,
            idle: Duration::from_secs(60),
            max_sessions: 4,
            per_user: 4,
            open: None,
        });
        let teams = Teams::open(&dir.join("state"), None).unwrap();
        let tokens = Tokens::open(&dir.join("state")).unwrap();
        Fixture { dir, teams, tokens, sessions, store }
    }

    fn env(&self) -> Env<'_> {
        Env { root: self.store.root(), tokens: &self.tokens, sessions: &self.sessions, store: &self.store }
    }

    /// `id` signed in at the browser (`token`: the server's own token, an admin).
    fn caller(&self, id: &str, token: bool) -> Caller {
        Caller {
            id: id.into(),
            groups: Vec::new(),
            via: if token { "token" } else { "web" },
            token,
            admin_tools: true,
            reach: Reach::default(),
            scope: self.store.scope().clone(),
        }
    }

    fn call(&self, c: &Caller, op: &str, args: Value) -> Result<Value, HttpError> {
        self.teams.call(&self.env(), c, op, &args).map(|(_, v)| v)
    }

    fn add(&self, id: &str, roles: &[&str]) {
        let admin = self.caller("admin", true);
        self.call(&admin, "users.create", json!({"id": id, "emails": [format!("{id}@example.org")], "roles": roles})).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A device refreshing while an admin disables its person: the refresh asks the directory whether
/// the person is active, and Disable revokes tokens while holding the directory. Neither may wait
/// on the other for ever, and the device ends signed out.
#[test]
fn a_refresh_and_disable_at_once_never_hang() {
    let f = std::sync::Arc::new(Fixture::new("refresh-disable"));
    f.add("ann", &[]);
    let ann = Identity { id: "ann".into(), email: None, source: Source::Device, groups: Vec::new() };
    let device = f.tokens.create_device(&ann, "laptop", crate::serve::oauth::CLIENT_ID, None).unwrap();
    let (in_check, checking) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let (disabled, disable_ended) = mpsc::channel();
    let refresher = {
        let (f, done) = (f.clone(), done.clone());
        std::thread::spawn(move || {
            let answer = f.tokens.refresh(&device.refresh, crate::serve::oauth::CLIENT_ID, |user, _| {
                // Disable starts while the refresh is asking about the person.
                let _ = in_check.send(());
                // With the token table held here, Disable never ends: go on after a while anyway.
                let _ = disable_ended.recv_timeout(Duration::from_secs(2));
                f.teams.token_user(user).is_ok()
            });
            let _ = done.send(("refresh", answer.is_ok()));
        })
    };
    let disabler = {
        let f = f.clone();
        std::thread::spawn(move || {
            checking.recv().unwrap();
            let answer = f.call(&f.caller("admin", true), "users.disable", json!({"id": "ann"}));
            let _ = disabled.send(());
            let _ = done.send(("disable", answer.is_ok()));
        })
    };
    let mut results = Vec::new();
    for _ in 0..2 {
        results.push(finished.recv_timeout(Duration::from_secs(20)).expect("a refresh and a Disable at once deadlocked"));
    }
    refresher.join().unwrap();
    disabler.join().unwrap();
    results.sort_unstable();
    assert_eq!(results, [("disable", true), ("refresh", false)], "Disable wins and the device is signed out");
    assert_eq!(f.tokens.list("ann")["tokens"].as_array().map(Vec::len), Some(0));
}

/// A user-manager changes only people with no server role: adding an email to an auditor's or
/// another manager's account would let them sign in as that person.
#[test]
fn a_user_manager_cannot_take_over_a_privileged_account() {
    let f = Fixture::new("manager-takeover");
    f.add("mona", &["user-manager"]);
    f.add("aud", &["auditor"]);
    f.add("other", &["user-manager"]);
    f.add("boss", &["admin"]);
    f.add("plain", &[]);
    let mona = f.caller("mona", false);
    for target in ["aud", "other", "boss"] {
        let take = f.call(&mona, "users.update", json!({"id": target, "emails": [format!("{target}@example.org"), "mona@example.net"]}));
        assert_eq!(take.map_err(|e| e.status).err(), Some(403), "a user-manager added an email to `{target}`");
        let off = f.call(&mona, "users.disable", json!({"id": target}));
        assert_eq!(off.map_err(|e| e.status).err(), Some(403), "a user-manager disabled `{target}`");
    }
    f.call(&mona, "users.update", json!({"id": "plain", "emails": ["plain@example.org", "plain@example.net"]})).unwrap();
    let admin = f.caller("admin", true);
    f.call(&admin, "users.update", json!({"id": "aud", "emails": ["aud@example.org", "aud@example.net"]})).unwrap();
}

/// Server roles are given by name only. A directory from before, where a sign-in group made its
/// members admins, opens with that rule ignored and loses it at the next save; nothing can add it
/// back; and the last admin is the last one named, whoever a group once covered.
#[test]
fn sign_in_groups_never_give_a_server_role() {
    let mut f = Fixture::new("group-roles");
    f.add("boss", &["admin"]);
    f.add("gadmin", &[]);
    let state = f.dir.join("state");
    {
        let mut d = f.teams.dir.lock().unwrap();
        d.users.get_mut("gadmin").unwrap().last_groups = vec!["staff:admins".into()];
        let text = toml::to_string(&*d)
            .unwrap()
            .replace("[settings]", "[settings.group_roles]\n\"staff:admins\" = \"admin\"\n\"*\" = \"auditor\"\n\n[settings]");
        std::fs::write(state.join(DIRECTORY), text).unwrap();
    }
    let teams = Teams::open(&state, None).unwrap();
    {
        let d = teams.dir.lock().unwrap();
        assert!(d.roles("gadmin").is_empty(), "a sign-in group made `gadmin` {:?}", d.roles("gadmin"));
        assert_eq!(d.active_admins(), 1);
    }
    f.teams = teams;
    let gadmin = Caller { groups: vec!["staff:admins".into()], ..f.caller("gadmin", false) };
    assert_eq!(f.call(&gadmin, "me", json!({})).unwrap()["roles"], json!([]));
    assert_eq!(f.call(&gadmin, "settings.get", json!({})).map_err(|e| e.status).err(), Some(403));
    let admin = f.caller("admin", true);
    let again = f.call(&admin, "settings.update", json!({"group_roles": {"staff:admins": "admin"}}));
    assert_eq!(again.map_err(|e| e.status).err(), Some(400));
    let last = f.call(&admin, "users.update", json!({"id": "boss", "roles": []}));
    assert_eq!(last.map_err(|e| e.status).err(), Some(409), "boss is the last admin");
    f.call(&admin, "users.update", json!({"id": "gadmin", "name": "G"})).unwrap();
    let saved = std::fs::read_to_string(state.join(DIRECTORY)).unwrap();
    assert!(!saved.contains("group_roles"), "the next save keeps the old rule:\n{saved}");
}

/// A change the audit log can't record doesn't happen, here or on disk: before, Disable answered
/// 500 with the person disabled on disk and still active in the running server.
#[test]
fn a_change_the_audit_log_cannot_record_does_not_happen() {
    let f = Fixture::new("audit-fails");
    f.add("ann", &[]);
    let log = f.dir.join("state").join(audit::FILE);
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    let off = f.call(&f.caller("admin", true), "users.disable", json!({"id": "ann"}));
    assert_eq!(off.map_err(|e| e.status).err(), Some(500));
    assert!(f.teams.token_user("ann").is_ok(), "the running server still has ann active");
    std::fs::remove_dir(&log).unwrap();
    let reopened = Teams::open(&f.dir.join("state"), None).unwrap();
    assert!(reopened.token_user("ann").is_ok(), "and so does the saved directory");
}

/// A new server's first admin: someone signed in gives the code `serve` printed, once, even while
/// they wait for approval (on a new server everyone does); or the operator's token names them.
#[test]
fn the_first_admin_comes_from_a_one_time_code_or_the_operator() {
    let f = Fixture::new("first-admin");
    let root = f.dir.join("data");
    let code = f.teams.first_admin_code().expect("a new server has no admin");
    let claim = |email: &str, code: &str| f.teams.claim_first_admin(code, || f.teams.proxy_person(&root, email, &[])).map_err(|e| e.status);
    assert_eq!(claim("ann@example.org", "not-the-code").err(), Some(403));
    let ann = claim("ann@example.org", &code).unwrap();
    assert!(f.teams.dir.lock().unwrap().roles(&ann).contains(&GlobalRole::Admin));
    assert!(f.teams.token_user(&ann).is_ok(), "ann was waiting for approval and is in now");
    assert_eq!(claim("bob@example.org", &code).err(), Some(403), "the code works once");
    assert!(f.teams.first_admin_code().is_none(), "no code once there's an admin");

    let operator = f.caller("admin", true);
    let made = f.call(&operator, "admins.add", json!({"person": "cy@example.org"})).unwrap();
    let cy = made["id"].as_str().unwrap().to_string();
    assert!(f.teams.dir.lock().unwrap().roles(&cy).contains(&GlobalRole::Admin));
    let by_admin = f.call(&f.caller(&ann, false), "admins.add", json!({"person": "dee@example.org"}));
    assert_eq!(by_admin.map_err(|e| e.status).err(), Some(403), "only the operator's token adds an admin this way");
}

/// A provider sign-in links to an account by itself only through a verified email; otherwise an
/// admin links it, and a user-manager can't (a linked sign-in signs in as that account).
#[test]
fn only_an_admin_links_a_sign_in_by_hand() {
    let f = Fixture::new("link-by-hand");
    f.add("um", &["user-manager"]);
    f.add("ann", &[]);
    let root = f.dir.join("data");
    let login = Login { issuer: "https://id.example.org".into(), sub: "s-ann".into() };
    let code = |r: Result<String, HttpError>| r.map_err(|e| e.code);
    // Her email, but the provider doesn't vouch for it: it waits.
    assert_eq!(code(f.teams.login(&root, &login, Some("ann@example.org"), None, &[])), Err(Some("link_needed")));
    let wanted = json!([{"issuer": "https://id.example.org", "sub": "s-ann"}]);
    let um = f.caller("um", false);
    assert_eq!(f.call(&um, "users.update", json!({"id": "ann", "logins": wanted})).map_err(|e| e.status).err(), Some(403));
    f.call(&f.caller("admin", true), "users.update", json!({"id": "ann", "logins": wanted})).unwrap();
    // Linked: the subject decides, whatever email the provider names now.
    assert_eq!(code(f.teams.login(&root, &login, Some("ann.new@example.org"), None, &["cad".into()])), Ok("ann".into()));
    assert_eq!(f.teams.dir.lock().unwrap().groups_of("ann", now()), ["cad"]);
    // No one has the email, and the provider doesn't vouch for it: no account.
    let other = Login { sub: "s-x".into(), ..login };
    assert_eq!(code(f.teams.login(&root, &other, Some("x@example.org"), Some(false), &[])), Err(Some("email_unverified")));
}
