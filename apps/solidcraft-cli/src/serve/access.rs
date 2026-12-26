//! Who may read and write what in the data folder, with several people (`--auth proxy`,
//! docs/server-edition.md "Several people"). The access file (`--access FILE`, TOML, kept outside
//! the data folder so nobody changes their own access by saving a file) grants folders to people
//! and groups; each person also writes their own `users/<id>/`. Admins write everything. A
//! `group:NAME` is a group in `[groups]`, or one the sign-in provider puts the person in (its
//! `groups` claim, which the proxy passes on: a Gitea team is `group:org:team`). A `[users.ID]`
//! with several `emails` makes them one person, `users/ID/`, named `user:ID` or by any of them;
//! an email listed nowhere is its own person, `users/<email>/`. Admin is given to people by name:
//! a group or `*` in `admins` makes no one an admin.
//!
//! ```toml
//! admins = ["user:alice"]
//!
//! [users.alice]
//! name = "Alice"
//! emails = ["alice@example.com", "alice@example.cz"]
//!
//! [groups]
//! library-editors = ["user:alice", "ann@example.com"]
//!
//! [[grant]]
//! path = "library"
//! who = ["*"]
//! can = "read"
//!
//! [[grant]]
//! path = "library"
//! who = ["group:library-editors"]
//! can = "write"
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use solidcraft_engine::io::vfs::PathScope;

/// The folder every person's own folder is made in.
pub const USERS: &str = "users";
/// The largest access file read.
const MAX_FILE: usize = 1 << 20;
/// At most this many grants, groups and names in each list.
const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Can {
    Read,
    Write,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    path: String,
    who: Vec<String>,
    can: Can,
}

/// One person with several sign-in emails.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct User {
    #[serde(default)]
    name: Option<String>,
    emails: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    #[serde(default)]
    admins: Vec<String>,
    #[serde(default)]
    users: HashMap<String, User>,
    /// Each listed email (lower case) to its user's id.
    #[serde(skip)]
    by_email: HashMap<String, String>,
    #[serde(default)]
    groups: HashMap<String, Vec<String>>,
    #[serde(default, rename = "grant")]
    grants: Vec<Grant>,
}

/// What one person may reach, as folders relative to the data folder (`""`: all of it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reach {
    pub write: Vec<String>,
    pub read: Vec<String>,
    /// Folders and files seen through listings and previews only, never read (Teams' viewers).
    pub view: Vec<String>,
    /// Folders out of reach inside the others (private projects), unless listed inside them.
    pub deny: Vec<String>,
    pub admin: bool,
    /// Their own folder.
    pub home: String,
}

impl Access {
    /// Each `[users.ID]`: its id, name and emails (for the Teams import).
    pub fn users(&self) -> impl Iterator<Item = (&str, Option<&str>, &[String])> {
        self.users.iter().map(|(id, u)| (id.as_str(), u.name.as_deref(), u.emails.as_slice()))
    }
    /// The `[groups]`, their members as ids or emails.
    pub fn groups(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.groups.iter().map(|(g, m)| (g.as_str(), m.as_slice()))
    }
    /// `admins`: ids, emails, `group:NAME` or `*`.
    pub fn admins(&self) -> &[String] {
        &self.admins
    }
    /// The `admins` entries that give no one admin: groups and `*`.
    pub fn group_admins(&self) -> impl Iterator<Item = &str> {
        self.admins.iter().map(String::as_str).filter(|a| *a == "*" || a.starts_with("group:"))
    }
    /// The grants: path, who, can.
    pub fn grants(&self) -> impl Iterator<Item = (&str, &[String], Can)> {
        self.grants.iter().map(|g| (g.path.as_str(), g.who.as_slice(), g.can))
    }

    /// The access file at `path`, checked.
    pub fn load(path: &str) -> Result<Access, String> {
        let bytes = solidcraft_engine::io::vfs::read(path, MAX_FILE).map_err(|e| format!("--access {path}: {e}"))?;
        let text = String::from_utf8(bytes).map_err(|_| format!("--access {path}: not UTF-8 text"))?;
        Access::parse(&text).map_err(|e| format!("--access {path}: {e}"))
    }

    pub fn parse(text: &str) -> Result<Access, String> {
        let mut access: Access = toml::from_str(text).map_err(|e| e.to_string())?;
        if access.grants.len() > MAX_ENTRIES
            || access.groups.len() > MAX_ENTRIES
            || access.admins.len() > MAX_ENTRIES
            || access.users.len() > MAX_ENTRIES
        {
            return Err(format!("at most {MAX_ENTRIES} admins, users, groups and grants"));
        }
        let mut users = HashMap::new();
        for (raw, user) in std::mem::take(&mut access.users) {
            // No `@`: an id never lands on the folder of an email listed nowhere.
            let id = user_id(&raw)
                .filter(|id| !id.contains('@') && id != "owner" && id != "admin")
                .ok_or_else(|| format!("user `{raw}`: an id is one folder name without `@` (and not `owner` or `admin`)"))?;
            if user.emails.is_empty() || user.emails.len() > MAX_ENTRIES {
                return Err(format!("user `{id}`: `emails` lists none"));
            }
            if user.name.as_ref().is_some_and(|n| n.chars().count() > 256 || n.chars().any(char::is_control)) {
                return Err(format!("user `{id}`: `name` is at most 256 visible characters"));
            }
            for email in &user.emails {
                let email = user_id(email).ok_or_else(|| format!("user `{id}`: `{email}` is not an email"))?;
                if let Some(other) = access.by_email.insert(email.clone(), id.clone()) {
                    return Err(format!("`{email}` is listed under user `{other}` and user `{id}`"));
                }
            }
            if users.insert(id.clone(), user).is_some() {
                return Err(format!("user `{id}` is listed twice"));
            }
        }
        access.users = users;
        let person = |a: &Access, raw: &str| match raw.trim().strip_prefix("user:") {
            Some(id) => user_id(id).filter(|id| a.users.contains_key(id)),
            None => user_id(raw).map(|e| a.resolve(&e)),
        };
        let who = |a: &Access, raw: &str| match raw.trim() {
            "*" => Some("*".to_string()),
            raw => match raw.strip_prefix("group:") {
                Some(g) => group_name(g).map(|g| format!("group:{g}")),
                None => person(a, raw),
            },
        };
        let mut groups = std::mem::take(&mut access.groups);
        for name in groups.values_mut().flatten() {
            *name = person(&access, name).ok_or_else(|| format!("`{name}` is not a user name or a `user:ID` listed in [users]"))?;
        }
        access.groups = groups;
        let mut admins = std::mem::take(&mut access.admins);
        for name in &mut admins {
            *name = who(&access, name).ok_or_else(|| format!("admin `{name}` is not a user name, a listed `user:ID` or `group:NAME`"))?;
        }
        access.admins = admins;
        let mut grants = std::mem::take(&mut access.grants);
        for g in &mut grants {
            g.path = g.path.trim_matches('/').to_string();
            super::files::check_folder(&g.path).map_err(|e| format!("grant path `{}`: {}", g.path, e.message))?;
            if g.who.is_empty() || g.who.len() > MAX_ENTRIES {
                return Err(format!("grant `{}`: `who` names nobody", g.path));
            }
            for w in &mut g.who {
                *w = who(&access, w)
                    .ok_or_else(|| format!("grant `{}`: `{w}` is not `*`, a user name, a listed `user:ID` or `group:NAME`", g.path))?;
            }
        }
        access.grants = grants;
        Ok(access)
    }

    /// The person a sign-in `email` (a checked [`user_id`]) is: the id of the `[users.ID]` that
    /// lists it, or the email itself.
    pub fn resolve(&self, email: &str) -> String {
        self.by_email.get(email).cloned().unwrap_or_else(|| email.to_string())
    }

    /// The display name of user `id`, if the access file gives one.
    pub fn name(&self, id: &str) -> Option<&str> {
        self.users.get(id)?.name.as_deref()
    }

    /// What `id` (a checked [`user_id`]) may reach, in the sign-in provider's `groups` (lower case).
    pub fn reach(&self, id: &str, groups: &[String]) -> Reach {
        let home = format!("{USERS}/{id}");
        let named = |w: &String| {
            w == "*"
                || w == id
                || w.strip_prefix("group:")
                    .is_some_and(|g| groups.iter().any(|mine| mine == g) || self.groups.get(g).is_some_and(|members| members.iter().any(|m| m == id)))
        };
        // A server role comes from the person's own name, never a group (see `group_admins`).
        if self.admins.iter().any(|a| a == id) {
            return Reach { write: vec![String::new()], admin: true, home, ..Reach::default() };
        }
        let mut reach = Reach { write: vec![home.clone()], home, ..Reach::default() };
        for g in self.grants.iter().filter(|g| g.who.iter().any(named)) {
            let list = if g.can == Can::Write { &mut reach.write } else { &mut reach.read };
            if !list.contains(&g.path) {
                list.push(g.path.clone());
            }
        }
        // A folder written is read too; listed once, as written.
        let write = reach.write.clone();
        reach.read.retain(|r| !write.contains(r));
        reach
    }
}

/// A group name from the access file or the sign-in provider: lower case, visible characters, no
/// commas (the proxy's header lists groups with commas).
pub fn group_name(raw: &str) -> Option<String> {
    let g = raw.trim().to_lowercase();
    (!g.is_empty() && g.len() <= 256 && !g.contains(',') && !g.chars().any(|c| c.is_control() || c.is_whitespace())).then_some(g)
}

/// A person's name from the proxy or the access file as the id their folder is named by: trimmed,
/// lower case, one folder name the path rules accept (no `/`, `\`, `:`, no leading dot).
pub fn user_id(raw: &str) -> Option<String> {
    let id = raw.trim().to_lowercase();
    (!id.is_empty() && id.len() <= 254 && !id.contains('/') && super::files::check_folder(&id).is_ok()).then_some(id)
}

impl Reach {
    /// The scopes for this person: the file API's (their folders only) and an MCP session's
    /// (also the session's scratch folder). Their own folder is made first; a granted folder that
    /// doesn't exist is left out until it does.
    pub fn scopes(&self, root: &Path) -> (PathScope, PathScope) {
        if !self.admin {
            let _ = std::fs::create_dir_all(root.join(USERS));
            let _ = std::fs::create_dir(root.join(&self.home));
        }
        let abs = |list: &[String]| list.iter().map(|r| if r.is_empty() { root.to_path_buf() } else { root.join(r) }).collect::<Vec<PathBuf>>();
        let (write, read, deny) = (shown(root, abs(&self.write)), shown(root, abs(&self.read)), abs(&self.deny));
        let http = PathScope::new(write.clone()).with_read_only(read.clone()).with_denied(deny.clone()).without_hidden();
        let mcp = solidcraft_mcp::agent_scope_with(None, write).with_read_only(read).with_denied(deny).without_hidden();
        (http, mcp)
    }

    /// The scope folder listings and previews use: the file API's, with the `view` folders read too.
    pub fn list_scope(&self, root: &Path, http: &PathScope) -> PathScope {
        let abs = |list: &[String]| list.iter().map(|r| if r.is_empty() { root.to_path_buf() } else { root.join(r) }).collect::<Vec<PathBuf>>();
        http.clone().with_read_only(shown(root, abs(&self.view)))
    }
}

/// `folders` without those that lead, through a link, to something hidden in `root` or outside it:
/// a scope takes each folder it names for what the link leads to.
fn shown(root: &Path, mut folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let whole = PathScope::new([root.to_path_buf()]).without_hidden();
    folders.retain(|f| whole.check_new(&f.to_string_lossy()).is_ok());
    folders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_follow_names_groups_and_everyone() {
        let access = Access::parse(
            r#"
admins = ["Boss@Example.com"]
[groups]
editors = ["ed@example.com"]
[[grant]]
path = "library/"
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
[[grant]]
path = "projects/shop"
who = ["group:SOP:Shop"]
can = "write"
"#,
        )
        .unwrap();
        // A team from the sign-in provider's groups claim.
        let shop = access.reach("zoe@example.com", &["sop:shop".to_string()]);
        assert_eq!(shop.write, ["users/zoe@example.com", "projects/shop"]);
        assert_eq!(shop.read, ["library"]);
        // A group gives no one admin, from the provider or the file; a name does.
        let admins =
            Access::parse("admins = [\"group:cad:admins\", \"group:local\", \"*\", \"boss@example.com\"]\n[groups]\nlocal = [\"x@example.com\"]")
                .unwrap();
        assert!(!admins.reach("x@example.com", &["cad:admins".to_string()]).admin);
        assert!(admins.reach("boss@example.com", &[]).admin);
        assert_eq!(admins.group_admins().collect::<Vec<_>>(), ["group:cad:admins", "group:local", "*"]);
        let ann = access.reach("ann@example.com", &[]);
        assert_eq!(ann.write, ["users/ann@example.com", "projects/case"]);
        assert_eq!(ann.read, ["library"]);
        assert!(!ann.admin);
        let ed = access.reach("ed@example.com", &[]);
        assert_eq!(ed.write, ["users/ed@example.com", "library"]);
        assert!(ed.read.is_empty(), "written, so not listed again as read");
        let boss = access.reach("boss@example.com", &[]);
        assert!(boss.admin && boss.write == [""]);
        let nobody = Access::default().reach("x@example.com", &[]);
        assert_eq!((nobody.write, nobody.read), (vec!["users/x@example.com".to_string()], vec![]));
    }

    #[test]
    fn several_emails_are_one_person() {
        let access = Access::parse(
            r#"
admins = ["user:alice"]
[users.carol]
name = "Carol"
emails = ["carol@example.org", "Carol@Example.com"]
[users.alice]
emails = ["alice@example.net"]
[groups]
shop = ["user:carol"]
[[grant]]
path = "projects/shop"
who = ["group:shop"]
can = "write"
[[grant]]
path = "library"
who = ["carol@example.org"]
can = "read"
"#,
        )
        .unwrap();
        // Any alias, in any case, is the same person with the same folders.
        assert_eq!(access.resolve("carol@example.com"), "carol");
        assert_eq!(access.resolve(&user_id("CAROL@Example.org").unwrap()), "carol");
        let carol = access.reach(&access.resolve("carol@example.com"), &[]);
        assert_eq!(carol.write, ["users/carol", "projects/shop"], "a group naming user:carol");
        assert_eq!(carol.read, ["library"], "a grant naming one alias reaches the person");
        assert_eq!(access.reach(&access.resolve("carol@example.org"), &[]), carol);
        assert_eq!(access.name("carol"), Some("Carol"));
        assert!(access.reach(&access.resolve("alice@example.net"), &[]).admin);
        // An email listed nowhere is its own person, as before.
        assert_eq!(access.resolve("ann@example.com"), "ann@example.com");
        assert_eq!(access.reach("ann@example.com", &[]).home, "users/ann@example.com");
    }

    #[test]
    fn a_bad_access_file_is_refused() {
        for (bad, why) in [
            ("[[grant]]\npath = \"../x\"\nwho = [\"*\"]\ncan = \"read\"", "a path out of the folder"),
            ("[[grant]]\npath = \".git\"\nwho = [\"*\"]\ncan = \"read\"", "a hidden folder"),
            ("[[grant]]\npath = \"lib\"\nwho = [\"group:a,b\"]\ncan = \"read\"", "a group name with a comma"),
            ("[[grant]]\npath = \"lib\"\nwho = []\ncan = \"read\"", "nobody"),
            ("[[grant]]\npath = \"lib\"\nwho = [\"*\"]\ncan = \"delete\"", "an unknown ability"),
            ("admins = [\"a/b\"]", "a user name with a slash"),
            ("owners = []", "an unknown key"),
            ("[users.a]\nemails = [\"x@e.com\"]\n[users.b]\nemails = [\"X@E.com\"]", "one email under two users"),
            ("[users.\"a@e.com\"]\nemails = [\"x@e.com\"]", "an id that looks like an email"),
            ("[users.admin]\nemails = [\"x@e.com\"]", "a reserved id"),
            ("[users.a]\nemails = []", "a user with no email"),
            ("[users.a]\nemail = [\"x@e.com\"]", "an unknown user key"),
            ("admins = [\"user:nobody\"]", "a user:ID not listed"),
        ] {
            assert!(Access::parse(bad).is_err(), "{why}");
        }
    }

    /// Hidden names stay out of everyone's reach, an admin's included, and so does a granted folder
    /// that is a link to a hidden one or out of the data folder.
    #[cfg(unix)]
    #[test]
    fn hidden_folders_are_in_nobodys_reach() {
        let dir = std::env::temp_dir().join(format!("solidcraft-access-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["data/.git", "data/library", "out"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let root = std::fs::canonicalize(dir.join("data")).unwrap();
        std::os::unix::fs::symlink(root.join(".git"), root.join("shown")).unwrap();
        std::os::unix::fs::symlink(dir.join("out"), root.join("away")).unwrap();
        let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let admin = Reach { write: vec![String::new()], admin: true, ..Reach::default() };
        let list = ["library", "shown", "away"].map(str::to_string).to_vec();
        let writer = Reach { write: list.clone(), home: "users/w".into(), ..Reach::default() };
        let reader = Reach { read: list.clone(), home: "users/r".into(), ..Reach::default() };
        for reach in [&admin, &writer] {
            let (http, mcp) = reach.scopes(&root);
            for scope in [http, mcp] {
                assert!(scope.check_new(&at("library/a.sc")).is_ok());
                for bad in [".git/a.sc", "shown/a.sc", "away/a.sc"] {
                    assert!(scope.check_new(&at(bad)).is_err(), "{bad}");
                }
            }
        }
        for f in [".git/a.sc", "library/a.sc", "../out/a.sc"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let viewer = Reach { view: list, home: "users/v".into(), ..Reach::default() };
        for reach in [&reader, &viewer] {
            let (http, _) = reach.scopes(&root);
            let scope = reach.list_scope(&root, &http);
            assert!(scope.check_read(&at("library/a.sc")).is_ok());
            assert!(scope.check_read(&at("shown/a.sc")).is_err() && scope.check_read(&at("away/a.sc")).is_err());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_ids_are_one_safe_folder_name() {
        assert_eq!(user_id(" Ann@Example.COM ").as_deref(), Some("ann@example.com"));
        for bad in ["", ".hidden", "a/b", "a\\b", "c:x", "..", "x\u{7}"] {
            assert_eq!(user_id(bad), None, "{bad:?}");
        }
    }
}
