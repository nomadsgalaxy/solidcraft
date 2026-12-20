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
    let device = f.tokens.create_device(&ann, "laptop").unwrap();
    let (in_check, checking) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let (disabled, disable_ended) = mpsc::channel();
    let refresher = {
        let (f, done) = (f.clone(), done.clone());
        std::thread::spawn(move || {
            let answer = f.tokens.refresh(&device.refresh, |user| {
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
