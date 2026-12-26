//! SolidCraft Teams (docs/teams-api.md, docs/teams-permissions.md): users, teams, roles, shares,
//! the trash and the audit log, on top of `serve --auth proxy`. The directory is kept in
//! `--state/directory.toml`; every change goes through [`Teams::write`], which checks `If-Match`,
//! saves the whole directory (keeping the last 10) and writes one audit line before it answers.
//! REST and MCP both reach the same operations through [`Teams::call`], so a rule lives in one
//! place.

pub mod activity;
pub mod audit;
mod collab;
pub mod comments;
pub mod directory;
mod library;
pub mod links;
mod presence;
mod public;
pub mod resolve;
pub mod trash;
mod versions;
pub use versions::check_note;

pub use collab::dead_end;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};

use super::access::{self, Reach};
use super::http::HttpError;
use directory::{Ability, Directory, GlobalRole, Level, Login, Share, SharePolicy, ShareState, TeamRole, UserState};

const DIRECTORY: &str = "directory.toml";
const OWNERS: &str = "owners.json";
/// Backups of the directory kept (`directory.toml.bak.1` is the newest).
const BACKUPS: usize = 10;
/// The largest directory read.
const MAX_FILE: usize = 16 << 20;
/// The most audit lines one query returns.
const MAX_AUDIT: usize = 5000;
/// Sign-in times are written at most this often (seconds).
const SEEN_EVERY: u64 = 3600;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Who is asking, and how.
pub struct Caller {
    pub id: String,
    pub groups: Vec<String>,
    /// `web` (signed in at the proxy), `api` (a personal token), `mcp` or `token` (the server's).
    pub via: &'static str,
    /// The server's own token: the operator's break-glass, an admin.
    pub token: bool,
    /// May change access: a browser sign-in, the server's token, or a personal token made with
    /// admin tools.
    pub admin_tools: bool,
    pub reach: Reach,
    /// The file API's scope for this person.
    pub scope: solidcraft_engine::io::vfs::PathScope,
}

/// What the rest of `serve` lends an operation.
pub struct Env<'a> {
    pub root: &'a Path,
    pub tokens: &'a super::auth::Tokens,
    pub sessions: &'a super::mcp::Sessions,
    pub store: &'a super::files::Store,
}

pub struct Teams {
    state: PathBuf,
    dir: Mutex<Directory>,
    pub audit: audit::Audit,
    pub trash: trash::Trash,
    owners: Mutex<BTreeMap<String, String>>,
    links: links::Links,
    comments: comments::Comments,
    activity: activity::Activity,
    recent: library::Recent,
    presence: presence::Presence,
    versions: versions::Versions,
    /// The digest of the one-time code that makes the first admin, while there's none.
    first_admin: Mutex<Option<[u8; 32]>>,
}

fn bad(msg: impl Into<String>) -> HttpError {
    HttpError::new(400, msg).with_code("bad_request")
}
fn forbidden(msg: impl Into<String>) -> HttpError {
    HttpError::new(403, msg).with_code("forbidden")
}
fn missing(what: &str, id: &str) -> HttpError {
    HttpError::new(404, format!("no such {what}: {id}"))
}
fn conflict(msg: impl Into<String>) -> HttpError {
    HttpError::new(409, msg).with_code("conflict")
}
fn broken() -> HttpError {
    HttpError::new(500, "the directory lock is broken")
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}
fn need<'a>(args: &'a Value, key: &str) -> Result<&'a str, HttpError> {
    arg(args, key).ok_or_else(|| bad(format!("`{key}` is required")))
}
fn parse<T: serde::de::DeserializeOwned>(v: &Value, what: &str) -> Result<T, HttpError> {
    serde_json::from_value(v.clone()).map_err(|e| bad(format!("{what}: {e}")))
}
fn enum_name<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// One audit line's fields.
fn line(action: &str, target: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("action".into(), json!(action));
    m.insert("target".into(), json!(target));
    m
}

/// What gates an operation (docs/teams-api.md, "Every operation is classified").
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gate {
    /// Anyone signed in; what they get is narrowed by their reach inside.
    Any,
    /// An ability in the team the call names (sharing and team settings stay team-level).
    Team(Ability),
    /// An ability effective at the item the call names (docs/design/permissions.md, gap 3).
    Path(Ability),
    /// A global role (admin, user-manager or auditor), checked inside.
    Global,
}

/// Every operation, what gates it, and whether a personal token needs admin tools for it (it
/// changes or reads who may reach what). An operation not listed is refused: deny unless listed.
const OPS: &[(&str, Gate, bool)] = &[
    ("me", Gate::Any, false),
    ("abilities", Gate::Any, false),
    ("teams.list", Gate::Any, false),
    ("teams.get", Gate::Any, false),
    ("teams.create", Gate::Global, true),
    ("teams.update", Gate::Team(Ability::SettingsManage), true),
    ("teams.delete", Gate::Global, true),
    ("members.set", Gate::Team(Ability::MembersManage), true),
    ("members.remove", Gate::Team(Ability::MembersManage), true),
    ("members.effective", Gate::Any, false),
    ("access", Gate::Any, false),
    ("projects.create", Gate::Team(Ability::ProjectsManage), false),
    ("projects.update", Gate::Team(Ability::ProjectsManage), true),
    ("shares.list", Gate::Any, false),
    ("shares.create", Gate::Team(Ability::ShareView), true),
    ("shares.approve", Gate::Team(Ability::SharesApprove), true),
    ("shares.deny", Gate::Team(Ability::SharesApprove), true),
    ("shares.revoke", Gate::Team(Ability::ShareView), true),
    ("shares.pending", Gate::Any, false),
    ("links.list", Gate::Any, false),
    ("links.create", Gate::Team(Ability::LinksCreate), true),
    ("links.approve", Gate::Team(Ability::SharesApprove), true),
    ("links.deny", Gate::Team(Ability::SharesApprove), true),
    ("links.revoke", Gate::Team(Ability::LinksCreate), true),
    ("team.activity", Gate::Any, false),
    ("activity", Gate::Any, false),
    ("notifications", Gate::Any, false),
    ("notifications.read", Gate::Any, false),
    ("comments.list", Gate::Any, false),
    ("comments.add", Gate::Path(Ability::CommentsWrite), false),
    ("comments.update", Gate::Path(Ability::CommentsWrite), false),
    ("comments.resolve", Gate::Path(Ability::CommentsWrite), false),
    ("comments.delete", Gate::Path(Ability::CommentsWrite), false),
    ("files.move", Gate::Team(Ability::FilesWrite), false),
    ("folder.delete", Gate::Team(Ability::FilesWrite), false),
    ("trash.list", Gate::Any, false),
    ("trash.restore", Gate::Team(Ability::FilesWrite), false),
    ("trash.purge", Gate::Path(Ability::TrashPurge), false),
    ("preview", Gate::Any, false),
    ("item", Gate::Any, false),
    ("owners.get", Gate::Any, false),
    ("owners.set", Gate::Path(Ability::OwnerTransfer), true),
    ("users.list", Gate::Global, true),
    ("users.get", Gate::Global, true),
    ("users.create", Gate::Global, true),
    ("users.update", Gate::Global, true),
    ("users.approve", Gate::Global, true),
    ("users.reject", Gate::Global, true),
    ("users.disable", Gate::Global, true),
    ("users.enable", Gate::Global, true),
    ("users.delete", Gate::Global, true),
    ("tokens.list", Gate::Global, true),
    ("tokens.revoke", Gate::Global, true),
    ("sessions.list", Gate::Global, true),
    ("sessions.end", Gate::Global, true),
    ("settings.get", Gate::Global, true),
    ("settings.update", Gate::Global, true),
    ("grants.get", Gate::Global, true),
    ("grants.put", Gate::Global, true),
    ("audit.query", Gate::Global, true),
    ("audit.verify", Gate::Global, true),
    ("admins.add", Gate::Global, true),
    ("storage", Gate::Global, true),
    ("library", Gate::Any, false),
    ("recent.add", Gate::Any, false),
    ("recent.clear", Gate::Any, false),
    ("presence.mark", Gate::Any, false),
    ("attention", Gate::Any, false),
    ("versions.list", Gate::Path(Ability::FilesView), false),
    ("versions.promote", Gate::Path(Ability::FilesWrite), false),
    ("versions.compare", Gate::Path(Ability::FilesRead), false),
    ("compare.status", Gate::Any, false),
    ("compare.cancel", Gate::Any, false),
    ("reservations.reserve", Gate::Path(Ability::FilesWrite), false),
    ("reservations.release", Gate::Any, false),
];

impl Teams {
    /// The directory in `state`, imported from `access` (with its text's digest) the first time.
    pub fn open(state: &Path, access: Option<(&access::Access, String)>) -> Result<Teams, String> {
        std::fs::create_dir_all(state).map_err(|e| format!("--state {}: {e}", state.display()))?;
        let file = state.join(DIRECTORY);
        let audit = audit::Audit::open(state)?;
        let dir = match std::fs::read(&file) {
            Ok(bytes) if bytes.len() <= MAX_FILE => {
                let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", file.display()))?;
                let d = Directory::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?;
                for (g, r) in &d.settings.group_roles {
                    solidcraft_engine::note!(
                        "solidcraft serve: sign-in group `{g}` no longer makes its members {}; give the role to each person by name",
                        enum_name(r)
                    );
                }
                if let Some((_, digest)) = &access
                    && d.settings.imported_access.as_ref().is_some_and(|was| was != digest)
                {
                    solidcraft_engine::note!(
                        "solidcraft serve: the access file changed since it was imported; Teams keeps {} (an admin applies changes there)",
                        file.display()
                    );
                }
                d
            }
            Ok(_) => return Err(format!("{}: too large", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let t = now();
                let mut d = match &access {
                    Some((a, _)) => directory::import(a, t),
                    None => Directory::default(),
                };
                d.settings.imported_access = access.as_ref().map(|(_, digest)| digest.clone());
                d.version = 1;
                d.check()?;
                save(state, &d).map_err(|e| e.message)?;
                let mut l = line("directory.import", "directory");
                l.insert("actor".into(), json!("import"));
                l.insert("via".into(), json!("import"));
                l.insert("after".into(), json!({"users": d.users.keys().collect::<Vec<_>>(), "groups": d.groups.len(), "grants": d.grants.len()}));
                audit.append(l, t)?;
                d
            }
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        let owners = std::fs::read(state.join(OWNERS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Ok(Teams {
            state: state.to_path_buf(),
            dir: Mutex::new(dir),
            audit,
            trash: trash::Trash::open(state)?,
            owners: Mutex::new(owners),
            links: links::Links::open(state)?,
            comments: comments::Comments::open(state)?,
            activity: activity::Activity::open(state),
            recent: library::Recent::open(state),
            presence: presence::Presence::default(),
            versions: versions::Versions::open(state)?,
            first_admin: Mutex::new(None),
        })
    }

    /// The team folders, made if missing (a scope leaves out a folder that isn't there).
    pub fn make_folders(&self, root: &Path) {
        if let Ok(d) = self.dir.lock() {
            for (tid, t) in &d.teams {
                let _ = std::fs::create_dir_all(root.join(directory::TEAMS).join(tid));
                for pid in t.projects.keys() {
                    let _ = std::fs::create_dir_all(root.join(directory::TEAMS).join(tid).join(pid));
                }
            }
        }
    }

    /// The person a proxy sign-in `email` is, made on first sign-in by the sign-up rules; refused
    /// while pending, disabled or deleted.
    /// `root` is the data folder: a folder `users/<email>/` from before Teams becomes their home.
    pub fn sign_in(&self, root: &Path, email: &str, groups: &[String]) -> Result<String, HttpError> {
        let mut d = self.dir.lock().map_err(|_| broken())?;
        let (id, state) = self.enrol(&mut d, root, email, groups, None)?;
        state_ok(state)?;
        Ok(id)
    }

    /// The person `email` is, whatever their state, made on first sign-in by the sign-up rules
    /// (already linked to `login`, when given); an active person's groups are noted.
    fn enrol(&self, d: &mut Directory, root: &Path, email: &str, groups: &[String], login: Option<Login>) -> Result<(String, UserState), HttpError> {
        let t = now();
        if let Some(id) = d.by_email(email).map(str::to_string) {
            let Some(u) = d.users.get_mut(&id) else { return Err(broken()) };
            if u.state != UserState::Active {
                return Ok((id, u.state));
            }
            let changed = u.last_groups != groups || t.saturating_sub(u.last_seen) > SEEN_EVERY;
            u.last_seen = t;
            u.last_groups = groups.to_vec();
            if changed {
                // Each proxy sign-in confirms them; kept as often as `last_seen` is.
                u.groups_checked = t;
                u.groups_unconfirmed_since = None;
                // Not an admin change: no new version, no audit line.
                let _ = save(&self.state, d);
            }
            return Ok((id, UserState::Active));
        }
        let Some(email) = directory::email(email) else {
            return Err(HttpError::new(403, "the proxy named an email this server can't use").with_code("closed"));
        };
        let domain = email.rsplit('@').next().unwrap_or("");
        let accepted = d.settings.signup.auto_accept_domains.iter().any(|a| a.eq_ignore_ascii_case(domain));
        if !accepted && d.settings.signup.mode == directory::SignupMode::Closed {
            return Err(HttpError::new(403, "this server doesn't take new sign-ups; ask an admin to add you").with_code("closed"));
        }
        if d.users.len() >= directory::MAX_ENTRIES {
            return Err(HttpError::new(409, "this server keeps no more users"));
        }
        let id = d.id_for_email(&email);
        let state = if accepted { UserState::Active } else { UserState::Pending };
        let user = directory::User {
            emails: vec![email.clone()],
            state,
            home: if root.join(access::USERS).join(&email).is_dir() {
                format!("{}/{email}", access::USERS)
            } else {
                format!("{}/{id}", access::USERS)
            },
            created: t,
            created_by: "sign-in".into(),
            last_seen: t,
            last_groups: groups.to_vec(),
            groups_checked: t,
            logins: login.iter().cloned().collect(),
            ..directory::User::default()
        };
        let mut next = d.clone();
        next.users.insert(id.clone(), user);
        next.version += 1;
        let mut l = line("user.signup", &id);
        l.insert("actor".into(), json!(id));
        l.insert("via".into(), json!("web"));
        let mut after = json!({"state": enum_name(&state), "email": email});
        if let Some(login) = &login {
            after["login"] = json!(login);
        }
        l.insert("after".into(), after);
        self.keep(d, next, l, t)?;
        Ok((id, state))
    }

    /// The person a provider sign-in is (`--auth oidc`, docs/server-edition.md "Linking sign-ins"):
    /// the user linked to `(issuer, sub)`; else, when the provider vouches for the email and one
    /// active user who has no sign-in at this provider yet has it, that user, linked now; else, when
    /// no one has the email, a new user by the sign-up rules, linked. Anything else waits for an
    /// admin to link it. Someone waiting for approval is let through: their pages say so, and the
    /// first admin claims the role signed in.
    pub fn login(&self, root: &Path, login: &Login, email: Option<&str>, verified: Option<bool>, groups: &[String]) -> Result<String, HttpError> {
        let t = now();
        let mut d = self.dir.lock().map_err(|_| broken())?;
        if let Some(id) = d.by_login(login).map(str::to_string) {
            let Some(u) = d.users.get_mut(&id) else { return Err(broken()) };
            if matches!(u.state, UserState::Disabled | UserState::Deleted) {
                state_ok(u.state)?;
            }
            u.last_seen = t;
            u.last_groups = groups.to_vec();
            u.groups_checked = t;
            u.groups_unconfirmed_since = None;
            // Not an admin change: no new version, no audit line.
            let _ = save(&self.state, &d);
            return Ok(id);
        }
        let Some(email) = email.and_then(directory::email) else {
            return Err(HttpError::new(
                403,
                "your sign-in provider didn't give an email, so this server can't tell who you are; ask an admin to link your sign-in",
            )
            .with_code("link_needed"));
        };
        let holders: Vec<String> = d.users.iter().filter(|(_, u)| u.emails.contains(&email)).map(|(id, _)| id.clone()).collect();
        let vouched = verified == Some(true);
        if holders.is_empty() {
            if !vouched {
                return Err(HttpError::new(403, "your sign-in provider hasn't confirmed your email, so this server can't make you an account")
                    .with_code("email_unverified"));
            }
            let (id, state) = self.enrol(&mut d, root, &email, groups, Some(login.clone()))?;
            if matches!(state, UserState::Disabled | UserState::Deleted) {
                state_ok(state)?;
            }
            return Ok(id);
        }
        // One active person with the email, not linked to another sign-in at this provider:
        // a provider that hands an old address to someone new can't give them its old owner.
        let one = match holders.as_slice() {
            [id] => d.users.get(id).filter(|u| {
                vouched
                    && u.state == UserState::Active
                    && u.logins.len() < directory::MAX_LOGINS
                    && !u.logins.iter().any(|l| l.issuer == login.issuer)
            }),
            _ => None,
        };
        let Some(id) = one.and(holders.first()).cloned() else {
            let mut l = line("user.link_refused", &email);
            l.insert("actor".into(), json!(email));
            l.insert("via".into(), json!("web"));
            l.insert("after".into(), json!({"login": login, "email_verified": verified, "users": holders}));
            self.audit.append(l, t).map_err(|e| HttpError::new(500, e))?;
            return Err(HttpError::new(
                403,
                format!(
                    "an account here already has the email {email}, and this server won't link your sign-in to it by itself; ask an admin to link it"
                ),
            )
            .with_code("link_needed"));
        };
        let mut next = d.clone();
        let Some(u) = next.users.get_mut(&id) else { return Err(broken()) };
        u.logins.push(login.clone());
        u.last_seen = t;
        u.last_groups = groups.to_vec();
        u.groups_checked = t;
        u.groups_unconfirmed_since = None;
        next.version += 1;
        let mut l = line("user.link", &id);
        l.insert("actor".into(), json!(id));
        l.insert("via".into(), json!("web"));
        l.insert("after".into(), json!({"login": login, "email": email}));
        self.keep(&mut d, next, l, t)?;
        Ok(id)
    }

    /// A browser session's person (`--auth oidc`): active, with the groups last confirmed for them.
    pub fn session_user(&self, id: &str) -> Result<Vec<String>, HttpError> {
        let t = now();
        let mut d = self.dir.lock().map_err(|_| broken())?;
        let u = d.users.get_mut(id).ok_or_else(|| HttpError::new(401, "your account no longer exists; sign in again"))?;
        state_ok(u.state)?;
        let groups = u.last_groups.clone();
        if t.saturating_sub(u.last_seen) > SEEN_EVERY {
            u.last_seen = t;
            let _ = save(&self.state, &d);
        }
        Ok(groups)
    }

    /// A new one-time code that makes the first admin, for `serve` to print at start; `None` once
    /// someone is an admin.
    pub fn first_admin_code(&self) -> Option<String> {
        if self.dir.lock().ok()?.active_admins() > 0 {
            return None;
        }
        let code: String = solidcraft_control::server::new_token()?.chars().take(32).collect();
        *self.first_admin.lock().ok()? = Some(super::auth::digest(&code));
        Some(code)
    }

    /// The person signed in at the proxy as `email`, made if it's their first visit, whatever
    /// their state: for the first-admin code, which lets in someone still waiting for approval.
    pub fn proxy_person(&self, root: &Path, email: &str, groups: &[String]) -> Result<String, HttpError> {
        let mut d = self.dir.lock().map_err(|_| broken())?;
        self.enrol(&mut d, root, email, groups, None).map(|(id, _)| id)
    }

    /// The signed-in person `person` names becomes the first admin by giving the code `serve`
    /// printed. Someone still waiting for approval is let in. Only while no one is an admin, and
    /// the code works once.
    pub fn claim_first_admin(&self, code: &str, person: impl FnOnce() -> Result<String, HttpError>) -> Result<String, HttpError> {
        let given = super::auth::digest(code.trim());
        let kept = {
            let mut kept = self.first_admin.lock().map_err(|_| broken())?;
            if !kept.as_ref().is_some_and(|k| super::auth::same(k, &given)) {
                return Err(forbidden("that isn't this server's first-admin code (serve prints one at start while no one is an admin)"));
            }
            kept.take()
        };
        let claimed = person().and_then(|id| self.claim(&id));
        if claimed.is_err()
            && let Ok(mut k) = self.first_admin.lock()
        {
            *k = kept;
        }
        claimed
    }

    fn claim(&self, id: &str) -> Result<String, HttpError> {
        let t = now();
        let mut d = self.dir.lock().map_err(|_| broken())?;
        if d.active_admins() > 0 {
            return Err(conflict("this server has an admin already; ask them"));
        }
        let mut next = d.clone();
        let Some(u) = next.users.get_mut(id) else { return Err(broken()) };
        if !matches!(u.state, UserState::Active | UserState::Pending) {
            return Err(conflict("this account is disabled"));
        }
        let before = json!({"state": enum_name(&u.state), "roles": u.roles});
        u.state = UserState::Active;
        u.roles.push(GlobalRole::Admin);
        let mut l = line("user.first_admin", id);
        l.insert("actor".into(), json!(id));
        l.insert("via".into(), json!("web"));
        l.insert("before".into(), before);
        l.insert("after".into(), json!({"state": "active", "roles": u.roles}));
        next.version += 1;
        self.keep(&mut d, next, l, t)?;
        Ok(id.to_string())
    }

    /// The provider confirmed `id`'s groups (`--auth oidc`, at a device's refresh).
    pub fn groups_confirmed(&self, id: &str, groups: &[String]) {
        let Ok(mut d) = self.dir.lock() else { return };
        let Some(u) = d.users.get_mut(id) else { return };
        u.last_groups = groups.to_vec();
        u.groups_checked = now();
        u.groups_unconfirmed_since = None;
        // Not an admin change: no new version, no audit line.
        let _ = save(&self.state, &d);
    }

    /// The provider couldn't confirm `id`'s groups (`why`, never a secret): they keep the last
    /// confirmed ones, and admins see since when. The audit line is written when it starts, not
    /// at every refresh after.
    pub fn groups_unconfirmed(&self, id: &str, why: &str) {
        let t = now();
        let Ok(mut d) = self.dir.lock() else { return };
        let Some(u) = d.users.get_mut(id) else { return };
        if u.groups_unconfirmed_since.is_some() {
            return;
        }
        u.groups_unconfirmed_since = Some(t);
        let kept = json!({"groups": u.last_groups, "groups_checked": u.groups_checked, "why": why});
        let _ = save(&self.state, &d);
        let mut l = line("groups.unconfirmed", id);
        l.insert("actor".into(), json!(id));
        l.insert("via".into(), json!("app"));
        l.insert("after".into(), kept);
        let _ = self.audit.append(l, t);
    }

    /// A personal token's person: active, with the groups last confirmed for them (no timer: a
    /// browser sign-in or, with `--auth oidc`, a device's refresh checks them again).
    pub fn token_user(&self, id: &str) -> Result<Vec<String>, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let u = d.users.get(id).ok_or_else(|| HttpError::new(401, "that token's user no longer exists"))?;
        state_ok(u.state)?;
        Ok(d.groups_of(id))
    }

    pub fn reach(&self, id: &str, groups: &[String]) -> Reach {
        self.dir.lock().map(|d| d.reach(id, groups, now())).unwrap_or_default()
    }

    /// Whether the outside app `client` may sign in and use its tokens, and the name an admin
    /// gave it (docs/writing-a-plugin.md, "What admins control").
    pub fn app(&self, client: &str) -> (bool, Option<String>) {
        self.dir.lock().map(|d| (d.settings.apps.allows(client), d.settings.apps.name(client))).unwrap_or((false, None))
    }

    /// `apps.policy`: `any` or `listed`.
    pub fn app_policy(&self) -> &'static str {
        match self.dir.lock().map(|d| d.settings.apps.policy) {
            Ok(directory::AppMode::Listed) | Err(_) => "listed",
            Ok(directory::AppMode::Any) => "any",
        }
    }

    /// The display name of `id`.
    pub fn name(&self, id: &str) -> Option<String> {
        self.dir.lock().ok()?.users.get(id)?.name.clone()
    }

    /// Note that `who` made `rel` (the first save of a file).
    pub fn set_owner_if_new(&self, rel: &str, who: &str) {
        if let Ok(mut o) = self.owners.lock()
            && !o.contains_key(rel)
        {
            o.insert(rel.to_string(), who.to_string());
            self.save_owners(&o);
        }
    }

    fn save_owners(&self, o: &BTreeMap<String, String>) {
        if let Ok(text) = serde_json::to_vec_pretty(o) {
            let tmp = self.state.join("owners.json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, self.state.join(OWNERS));
            }
        }
    }

    /// Rekey owners under `from` to `to` (`None`: forget them).
    fn move_owners(&self, from: &str, to: Option<&str>) {
        if let Ok(mut o) = self.owners.lock() {
            let keys: Vec<String> = o.keys().filter(|k| *k == from || k.starts_with(&format!("{from}/"))).cloned().collect();
            for k in keys {
                if let Some(owner) = o.remove(&k)
                    && let Some(to) = to
                {
                    o.insert(format!("{to}{}", k.get(from.len()..).unwrap_or("")), owner);
                }
            }
            self.save_owners(&o);
        }
    }

    /// The global roles of `c`.
    fn roles(&self, d: &Directory, c: &Caller) -> std::collections::BTreeSet<GlobalRole> {
        if c.token { [GlobalRole::Admin].into_iter().collect() } else { d.roles(&c.id) }
    }

    fn is_admin(&self, d: &Directory, c: &Caller) -> bool {
        self.roles(d, c).contains(&GlobalRole::Admin)
    }

    fn user_admin(&self, d: &Directory, c: &Caller) -> bool {
        let r = self.roles(d, c);
        r.contains(&GlobalRole::Admin) || r.contains(&GlobalRole::UserManager)
    }

    fn can(&self, d: &Directory, c: &Caller, tid: &str, a: Ability) -> bool {
        self.is_admin(d, c) || d.abilities(tid, &c.id, &c.groups).contains(&a)
    }

    /// [`Teams::can`] at one item: what counts is the ability effective at `path`.
    fn can_at(&self, d: &Directory, c: &Caller, path: &str, a: Ability) -> bool {
        self.is_admin(d, c) || d.abilities_at(path, &c.id, &c.groups).contains(&a)
    }

    /// Team `tid` when `c` may see it; a hidden team is as missing as one that doesn't exist.
    fn visible<'d>(&self, d: &'d Directory, c: &Caller, tid: &str) -> Result<&'d directory::Team, HttpError> {
        let r = self.roles(d, c);
        let sees = r.contains(&GlobalRole::Admin) || r.contains(&GlobalRole::UserManager) || d.sees_team(tid, &c.id, &c.groups);
        d.teams.get(tid).filter(|_| sees).ok_or_else(|| missing("team", tid))
    }

    /// Apply `change` to a copy of the directory, check, save and audit it, then keep it.
    fn write<T>(
        &self,
        c: &Caller,
        if_match: Option<u64>,
        change: impl FnOnce(&mut Directory) -> Result<(T, Map<String, Value>), HttpError>,
    ) -> Result<T, HttpError> {
        let mut d = self.dir.lock().map_err(|_| broken())?;
        if let Some(v) = if_match
            && v != d.version
        {
            return Err(HttpError::new(412, format!("the directory changed (version {} now); reload and try again", d.version)).with_code("stale"));
        }
        let mut next = d.clone();
        let (out, mut l) = change(&mut next)?;
        next.version += 1;
        next.check().map_err(bad)?;
        l.insert("actor".into(), json!(if c.token { "token" } else { c.id.as_str() }));
        l.insert("via".into(), json!(c.via));
        self.keep(&mut d, next, l, now())?;
        Ok(out)
    }

    /// Save `next` and write its audit line, then make it the directory. A change the audit log
    /// can't record doesn't happen: the saved file goes back to `d`, so the disk and this server
    /// never disagree about it.
    fn keep(&self, d: &mut Directory, next: Directory, l: Map<String, Value>, t: u64) -> Result<(), HttpError> {
        save(&self.state, &next)?;
        if let Err(e) = self.audit.append(l, t) {
            return Err(match save(&self.state, d) {
                Ok(()) => HttpError::new(500, format!("nothing changed: {e}")),
                Err(back) => HttpError::new(500, format!("{e}; and the directory couldn't be put back: {}", back.message)),
            });
        }
        *d = next;
        Ok(())
    }

    /// One operation (docs/teams-api.md) for `c`, with `args`; answers a status and JSON.
    pub fn call(&self, env: &Env, c: &Caller, op: &str, args: &Value) -> Result<(u16, Value), HttpError> {
        let Some(&(_, _, access)) = OPS.iter().find(|(name, _, _)| *name == op) else {
            return Err(forbidden(format!("{op}: not an operation anyone may run")));
        };
        if access && !c.admin_tools {
            return Err(forbidden("this needs a personal access token made with admin tools (or a browser sign-in)"));
        }
        let if_match = args.get("_if_match").and_then(Value::as_u64).or_else(|| args.get("version").and_then(Value::as_u64));
        let ok = |v: Value| Ok((200, v));
        match op {
            "me" => ok(self.me(c)?),
            "abilities" => ok(json!(directory::ALL_ABILITIES
                .iter()
                .map(|a| json!({
                    "name": enum_name(a),
                    "meaning": directory::meaning(*a),
                    "defaults": directory::TEAM_ROLES.iter().map(|r| (enum_name(r), json!(directory::default_abilities(*r).contains(a)))).collect::<Map<_, _>>(),
                }))
                .collect::<Vec<_>>())),
            "teams.list" => ok(self.teams_list(c)?),
            "teams.get" => ok(self.team_get(c, need(args, "team")?)?),
            "teams.create" => Ok((201, self.team_create(env, c, args, if_match)?)),
            "teams.update" => ok(self.team_update(c, args, if_match)?),
            "teams.delete" => self.team_delete(env, c, need(args, "team")?, if_match).map(|()| (204, Value::Null)),
            "members.set" => ok(self.member_set(c, args, if_match)?),
            "members.remove" => ok(self.member_remove(c, args, if_match)?),
            "members.effective" => ok(self.members_effective(c, args)?),
            "access" => ok(self.access_get(c, args)?),
            "links.list" => ok(self.links_list(c, args)?),
            "links.create" => Ok((201, self.links_create(env, c, args)?)),
            "links.approve" | "links.deny" => ok(self.links_decide(c, op, args)?),
            "links.revoke" => self.links_decide(c, op, args).map(|_| (204, Value::Null)),
            "activity" => ok(self.activity_feed(c, args)?),
            "notifications" => ok(self.notifications(c, args)?),
            "notifications.read" => ok(self.notifications_read(c, args)?),
            "comments.list" => ok(self.comments_list(env, c, need(args, "path")?)?),
            "comments.add" => Ok((201, self.comments_add(env, c, args)?)),
            "comments.update" => ok(self.comments_update(env, c, args)?),
            "comments.resolve" => ok(self.comments_resolve(env, c, args)?),
            "comments.delete" => self.comments_delete(env, c, args).map(|()| (204, Value::Null)),
            "projects.create" => Ok((201, self.project_create(env, c, args, if_match)?)),
            "projects.update" => ok(self.project_update(c, args, if_match)?),
            "shares.list" => ok(self.shares_list(c, need(args, "team")?, arg(args, "state"))?),
            "shares.create" => Ok((201, self.share_create(env, c, args)?)),
            "shares.approve" | "shares.deny" | "shares.revoke" => ok(self.share_decide(c, op, args)?),
            "shares.pending" => ok(self.shares_pending(c)?),
            "team.activity" => ok(self.team_activity(c, need(args, "team")?, args)?),
            "files.move" => ok(self.files_move(env, c, need(args, "from")?, need(args, "to")?)?),
            "folder.delete" => self.folder_delete(env, c, need(args, "path")?).map(|()| (204, Value::Null)),
            "trash.list" => ok(self.trash_list(c)?),
            "trash.restore" => ok(self.trash_restore(env, c, need(args, "id")?)?),
            "trash.purge" => self.trash_purge(c, need(args, "id")?).map(|()| (204, Value::Null)),
            "preview" => ok(preview(env, c, need(args, "path")?)?),
            "library" => ok(self.library(env, c, args)?),
            "recent.add" => self.recent_add(env, c, args).map(|()| (204, Value::Null)),
            "recent.clear" => self.recent_clear(c).map(|()| (204, Value::Null)),
            "presence.mark" => ok(self.presence_mark(env, c, args)?),
            "versions.list" => ok(self.versions_list(env, c, need(args, "path")?)?),
            "versions.promote" => ok(self.version_promote(env, c, args)?),
            "versions.compare" => ok(self.version_compare(env, c, args)?),
            "compare.status" => ok(self.compare_status(c, need(args, "id")?)?),
            "compare.cancel" => ok(self.compare_cancel(c, need(args, "id")?)?),
            "reservations.reserve" => ok(self.reserve(env, c, need(args, "path")?)?),
            "reservations.release" => {
                let only_mine = matches!(args.get("mine"), Some(Value::Bool(true))) || arg(args, "mine") == Some("true");
                ok(self.release(env, c, need(args, "path")?, only_mine)?)
            }
            "attention" => ok(self.attention(c)?),
            "item" => {
                let path = need(args, "path")?;
                let mut item = self.item(env, c, path)?;
                if item["kind"] == "file"
                    && let (Some(o), Value::Object(more), Value::Object(kept)) =
                        (item.as_object_mut(), self.where_used(env, c, path.trim_matches('/'))?, self.item_versions(c, path.trim_matches('/'))?)
                {
                    o.extend(more);
                    o.extend(kept);
                }
                ok(item)
            }
            "owners.get" => ok(self.owners_get(env, c, arg(args, "path").unwrap_or(""))?),
            "owners.set" => ok(self.owner_set(c, need(args, "path")?, need(args, "user")?)?),
            "users.list" => ok(self.users_list(c, args)?),
            "users.get" => ok(self.user_get(env, c, need(args, "id")?)?),
            "users.create" => Ok((201, self.user_create(c, args, if_match)?)),
            "users.update" => ok(self.user_update(c, args, if_match)?),
            "users.approve" => ok(self.user_approve(c, args, if_match)?),
            "users.reject" => ok(self.user_reject(c, need(args, "id")?, if_match)?),
            "users.disable" => ok(self.user_disable(env, c, need(args, "id")?, if_match)?),
            "users.enable" => ok(self.user_enable(c, need(args, "id")?, if_match)?),
            "users.delete" => ok(self.user_delete(env, c, need(args, "id")?, need(args, "home")?, if_match)?),
            "tokens.list" => {
                self.need_user_admin(c)?;
                ok(env.tokens.list(need(args, "user")?))
            }
            "tokens.revoke" => {
                self.need_user_admin(c)?;
                let id = need(args, "id")?.to_string();
                self.write(c, None, |_| {
                    let user = env.tokens.revoke_any(&id)?;
                    let mut l = line("token.revoke", &user);
                    l.insert("after".into(), json!({"token": id}));
                    Ok(((), l))
                })?;
                Ok((204, Value::Null))
            }
            "sessions.list" => {
                self.need_user_admin(c)?;
                ok(json!(env.sessions.list().into_iter().map(|(id, user, idle)| json!({"id": id, "user": user, "idle": idle})).collect::<Vec<_>>()))
            }
            "sessions.end" => {
                self.need_user_admin(c)?;
                let id = need(args, "id")?.to_string();
                self.write(c, None, |_| {
                    let user = env.sessions.end_id(&id).ok_or_else(|| missing("session", &id))?;
                    let mut l = line("session.end", &user);
                    l.insert("after".into(), json!({"session": id}));
                    Ok(((), l))
                })?;
                Ok((204, Value::Null))
            }
            "admins.add" => ok(self.admin_add(c, args)?),
            "settings.get" => {
                self.need_user_admin(c)?;
                let d = self.dir.lock().map_err(|_| broken())?;
                let mut v = serde_json::to_value(&d.settings).unwrap_or_default();
                v["version"] = json!(d.version);
                ok(v)
            }
            "settings.update" => {
                let v = self.settings_update(c, args, if_match)?;
                // New retention applies now, not at the next save.
                if args.get("versions").is_some() {
                    self.sweep_versions(env.root, true);
                }
                ok(v)
            }
            "grants.get" => {
                self.need_admin(c)?;
                let d = self.dir.lock().map_err(|_| broken())?;
                ok(json!({"grants": d.grants, "version": d.version}))
            }
            "grants.put" => ok(self.grants_put(c, args, if_match)?),
            "audit.query" => {
                self.need_auditor(c)?;
                let filters: Vec<(&str, &str)> = ["actor", "target", "action", "team"].iter().filter_map(|k| arg(args, k).map(|v| (*k, v))).collect();
                let since = num(args, "since").unwrap_or(0);
                let limit = num(args, "limit").map_or(MAX_AUDIT, |l| (l as usize).min(MAX_AUDIT));
                ok(json!(self.audit.query(&filters, since, limit).map_err(|e| HttpError::new(500, e))?))
            }
            "audit.verify" => {
                self.need_auditor(c)?;
                match self.audit.verify().map_err(|e| HttpError::new(500, e))? {
                    Ok(lines) => ok(json!({"ok": true, "lines": lines})),
                    Err(seq) => ok(json!({"ok": false, "broken_at": seq})),
                }
            }
            "storage" => {
                self.need_admin(c)?;
                let d = self.dir.lock().map_err(|_| broken())?;
                let teams: BTreeMap<&String, u64> = d.teams.keys().map(|t| (t, trash::size_of(&env.root.join(directory::TEAMS).join(t)))).collect();
                let users: BTreeMap<&String, u64> = d.users.iter().map(|(id, u)| (id, trash::size_of(&env.root.join(&u.home)))).collect();
                ok(json!({"teams": teams, "users": users, "trash": self.trash.bytes()}))
            }
            _ => Err(HttpError::new(404, format!("no such Teams call: {op}"))),
        }
    }

    fn need_admin(&self, c: &Caller) -> Result<(), HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        if self.is_admin(&d, c) { Ok(()) } else { Err(forbidden("only an admin may do that")) }
    }
    fn need_user_admin(&self, c: &Caller) -> Result<(), HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        if self.user_admin(&d, c) { Ok(()) } else { Err(forbidden("only an admin or a user-manager may do that")) }
    }
    fn need_auditor(&self, c: &Caller) -> Result<(), HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let r = self.roles(&d, c);
        if r.contains(&GlobalRole::Admin) || r.contains(&GlobalRole::Auditor) {
            Ok(())
        } else {
            Err(forbidden("only an admin or an auditor may read the audit log"))
        }
    }

    fn me(&self, c: &Caller) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let roles: Vec<String> = self.roles(&d, c).iter().map(enum_name).collect();
        let teams: Vec<Value> = d
            .teams
            .iter()
            .filter(|(tid, _)| d.sees_team(tid, &c.id, &c.groups) || self.is_admin(&d, c))
            .map(|(tid, t)| {
                let role = d.team_roles(tid, &c.id, &c.groups).into_iter().min();
                let can: Vec<String> = d.abilities(tid, &c.id, &c.groups).iter().map(enum_name).collect();
                json!({"id": tid, "name": t.name, "role": role.map(|r| enum_name(&r)), "can": can, "guest": d.is_guest(tid, &c.id, &c.groups)})
            })
            .collect();
        let t = now();
        let shared: Vec<Value> = d
            .teams
            .iter()
            .flat_map(|(tid, team)| team.shares.iter().map(move |s| (tid, s)))
            .filter(|(_, s)| {
                s.live(t)
                    && (s.to.strip_prefix("user:") == Some(c.id.as_str())
                        || s.to.strip_prefix("team:").is_some_and(|o| d.member_of(o, &c.id, &c.groups)))
            })
            .map(|(tid, s)| json!({"team": tid, "path": s.path, "can": enum_name(&s.can), "by": s.by}))
            .collect();
        let u = d.users.get(&c.id);
        Ok(json!({
            "id": c.id,
            "name": u.and_then(|u| u.name.clone()),
            "emails": u.map(|u| u.emails.clone()).unwrap_or_default(),
            "roles": roles,
            "state": u.map_or("active".to_string(), |u| enum_name(&u.state)),
            "home": c.reach.home,
            "teams": teams,
            "shared": shared,
            "reach": {"write": c.reach.write, "read": c.reach.read, "view": c.reach.view},
            "groups_as_of": u.map(|u| if u.groups_checked > 0 { u.groups_checked } else { u.last_seen }).filter(|t| *t > 0),
            "version": d.version,
        }))
    }

    fn teams_list(&self, c: &Caller) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let list: Vec<Value> = d
            .teams
            .keys()
            .filter_map(|tid| self.visible(&d, c, tid).ok().map(|t| (tid, t)))
            .map(|(tid, t)| {
                if d.is_guest(tid, &c.id, &c.groups) && !self.user_admin(&d, c) {
                    return json!({"id": tid, "name": t.name, "role": null, "guest": true});
                }
                let role = d.team_roles(tid, &c.id, &c.groups).into_iter().min();
                json!({"id": tid, "name": t.name, "role": role.map(|r| enum_name(&r)), "others": enum_name(&t.others), "members": t.members.len(), "guest": false})
            })
            .collect();
        Ok(json!(list))
    }

    fn team_json(&self, d: &Directory, c: &Caller, tid: &str, t: &directory::Team) -> Value {
        let abilities: BTreeMap<String, Vec<String>> =
            directory::TEAM_ROLES.iter().map(|r| (enum_name(r), t.abilities_of(*r).iter().map(enum_name).collect())).collect();
        let role = d.team_roles(tid, &c.id, &c.groups).into_iter().min();
        let can: Vec<String> = if self.is_admin(d, c) {
            directory::ALL_ABILITIES.iter().map(enum_name).collect()
        } else {
            d.abilities(tid, &c.id, &c.groups).iter().map(enum_name).collect()
        };
        json!({
            "id": tid, "name": t.name, "others": enum_name(&t.others), "share_policy": enum_name(&t.share_policy),
            "default_role": enum_name(&t.default_role), "abilities": abilities, "link_group": t.link_group,
            "link_role": t.link_role.map(|r| enum_name(&r)), "members": t.members.iter().map(|(u, r)| (u.clone(), enum_name(r))).collect::<BTreeMap<_, _>>(),
            "projects": t.projects, "role": role.map(|r| enum_name(&r)), "effective_abilities": can, "version": d.version,
        })
    }

    fn team_get(&self, c: &Caller, tid: &str) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let t = self.visible(&d, c, tid)?;
        if d.is_guest(tid, &c.id, &c.groups) && !self.user_admin(&d, c) {
            // A guest sees their project and nothing else of the team.
            let project = t
                .projects
                .iter()
                .find(|(_, p)| p.members.contains_key(&c.id))
                .map(|(pid, p)| json!({"id": pid, "name": p.name, "role": p.members.get(&c.id).map(enum_name)}));
            return Ok(json!({"id": tid, "name": t.name, "guest": true, "role": null, "project": project}));
        }
        Ok(self.team_json(&d, c, tid, t))
    }

    fn team_create(&self, env: &Env, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        self.need_admin(c)?;
        let tid =
            directory::short_id(need(args, "id")?).ok_or_else(|| bad("a team id is lower case letters, digits, `-`, `_` or `.`, at most 64"))?;
        let name = match arg(args, "name") {
            Some(n) => directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))?,
            None => tid.clone(),
        };
        let others = args.get("others").map(|o| parse::<Level>(o, "others")).transpose()?;
        let folder = env.root.join(directory::TEAMS).join(&tid);
        let out = self.write(c, if_match, |d| {
            if d.teams.contains_key(&tid) {
                return Err(conflict(format!("team `{tid}` exists")));
            }
            if d.teams.len() >= directory::MAX_ENTRIES {
                return Err(HttpError::new(409, "this server keeps no more teams"));
            }
            std::fs::create_dir_all(&folder).map_err(|e| HttpError::new(500, format!("could not make the team's folder: {e}")))?;
            let t = directory::Team { name, others: others.unwrap_or(d.settings.default_others), ..directory::Team::default() };
            let mut l = line("team.create", &tid);
            l.insert("team".into(), json!(tid));
            l.insert("after".into(), json!({"name": t.name, "others": enum_name(&t.others)}));
            d.teams.insert(tid.clone(), t);
            Ok((json!({"id": tid}), l))
        })?;
        Ok(out)
    }

    fn team_update(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can(&d, c, &tid, Ability::SettingsManage) {
                return Err(forbidden("changing the team's settings needs settings.manage"));
            }
        }
        self.write(c, if_match, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            let before = json!({"name": t.name, "others": enum_name(&t.others), "share_policy": enum_name(&t.share_policy)});
            if let Some(n) = arg(args, "name") {
                t.name = directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))?;
            }
            if let Some(v) = args.get("others") {
                t.others = parse(v, "others")?;
            }
            if let Some(v) = args.get("share_policy") {
                t.share_policy = parse::<SharePolicy>(v, "share_policy")?;
            }
            if let Some(v) = args.get("default_role") {
                t.default_role = parse::<TeamRole>(v, "default_role")?;
            }
            if let Some(v) = args.get("abilities") {
                let given: BTreeMap<TeamRole, Vec<Ability>> = parse(v, "abilities")?;
                for (role, mut list) in given {
                    list.sort();
                    list.dedup();
                    t.abilities.insert(role, list);
                }
            }
            match args.get("link_group") {
                Some(Value::Null) => t.link_group = None,
                Some(Value::String(g)) => t.link_group = Some(access::group_name(g).ok_or_else(|| bad("a group name"))?),
                Some(_) => return Err(bad("`link_group` is a group name or null")),
                None => {}
            }
            match args.get("link_role") {
                Some(Value::Null) => t.link_role = None,
                Some(v) => t.link_role = Some(parse(v, "link_role")?),
                None => {}
            }
            let mut l = line("team.update", &tid);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), before);
            l.insert("after".into(), args.clone());
            Ok((json!({"id": tid}), l))
        })
    }

    fn team_delete(&self, env: &Env, c: &Caller, tid: &str, if_match: Option<u64>) -> Result<(), HttpError> {
        self.need_admin(c)?;
        let folder = env.root.join(directory::TEAMS).join(tid);
        self.write(c, if_match, |d| {
            if d.teams.remove(tid).is_none() {
                return Err(missing("team", tid));
            }
            let empty = |p: &Path| std::fs::read_dir(p).map(|mut r| r.next().is_none()).unwrap_or(true);
            let t_projects: Vec<PathBuf> = std::fs::read_dir(&folder).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            if !t_projects.iter().all(|p| p.is_dir() && empty(p)) {
                return Err(conflict(format!("team `{tid}` still has files; move or delete them first")));
            }
            let _ = std::fs::remove_dir_all(&folder);
            let mut l = line("team.delete", tid);
            l.insert("team".into(), json!(tid));
            Ok(((), l))
        })
    }

    /// Whether `c` may give a role in team `tid` to `user` (docs/teams-permissions.md): never to
    /// themselves unless an admin, and only by someone who manages the team's people.
    fn may_assign(&self, d: &Directory, c: &Caller, tid: &str, user: &str, _role: TeamRole) -> Result<(), HttpError> {
        let admin = self.is_admin(d, c);
        if admin {
            return Ok(());
        }
        if user == c.id {
            return Err(forbidden("you can't change your own role in a team; ask a manager or an admin"));
        }
        // A user-manager too: they make accounts, and adding one to a team would be reaching its
        // files through an email they control (docs/teams-api.md, "Review follow-ups").
        let manages = d.abilities(tid, &c.id, &c.groups).contains(&Ability::MembersManage);
        if !manages {
            return Err(forbidden("adding people to this team needs members.manage in it"));
        }
        // Only people who manage the team's people get here, so any role may be given.
        d.teams.get(tid).map(|_| ()).ok_or_else(|| missing("team", tid))
    }

    fn member_set(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let user = need(args, "user")?.to_string();
        let role = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let t = self.visible(&d, c, &tid)?;
            let role = match args.get("role") {
                Some(r) if !r.is_null() => parse::<TeamRole>(r, "role")?,
                _ => t.default_role,
            };
            if !d.users.get(&user).is_some_and(|u| u.state != UserState::Deleted) {
                return Err(missing("user", &user));
            }
            self.may_assign(&d, c, &tid, &user, role)?;
            role
        };
        self.write(c, if_match, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            if t.members.len() >= directory::MAX_ENTRIES && !t.members.contains_key(&user) {
                return Err(HttpError::new(409, "this team has the most members a team may"));
            }
            let before = t.members.insert(user.clone(), role);
            let mut l = line("team.member.set", &user);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!(before.map(|r| enum_name(&r))));
            l.insert("after".into(), json!(enum_name(&role)));
            Ok((json!({"team": tid, "user": user, "role": enum_name(&role)}), l))
        })
    }

    fn member_remove(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let user = need(args, "user")?.to_string();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            let ok = self.is_admin(&d, c)
                || user == c.id
                || self.roles(&d, c).contains(&GlobalRole::UserManager)
                || d.abilities(&tid, &c.id, &c.groups).contains(&Ability::MembersManage);
            if !ok {
                return Err(forbidden("removing people from this team needs members.manage"));
            }
        }
        self.write(c, if_match, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            let before = t.members.remove(&user).ok_or_else(|| missing("member", &user))?;
            let mut l = line("team.member.remove", &user);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!(enum_name(&before)));
            Ok(((), l))
        })?;
        let d = self.dir.lock().map_err(|_| broken())?;
        Ok(self.suspended_by(&d, &tid, &user))
    }

    fn project_create(&self, env: &Env, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let pid =
            directory::short_id(need(args, "id")?).ok_or_else(|| bad("a project id is lower case letters, digits, `-`, `_` or `.`, at most 64"))?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can(&d, c, &tid, Ability::ProjectsManage) {
                return Err(forbidden("making projects needs projects.manage"));
            }
        }
        let name = arg(args, "name").map(|n| directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))).transpose()?;
        let private = args.get("private").and_then(Value::as_bool).unwrap_or(false);
        let folder = env.root.join(directory::TEAMS).join(&tid).join(&pid);
        self.write(c, if_match, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            if t.projects.contains_key(&pid) {
                return Err(conflict(format!("project `{pid}` exists")));
            }
            std::fs::create_dir_all(&folder).map_err(|e| HttpError::new(500, format!("could not make the project's folder: {e}")))?;
            t.projects.insert(pid.clone(), directory::Project { name, private, members: BTreeMap::new() });
            let mut l = line("project.create", &format!("{tid}/{pid}"));
            l.insert("team".into(), json!(tid));
            l.insert("after".into(), json!({"private": private}));
            Ok((json!({"team": tid, "id": pid, "path": format!("{}/{tid}/{pid}", directory::TEAMS)}), l))
        })
    }

    fn project_update(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let pid = need(args, "project")?.to_string();
        let members = args.get("members").map(|m| parse::<BTreeMap<String, TeamRole>>(m, "members")).transpose()?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can(&d, c, &tid, Ability::ProjectsManage) {
                return Err(forbidden("changing projects needs projects.manage"));
            }
            for (u, r) in members.iter().flatten() {
                if !d.users.get(u).is_some_and(|x| x.state != UserState::Deleted) {
                    return Err(missing("user", u));
                }
                self.may_assign(&d, c, &tid, u, *r)?;
            }
            if let Some(m) = &members {
                Teams::guest_limit(&d, &tid, &pid, m)?;
            }
        }
        self.write(c, if_match, |d| {
            let p = d.teams.get_mut(&tid).and_then(|t| t.projects.get_mut(&pid)).ok_or_else(|| missing("project", &pid))?;
            if let Some(n) = arg(args, "name") {
                p.name = Some(directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))?);
            }
            if let Some(b) = args.get("private").and_then(Value::as_bool) {
                p.private = b;
            }
            if let Some(m) = members {
                if m.len() > directory::MAX_ENTRIES {
                    return Err(bad("too many members"));
                }
                p.members = m;
            }
            let mut l = line("project.update", &format!("{tid}/{pid}"));
            l.insert("team".into(), json!(tid));
            l.insert("after".into(), args.clone());
            Ok((json!({"team": tid, "id": pid}), l))
        })
    }

    fn share_json(s: &Share) -> Value {
        serde_json::to_value(s).unwrap_or_default()
    }

    /// Why a share the server keeps gives nothing, said where shares are listed: one made by
    /// someone who isn't a person here (the server's own token, before that was refused).
    const NO_SHARER: &'static str = "made with the server's token, not by a person, so it gives nothing; share it again as a signed-in user";

    /// [`Teams::share_json`], shown as inactive when its sharer isn't a person here.
    fn share_listed(d: &Directory, s: &Share) -> Value {
        let mut v = Teams::share_json(s);
        if !d.users.contains_key(&s.by) {
            v["state"] = json!("inactive");
            v["inactive_reason"] = json!(Teams::NO_SHARER);
        }
        v
    }

    fn shares_list(&self, c: &Caller, tid: &str, state: Option<&str>) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let t = self.visible(&d, c, tid)?;
        if d.is_guest(tid, &c.id, &c.groups) && !self.is_admin(&d, c) {
            return Err(forbidden("a project's guests don't see the team's shares"));
        }
        let all = self.can(&d, c, tid, Ability::SharesApprove) || self.roles(&d, c).contains(&GlobalRole::Auditor);
        let list: Vec<Value> = t
            .shares
            .iter()
            .filter(|s| all || s.by == c.id)
            .filter(|s| state.is_none_or(|w| enum_name(&s.state) == w))
            .map(|s| Teams::share_listed(&d, s))
            .collect();
        Ok(json!(list))
    }

    fn share_create(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let path = need(args, "path")?.trim_matches('/').to_string();
        let to = need(args, "to")?.to_string();
        let can: Level = parse(args.get("can").unwrap_or(&json!("view")), "can")?;
        let expires = num(args, "expires");
        let ability = match can {
            Level::View => Ability::ShareView,
            Level::Read => Ability::ShareRead,
            Level::Write => Ability::ShareWrite,
            Level::None => return Err(bad("`can` is view, read or write")),
        };
        // A share is given by a person, and stops when they can't share any more. The server's own
        // token isn't one, so what it shared would give nothing.
        if c.token || !self.dir.lock().map_err(|_| broken())?.users.contains_key(&c.id) {
            return Err(forbidden("shares need a person as the sharer: sign in as yourself (or use your personal token) and share it from there")
                .with_code("sharer_not_a_person"));
        }
        {
            // Who may share here comes first, so a hidden team says nothing about its files.
            let d = self.dir.lock().map_err(|_| broken())?;
            let t = self.visible(&d, c, &tid)?;
            if !self.is_admin(&d, c) {
                if t.share_policy == SharePolicy::Off {
                    return Err(forbidden("sharing is off in this team"));
                }
                if !d.abilities(&tid, &c.id, &c.groups).contains(&ability) {
                    return Err(forbidden(format!("your role in this team can't share at `{}`", enum_name(&can))));
                }
            }
        }
        // The path, as text and as resolved, inside this team's folder.
        super::files::check_folder(&path).map_err(|e| bad(e.message))?;
        let team_root = format!("{}/{tid}", directory::TEAMS);
        if !(path == team_root || path.starts_with(&format!("{team_root}/"))) {
            return Err(bad(format!("a share of team `{tid}` is of something in {team_root}/")));
        }
        let abs = env.root.join(&path);
        let real = std::fs::canonicalize(&abs).map_err(|_| HttpError::new(404, format!("{path}: no such file or folder")))?;
        let real_root = std::fs::canonicalize(env.root.join(&team_root)).map_err(|_| missing("team", &tid))?;
        if !real.starts_with(&real_root) || env.store.scope().check_new(&abs.to_string_lossy()).is_err() {
            return Err(bad(format!("{path} leads out of the team's folder, or to something hidden in it")));
        }
        let is_owner = self.owners.lock().map(|o| o.get(&path) == Some(&c.id)).unwrap_or(false);
        let editor = c.scope.check_new(&abs.to_string_lossy()).is_ok();
        let pending = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let t = self.visible(&d, c, &tid)?;
            let admin = self.is_admin(&d, c);
            // Approvers (managers) share anything in their team, like Fusion's project admins.
            if !admin && !is_owner && !editor && !d.abilities(&tid, &c.id, &c.groups).contains(&Ability::SharesApprove) {
                return Err(forbidden("only the item's owner or its editors may share it"));
            }
            match to.split_once(':') {
                Some(("user", u)) if d.users.get(u).is_some_and(|x| x.state == UserState::Active) => {}
                Some(("user", u)) => return Err(missing("user", u)),
                Some(("team", other)) => {
                    self.visible(&d, c, other)?;
                }
                _ => return Err(bad("`to` is user:<id> or team:<id>")),
            }
            !admin && t.share_policy == SharePolicy::Approval && !d.abilities(&tid, &c.id, &c.groups).contains(&Ability::SharesApprove)
        };
        let id = solidcraft_control::server::new_token()
            .map(|t| t.chars().take(12).collect::<String>())
            .ok_or_else(|| HttpError::new(500, "no random numbers"))?;
        let state = if pending { ShareState::Pending } else { ShareState::Active };
        self.write(c, None, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            if t.shares.len() >= directory::MAX_ENTRIES {
                return Err(HttpError::new(409, "this team has the most shares a team may"));
            }
            let share = Share { id: id.clone(), path, to, can, by: c.id.clone(), time: now(), expires, state, decided_by: None, decided_at: None };
            let mut l = line("share.request", &share.to);
            l.insert("team".into(), json!(tid));
            l.insert("after".into(), Teams::share_json(&share));
            t.shares.push(share);
            Ok((json!({"id": id, "state": enum_name(&state)}), l))
        })
    }

    fn share_decide(&self, c: &Caller, op: &str, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let sid = need(args, "id")?.to_string();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            let t = self.visible(&d, c, &tid)?;
            let approver = self.can(&d, c, &tid, Ability::SharesApprove);
            let s = t.shares.iter().find(|s| s.id == sid && (approver || s.by == c.id)).ok_or_else(|| missing("share", &sid))?;
            if op != "shares.revoke" && !approver {
                return Err(forbidden("deciding shares needs shares.approve"));
            }
            if op != "shares.revoke" && s.state != ShareState::Pending {
                return Err(conflict("that share isn't waiting for a decision"));
            }
        }
        let (state, action) = match op {
            "shares.approve" => (ShareState::Active, "share.approve"),
            "shares.deny" => (ShareState::Denied, "share.deny"),
            _ => (ShareState::Revoked, "share.revoke"),
        };
        self.write(c, None, |d| {
            let s = d.teams.get_mut(&tid).and_then(|t| t.shares.iter_mut().find(|s| s.id == sid)).ok_or_else(|| missing("share", &sid))?;
            let before = enum_name(&s.state);
            s.state = state;
            s.decided_by = Some(c.id.clone());
            s.decided_at = Some(now());
            let mut l = line(action, &s.to);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!({"state": before}));
            l.insert("after".into(), json!({"id": sid, "state": enum_name(&state), "path": s.path}));
            Ok((Teams::share_json(s), l))
        })
    }

    fn shares_pending(&self, c: &Caller) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let mut out = Vec::new();
        for (tid, t) in &d.teams {
            if !self.can(&d, c, tid, Ability::SharesApprove) {
                continue;
            }
            for s in t.shares.iter().filter(|s| s.state == ShareState::Pending) {
                let mut v = Teams::share_listed(&d, s);
                v["team"] = json!(tid);
                v["kind"] = json!("share");
                out.push(v);
            }
        }
        let tm = now();
        for l in self.links.all().iter().filter(|l| l.state == links::State::Pending && self.can(&d, c, &l.team, Ability::SharesApprove)) {
            let mut v = l.json(tm);
            v["kind"] = json!("link");
            out.push(v);
        }
        Ok(json!(out))
    }

    fn team_activity(&self, c: &Caller, tid: &str, args: &Value) -> Result<Value, HttpError> {
        let approver = {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, tid)?;
            if d.is_guest(tid, &c.id, &c.groups) && !self.is_admin(&d, c) {
                return Err(forbidden("a project's guests don't see the team's activity"));
            }
            self.can(&d, c, tid, Ability::SharesApprove) || self.roles(&d, c).contains(&GlobalRole::Auditor)
        };
        let lines = self.audit.query(&[("team", tid)], num(args, "since").unwrap_or(0), MAX_AUDIT).map_err(|e| HttpError::new(500, e))?;
        // Share requests and decisions only for approvers and the share's maker.
        let list: Vec<Value> = lines
            .into_iter()
            .filter(|l| approver || !l["action"].as_str().unwrap_or("").starts_with("share.") || l["actor"] == json!(c.id))
            .collect();
        Ok(json!(list))
    }

    /// Whether `path` is a project's folder (`teams/<team>/<project>` with a record).
    fn is_project(&self, path: &str) -> bool {
        match path.split('/').collect::<Vec<_>>().as_slice() {
            ["teams", t, p] => self.dir.lock().is_ok_and(|d| d.teams.get(*t).is_some_and(|t| t.projects.contains_key(*p))),
            _ => false,
        }
    }

    fn files_move(&self, env: &Env, c: &Caller, from: &str, to: &str) -> Result<Value, HttpError> {
        let from = from.trim_matches('/');
        let to = to.trim_matches('/');
        if protected(from) || protected(to) || self.is_project(from) || self.is_project(to) {
            return Err(forbidden("team, project and home folders are moved by their admins, not here"));
        }
        let src = env.store.resolve_any(&c.scope, from, false, true)?;
        self.check_reservation(c, from)?;
        let dst = env.store.resolve_any(&c.scope, to, true, true)?;
        if !src.is_dir() && super::files::check_relative(to).is_err() {
            return Err(bad(format!("{to}: a file keeps a design or model extension")));
        }
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(conflict(format!("{to}: taken")));
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| HttpError::new(500, format!("{to}: {e}")))?;
        }
        // Judged again now its folder exists.
        let dst = env.store.resolve_any(&c.scope, to, true, true)?;
        trash::move_item(&src, &dst).map_err(|e| HttpError::new(500, format!("{from}: could not move: {e}")))?;
        self.move_owners(from, Some(to));
        self.versions.moved(from, to);
        self.comments.moved(from, to);
        self.links.moved(from, to);
        self.act(&c.id, "move", from, Some(to), Value::Null, Vec::new());
        Ok(json!({"path": to}))
    }

    /// `DELETE` of a file, into the trash (the files API calls this).
    pub fn trash_file(&self, abs: &Path, rel: &str, by: &str) -> Result<(), HttpError> {
        self.trash.put(abs, rel, by, directory::Directory::team_of(rel), now())?;
        self.move_owners(rel, None);
        Ok(())
    }

    fn folder_delete(&self, env: &Env, c: &Caller, path: &str) -> Result<(), HttpError> {
        let path = path.trim_matches('/');
        if path.is_empty() || protected(path) || self.is_project(path) {
            return Err(forbidden("team, project and home folders are removed by their admins, not here"));
        }
        let abs = env.store.resolve_any(&c.scope, path, false, true)?;
        if !abs.is_dir() {
            return Err(HttpError::new(409, format!("{path}: not a folder")));
        }
        self.trash.put(&abs, path, &c.id, directory::Directory::team_of(path), now())?;
        self.move_owners(path, None);
        self.act(&c.id, "delete", path, None, json!({"kind": "folder"}), Vec::new());
        Ok(())
    }

    /// Whether `c` may act on trash item `m`: restore (its deleter, or a purger in its team) or purge.
    fn trash_allowed(&self, d: &Directory, c: &Caller, m: &trash::Meta, purge: bool) -> bool {
        self.is_admin(d, c)
            || (m.team.is_some() && d.abilities_at(&m.path, &c.id, &c.groups).contains(&Ability::TrashPurge))
            || (!purge && m.by == c.id)
    }

    fn trash_list(&self, c: &Caller) -> Result<Value, HttpError> {
        let days = self.dir.lock().map_err(|_| broken())?.settings.trash_days;
        let items = self.trash.list(days, now());
        let d = self.dir.lock().map_err(|_| broken())?;
        Ok(json!(items.into_iter().filter(|m| self.trash_allowed(&d, c, m, false)).collect::<Vec<_>>()))
    }

    fn trash_restore(&self, env: &Env, c: &Caller, id: &str) -> Result<Value, HttpError> {
        let m = self.trash.get(id).ok_or_else(|| missing("item in the trash", id))?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.trash_allowed(&d, c, &m, false) {
                return Err(missing("item in the trash", id));
            }
        }
        // Back only where the person may write now.
        env.store.resolve_any(&c.scope, &m.path, true, true)?;
        let path = self.trash.restore(&m, env.root)?;
        self.set_owner_if_new(&path, &m.by);
        self.act(&c.id, "restore", &path, None, Value::Null, vec![m.by.clone()]);
        Ok(json!({"path": path}))
    }

    fn trash_purge(&self, c: &Caller, id: &str) -> Result<(), HttpError> {
        let m = self.trash.get(id).ok_or_else(|| missing("item in the trash", id))?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.trash_allowed(&d, c, &m, true) {
                return Err(forbidden("purging needs trash.purge in the item's team"));
            }
        }
        self.write(c, None, |_| {
            self.trash.purge(id)?;
            let mut l = line("trash.purge", &m.path);
            if let Some(t) = &m.team {
                l.insert("team".into(), json!(t));
            }
            l.insert("before".into(), json!({"id": id, "by": m.by, "size": m.size}));
            Ok(((), l))
        })
    }

    /// `GET /item/{path}`: a file or folder's owner and what the caller may do with it, worked out
    /// by the same checks that enforce it. Hidden items are 404.
    pub fn item(&self, env: &Env, c: &Caller, rel: &str) -> Result<Value, HttpError> {
        let rel = rel.trim_matches('/');
        let gone = || HttpError::new(404, format!("{rel}: no such file or folder"));
        let list = c.reach.list_scope(env.root, &c.scope);
        let abs = env.store.resolve_any(&list, rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
        let text = abs.to_string_lossy();
        let read = c.scope.check_read(&text).is_ok();
        let write = c.scope.check_new(&text).is_ok();
        // Team, home and project folders take new content but are moved and removed by admins only.
        let fixed = protected(rel) || self.is_project(rel);
        let owner = self.owners.lock().ok().and_then(|o| o.get(rel).cloned());
        let team = Directory::team_of(rel).map(str::to_string);
        let d = self.dir.lock().map_err(|_| broken())?;
        let admin = self.is_admin(&d, c);
        let abilities = team.as_deref().map(|t| d.abilities(t, &c.id, &c.groups)).unwrap_or_default();
        let policy = team.as_deref().and_then(|t| d.teams.get(t)).map(|t| t.share_policy);
        let may_share = |a: Ability| {
            team.is_some()
                && (admin
                    || (policy != Some(SharePolicy::Off)
                        && abilities.contains(&a)
                        && (write || owner.as_deref() == Some(c.id.as_str()) || abilities.contains(&Ability::SharesApprove))))
        };
        let needs_approval = !admin && policy == Some(SharePolicy::Approval) && !abilities.contains(&Ability::SharesApprove);
        let is_file = !abs.is_dir();
        let here = d.abilities_at(rel, &c.id, &c.groups);
        let comment = is_file && (admin || team.is_none() || here.contains(&Ability::CommentsWrite));
        let manage_comments = is_file && (admin || here.contains(&Ability::CommentsManage));
        // A link is to something inside a team's folder, never the folder itself.
        let linkable = team.is_some() && rel.split('/').count() > 2 && (admin || abilities.contains(&Ability::LinksCreate));
        let links = self.links_on(&d, c, rel);
        Ok(json!({
            "links": links,
            "path": rel,
            "name": rel.rsplit('/').next().unwrap_or(rel),
            "kind": if abs.is_dir() { "folder" } else { "file" },
            "team": team,
            "owner": owner,
            "can": {
                "view": true,
                "download": read,
                "edit": write,
                "move": write && !fixed,
                "delete": write && !fixed,
                "share_view": may_share(Ability::ShareView),
                "share_read": may_share(Ability::ShareRead),
                "share_write": may_share(Ability::ShareWrite),
                "share_needs_approval": needs_approval,
                "transfer_owner": team.is_some() && (admin || here.contains(&Ability::OwnerTransfer)),
                "link_view": linkable && may_share(Ability::ShareView),
                "link_download": linkable && may_share(Ability::ShareRead),
                "comment": comment,
                "manage_comments": manage_comments,
            },
        }))
    }

    fn owners_get(&self, env: &Env, c: &Caller, folder: &str) -> Result<Value, HttpError> {
        let folder = folder.trim_matches('/');
        let list = c.reach.list_scope(env.root, &c.scope);
        let o = self.owners.lock().map_err(|_| broken())?;
        let out: BTreeMap<&String, &String> = o
            .iter()
            .filter(|(p, _)| folder.is_empty() || p.starts_with(&format!("{folder}/")))
            .filter(|(p, _)| list.check_read(&env.root.join(p).to_string_lossy()).is_ok())
            .collect();
        Ok(json!(out))
    }

    fn owner_set(&self, c: &Caller, path: &str, user: &str) -> Result<Value, HttpError> {
        let path = path.trim_matches('/').to_string();
        let tid = Directory::team_of(&path).ok_or_else(|| bad("owners are kept for files in team folders"))?.to_string();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can_at(&d, c, &path, Ability::OwnerTransfer) {
                return Err(forbidden("transferring ownership needs owner.transfer"));
            }
            if !d.users.get(user).is_some_and(|u| u.state == UserState::Active) {
                return Err(missing("user", user));
            }
        }
        self.write(c, None, |_| {
            let mut o = self.owners.lock().map_err(|_| broken())?;
            let before = o.insert(path.clone(), user.to_string());
            self.save_owners(&o);
            let mut l = line("owner.transfer", &path);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!(before));
            l.insert("after".into(), json!(user));
            Ok((json!({"path": path, "owner": user}), l))
        })
    }

    fn user_json(id: &str, u: &directory::User) -> Value {
        json!({"id": id, "name": u.name, "emails": u.emails, "roles": u.roles, "state": u.state, "home": u.home,
               "last_seen": u.last_seen, "created": u.created, "created_by": u.created_by, "logins": u.logins,
               "groups": u.last_groups, "groups_checked": u.groups_checked, "groups_unconfirmed_since": u.groups_unconfirmed_since})
    }

    fn users_list(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        self.need_user_admin(c)?;
        let d = self.dir.lock().map_err(|_| broken())?;
        let q = arg(args, "q").map(str::to_lowercase);
        let list: Vec<Value> = d
            .users
            .iter()
            .filter(|(_, u)| arg(args, "state").is_none_or(|s| enum_name(&u.state) == s))
            .filter(|(_, u)| arg(args, "role").is_none_or(|r| u.roles.iter().any(|x| enum_name(x) == r)))
            .filter(|(id, u)| {
                q.as_ref().is_none_or(|q| {
                    id.contains(q.as_str())
                        || u.emails.iter().any(|e| e.contains(q.as_str()))
                        || u.name.as_ref().is_some_and(|n| n.to_lowercase().contains(q.as_str()))
                })
            })
            .map(|(id, u)| Teams::user_json(id, u))
            .collect();
        Ok(json!({"users": list, "version": d.version}))
    }

    fn user_get(&self, env: &Env, c: &Caller, id: &str) -> Result<Value, HttpError> {
        self.need_user_admin(c)?;
        let d = self.dir.lock().map_err(|_| broken())?;
        let u = d.users.get(id).ok_or_else(|| missing("user", id))?;
        let mut v = Teams::user_json(id, u);
        v["tokens"] = env.tokens.list(id)["tokens"].clone();
        v["sessions"] = json!(env.sessions.list().iter().filter(|(_, owner, _)| owner == id).count());
        v["teams"] =
            json!(d.teams.iter().filter_map(|(t, team)| team.members.get(id).map(|r| (t.clone(), enum_name(r)))).collect::<BTreeMap<_, _>>());
        v["version"] = json!(d.version);
        Ok(v)
    }

    /// Roles `c` may set on `target` (from `before` to `after`).
    fn may_set_roles(&self, d: &Directory, c: &Caller, target: &str, before: &[GlobalRole], after: &[GlobalRole]) -> Result<(), HttpError> {
        let admin = self.is_admin(d, c);
        let changed: Vec<&GlobalRole> = before.iter().filter(|r| !after.contains(r)).chain(after.iter().filter(|r| !before.contains(r))).collect();
        if changed.is_empty() {
            return Ok(());
        }
        if !admin {
            if target == c.id {
                return Err(forbidden("you can't change your own roles"));
            }
            if changed.iter().any(|r| matches!(r, GlobalRole::Admin | GlobalRole::Auditor)) {
                return Err(forbidden("only an admin gives or takes admin and auditor"));
            }
        }
        if admin && target == c.id && before.contains(&GlobalRole::Admin) && !after.contains(&GlobalRole::Admin) {
            return Err(conflict("you can't take your own admin role; another admin can"));
        }
        if before.contains(&GlobalRole::Admin)
            && !after.contains(&GlobalRole::Admin)
            && d.users.get(target).is_some_and(|u| u.state == UserState::Active)
            && d.active_admins() <= 1
        {
            return Err(conflict("that's the last active admin"));
        }
        Ok(())
    }

    /// Whether `c` may manage user `target` at all. A user-manager manages only people with no
    /// server role: an email added to an auditor's or another manager's account would let them
    /// sign in as that person.
    fn may_manage(&self, d: &Directory, c: &Caller, target: &str) -> Result<(), HttpError> {
        if !self.user_admin(d, c) {
            return Err(forbidden("only an admin or a user-manager may do that"));
        }
        let privileged = !d.roles(target).is_empty();
        if privileged && !self.is_admin(d, c) {
            return Err(forbidden("only an admin may change an admin, an auditor or a user-manager"));
        }
        Ok(())
    }

    fn emails(d: &Directory, id: &str, v: &Value) -> Result<Vec<String>, HttpError> {
        let list: Vec<String> = parse(v, "emails")?;
        if list.is_empty() || list.len() > 64 {
            return Err(bad("1 to 64 emails"));
        }
        let mut out = Vec::new();
        for e in list {
            let e = directory::email(&e).ok_or_else(|| bad(format!("`{e}` is not an email")))?;
            if let Some(other) = d.by_email(&e).filter(|o| *o != id) {
                return Err(conflict(format!("`{e}` belongs to user `{other}`")));
            }
            if !out.contains(&e) {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// The provider sign-ins to link to user `id`, checked: an admin's alone to give, since a
    /// sign-in linked to an account signs in as it.
    fn logins(&self, d: &Directory, c: &Caller, id: &str, v: &Value) -> Result<Vec<Login>, HttpError> {
        if !self.is_admin(d, c) {
            return Err(forbidden("only an admin may link sign-ins to an account"));
        }
        let list: Vec<Login> = parse(v, "logins")?;
        if list.len() > directory::MAX_LOGINS {
            return Err(bad(format!("at most {} linked sign-ins", directory::MAX_LOGINS)));
        }
        let mut out: Vec<Login> = Vec::new();
        for l in list {
            if !l.valid() {
                return Err(bad("a linked sign-in is {\"issuer\", \"sub\"}, each 1 to 512 characters"));
            }
            if let Some(other) = d.by_login(&l).filter(|o| *o != id) {
                return Err(conflict(format!("that sign-in is linked to user `{other}`")));
            }
            if !out.contains(&l) {
                out.push(l);
            }
        }
        Ok(out)
    }

    /// Team roles to give with a new or approved user, checked.
    fn initial_teams(&self, d: &Directory, c: &Caller, id: &str, v: Option<&Value>) -> Result<BTreeMap<String, TeamRole>, HttpError> {
        let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(BTreeMap::new()) };
        let teams: BTreeMap<String, TeamRole> = parse(v, "teams")?;
        for (t, r) in &teams {
            self.visible(d, c, t)?;
            self.may_assign(d, c, t, id, *r)?;
        }
        Ok(teams)
    }

    fn user_create(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let id =
            directory::new_user_id(need(args, "id")?).ok_or_else(|| bad("a user id is lower case letters, digits, `-`, `_` or `.`, at most 64"))?;
        let roles: Vec<GlobalRole> = args.get("roles").map(|r| parse(r, "roles")).transpose()?.unwrap_or_default();
        let name = arg(args, "name").map(|n| directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))).transpose()?;
        let (emails, teams) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.user_admin(&d, c) {
                return Err(forbidden("only an admin or a user-manager may add users"));
            }
            if d.users.contains_key(&id) {
                return Err(conflict(format!("the id `{id}` is taken (ids are never reused)")));
            }
            self.may_set_roles(&d, c, &id, &[], &roles)?;
            (Teams::emails(&d, &id, args.get("emails").unwrap_or(&Value::Null))?, self.initial_teams(&d, c, &id, args.get("teams"))?)
        };
        self.write(c, if_match, |d| {
            if d.users.len() >= directory::MAX_ENTRIES {
                return Err(HttpError::new(409, "this server keeps no more users"));
            }
            let u = directory::User {
                name,
                emails,
                roles,
                home: format!("{}/{id}", access::USERS),
                created: now(),
                created_by: c.id.clone(),
                ..directory::User::default()
            };
            let mut l = line("user.create", &id);
            l.insert("after".into(), json!({"emails": u.emails, "roles": u.roles, "teams": teams}));
            d.users.insert(id.clone(), u);
            for (t, r) in &teams {
                if let Some(team) = d.teams.get_mut(t) {
                    team.members.insert(id.clone(), *r);
                }
            }
            Ok((json!({"id": id}), l))
        })
    }

    /// `serve admin grant`: the operator's token makes `person` (an id or an email) an admin. An
    /// email no one has yet is a new account; someone waiting for approval is let in.
    fn admin_add(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        if !c.token {
            return Err(forbidden("only the operator's token adds an admin this way; an admin gives the role in People"));
        }
        let person = need(args, "person")?.trim().to_string();
        self.write(c, None, |d| {
            let found = d.users.get(&person).map(|_| person.clone()).or_else(|| d.by_email(&person).map(str::to_string));
            let id = match found {
                Some(id) => id,
                None => {
                    let email = directory::email(&person).ok_or_else(|| missing("user", &person))?;
                    if d.users.len() >= directory::MAX_ENTRIES {
                        return Err(HttpError::new(409, "this server keeps no more users"));
                    }
                    let id = d.id_for_email(&email);
                    let home = format!("{}/{id}", access::USERS);
                    d.users.insert(
                        id.clone(),
                        directory::User { emails: vec![email], home, created: now(), created_by: c.id.clone(), ..directory::User::default() },
                    );
                    id
                }
            };
            let u = d.users.get_mut(&id).ok_or_else(|| missing("user", &id))?;
            if !matches!(u.state, UserState::Active | UserState::Pending) {
                return Err(conflict(format!("`{id}` is disabled; enable them first")));
            }
            let before = json!({"state": enum_name(&u.state), "roles": u.roles});
            u.state = UserState::Active;
            if !u.roles.contains(&GlobalRole::Admin) {
                u.roles.push(GlobalRole::Admin);
            }
            let mut l = line("user.update", &id);
            l.insert("before".into(), before);
            l.insert("after".into(), json!({"state": "active", "roles": u.roles}));
            Ok((json!({"id": id, "roles": u.roles}), l))
        })
    }

    fn user_update(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let id = need(args, "id")?.to_string();
        let (emails, roles, logins) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let u = d.users.get(&id).filter(|u| u.state != UserState::Deleted).ok_or_else(|| missing("user", &id))?;
            self.may_manage(&d, c, &id)?;
            let emails = args.get("emails").map(|v| Teams::emails(&d, &id, v)).transpose()?;
            let roles: Option<Vec<GlobalRole>> = args.get("roles").map(|r| parse(r, "roles")).transpose()?;
            if let Some(r) = &roles {
                self.may_set_roles(&d, c, &id, &u.roles, r)?;
            }
            let logins = args.get("logins").map(|v| self.logins(&d, c, &id, v)).transpose()?;
            (emails, roles, logins)
        };
        let name = arg(args, "name").map(|n| directory::display_name(n).ok_or_else(|| bad("a name is 1 to 256 visible characters"))).transpose()?;
        self.write(c, if_match, |d| {
            let u = d.users.get_mut(&id).ok_or_else(|| missing("user", &id))?;
            let before = json!({"name": u.name, "emails": u.emails, "roles": u.roles, "logins": u.logins});
            if let Some(n) = name {
                u.name = Some(n);
            }
            if let Some(e) = emails {
                u.emails = e;
            }
            if let Some(r) = roles {
                u.roles = r;
            }
            if let Some(l) = logins {
                u.logins = l;
            }
            let mut l = line("user.update", &id);
            l.insert("before".into(), before);
            l.insert("after".into(), json!({"name": u.name, "emails": u.emails, "roles": u.roles, "logins": u.logins}));
            Ok((Teams::user_json(&id, u), l))
        })
    }

    fn user_approve(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        let id = need(args, "id")?.to_string();
        let new_id = match arg(args, "new_id") {
            Some(n) => directory::new_user_id(n).ok_or_else(|| bad("a user id is lower case letters, digits, `-`, `_` or `.`, at most 64"))?,
            None => id.clone(),
        };
        let roles: Vec<GlobalRole> = args.get("roles").map(|r| parse(r, "roles")).transpose()?.unwrap_or_default();
        let teams = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let u = d.users.get(&id).ok_or_else(|| missing("user", &id))?;
            self.may_manage(&d, c, &id)?;
            if u.state != UserState::Pending {
                return Err(conflict(format!("`{id}` isn't waiting for approval")));
            }
            if new_id != id && d.users.contains_key(&new_id) {
                return Err(conflict(format!("the id `{new_id}` is taken")));
            }
            self.may_set_roles(&d, c, &new_id, &[], &roles)?;
            self.initial_teams(&d, c, &new_id, args.get("teams"))?
        };
        self.write(c, if_match, |d| {
            let mut u = d.users.remove(&id).ok_or_else(|| missing("user", &id))?;
            u.state = UserState::Active;
            u.roles = roles;
            // A home kept from before Teams (`users/<email>`) stays where it is.
            if u.home == format!("{}/{id}", access::USERS) {
                u.home = format!("{}/{new_id}", access::USERS);
            }
            for (t, r) in &teams {
                if let Some(team) = d.teams.get_mut(t) {
                    team.members.insert(new_id.clone(), *r);
                }
            }
            let mut l = line("user.approve", &new_id);
            l.insert("before".into(), json!({"id": id, "state": "pending"}));
            l.insert("after".into(), json!({"state": "active", "roles": u.roles, "teams": teams}));
            d.users.insert(new_id.clone(), u);
            Ok((json!({"id": new_id}), l))
        })
    }

    fn user_reject(&self, c: &Caller, id: &str, if_match: Option<u64>) -> Result<Value, HttpError> {
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.may_manage(&d, c, id)?;
        }
        self.write(c, if_match, |d| {
            let u = d.users.get_mut(id).ok_or_else(|| missing("user", id))?;
            if u.state != UserState::Pending {
                return Err(conflict(format!("`{id}` isn't waiting for approval")));
            }
            // The emails stay, so the same email is refused until an admin deletes the record.
            u.state = UserState::Deleted;
            let mut l = line("user.reject", id);
            l.insert("before".into(), json!({"state": "pending"}));
            l.insert("after".into(), json!({"state": "deleted"}));
            Ok((json!({"id": id}), l))
        })
    }

    /// Offboarding (docs/teams-design §3.2): disabled, every token deleted, every MCP session
    /// ended and every share they made revoked, all before the reply, in one audit line.
    fn user_disable(&self, env: &Env, c: &Caller, id: &str, if_match: Option<u64>) -> Result<Value, HttpError> {
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            let u = d.users.get(id).filter(|u| u.state != UserState::Deleted).ok_or_else(|| missing("user", id))?;
            self.may_manage(&d, c, id)?;
            if u.roles.contains(&GlobalRole::Admin) && u.state == UserState::Active && d.active_admins() <= 1 {
                return Err(conflict("that's the last active admin"));
            }
            if id == c.id {
                return Err(conflict("you can't disable yourself"));
            }
        }
        self.write(c, if_match, |d| {
            let u = d.users.get_mut(id).ok_or_else(|| missing("user", id))?;
            let before = enum_name(&u.state);
            u.state = UserState::Disabled;
            let mut shares = 0;
            for s in d.teams.values_mut().flat_map(|t| t.shares.iter_mut()) {
                if s.by == id && matches!(s.state, ShareState::Active | ShareState::Pending) {
                    s.state = ShareState::Revoked;
                    s.decided_by = Some(c.id.clone());
                    s.decided_at = Some(now());
                    shares += 1;
                }
            }
            let pats = env.tokens.revoke_user(id)?;
            let sessions = env.sessions.end_user(id);
            let effects = json!({"pats_revoked": pats, "sessions_ended": sessions, "shares_revoked": shares});
            let mut l = line("user.disable", id);
            l.insert("before".into(), json!({"state": before}));
            l.insert("after".into(), json!({"state": "disabled"}));
            l.insert("effects".into(), effects.clone());
            Ok((effects, l))
        })
    }

    fn user_enable(&self, c: &Caller, id: &str, if_match: Option<u64>) -> Result<Value, HttpError> {
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.may_manage(&d, c, id)?;
        }
        self.write(c, if_match, |d| {
            let u = d.users.get_mut(id).ok_or_else(|| missing("user", id))?;
            if u.state != UserState::Disabled {
                return Err(conflict(format!("`{id}` isn't disabled")));
            }
            u.state = UserState::Active;
            let mut l = line("user.enable", id);
            l.insert("before".into(), json!({"state": "disabled"}));
            l.insert("after".into(), json!({"state": "active"}));
            Ok((json!({"id": id}), l))
        })
    }

    fn user_delete(&self, env: &Env, c: &Caller, id: &str, home: &str, if_match: Option<u64>) -> Result<Value, HttpError> {
        let (src, dest) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let u = d.users.get(id).ok_or_else(|| missing("user", id))?;
            self.may_manage(&d, c, id)?;
            if u.state != UserState::Disabled {
                return Err(conflict("disable the user first; only a disabled user is deleted"));
            }
            let src = env.root.join(&u.home);
            let dest = match home.split_once(':') {
                Some(("transfer", other)) => {
                    let o = d.users.get(other).filter(|o| o.state == UserState::Active && other != id).ok_or_else(|| missing("user", other))?;
                    Some(env.root.join(&o.home).join(format!("from-{id}")))
                }
                None if home == "archive" => Some(env.root.join(directory::ARCHIVE).join(id)),
                None if home == "trash" => None,
                _ => return Err(bad("`home` is transfer:<id>, archive or trash")),
            };
            if dest.as_ref().is_some_and(|p| std::fs::symlink_metadata(p).is_ok()) {
                return Err(conflict("the home's new place is taken"));
            }
            (src, dest)
        };
        self.write(c, if_match, |d| {
            let u = d.users.get_mut(id).ok_or_else(|| missing("user", id))?;
            let home_rel = u.home.clone();
            if std::fs::symlink_metadata(&src).is_ok_and(|m| m.is_dir()) {
                match &dest {
                    Some(dest) => {
                        if let Some(p) = dest.parent() {
                            std::fs::create_dir_all(p).map_err(|e| HttpError::new(500, format!("could not move the home: {e}")))?;
                        }
                        trash::move_item(&src, dest).map_err(|e| HttpError::new(500, format!("could not move the home: {e}")))?;
                    }
                    None => {
                        self.trash.put(&src, &home_rel, &c.id, None, now())?;
                    }
                }
            }
            let emails = std::mem::take(&mut u.emails);
            u.state = UserState::Deleted;
            u.roles.clear();
            let mut removed = Vec::new();
            for (tid, t) in d.teams.iter_mut() {
                if t.members.remove(id).is_some() {
                    removed.push(tid.clone());
                }
                for p in t.projects.values_mut() {
                    p.members.remove(id);
                }
                for s in t.shares.iter_mut().filter(|s| s.to == format!("user:{id}") || s.by == id) {
                    if s.state == ShareState::Active || s.state == ShareState::Pending {
                        s.state = ShareState::Revoked;
                    }
                }
            }
            for m in d.groups.values_mut() {
                m.retain(|x| x != id);
            }
            for g in d.grants.iter_mut() {
                g.who.retain(|x| x != id);
            }
            d.grants.retain(|g| !g.who.is_empty());
            let mut l = line("user.delete", id);
            l.insert("before".into(), json!({"state": "disabled", "emails": emails}));
            l.insert("after".into(), json!({"state": "deleted", "home": home}));
            l.insert("effects".into(), json!({"teams_left": removed}));
            Ok((json!({"id": id, "home": home}), l))
        })
    }

    fn settings_update(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        self.need_admin(c)?;
        self.write(c, if_match, |d| {
            let before = serde_json::to_value(&d.settings).unwrap_or_default();
            if let Some(s) = args.get("signup") {
                let mut signup: directory::Signup = parse(s, "signup")?;
                for dom in signup.auto_accept_domains.iter_mut() {
                    *dom = dom.trim().to_ascii_lowercase();
                    if dom.is_empty() || !dom.contains('.') || dom.contains(['@', '/', ' ']) || dom.len() > 253 {
                        return Err(bad(format!("`{dom}` is not a domain")));
                    }
                }
                d.settings.signup = signup;
            }
            if args.get("group_roles").is_some() {
                return Err(bad("sign-in groups no longer give server roles: give the role to each person (`PATCH /admin/users/{id}`)"));
            }
            if let Some(v) = args.get("default_others") {
                d.settings.default_others = parse(v, "default_others")?;
            }
            if let Some(n) = num(args, "trash_days") {
                if !(1..=3650).contains(&n) {
                    return Err(bad("`trash_days` is 1 to 3650"));
                }
                d.settings.trash_days = n as u32;
            }
            if let Some(v) = args.get("versions") {
                // Retention lets versions go: the resolver says who may set it (an active admin).
                if !c.token && !d.may(directory::TEAMS, &c.id, &c.groups, now(), resolve::ItemAction::PruneVersions) {
                    return Err(forbidden("only an admin may change version retention"));
                }
                // A partial object changes only what it names.
                let mut merged = serde_json::to_value(&d.settings.versions).unwrap_or_default();
                if let (Some(to), Some(from)) = (merged.as_object_mut(), v.as_object()) {
                    for (k, x) in from {
                        to.insert(k.clone(), x.clone());
                    }
                }
                let versions: directory::VersionSettings = parse(&merged, "versions")?;
                versions.check().map_err(bad)?;
                d.settings.versions = versions;
            }
            if let Some(v) = args.get("apps") {
                let apps: directory::AppPolicy = parse(v, "apps")?;
                apps.check().map_err(bad)?;
                d.settings.apps = apps;
            }
            let mut l = line("settings.update", "settings");
            l.insert("before".into(), before);
            l.insert("after".into(), serde_json::to_value(&d.settings).unwrap_or_default());
            let mut v = serde_json::to_value(&d.settings).unwrap_or_default();
            v["version"] = json!(d.version + 1);
            Ok((v, l))
        })
    }

    fn grants_put(&self, c: &Caller, args: &Value, if_match: Option<u64>) -> Result<Value, HttpError> {
        self.need_admin(c)?;
        let grants: Vec<directory::Grant> = parse(args.get("grants").unwrap_or(&Value::Null), "grants")?;
        if grants.len() > directory::MAX_ENTRIES {
            return Err(bad("too many grants"));
        }
        let mut checked = Vec::new();
        for mut g in grants {
            g.path = g.path.trim_matches('/').to_string();
            super::files::check_folder(&g.path).map_err(|e| bad(e.message))?;
            if g.who.is_empty() || g.who.len() > directory::MAX_ENTRIES {
                return Err(bad(format!("grant `{}`: `who` names nobody", g.path)));
            }
            for w in g.who.iter_mut() {
                *w = match w.trim() {
                    "*" => "*".to_string(),
                    x => match x.strip_prefix("group:") {
                        Some(gr) => format!("group:{}", access::group_name(gr).ok_or_else(|| bad("a group name"))?),
                        None => access::user_id(x).ok_or_else(|| bad(format!("`{x}` is not a user")))?,
                    },
                };
            }
            checked.push(g);
        }
        self.write(c, if_match, |d| {
            let mut l = line("grants.put", "grants");
            l.insert("before".into(), json!(d.grants));
            l.insert("after".into(), json!(checked));
            d.grants = checked;
            Ok((json!({"grants": d.grants}), l))
        })
    }
}

/// Folders that only admins remove or move: `teams`, `users`, `archive`, a team's folder, a home.
fn protected(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        [top] => matches!(*top, "teams" | "users" | "archive"),
        ["teams", _] | ["users", _] => true,
        ["archive", ..] => true,
        _ => false,
    }
}

fn num(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

fn state_ok(state: UserState) -> Result<(), HttpError> {
    match state {
        UserState::Active => Ok(()),
        UserState::Pending => {
            Err(HttpError::new(403, "an admin has to let you in first; you'll get access once they approve you").with_code("pending"))
        }
        UserState::Disabled => Err(HttpError::new(403, "this account is disabled").with_code("disabled")),
        UserState::Deleted => Err(HttpError::new(403, "this account was removed; ask an admin").with_code("disabled")),
    }
}

/// The design file `rel` when `c` may at least view it; anything else is 404, so a hidden
/// item looks like a missing one.
fn viewable(env: &Env, c: &Caller, rel: &str) -> Result<Vec<u8>, HttpError> {
    let gone = || HttpError::new(404, format!("{rel}: no such file"));
    let list = c.reach.list_scope(env.root, &c.scope);
    let path = env.store.resolve(&list, rel, false, false).map_err(|e| if e.status == 400 || e.status == 415 { e } else { gone() })?;
    solidcraft_engine::io::vfs::read(&path.to_string_lossy(), solidcraft_engine::io::MAX_DESIGN_BYTES).map_err(|_| gone())
}

/// `GET /preview/{path}`: the design's stored display meshes, for view, read or write reach.
fn preview(env: &Env, c: &Caller, rel: &str) -> Result<Value, HttpError> {
    let bytes = viewable(env, c, rel)?;
    let p = solidcraft_engine::io::read_design_preview(&bytes).ok_or_else(|| HttpError::new(404, format!("{rel}: saved without a preview")))?;
    Ok(json!({"meshes": p.meshes}))
}

/// `GET /thumbnail/{path}`: the PNG picture stored in the design, for view, read or write reach.
pub fn thumbnail(env: &Env, c: &Caller, rel: &str) -> Result<Vec<u8>, HttpError> {
    let bytes = viewable(env, c, rel)?;
    solidcraft_engine::io::read_design_thumbnail(&bytes).ok_or_else(|| HttpError::new(404, format!("{rel}: saved without a picture")))
}

/// The directory written whole, through a temporary file and a rename, keeping [`BACKUPS`].
fn save(state: &Path, d: &Directory) -> Result<(), HttpError> {
    let fail = |e: std::io::Error| HttpError::new(500, format!("could not keep the directory: {e}"));
    let text = toml::to_string_pretty(d).map_err(|e| HttpError::new(500, format!("could not write the directory: {e}")))?;
    let file = state.join(DIRECTORY);
    let tmp = state.join("directory.toml.tmp");
    std::fs::write(&tmp, text).map_err(fail)?;
    if file.exists() {
        for n in (1..BACKUPS).rev() {
            let _ = std::fs::rename(state.join(format!("{DIRECTORY}.bak.{n}")), state.join(format!("{DIRECTORY}.bak.{}", n + 1)));
        }
        let _ = std::fs::copy(&file, state.join(format!("{DIRECTORY}.bak.1")));
    }
    std::fs::rename(&tmp, &file).map_err(fail)
}

/// A REST call under `/api/v1/` as an operation and its arguments, or `None` when it isn't a
/// Teams call. `rest` is the path after `/api/v1/`.
pub fn route(method: &str, rest: &str, query: &[(String, String)], body: Value) -> Option<(&'static str, Value)> {
    let mut args = match body {
        Value::Object(m) => Value::Object(m),
        _ => json!({}),
    };
    for (k, v) in query {
        if args.get(k).is_none() {
            args[k.as_str()] = json!(v);
        }
    }
    let parts: Vec<&str> = rest.split('/').collect();
    let mut set = |k: &str, v: &str| args[k] = json!(v);
    let op = match (method, parts.as_slice()) {
        ("GET", ["me"]) => "me",
        ("GET", ["abilities"]) => "abilities",
        ("GET", ["access"]) => "access",
        ("GET", ["teams"]) => "teams.list",
        ("POST", ["teams"]) => "teams.create",
        (m, ["teams", t]) => {
            set("team", t);
            match m {
                "GET" => "teams.get",
                "PATCH" => "teams.update",
                "DELETE" => "teams.delete",
                _ => return None,
            }
        }
        ("GET", ["teams", t, "members", "effective"]) => {
            set("team", t);
            "members.effective"
        }
        (m, ["teams", t, "links"]) => {
            set("team", t);
            match m {
                "GET" => "links.list",
                "POST" => "links.create",
                _ => return None,
            }
        }
        (m, ["teams", t, "links", l]) => {
            set("team", t);
            match (m, l.split_once(':')) {
                ("POST", Some((id, "approve"))) => {
                    set("id", id);
                    "links.approve"
                }
                ("POST", Some((id, "deny"))) => {
                    set("id", id);
                    "links.deny"
                }
                ("DELETE", None) => {
                    set("id", l);
                    "links.revoke"
                }
                _ => return None,
            }
        }
        ("GET", ["activity"]) => "activity",
        ("GET", ["library"]) => "library",
        ("GET", ["attention"]) => "attention",
        ("POST", ["me", "recent"]) => "recent.add",
        ("DELETE", ["me", "recent"]) => "recent.clear",
        ("POST", ["presence"]) => "presence.mark",
        ("GET", ["versions", ..]) => {
            set("path", rest.strip_prefix("versions/")?);
            "versions.list"
        }
        ("POST", ["versions", ..]) => {
            let path = rest.strip_prefix("versions/")?;
            match (path.strip_suffix(":promote"), path.strip_suffix(":compare")) {
                (Some(path), _) => {
                    set("path", path);
                    "versions.promote"
                }
                (_, Some(path)) => {
                    set("path", path);
                    "versions.compare"
                }
                _ => return None,
            }
        }
        (m @ ("GET" | "DELETE"), ["compare", id]) => {
            set("id", id);
            if m == "GET" { "compare.status" } else { "compare.cancel" }
        }
        (m @ ("POST" | "DELETE"), ["reservations", ..]) => {
            set("path", rest.strip_prefix("reservations/")?);
            if m == "POST" { "reservations.reserve" } else { "reservations.release" }
        }
        ("GET", ["notifications"]) => "notifications",
        ("POST", ["notifications:read"]) => "notifications.read",
        (m, ["comments", ..]) => {
            let all = rest.strip_prefix("comments/")?;
            // `{path}/{id}` when the last part is a comment's id (`c-…`), else `{path}`.
            let (path, last) = all.rsplit_once('/').filter(|(_, l)| l.starts_with("c-")).map_or((all, None), |(p, l)| (p, Some(l)));
            set("path", path);
            match (m, last.map(|l| l.split_once(':').unwrap_or((l, "")))) {
                ("GET", None) => "comments.list",
                ("POST", None) => "comments.add",
                ("PATCH", Some((id, ""))) => {
                    set("id", id);
                    "comments.update"
                }
                ("DELETE", Some((id, ""))) => {
                    set("id", id);
                    "comments.delete"
                }
                ("POST", Some((id, action @ ("resolve" | "reopen")))) => {
                    set("id", id);
                    set("resolved", if action == "resolve" { "true" } else { "false" });
                    "comments.resolve"
                }
                _ => return None,
            }
        }
        (m, ["teams", t, "members", u]) => {
            set("team", t);
            set("user", u);
            match m {
                "PUT" => "members.set",
                "DELETE" => "members.remove",
                _ => return None,
            }
        }
        ("POST", ["teams", t, "projects"]) => {
            set("team", t);
            "projects.create"
        }
        ("PATCH", ["teams", t, "projects", p]) => {
            set("team", t);
            set("project", p);
            "projects.update"
        }
        (m, ["teams", t, "shares"]) => {
            set("team", t);
            match m {
                "GET" => "shares.list",
                "POST" => "shares.create",
                _ => return None,
            }
        }
        (m, ["teams", t, "shares", s]) => {
            set("team", t);
            match (m, s.split_once(':')) {
                ("POST", Some((id, "approve"))) => {
                    set("id", id);
                    "shares.approve"
                }
                ("POST", Some((id, "deny"))) => {
                    set("id", id);
                    "shares.deny"
                }
                ("DELETE", None) => {
                    set("id", s);
                    "shares.revoke"
                }
                _ => return None,
            }
        }
        ("GET", ["teams", t, "activity"]) => {
            set("team", t);
            "team.activity"
        }
        ("GET", ["shares", "pending"]) => "shares.pending",
        ("POST", ["files", ..]) => {
            let from = rest.strip_prefix("files/")?.strip_suffix(":move")?;
            set("from", from);
            "files.move"
        }
        ("DELETE", ["folder", ..]) => {
            set("path", rest.strip_prefix("folder/")?);
            "folder.delete"
        }
        ("GET", ["preview", ..]) => {
            set("path", rest.strip_prefix("preview/")?);
            "preview"
        }
        ("GET", ["item", ..]) => {
            set("path", rest.strip_prefix("item/")?);
            "item"
        }
        ("GET", ["owners"]) => "owners.get",
        ("GET", ["owners", ..]) => {
            set("path", rest.strip_prefix("owners/")?);
            "owners.get"
        }
        ("PUT", ["owners", ..]) => {
            set("path", rest.strip_prefix("owners/")?);
            "owners.set"
        }
        ("GET", ["trash"]) => "trash.list",
        ("POST", ["trash", s]) => {
            set("id", s.strip_suffix(":restore")?);
            "trash.restore"
        }
        ("DELETE", ["trash", id]) => {
            set("id", id);
            "trash.purge"
        }
        ("GET", ["admin", "users"]) => "users.list",
        ("POST", ["admin", "users"]) => "users.create",
        (m, ["admin", "users", u]) => match (m, u.split_once(':')) {
            ("GET", None) => {
                set("id", u);
                "users.get"
            }
            ("PATCH", None) => {
                set("id", u);
                "users.update"
            }
            ("DELETE", None) => {
                set("id", u);
                "users.delete"
            }
            ("POST", Some((id, action))) => {
                set("id", id);
                match action {
                    "approve" => "users.approve",
                    "reject" => "users.reject",
                    "disable" => "users.disable",
                    "enable" => "users.enable",
                    _ => return None,
                }
            }
            _ => return None,
        },
        ("GET", ["admin", "users", u, "tokens"]) => {
            set("user", u);
            "tokens.list"
        }
        ("DELETE", ["admin", "tokens", id]) => {
            set("id", id);
            "tokens.revoke"
        }
        ("GET", ["admin", "sessions"]) => "sessions.list",
        ("DELETE", ["admin", "sessions", id]) => {
            set("id", id);
            "sessions.end"
        }
        ("GET", ["admin", "settings"]) => "settings.get",
        ("PATCH", ["admin", "settings"]) => "settings.update",
        ("POST", ["admin", "admins"]) => "admins.add",
        ("GET", ["admin", "grants"]) => "grants.get",
        ("PUT", ["admin", "grants"]) => "grants.put",
        ("GET", ["admin", "audit"]) => "audit.query",
        ("GET", ["admin", "audit", "verify"]) => "audit.verify",
        ("GET", ["admin", "storage"]) => "storage",
        _ => return None,
    };
    Some((op, args))
}

/// The MCP tools and the operation each runs, with a line on what it does.
pub const TOOLS: &[(&str, &str, &str)] = &[
    ("teams_whoami", "me", "Who you are on this server: roles, teams and what you reach."),
    ("teams_list", "teams.list", "The teams you can see."),
    ("teams_get", "teams.get", "One team {team}: settings, members, projects and role abilities."),
    ("teams_create", "teams.create", "Make a team {id, name, others?} (admin)."),
    (
        "teams_update",
        "teams.update",
        "Change a team's settings {team, name?, others?, share_policy?, default_role?, abilities?, link_group?, link_role?}.",
    ),
    ("teams_set_member", "members.set", "Add someone to a team or change their role {team, user, role?}."),
    ("teams_remove_member", "members.remove", "Take someone out of a team {team, user}."),
    ("shares_list", "shares.list", "A team's shares {team, state?}."),
    ("shares_create", "shares.create", "Share a file or folder of a team {team, path, to: user:<id>|team:<id>, can: view|read|write, expires?}."),
    ("shares_approve", "shares.approve", "Approve a pending share {team, id}."),
    ("shares_deny", "shares.deny", "Deny a pending share {team, id}."),
    ("shares_revoke", "shares.revoke", "Revoke a share {team, id}."),
    ("shares_pending", "shares.pending", "Shares waiting for your approval."),
    ("files_move", "files.move", "Rename or move a file or folder {from, to}."),
    ("trash_list", "trash.list", "What you can restore from the trash."),
    ("trash_restore", "trash.restore", "Restore an item from the trash {id}."),
    ("users_list", "users.list", "Users {state?, role?, q?} (admin, user-manager)."),
    ("users_get", "users.get", "One user {id}."),
    ("users_create", "users.create", "Add a user {id, name?, emails, roles?, teams?}."),
    ("users_update", "users.update", "Change a user {id, name?, emails?, roles?, logins?}."),
    ("users_approve", "users.approve", "Let a pending user in {id, new_id?, roles?, teams?}."),
    ("users_disable", "users.disable", "Disable a user and revoke their tokens, sessions and shares {id}."),
    ("users_enable", "users.enable", "Enable a disabled user's login {id}."),
    ("users_delete", "users.delete", "Delete a disabled user {id, home: transfer:<id>|archive|trash}."),
    ("audit_query", "audit.query", "Read the audit log {actor?, target?, action?, team?, since?, limit?}."),
    ("teams_members_effective", "members.effective", "Each person's role in a team and where it comes from {team, project?}."),
    ("access", "access", "Someone's effective access at a path and where each part comes from {path, user?}."),
    ("comments_list", "comments.list", "A file's comments {path}."),
    ("comments_add", "comments.add", "Comment on a file {path, text, pin?: {point, normal?, view?}, parent?}."),
    ("comments_update", "comments.update", "Edit a comment's text {path, id, text}."),
    ("comments_resolve", "comments.resolve", "Resolve or reopen a thread {path, id, resolved}."),
    ("comments_delete", "comments.delete", "Delete a comment and its replies {path, id}."),
    ("links_list", "links.list", "A team's share links {team, path?, state?}."),
    ("links_create", "links.create", "Make a share link {team, path, mode: view|download, expires?, password?}; the URL is shown once."),
    ("links_approve", "links.approve", "Approve a pending share link {team, id}."),
    ("links_deny", "links.deny", "Deny a pending share link {team, id}."),
    ("links_revoke", "links.revoke", "Revoke a share link {team, id}."),
    ("activity", "activity", "Recent activity you can see {team?, path?, since?, limit?}."),
    ("notifications", "notifications", "Your notifications {all?}."),
    ("notifications_read", "notifications.read", "Mark your notifications read {seq?}."),
    ("preview", "preview", "A design's display meshes, never its file {path}."),
    (
        "library",
        "library",
        "The Parts library: with no location, the sources you can pick; else one page {location: path:<folder>|recent|shared, limit?, sort?: name|modified, order?: asc|desc, filter?, cursor?}.",
    ),
    ("attention", "attention", "Your unread notifications, counted by library source."),
    ("versions_list", "versions.list", "A file's saved versions, newest first, and its reservation {path}."),
    ("versions_promote", "versions.promote", "Make an old version current again, as a new version {path, version, note?}."),
    (
        "versions_compare",
        "versions.compare",
        "Start comparing two versions of a design, body by body {path, a, b, tolerance?}; answers a job to follow with compare_status.",
    ),
    ("compare_status", "compare.status", "How far a compare got {id}; once it's done, what changed (or why it couldn't be compared), given once."),
    ("compare_cancel", "compare.cancel", "Cancel a compare {id}."),
    ("reservations_reserve", "reservations.reserve", "Reserve a file so nobody else saves over it {path}."),
    (
        "reservations_release",
        "reservations.release",
        "Release your reservation of a file {path, mine?}; on someone else's, breaks it (needs reservations.break, audited) unless mine is true.",
    ),
];

/// The MCP tool definitions (`tools/list`).
pub fn tool_definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, _, desc)| json!({"name": name, "description": desc, "inputSchema": {"type": "object", "additionalProperties": true}}))
        .collect()
}

#[cfg(test)]
mod sign_in_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_the_servers_token_made_lists_as_inactive_and_gives_nothing() {
        let mut d = Directory::default();
        d.users.insert("cat".into(), directory::User { home: "users/cat".into(), ..directory::User::default() });
        let mut t = directory::Team { name: "Alpha".into(), ..directory::Team::default() };
        let made = Share {
            id: "s1".into(),
            path: "teams/alpha/v.sc".into(),
            to: "user:cat".into(),
            can: Level::View,
            by: "admin".into(),
            ..Share::default()
        };
        t.shares.push(made.clone());
        d.teams.insert("alpha".into(), t);
        let listed = Teams::share_listed(&d, &made);
        assert_eq!((listed["state"].clone(), listed["inactive_reason"].clone()), (json!("inactive"), json!(Teams::NO_SHARER)));
        assert_eq!(d.access("teams/alpha/v.sc", "cat", &[], 10).level, Level::None, "still ignored, as before");
    }

    #[test]
    fn rest_paths_map_to_operations() {
        let r = |m: &str, p: &str| route(m, p, &[], json!({}));
        assert_eq!(r("GET", "me").map(|x| x.0), Some("me"));
        let (op, a) = r("POST", "teams/fixtures/shares/abc:approve").unwrap();
        assert_eq!((op, a["team"].as_str(), a["id"].as_str()), ("shares.approve", Some("fixtures"), Some("abc")));
        let (op, a) = r("POST", "files/teams/x/a b.sc:move").unwrap();
        assert_eq!((op, a["from"].as_str()), ("files.move", Some("teams/x/a b.sc")));
        assert_eq!(r("POST", "admin/users/jdoe:disable").map(|x| x.0), Some("users.disable"));
        assert_eq!(r("POST", "admin/users/jdoe:explode"), None);
        assert_eq!(r("GET", "files/x.sc"), None, "the files API keeps its own calls");
        assert!(protected("teams/x") && protected("users/ann") && protected("archive/users/x") && !protected("teams/x/sub"));
    }

    /// Deny unless listed (upstream draft #7684's rule): every operation a route or an MCP tool
    /// reaches has a row in [`OPS`], and what a Viewer may run is this list exactly. A new
    /// operation fails here until someone decides what a Viewer gets from it.
    #[test]
    fn every_operation_is_classified_and_a_viewer_gets_only_what_is_listed() {
        for (tool, op, _) in TOOLS {
            assert!(OPS.iter().any(|o| o.0 == *op), "MCP tool {tool} runs {op}, which has no row in OPS");
        }
        let routes = [
            ("GET", "teams/t/members/effective"),
            ("POST", "teams/t/links"),
            ("GET", "teams/t/links"),
            ("POST", "teams/t/links/l-1:approve"),
            ("POST", "teams/t/links/l-1:deny"),
            ("DELETE", "teams/t/links/l-1"),
            ("GET", "activity"),
            ("GET", "notifications"),
            ("POST", "notifications:read"),
            ("GET", "comments/teams/t/a.sc"),
            ("POST", "comments/teams/t/a.sc"),
            ("PATCH", "comments/teams/t/a.sc/c-1"),
            ("DELETE", "comments/teams/t/a.sc/c-1"),
            ("POST", "comments/teams/t/a.sc/c-1:resolve"),
            ("POST", "comments/teams/t/a.sc/c-1:reopen"),
            ("GET", "me"),
            ("DELETE", "teams/t/members/u"),
            ("GET", "admin/audit/verify"),
            ("GET", "library"),
            ("GET", "attention"),
            ("POST", "me/recent"),
            ("DELETE", "me/recent"),
            ("GET", "versions/teams/t/a b/c.sc"),
            ("POST", "versions/teams/t/a.sc:compare"),
            ("GET", "compare/cmp-1"),
            ("DELETE", "compare/cmp-1"),
            ("POST", "versions/teams/t/a.sc:promote"),
            ("POST", "reservations/teams/t/a.sc"),
            ("DELETE", "reservations/teams/t/a.sc"),
        ];
        for (m, p) in routes {
            let (op, _) = route(m, p, &[], json!({})).unwrap_or_else(|| panic!("{m} {p}: no route"));
            assert!(OPS.iter().any(|o| o.0 == op), "{m} {p} runs {op}, which has no row in OPS");
        }
        let (op, a) = route("POST", "comments/teams/t/a b/c.sc/c-9:reopen", &[], json!({})).unwrap();
        assert_eq!(
            (op, a["path"].as_str(), a["id"].as_str(), a["resolved"].as_str()),
            ("comments.resolve", Some("teams/t/a b/c.sc"), Some("c-9"), Some("false"))
        );
        let viewer = directory::default_abilities(TeamRole::Viewer);
        let may: Vec<&str> = OPS
            .iter()
            .filter(|(_, g, _)| match g {
                Gate::Any => true,
                Gate::Team(a) | Gate::Path(a) => viewer.contains(a),
                Gate::Global => false,
            })
            .map(|o| o.0)
            .collect();
        assert_eq!(
            may,
            [
                "me",
                "abilities",
                "teams.list",
                "teams.get",
                "members.effective",
                "access",
                "shares.list",
                "shares.pending",
                "links.list",
                "team.activity",
                "activity",
                "notifications",
                "notifications.read",
                "comments.list",
                "comments.add",
                "comments.update",
                "comments.resolve",
                "comments.delete",
                "trash.list",
                "preview",
                "item",
                "owners.get",
                "library",
                "recent.add",
                "recent.clear",
                "presence.mark",
                "attention",
                "versions.list",
                "compare.status",
                "compare.cancel",
                "reservations.release",
            ],
            "what a Viewer may run changed: decide it here"
        );
        let mut names: Vec<&str> = OPS.iter().map(|o| o.0).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), OPS.len(), "one row per operation");
    }
}
