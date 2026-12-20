//! Git behind the team server (docs/design/hub-sources.md, "Git behind the team server"). A project
//! linked to a repository keeps working the way every project does: people save, reserve, version
//! and compare through Teams, and the resolver decides who may do what. The repository is where its
//! history and storage live. Nothing goes to the host until someone presses Sync; a pull brings in
//! what others pushed, as new versions. Binary files are never merged: a file changed on both sides
//! (or reserved here while it changed there) waits for a person to choose.
//!
//! The server's own Git folder for a project is `--state/git/<team>/<project>/repo.git`, with the
//! project folder as its work tree, so nothing but people's files is ever in the project or the
//! repository.

pub mod host;
pub mod import;
mod review;
pub mod run;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::http::{Body, HttpError, Response};
use super::directory::{Ability, Directory, GitOrg, GitRepo, Level, TeamRole};
use super::resolve::ItemAction;
use super::{Caller, Env, Teams, bad, broken, forbidden, line, missing, need, now};
use host::Host;
use run::Repo;

/// Sync attempts when someone pushes between our fetch and our push.
const TRIES: usize = 3;
/// The most files one pull brings in, and one sync sends.
const MAX_FILES: usize = 5000;
/// The most commits of one file turned into versions by one pull.
const MAX_COMMITS_PER_FILE: usize = 50;
/// The longest commit message taken from a person.
const MAX_MESSAGE: usize = 2000;
const STATE: &str = "state.json";

/// What the server knows about Git: the hosts, people's tokens for them, and which projects are
/// busy syncing.
pub struct Git {
    pub config: host::Config,
    pub tokens: host::Tokens,
    dir: PathBuf,
    busy: Mutex<BTreeSet<String>>,
    lfs: OnceLock<bool>,
}

impl Git {
    pub fn open(state: &Path) -> Git {
        Git {
            config: host::Config::default(),
            tokens: host::Tokens::open(state),
            dir: state.join("git"),
            busy: Mutex::new(BTreeSet::new()),
            lfs: OnceLock::new(),
        }
    }
}

/// A file that changed on both sides, or on the Git side while someone here holds it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Conflict {
    pub path: String,
    /// `changed` (both sides), `reserved` (held here) or `locked` (held in Git by someone else).
    pub kind: String,
    /// Their side; `None` when they deleted it.
    pub theirs: Option<Theirs>,
    /// SHA-256 of our file when the conflict began; `None` when ours was deleted.
    pub ours: Option<String>,
    pub since: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Theirs {
    pub commit: String,
    /// SHA-256 of their bytes in the versions store; `None` when they deleted the file.
    pub hash: Option<String>,
    pub author: String,
    pub email: String,
    pub time: u64,
    pub message: String,
}

/// Changes sent for review because the person may not push to the project's branch.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Review {
    pub branch: String,
    pub head: String,
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    pub by: String,
    pub since: u64,
    /// The branch's commit when the change started (approving is blocked if one of its files
    /// changed there since).
    #[serde(default)]
    pub base: Option<String>,
    /// `waiting` or `sent_back`.
    #[serde(default = "waiting")]
    pub state: String,
    /// Why it was sent back.
    #[serde(default)]
    pub note: String,
}

fn waiting() -> String {
    "waiting".into()
}

/// An LFS lock on the host.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Lock {
    pub id: String,
    pub path: String,
    pub owner: String,
    /// The Teams user who took it through the Hub, if one did.
    #[serde(default)]
    pub ours: Option<String>,
}

/// Where a linked project stands against its repository.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct State {
    /// The branch commit the project folder was last brought level with.
    #[serde(default)]
    pub synced: Option<String>,
    #[serde(default)]
    pub last_pull: u64,
    #[serde(default)]
    pub last_sync: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    /// Files left alone, and why (a link, a submodule, LFS without `git lfs` here).
    #[serde(default)]
    pub skipped: BTreeMap<String, String>,
    #[serde(default)]
    pub reviews: Vec<Review>,
    #[serde(default)]
    pub locks: Vec<Lock>,
    /// Whether the host answers LFS lock calls for this repository.
    #[serde(default)]
    pub lockable: bool,
    /// Files reserved here whose LFS lock someone else took meanwhile, and who.
    #[serde(default)]
    pub lock_lost: BTreeMap<String, String>,
}

/// Who a call to the host is made as.
struct Who {
    login: String,
    header: Option<String>,
    token: Option<String>,
    own: bool,
}

/// What a pull brought in.
#[derive(Default)]
struct Pulled {
    received: Vec<Value>,
    conflicts: Vec<String>,
    deleted: Vec<String>,
}

fn upstream(e: impl std::fmt::Display) -> HttpError {
    HttpError::new(502, e.to_string()).with_code("git")
}

fn internal(e: impl std::fmt::Display) -> HttpError {
    HttpError::new(500, e.to_string())
}

/// The empty tree's id (written, so diffs against it work in any object format).
fn empty_tree(r: &Repo) -> Result<String, HttpError> {
    r.with_input(&["mktree"], b"").map(|o| String::from_utf8_lossy(&o).trim().to_string()).map_err(internal)
}

fn sha256_file(p: &Path) -> Option<String> {
    use sha2::Digest as _;
    let bytes = std::fs::read(p).ok()?;
    Some(sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// `<stem> (conflict, <author>, <date>).<ext>` next to `rel`.
fn conflict_name(rel: &str, author: &str, time: u64) -> String {
    let (dir, name) = rel.rsplit_once('/').map_or(("", rel), |(d, n)| (d, n));
    let (stem, ext) = name.rsplit_once('.').map_or((name, ""), |(s, e)| (s, e));
    let days = time / 86_400;
    let (y, m, d) = civil(days as i64);
    let author: String = author.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':')).take(60).collect();
    let file = if ext.is_empty() {
        format!("{stem} (conflict, {author}, {y:04}-{m:02}-{d:02})")
    } else {
        format!("{stem} (conflict, {author}, {y:04}-{m:02}-{d:02}).{ext}")
    };
    if dir.is_empty() { file } else { format!("{dir}/{file}") }
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
pub(super) fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// HMAC-SHA256, hex (the host's webhook signature).
pub fn hmac_hex(key: &[u8], msg: &[u8]) -> String {
    use sha2::Digest as _;
    let mut k = [0u8; 64];
    let short;
    let key = if key.len() > 64 {
        short = sha2::Sha256::digest(key);
        short.as_slice()
    } else {
        key
    };
    for (slot, b) in k.iter_mut().zip(key) {
        *slot = *b;
    }
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let inner = sha2::Sha256::new().chain_update(&ipad).chain_update(msg).finalize();
    let outer = sha2::Sha256::new().chain_update(&opad).chain_update(inner).finalize();
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

impl Teams {
    /// The Git hosts this server reads from `serve --git FILE`.
    pub fn set_git_config(&mut self, config: host::Config) {
        self.git.config = config;
    }

    pub fn git_pull_minutes(&self) -> u32 {
        if self.git.config.hosts.is_empty() { 0 } else { self.git.config.pull_minutes }
    }

    fn git_host(&self, id: &str) -> Result<&Host, HttpError> {
        self.git.config.host(id).ok_or_else(|| missing("Git host", id))
    }

    /// Whether `git lfs` runs on this server.
    fn lfs_here(&self) -> bool {
        *self.git.lfs.get_or_init(|| {
            std::process::Command::new(&self.git.config.git)
                .args(["lfs", "version"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    }

    /// Calls to the host made for `user`: their own token when they keep one, else the service
    /// account's.
    fn who(&self, user: &str, h: &Host) -> Who {
        if let Some(k) = self.git.tokens.get(user, &h.id) {
            let login = k.login.clone().unwrap_or_else(|| user.to_string());
            return Who { header: Some(run::basic(&login, &k.token)), token: Some(k.token), login, own: true };
        }
        match h.service() {
            Some((login, token)) => Who { header: Some(run::basic(&login, &token)), token: Some(token), login, own: false },
            None => Who { login: user.to_string(), header: None, token: None, own: false },
        }
    }

    /// The name and address a commit by Teams user `user` carries.
    fn author_of(&self, d: &Directory, user: &str, h: &Host) -> (String, String) {
        let u = d.users.get(user);
        let login = self.git.tokens.get(user, &h.id).and_then(|k| k.login).unwrap_or_else(|| user.to_string());
        let name = u.and_then(|u| u.name.clone()).unwrap_or_else(|| login.clone());
        let email = u.and_then(|u| u.emails.first().cloned()).unwrap_or_else(|| format!("{login}@noreply.{}", h.hostname()));
        (name, email)
    }

    fn state_dir(&self, tid: &str, pid: &str) -> PathBuf {
        self.git.dir.join(tid).join(pid)
    }

    fn load_state(&self, tid: &str, pid: &str) -> State {
        std::fs::read(self.state_dir(tid, pid).join(STATE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save_state(&self, tid: &str, pid: &str, s: &State) -> Result<(), HttpError> {
        let dir = self.state_dir(tid, pid);
        std::fs::create_dir_all(&dir).map_err(internal)?;
        let tmp = dir.join("state.json.tmp");
        let bytes = serde_json::to_vec_pretty(s).map_err(internal)?;
        std::fs::write(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, dir.join(STATE)))
            .map_err(|e| internal(format!("could not keep the Git state: {e}")))
    }

    /// The repository behind project `tid/pid`, as `who` reaches the host.
    fn repo(&self, root: &Path, tid: &str, pid: &str, who: Option<&Who>) -> Repo {
        Repo {
            bin: self.git.config.git.clone(),
            git_dir: self.state_dir(tid, pid).join("repo.git"),
            work: root.join(super::directory::TEAMS).join(tid).join(pid),
            env: run::credentials(who.and_then(|w| w.header.as_deref())),
            index: None,
        }
    }

    /// The project at `path` (a project folder or anything inside it) and its link.
    fn linked(&self, path: &str) -> Result<(String, String, GitRepo, String), HttpError> {
        let path = path.trim_matches('/');
        let d = self.dir.lock().map_err(|_| broken())?;
        let (tid, pid) = d.project_of(path).ok_or_else(|| bad(format!("{path}: not in a team project")))?;
        let link = d.teams.get(tid).and_then(|t| t.projects.get(pid)).and_then(|p| p.git.clone());
        let link = link.ok_or_else(|| HttpError::new(409, format!("teams/{tid}/{pid} is not linked to a Git repository")).with_code("not_linked"))?;
        let inside = path.strip_prefix(&format!("{}/{tid}/{pid}", super::directory::TEAMS)).unwrap_or("").trim_start_matches('/').to_string();
        Ok((tid.to_string(), pid.to_string(), link, inside))
    }

    /// Whether `c` reaches `level` at `path` by the resolver (or is an admin).
    fn may_at(&self, c: &Caller, path: &str, level: Level) -> Result<bool, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        Ok(self.is_admin(&d, c) || d.access(path.trim_matches('/'), &c.id, &c.groups, now()).level >= level)
    }

    /// `GET /api/v1/git/hosts`: the hosts, and whether the caller keeps a token for each.
    pub(super) fn git_hosts(&self, c: &Caller) -> Result<Value, HttpError> {
        Ok(json!(
            self.git
                .config
                .hosts
                .iter()
                .map(|h| {
                    let mine = self.git.tokens.get(&c.id, &h.id);
                    json!({
                        "id": h.id, "name": h.name.clone().unwrap_or_else(|| h.hostname().to_string()), "url": h.base(), "kind": h.kind,
                        "token": mine.is_some(), "login": mine.and_then(|k| k.login), "service": h.service().is_some(),
                        "lfs": self.lfs_here(),
                    })
                })
                .collect::<Vec<_>>()
        ))
    }

    /// `PUT /api/v1/git/hosts/{host}/token {token}`: keep the caller's own token for a host, checked
    /// with the host first. The OAuth sign-in to the host stores the same thing.
    pub(super) fn git_token_set(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let h = self.git_host(need(args, "host")?)?;
        let token = need(args, "token")?.trim().to_string();
        if token.is_empty() || token.len() > 4096 || token.chars().any(|c| c.is_control() || c == ' ') {
            return Err(bad("a token is one line without spaces"));
        }
        let user = h.api("user", Some(&token)).map_err(upstream)?;
        let login = user["login"].as_str().filter(|l| host::valid_name(l)).map(str::to_string);
        self.git.tokens.set(&c.id, &h.id, Some(host::Kept { token, login: login.clone(), since: now() })).map_err(internal)?;
        let mut l = line("git.token.set", &h.id);
        l.insert("actor".into(), json!(c.id));
        self.audit.append(l, now()).map_err(internal)?;
        Ok(json!({"host": h.id, "login": login}))
    }

    pub(super) fn git_token_clear(&self, c: &Caller, host: &str) -> Result<(), HttpError> {
        self.git.tokens.set(&c.id, host, None).map_err(internal)?;
        let mut l = line("git.token.clear", host);
        l.insert("actor".into(), json!(c.id));
        self.audit.append(l, now()).map(|_| ()).map_err(internal)
    }

    /// `GET /api/v1/git/hosts/{host}/repos?team=&org=`: an organisation's repositories, for the
    /// link picker (people who may manage the team's projects).
    pub(super) fn git_repos(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?;
        let org = {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, tid)?;
            if !self.can(&d, c, tid, Ability::ProjectsManage) {
                return Err(forbidden("linking projects needs projects.manage"));
            }
            super::arg(args, "org").map(str::to_string).or_else(|| d.teams.get(tid).and_then(|t| t.git.as_ref()).map(|g| g.org.clone()))
        };
        let h = self.git_host(need(args, "host")?)?;
        let who = self.who(&c.id, h);
        let org = org.ok_or_else(|| bad("name an organisation (`org`), or link the team to one"))?;
        let repos = h.repos(&org, who.token.as_deref()).map_err(upstream)?;
        Ok(json!({"host": h.id, "org": org, "repos": repos}))
    }

    /// `PUT /api/v1/teams/{team}/git {host, org}`: link a team to an organisation (`org: null`
    /// unlinks). It grants nothing.
    pub(super) fn team_git_link(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let link = match args.get("org") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let org = v.as_str().filter(|o| host::valid_name(o)).ok_or_else(|| bad("`org` is an organisation name"))?;
                let h = self.git_host(need(args, "host")?)?;
                Some(GitOrg { host: h.id.clone(), org: org.to_string() })
            }
        };
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can(&d, c, &tid, Ability::SettingsManage) {
                return Err(forbidden("linking a team needs settings.manage"));
            }
        }
        self.write(c, None, |d| {
            let t = d.teams.get_mut(&tid).ok_or_else(|| missing("team", &tid))?;
            let before = t.git.clone();
            t.git = link.clone();
            let mut l = line("team.git", &tid);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!(before));
            l.insert("after".into(), json!(link));
            Ok((json!({"team": tid, "git": link}), l))
        })
    }

    /// `PUT /api/v1/teams/{team}/projects/{project}/git {host?, repo, branch?}`: link a project to a
    /// repository. An empty project gets the repository's files; an empty repository gets the
    /// project's at the first sync. Both having files is refused. `repo: null` unlinks, keeping the
    /// files and the repository as they are.
    pub(super) fn project_git_link(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let pid = need(args, "project")?.to_string();
        let team_org = {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            if !self.can(&d, c, &tid, Ability::ProjectsManage) {
                return Err(forbidden("linking a project needs projects.manage"));
            }
            let t = d.teams.get(&tid).ok_or_else(|| missing("team", &tid))?;
            if !t.projects.contains_key(&pid) {
                return Err(missing("project", &pid));
            }
            t.git.clone()
        };
        let key = format!("{tid}/{pid}");
        let _busy = self.hold(&key)?;
        let link = match args.get("repo") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let raw = v.as_str().ok_or_else(|| bad("`repo` is owner/name or name"))?;
                let full = match (raw.split_once('/'), &team_org) {
                    (Some(_), _) => raw.to_string(),
                    (None, Some(o)) => format!("{}/{raw}", o.org),
                    (None, None) => return Err(bad("`repo` is owner/name (the team isn't linked to an organisation)")),
                };
                if !full.split_once('/').is_some_and(|(o, n)| host::valid_name(o) && host::valid_name(n)) {
                    return Err(bad("`repo` is owner/name: letters, digits, -, _ and ."));
                }
                let hid = super::arg(args, "host")
                    .map(str::to_string)
                    .or_else(|| team_org.as_ref().map(|o| o.host.clone()))
                    .ok_or_else(|| bad("`host` is required"))?;
                let h = self.git_host(&hid)?.clone();
                let branch = super::arg(args, "branch").unwrap_or("").to_string();
                Some(self.git_setup(env, c, &tid, &pid, &h, &full, &branch)?)
            }
        };
        if link.is_none() {
            let _ = std::fs::remove_dir_all(self.state_dir(&tid, &pid));
        }
        self.write(c, None, |d| {
            let p = d.teams.get_mut(&tid).and_then(|t| t.projects.get_mut(&pid)).ok_or_else(|| missing("project", &pid))?;
            let before = p.git.clone();
            p.git = link.clone();
            let mut l = line("project.git", &key);
            l.insert("team".into(), json!(tid));
            l.insert("before".into(), json!(before));
            l.insert("after".into(), json!(link));
            Ok((json!({"team": tid, "project": pid, "git": link}), l))
        })
    }

    /// Marks project `key` busy until the guard drops; a second sync of it is refused.
    fn hold(&self, key: &str) -> Result<Busy<'_>, HttpError> {
        let mut b = self.git.busy.lock().map_err(|_| broken())?;
        if !b.insert(key.to_string()) {
            return Err(HttpError::new(409, format!("teams/{key} is syncing already; try again in a moment")).with_code("busy"));
        }
        Ok(Busy { set: &self.git.busy, key: key.to_string() })
    }

    /// The server's clone for a newly linked project.
    #[allow(clippy::too_many_arguments)]
    fn git_setup(&self, env: &Env, c: &Caller, tid: &str, pid: &str, h: &Host, full: &str, branch: &str) -> Result<GitRepo, HttpError> {
        let dir = self.state_dir(tid, pid);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(internal)?;
        let who = self.who(&c.id, h);
        let r = self.repo(env.root, tid, pid, Some(&who));
        std::fs::create_dir_all(&r.work).map_err(internal)?;
        let done = (|| -> Result<GitRepo, HttpError> {
            std::process::Command::new(&r.bin)
                .args(["init", "-q", "--bare"])
                .arg(&r.git_dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map_err(internal)
                .and_then(|o| if o.status.success() { Ok(()) } else { Err(internal(String::from_utf8_lossy(&o.stderr))) })?;
            r.git(&["config", "core.bare", "false"]).map_err(internal)?;
            r.git(&["config", "core.symlinks", "false"]).map_err(internal)?;
            r.git(&["remote", "add", "origin", &h.clone_url(full)]).map_err(internal)?;
            if self.lfs_here() {
                // Filters only: no hooks (the server pushes LFS objects itself), and lockable files
                // stay writable here.
                r.git(&["lfs", "install", "--local", "--skip-repo"]).map_err(internal)?;
                r.git(&["config", "lfs.setlockablereadonly", "false"]).map_err(internal)?;
                r.git(&["config", "lfs.locksverify", "false"]).map_err(internal)?;
            }
            let branch = if branch.is_empty() {
                let heads = r.long(&["ls-remote", "--symref", "origin", "HEAD"]).map_err(upstream)?;
                String::from_utf8_lossy(&heads)
                    .lines()
                    .find_map(|l| l.strip_prefix("ref: refs/heads/").and_then(|x| x.split('\t').next()).map(str::to_string))
                    .unwrap_or_else(|| "main".into())
            } else {
                branch.to_string()
            };
            r.git(&["check-ref-format", "--branch", &branch]).map_err(|_| bad(format!("`{branch}` is not a branch name")))?;
            r.git(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")]).map_err(internal)?;
            let remote = self.fetch(&r, &branch)?;
            let has_files = std::fs::read_dir(&r.work).map(|mut d| d.next().is_some()).unwrap_or(false);
            let mut st = State { lockable: self.locks_reachable(h, full, &who), ..State::default() };
            match remote {
                Some(_) if has_files => {
                    return Err(HttpError::new(
                        409,
                        format!("teams/{tid}/{pid} already has files and {full} has commits: import the repository as a new project instead"),
                    )
                    .with_code("both_have_files"));
                }
                Some(head) => {
                    r.git(&["update-ref", &format!("refs/heads/{branch}"), &head]).map_err(internal)?;
                    r.git(&["read-tree", &head]).map_err(internal)?;
                    self.checkout_all(&r, tid, pid, &head, &mut st)?;
                    st.synced = Some(head);
                }
                None => {
                    r.git(&["read-tree", "--empty"]).map_err(internal)?;
                }
            }
            st.last_pull = now();
            self.save_state(tid, pid, &st)?;
            Ok(GitRepo { host: h.id.clone(), repo: full.to_string(), branch })
        })();
        if done.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        done
    }

    /// Fetches `branch`: its commit on the host, or `None` when the repository has none.
    fn fetch(&self, r: &Repo, branch: &str) -> Result<Option<String>, HttpError> {
        let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        match r.long(&["fetch", "--no-tags", "--quiet", "origin", &refspec]) {
            Ok(_) => {}
            Err(e) if e.contains("couldn't find remote ref") || e.contains("could not find remote ref") => return Ok(None),
            Err(e) => return Err(upstream(e)),
        }
        Ok(r.object(&format!("refs/remotes/origin/{branch}^{{commit}}")))
    }

    /// Writes every plain file of `head` into the empty project, with one version each (by the
    /// last commit that touched it).
    fn checkout_all(&self, r: &Repo, tid: &str, pid: &str, head: &str, st: &mut State) -> Result<(), HttpError> {
        let entries = r.git(&["ls-tree", "-r", "-z", "--full-tree", head]).map_err(internal)?;
        let mut files = Vec::new();
        for e in run::split_z(&entries) {
            let Some((meta, path)) = e.split_once('\t') else { continue };
            let mode = meta.split(' ').next().unwrap_or("");
            if !run::safe_path(path) {
                st.skipped.insert(path.to_string(), "a name this server can't keep".into());
            } else if mode == "120000" || mode == "160000" {
                st.skipped.insert(path.to_string(), if mode == "160000" { "a submodule" } else { "a symbolic link" }.into());
            } else if self.needs_lfs(r, path) && !self.lfs_here() {
                st.skipped.insert(path.to_string(), "stored in Git LFS, and this server has no git lfs".into());
            } else {
                files.push(path.to_string());
            }
        }
        if files.len() > MAX_FILES {
            return Err(HttpError::new(413, format!("the repository has more than {MAX_FILES} files")));
        }
        let mut input = Vec::new();
        for f in &files {
            input.extend_from_slice(f.as_bytes());
            input.push(0);
        }
        r.with_input(&["checkout-index", "-f", "-z", "--stdin"], &input).map_err(internal)?;
        let d = self.dir.lock().map_err(|_| broken())?.clone();
        for f in files {
            let rel = format!("{}/{tid}/{pid}/{f}", super::directory::TEAMS);
            let abs = r.work.join(&f);
            let info = self.commit_info(r, head, &f).unwrap_or_default();
            if let Ok(s) = self.versions.keep(&abs) {
                let by = self.user_for(&d, &info.email);
                let etag = std::fs::metadata(&abs).ok().map(|m| super::super::files::etag(&m));
                if let Ok(Some(n)) = self.versions.add(&rel, &s, by.as_deref(), info.time, info.message.clone(), None, etag) {
                    let _ = self.versions.tag(&rel, n, &info.commit, by.is_none().then_some(info.author.as_str()));
                }
            }
        }
        Ok(())
    }

    fn needs_lfs(&self, r: &Repo, path: &str) -> bool {
        r.git(&["check-attr", "-z", "filter", "--", path]).ok().is_some_and(|o| run::split_z(&o).get(2).is_some_and(|v| v == "lfs"))
    }

    /// The newest commit of `rev` that touched `path`.
    fn commit_info(&self, r: &Repo, rev: &str, path: &str) -> Option<Commit> {
        let out = r.git(&["log", "-1", "--format=%H%x1f%an%x1f%ae%x1f%at%x1f%s", rev, "--", path]).ok()?;
        Commit::parse(&String::from_utf8_lossy(&out))
    }

    /// Whether the host answers LFS lock calls for `repo`.
    fn locks_reachable(&self, h: &Host, repo: &str, who: &Who) -> bool {
        self.lfs_locks(h, repo, who).is_ok()
    }

    fn lfs_url(h: &Host, repo: &str) -> String {
        format!("{}/info/lfs/locks", h.clone_url(repo))
    }

    /// The host's LFS locks on `repo`.
    fn lfs_locks(&self, h: &Host, repo: &str, who: &Who) -> Result<Vec<Lock>, String> {
        let (_, v) = h.call("GET", &Self::lfs_url(h, repo), who.header.as_deref(), "application/vnd.git-lfs+json", None)?;
        Ok(v["locks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|l| {
                        Some(Lock {
                            id: l["id"].as_str()?.to_string(),
                            path: l["path"].as_str()?.to_string(),
                            owner: l["owner"]["name"].as_str().unwrap_or("").to_string(),
                            ours: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Pull for `c` (or the server, `actor` "git"): fetch, bring in what changed on the host, and
    /// refresh the host's locks. Holds files people here changed or hold.
    fn pull_locked(&self, env: &Env, tid: &str, pid: &str, link: &GitRepo, actor: &str) -> Result<(State, Pulled), HttpError> {
        let h = self.git_host(&link.host)?.clone();
        let who = self.who(actor, &h);
        let r = self.repo(env.root, tid, pid, Some(&who));
        if !r.git_dir.is_dir() {
            return Err(HttpError::new(409, format!("teams/{tid}/{pid}: the server's copy of {} is missing; link the project again", link.repo)));
        }
        let mut st = self.load_state(tid, pid);
        let mut out = Pulled::default();
        let remote = self.fetch(&r, &link.branch)?;
        let d = self.dir.lock().map_err(|_| broken())?.clone();
        let t = now();
        let prefix = format!("{}/{tid}/{pid}", super::directory::TEAMS);
        let mut lock_error = None;
        if st.lockable {
            match self.lfs_locks(&h, &link.repo, &who) {
                Ok(mut locks) => {
                    for l in &mut locks {
                        l.ours = st.locks.iter().find(|o| o.id == l.id).and_then(|o| o.ours.clone());
                    }
                    st.locks = locks;
                    // A live reservation whose lock went (a tool that releases old locks, say):
                    // take it again, or say who has it now.
                    st.lock_lost.clear();
                    let inside = format!("{prefix}/");
                    for rel in self.versions.paths().into_iter().filter(|p| p.starts_with(&inside)) {
                        let Some(res) = self.standing(&d, &rel, t) else { continue };
                        let f = rel.get(inside.len()..).unwrap_or("").to_string();
                        let holder_login = self.git.tokens.get(&res.by, &h.id).and_then(|k| k.login).unwrap_or_else(|| self.who(&res.by, &h).login);
                        match st.locks.iter().find(|l| l.path == f) {
                            Some(l) if l.ours.as_deref() == Some(res.by.as_str()) || l.owner == holder_login => {}
                            Some(l) => {
                                st.lock_lost.insert(f, l.owner.clone());
                            }
                            None => {
                                let _ = self.lock_op(&mut st, &h, link, &res.by, &f, true, false);
                            }
                        }
                    }
                }
                Err(e) => lock_error = Some(format!("could not read the locks: {e}")),
            }
        }
        let base = st.synced.clone();
        if let Some(remote) = remote.as_ref().filter(|r| Some(*r) != base.as_ref()) {
            let from = match &base {
                Some(b) => b.clone(),
                None => empty_tree(&r)?,
            };
            let changes = r.git(&["diff", "--name-status", "-z", "--no-renames", &from, remote]).map_err(internal)?;
            let changes = run::name_status(&changes);
            if changes.len() > MAX_FILES {
                return Err(HttpError::new(413, format!("more than {MAX_FILES} files changed on the Git side at once")));
            }
            for (letter, p) in changes {
                if !run::safe_path(&p) {
                    st.skipped.insert(p, "a name this server can't keep".into());
                    continue;
                }
                let mode = r.line(&["ls-tree", "--format=%(objectmode)", remote, "--", &p]).unwrap_or_default();
                if mode == "120000" || mode == "160000" {
                    st.skipped.insert(p, if mode == "160000" { "a submodule" } else { "a symbolic link" }.into());
                    continue;
                }
                if self.needs_lfs(&r, &p) && !self.lfs_here() {
                    st.skipped.insert(p, "stored in Git LFS, and this server has no git lfs".into());
                    continue;
                }
                st.skipped.remove(&p);
                let rel = format!("{prefix}/{p}");
                let abs = r.work.join(&p);
                let theirs_blob = if letter == 'D' { None } else { r.object(&format!("{remote}:{p}")) };
                let base_blob = base.as_ref().and_then(|b| r.object(&format!("{b}:{p}")));
                let ours_blob = abs.is_file().then(|| r.line(&["hash-object", &format!("--path={p}"), "--", &abs.to_string_lossy()]).ok()).flatten();
                if ours_blob == theirs_blob {
                    st.conflicts.retain(|c| c.path != p);
                    continue;
                }
                let info = self.commit_info(&r, remote, &p).unwrap_or_default();
                let held = self.standing(&d, &rel, t).is_some();
                let pending = st.conflicts.iter().any(|c| c.path == p);
                let changed_here = ours_blob != base_blob || pending;
                if changed_here || held {
                    let theirs = self.keep_theirs(&r, remote, &p, theirs_blob.is_some(), &info)?;
                    let ours = abs.is_file().then(|| sha256_file(&abs)).flatten();
                    let kind = if changed_here { "changed" } else { "reserved" };
                    match st.conflicts.iter_mut().find(|c| c.path == p) {
                        Some(c) => c.theirs = Some(theirs),
                        None => st.conflicts.push(Conflict { path: p.clone(), kind: kind.into(), theirs: Some(theirs), ours, since: t }),
                    }
                    out.conflicts.push(p);
                    continue;
                }
                if theirs_blob.is_none() {
                    if abs.is_file() {
                        self.trash_file(&abs, &rel, "git").map_err(|e| internal(e.message))?;
                        self.act(&self.git_actor(&d, &info), "delete", &rel, None, json!({"commit": info.commit}), Vec::new());
                    }
                    out.deleted.push(p);
                    continue;
                }
                self.receive(env, &d, &r, &rel, &p, base.as_deref(), remote)?;
                out.received.push(json!({"path": p, "commit": info.commit, "author": info.author, "message": info.message}));
            }
            r.git(&["update-ref", &format!("refs/heads/{}", link.branch), remote]).map_err(internal)?;
            r.git(&["read-tree", remote]).map_err(internal)?;
            let _ = r.git(&["update-index", "-q", "--refresh"]);
            st.synced = Some(remote.clone());
        }
        // A held file whose reservation went, unchanged since: theirs now.
        let ready: Vec<Conflict> = st
            .conflicts
            .iter()
            .filter(|c| c.kind == "reserved" && self.standing(&d, &format!("{prefix}/{}", c.path), t).is_none())
            .filter(|c| c.ours == sha256_file(&r.work.join(&c.path)))
            .cloned()
            .collect();
        for c in ready {
            self.take_theirs(env, &d, tid, pid, &c, "git")?;
            st.conflicts.retain(|x| x.path != c.path);
            out.received.push(json!({"path": c.path, "commit": c.theirs.as_ref().map(|x| x.commit.clone())}));
        }
        // Reviews merged or closed on the host (or that landed some other way) are done.
        self.reviews_done_on_host(env, &mut st, &h, link, &prefix, &who);
        let landed: Vec<Review> = st
            .reviews
            .iter()
            .filter(|rv| remote.as_ref().is_some_and(|m| r.git(&["merge-base", "--is-ancestor", &rv.head, m]).is_ok()))
            .cloned()
            .collect();
        for rv in landed {
            st.reviews.retain(|x| x.branch != rv.branch);
            self.release_review(env, &mut st, &h, link, &prefix, &rv);
        }
        st.last_pull = t;
        st.error = lock_error;
        Ok((st, out))
    }

    fn git_actor(&self, d: &Directory, info: &Commit) -> String {
        self.user_for(d, &info.email).unwrap_or_else(|| "git".into())
    }

    /// Their side of `p` at `remote`, kept in the versions store.
    fn keep_theirs(&self, r: &Repo, remote: &str, p: &str, present: bool, info: &Commit) -> Result<Theirs, HttpError> {
        let hash = if present {
            let tmp = r.git_dir.join("theirs.tmp");
            r.to_file(&["cat-file", "--filters", &format!("{remote}:{p}")], &tmp).map_err(upstream)?;
            let s = self.versions.keep(&tmp)?;
            let _ = std::fs::remove_file(&tmp);
            Some(s.hash)
        } else {
            None
        };
        Ok(Theirs {
            commit: info.commit.clone(),
            hash,
            author: info.author.clone(),
            email: info.email.clone(),
            time: info.time,
            message: info.message.clone(),
        })
    }

    /// Brings `p` in from `remote`: one version per commit since `base` that touched it, oldest
    /// first, the newest written to the file.
    #[allow(clippy::too_many_arguments)]
    fn receive(&self, env: &Env, d: &Directory, r: &Repo, rel: &str, p: &str, base: Option<&str>, remote: &str) -> Result<(), HttpError> {
        let range = match base {
            Some(b) => format!("{b}..{remote}"),
            None => remote.to_string(),
        };
        let list = r.git(&["log", "--reverse", "--format=%H%x1f%an%x1f%ae%x1f%at%x1f%s", &range, "--", p]).map_err(internal)?;
        let mut commits: Vec<Commit> = String::from_utf8_lossy(&list).lines().filter_map(Commit::parse).collect();
        if commits.is_empty() {
            commits.push(self.commit_info(r, remote, p).unwrap_or_default());
        }
        let skip = commits.len().saturating_sub(MAX_COMMITS_PER_FILE);
        let abs = r.work.join(p);
        if abs.is_file() {
            self.keep_found(rel, &abs)?;
        }
        let tmp = r.git_dir.join("incoming.tmp");
        let last = commits.len().saturating_sub(1);
        for (i, c) in commits.iter().enumerate().skip(skip) {
            r.to_file(&["cat-file", "--filters", &format!("{}:{p}", c.commit)], &tmp).map_err(upstream)?;
            let by = self.user_for(d, &c.email);
            let author = by.is_none().then_some(c.author.as_str());
            if i < last {
                let s = self.versions.keep(&tmp)?;
                if let Some(n) = self.versions.add(rel, &s, by.as_deref(), c.time, c.message.clone(), None, None)? {
                    self.versions.tag(rel, n, &c.commit, author)?;
                }
                continue;
            }
            let staged = std::cell::RefCell::new(None);
            let hook = |tmp: &Path, _old: Option<&Path>| -> Result<(), HttpError> {
                *staged.borrow_mut() = Some(self.versions.keep(tmp)?);
                Ok(())
            };
            let new = !abs.exists();
            let resp = env.store.put_file(env.store.scope(), rel, &tmp, Some(&hook))?;
            let etag = resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("ETag")).map(|(_, v)| v.clone());
            if let Some(s) = staged.into_inner()
                && let Some(n) = self.versions.add(rel, &s, by.as_deref(), c.time, c.message.clone(), None, etag)?
            {
                self.versions.tag(rel, n, &c.commit, author)?;
            }
            if new && let Some(u) = &by {
                self.set_owner_if_new(rel, u);
            }
            self.act(
                by.as_deref().unwrap_or("git"),
                if new { "upload" } else { "save" },
                rel,
                None,
                json!({"commit": c.commit, "author": c.author}),
                Vec::new(),
            );
        }
        let _ = std::fs::remove_file(&tmp);
        Ok(())
    }

    /// Their side of a conflict becomes the file (or the file goes, if they deleted it).
    fn take_theirs(&self, env: &Env, d: &Directory, tid: &str, pid: &str, c: &Conflict, actor: &str) -> Result<(), HttpError> {
        let rel = format!("{}/{tid}/{pid}/{}", super::directory::TEAMS, c.path);
        let abs = env.root.join(&rel);
        let Some(theirs) = &c.theirs else { return Ok(()) };
        match &theirs.hash {
            None => {
                if abs.is_file() {
                    self.trash_file(&abs, &rel, actor).map_err(|e| internal(e.message))?;
                }
            }
            Some(hash) => {
                if abs.is_file() {
                    self.keep_found(&rel, &abs)?;
                }
                let blob = self.versions.blob_path(hash);
                let staged = std::cell::RefCell::new(None);
                let hook = |tmp: &Path, _old: Option<&Path>| -> Result<(), HttpError> {
                    *staged.borrow_mut() = Some(self.versions.keep(tmp)?);
                    Ok(())
                };
                let resp = env.store.put_file(env.store.scope(), &rel, &blob, Some(&hook))?;
                let etag = resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("ETag")).map(|(_, v)| v.clone());
                let by = self.user_for(d, &theirs.email);
                if let Some(s) = staged.into_inner()
                    && let Some(n) = self.versions.add(&rel, &s, by.as_deref(), theirs.time, theirs.message.clone(), None, etag)?
                {
                    self.versions.tag(&rel, n, &theirs.commit, by.is_none().then_some(theirs.author.as_str()))?;
                }
            }
        }
        // What we had is history now: it isn't sent later.
        self.versions.tag_unsynced(&rel, &theirs.commit)?;
        self.act(actor, "save", &rel, None, json!({"commit": theirs.commit, "theirs": true}), Vec::new());
        Ok(())
    }

    /// `POST /api/v1/git/pull/{project}`.
    pub(super) fn git_pull(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let (tid, pid, link, _) = self.linked(path)?;
        if !self.may_at(c, path, Level::View)? {
            return Err(HttpError::new(404, format!("{path}: no such project")));
        }
        let _busy = self.hold(&format!("{tid}/{pid}"))?;
        let (st, pulled) = self.pull_locked(env, &tid, &pid, &link, &c.id).inspect_err(|e| self.note_error(&tid, &pid, &e.message))?;
        self.save_state(&tid, &pid, &st)?;
        if !pulled.received.is_empty() || !pulled.deleted.is_empty() {
            self.presence.files_changed();
        }
        let mut v = self.status_json(env, c, &tid, &pid, &link, &st)?;
        v["received"] = json!(pulled.received);
        v["deleted"] = json!(pulled.deleted);
        v["new_conflicts"] = json!(pulled.conflicts);
        Ok(v)
    }

    fn note_error(&self, tid: &str, pid: &str, e: &str) {
        let mut st = self.load_state(tid, pid);
        st.error = Some(e.to_string());
        let _ = self.save_state(tid, pid, &st);
    }

    /// Pulls every linked project for the server (the timer and the webhook). A busy project is
    /// skipped; it's pulled next time.
    pub fn git_pull_all(&self, env: &Env, only: Option<(&str, &str)>) {
        let linked: Vec<(String, String, GitRepo)> = match self.dir.lock() {
            Ok(d) => d
                .teams
                .iter()
                .flat_map(|(tid, t)| t.projects.iter().filter_map(move |(pid, p)| p.git.clone().map(|g| (tid.clone(), pid.clone(), g))))
                .filter(|(_, _, g)| only.is_none_or(|(h, r)| g.host == h && g.repo.eq_ignore_ascii_case(r)))
                .collect(),
            Err(_) => return,
        };
        for (tid, pid, link) in linked {
            let Ok(_busy) = self.hold(&format!("{tid}/{pid}")) else { continue };
            match self.pull_locked(env, &tid, &pid, &link, "git") {
                Ok((st, pulled)) => {
                    let _ = self.save_state(&tid, &pid, &st);
                    if !pulled.received.is_empty() || !pulled.deleted.is_empty() {
                        self.presence.files_changed();
                    }
                }
                Err(e) => self.note_error(&tid, &pid, &e.message),
            }
        }
    }

    /// `POST /api/v1/git/hook/{host}`: the host says a branch moved. Checked by its signature;
    /// answers 204 and pulls the matching projects.
    pub fn git_hook(&self, env: &Env, host_id: &str, signature: Option<&str>, body: &[u8]) -> Result<(), HttpError> {
        let h = self.git_host(host_id)?;
        let secret = h.webhook_secret().ok_or_else(|| HttpError::new(404, "this host has no webhook secret"))?;
        let want = hmac_hex(secret.as_bytes(), body);
        let given = signature.unwrap_or("").trim().trim_start_matches("sha256=").to_ascii_lowercase();
        if !super::super::auth::same(&super::super::auth::digest(&want), &super::super::auth::digest(&given)) {
            return Err(HttpError::new(401, "the webhook's signature doesn't match"));
        }
        let v: Value = serde_json::from_slice(body).map_err(|_| bad("the webhook's body is not JSON"))?;
        let repo = v["repository"]["full_name"].as_str().ok_or_else(|| bad("the webhook names no repository"))?;
        self.git_pull_all(env, Some((host_id, repo)));
        Ok(())
    }

    /// `GET /api/v1/git/status/{project}?fetch=1`.
    pub(super) fn git_status(&self, env: &Env, c: &Caller, path: &str, fetch: bool) -> Result<Value, HttpError> {
        let (tid, pid, link, _) = self.linked(path)?;
        if !self.may_at(c, path, Level::View)? {
            return Err(HttpError::new(404, format!("{path}: no such project")));
        }
        let st = self.load_state(&tid, &pid);
        let mut v = self.status_json(env, c, &tid, &pid, &link, &st)?;
        if fetch {
            let h = self.git_host(&link.host)?.clone();
            let who = self.who(&c.id, &h);
            let r = self.repo(env.root, &tid, &pid, Some(&who));
            let remote = self.fetch(&r, &link.branch)?;
            let incoming = match (&st.synced, &remote) {
                (_, None) => Vec::new(),
                (Some(b), Some(rm)) if b == rm => Vec::new(),
                (base, Some(rm)) => {
                    let from = match base {
                        Some(b) => b.clone(),
                        None => empty_tree(&r)?,
                    };
                    let names = r.git(&["diff", "--name-status", "-z", "--no-renames", &from, rm]).map_err(internal)?;
                    run::name_status(&names)
                        .into_iter()
                        .map(|(l, p)| {
                            let info = self.commit_info(&r, rm, &p).unwrap_or_default();
                            json!({"path": p, "change": l.to_string(), "author": info.author, "time": info.time, "message": info.message, "commit": info.commit})
                        })
                        .collect()
                }
            };
            v["incoming"] = json!(incoming);
        }
        Ok(v)
    }

    /// What `c` sees of a linked project's state.
    fn status_json(&self, env: &Env, c: &Caller, tid: &str, pid: &str, link: &GitRepo, st: &State) -> Result<Value, HttpError> {
        let h = self.git_host(&link.host)?;
        let r = self.repo(env.root, tid, pid, None);
        let outgoing = self.outgoing(&r, st).unwrap_or_default();
        let prefix = format!("{}/{tid}/{pid}", super::directory::TEAMS);
        let rows: Vec<Value> = outgoing
            .iter()
            .map(|(code, p)| {
                let unsent = self.versions.list(&format!("{prefix}/{p}")).iter().filter(|v| v.commit.is_none()).count();
                json!({"path": p, "change": code.trim(), "versions": unsent})
            })
            .collect();
        let can_sync = self.may_at(c, &prefix, Level::Write)?;
        let mine = self.git.tokens.get(&c.id, &h.id);
        Ok(json!({
            "path": prefix, "host": h.id, "host_name": h.name.clone().unwrap_or_else(|| h.hostname().to_string()),
            "repo": link.repo, "branch": link.branch, "url": format!("{}/{}", h.base(), link.repo),
            "synced": st.synced, "last_pull": st.last_pull, "last_sync": st.last_sync, "error": st.error,
            "outgoing": rows, "conflicts": st.conflicts.iter().map(|c| self.conflict_json(c)).collect::<Vec<_>>(),
            "skipped": st.skipped, "reviews": st.reviews,
            "locks": st.locks.iter().map(|l| json!({"path": l.path, "owner": l.owner, "ours": l.ours.is_some()})).collect::<Vec<_>>(),
            "lock_lost": st.lock_lost,
            "can": {"sync": can_sync, "pull": true, "resolve": can_sync},
            "push_as": if mine.is_some() { "you" } else if h.service().is_some() { "service" } else { "nobody" },
        }))
    }

    fn conflict_json(&self, c: &Conflict) -> Value {
        json!({
            "path": c.path, "kind": c.kind, "since": c.since, "deleted_there": c.theirs.as_ref().is_some_and(|t| t.hash.is_none()),
            "deleted_here": c.ours.is_none(),
            "theirs": c.theirs.as_ref().map(|t| json!({"commit": t.commit, "author": t.author, "time": t.time, "message": t.message})),
        })
    }

    /// Files whose project copy differs from the last sync, less the ones held back.
    fn outgoing(&self, r: &Repo, st: &State) -> Result<Vec<(String, String)>, HttpError> {
        if !r.git_dir.is_dir() {
            return Ok(Vec::new());
        }
        let _ = r.git(&["update-index", "-q", "--refresh"]);
        let out = r.git(&["status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames", "--ignore-submodules=all"]).map_err(internal)?;
        let held: BTreeSet<&str> = st.conflicts.iter().map(|c| c.path.as_str()).chain(st.skipped.keys().map(String::as_str)).collect();
        let locked_by_others: BTreeSet<&str> = st.locks.iter().filter(|l| l.ours.is_none()).map(|l| l.path.as_str()).collect();
        Ok(run::porcelain(&out)
            .into_iter()
            .filter(|(_, p)| run::safe_path(p) && !held.contains(p.as_str()) && !locked_by_others.contains(p.as_str()))
            .collect())
    }

    /// `POST /api/v1/git/sync/{project} {message?}`: pull, then send every change made here since
    /// the last sync as commits, then push (never forced). Someone who may not push to the branch
    /// sends theirs for review instead.
    pub(super) fn git_sync(&self, env: &Env, c: &Caller, path: &str, args: &Value) -> Result<Value, HttpError> {
        let (tid, pid, link, _) = self.linked(path)?;
        if !self.may_at(c, path, Level::View)? {
            return Err(HttpError::new(404, format!("{path}: no such project")));
        }
        if !self.may_at(c, path, Level::Write)? {
            return Err(forbidden("syncing a project needs files.write in it"));
        }
        let message = super::arg(args, "message").unwrap_or("").trim().to_string();
        if message.chars().count() > MAX_MESSAGE {
            return Err(bad(format!("a message is at most {MAX_MESSAGE} characters")));
        }
        let _busy = self.hold(&format!("{tid}/{pid}"))?;
        let done = self.sync_locked(env, c, &tid, &pid, &link, &message);
        match done {
            Ok(v) => Ok(v),
            Err(e) => {
                self.note_error(&tid, &pid, &e.message);
                Err(e)
            }
        }
    }

    fn sync_locked(&self, env: &Env, c: &Caller, tid: &str, pid: &str, link: &GitRepo, message: &str) -> Result<Value, HttpError> {
        let h = self.git_host(&link.host)?.clone();
        let who = self.who(&c.id, &h);
        let mut received = Vec::new();
        let mut conflicts = Vec::new();
        for attempt in 0..TRIES {
            let (mut st, pulled) = self.pull_locked(env, tid, pid, link, &c.id)?;
            received.extend(pulled.received);
            conflicts.extend(pulled.conflicts);
            self.save_state(tid, pid, &st)?;
            let r = self.repo(env.root, tid, pid, Some(&who));
            let d = self.dir.lock().map_err(|_| broken())?.clone();
            // A manager here may land changes on the branch; anyone else sends them for review
            // when the push goes out as the service account (the host can't tell people apart).
            let manager = self.is_admin(&d, c) || d.team_roles(tid, &c.id, &c.groups).contains(&TeamRole::Manager);
            let org = link.repo.split('/').next().unwrap_or("");
            let everything = h.review_all.iter().any(|o| o == "*" || o.eq_ignore_ascii_case(org));
            let review_first = !h.review_prefix.is_empty() && who.header.is_some() && (everything || (!who.own && !manager));
            let review_branch = format!("{}{}", h.review_prefix, if who.own { who.login.clone() } else { c.id.clone() });
            let target = if review_first { review_branch.clone() } else { link.branch.clone() };
            let built = self.build(env, &d, c, &r, tid, pid, &h, &st, &target, link, message)?;
            let Some(built) = built else {
                st.last_sync = now();
                self.save_state(tid, pid, &st)?;
                let mut v = self.status_json(env, c, tid, pid, link, &st)?;
                v["sent"] = json!([]);
                v["received"] = json!(received);
                v["new_conflicts"] = json!(conflicts);
                return Ok(v);
            };
            match self.push(&r, &built.head, &target) {
                Ok(()) => {}
                Err(Push::Moved) if attempt + 1 < TRIES => continue,
                Err(Push::Protected) if target == link.branch && !h.review_prefix.is_empty() => {
                    // Not allowed on the branch: the same changes go for review.
                    let again = self.build(env, &d, c, &r, tid, pid, &h, &st, &review_branch, link, message)?;
                    let Some(again) = again else { return Err(HttpError::new(409, "nothing left to send for review")) };
                    match self.push(&r, &again.head, &review_branch) {
                        Ok(()) => return self.finish(env, c, tid, pid, link, &h, &who, st, again, Some(review_branch), received, conflicts),
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
            }
            let review = (target != link.branch).then_some(target);
            return self.finish(env, c, tid, pid, link, &h, &who, st, built, review, received, conflicts);
        }
        Err(HttpError::new(409, "someone keeps pushing to the branch; try again").with_code("moved"))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        env: &Env,
        c: &Caller,
        tid: &str,
        pid: &str,
        link: &GitRepo,
        h: &Host,
        who: &Who,
        mut st: State,
        built: Built,
        review: Option<String>,
        received: Vec<Value>,
        conflicts: Vec<String>,
    ) -> Result<Value, HttpError> {
        let r = self.repo(env.root, tid, pid, Some(who));
        let prefix = format!("{}/{tid}/{pid}", super::directory::TEAMS);
        for (path, n, commit) in &built.tags {
            let _ = self.versions.tag(&format!("{prefix}/{path}"), *n, commit, None);
        }
        for p in &built.files {
            let _ = self.versions.tag_unsynced(&format!("{prefix}/{p}"), &built.head);
        }
        match &review {
            None => {
                r.git(&["update-ref", &format!("refs/heads/{}", link.branch), &built.head]).map_err(internal)?;
                r.git(&["read-tree", &built.head]).map_err(internal)?;
                let _ = r.git(&["update-index", "-q", "--refresh"]);
                st.synced = Some(built.head.clone());
            }
            Some(branch) => {
                let pr = self.open_review(h, link, who, branch, &built.files);
                let mut files: BTreeSet<String> = st.reviews.iter().filter(|x| &x.branch == branch).flat_map(|x| x.files.clone()).collect();
                files.extend(built.files.iter().cloned());
                let (number, url) = pr.unwrap_or((None, None));
                let base = st.reviews.iter().find(|x| &x.branch == branch).and_then(|x| x.base.clone()).or_else(|| st.synced.clone());
                st.reviews.retain(|x| &x.branch != branch);
                st.reviews.push(Review {
                    branch: branch.clone(),
                    head: built.head.clone(),
                    number,
                    url,
                    files: files.into_iter().collect(),
                    by: c.id.clone(),
                    since: now(),
                    base,
                    state: waiting(),
                    note: String::new(),
                });
            }
        }
        st.last_sync = now();
        self.save_state(tid, pid, &st)?;
        let mut l = line("git.sync", &prefix);
        l.insert("team".into(), json!(tid));
        l.insert("actor".into(), json!(c.id));
        l.insert(
            "after".into(),
            json!({"commit": built.head, "files": built.files, "review": review, "as": if who.own { "own" } else { "service" }}),
        );
        self.audit.append(l, now()).map_err(internal)?;
        self.act(&c.id, "sync", &prefix, None, json!({"files": built.files.len(), "review": review}), Vec::new());
        let mut v = self.status_json(env, c, tid, pid, link, &st)?;
        v["sent"] = json!(built.files);
        v["commit"] = json!(built.head);
        v["review"] = json!(review);
        v["received"] = json!(received);
        v["new_conflicts"] = json!(conflicts);
        Ok(v)
    }

    /// Opens (or updates) the pull request for review branch `branch`.
    fn open_review(&self, h: &Host, link: &GitRepo, who: &Who, branch: &str, files: &[String]) -> Option<(Option<u64>, Option<String>)> {
        let token = who.token.as_deref()?;
        let list = files.iter().take(50).map(String::as_str).collect::<Vec<_>>().join(", ");
        let body = format!("Changes from {}, waiting for approval: {list}", who.login);
        let open = h.api(&format!("repos/{}/pulls?state=open&limit=50", link.repo), Some(token)).ok()?;
        let found = open.as_array().and_then(|a| a.iter().find(|p| p["head"]["ref"].as_str() == Some(branch)).cloned());
        let pr = match found {
            Some(p) => {
                let n = p["number"].as_u64()?;
                let old = p["body"].as_str().unwrap_or("");
                let merged: BTreeSet<String> = old
                    .split_once("waiting for approval: ")
                    .map(|(_, l)| l.split(", ").map(str::to_string).collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .chain(files.iter().cloned())
                    .collect();
                let body = format!("Changes from {}, waiting for approval: {}", who.login, merged.into_iter().collect::<Vec<_>>().join(", "));
                h.send("PATCH", &format!("repos/{}/pulls/{n}", link.repo), Some(token), Some(&json!({"body": body})))
                    .ok()
                    .map(|(_, v)| v)
                    .unwrap_or(p)
            }
            None => {
                h.send(
                    "POST",
                    &format!("repos/{}/pulls", link.repo),
                    Some(token),
                    Some(&json!({"title": format!("Changes from {}", who.login), "head": branch, "base": link.branch, "body": body})),
                )
                .ok()?
                .1
            }
        };
        Some((pr["number"].as_u64(), pr["html_url"].as_str().map(str::to_string)))
    }

    /// Commits the changes on top of `target`'s head (the branch, or a review branch that may hold
    /// earlier changes already): one per version saved since the last sync, oldest first, then one
    /// for what's left. `None`: nothing to send.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        env: &Env,
        d: &Directory,
        c: &Caller,
        r: &Repo,
        tid: &str,
        pid: &str,
        h: &Host,
        st: &State,
        target: &str,
        link: &GitRepo,
        message: &str,
    ) -> Result<Option<Built>, HttpError> {
        let mut changed = self.outgoing(r, st)?;
        if changed.is_empty() {
            return Ok(None);
        }
        if changed.len() > MAX_FILES {
            return Err(HttpError::new(413, format!("more than {MAX_FILES} files to send at once")));
        }
        // On a review branch, start from what it holds, and send only what differs from it.
        let parent = if target == link.branch {
            st.synced.clone()
        } else {
            match self.fetch(r, target)? {
                Some(head) => Some(head),
                None => st.synced.clone(),
            }
        };
        if let Some(p) = parent.as_ref().filter(|p| Some(*p) != st.synced.as_ref()) {
            changed.retain(|(_, f)| {
                let abs = r.work.join(f);
                let ours = abs.is_file().then(|| r.line(&["hash-object", &format!("--path={f}"), "--", &abs.to_string_lossy()]).ok()).flatten();
                ours != r.object(&format!("{p}:{f}"))
            });
            if changed.is_empty() {
                return Ok(None);
            }
        }
        let mut skipped = Vec::new();
        if !self.lfs_here() {
            changed.retain(|(_, f)| {
                let lfs = self.needs_lfs(r, f);
                if lfs {
                    skipped.push(f.clone());
                }
                !lfs
            });
            if changed.is_empty() {
                return Err(HttpError::new(409, format!("{} need Git LFS, and this server has no git lfs", skipped.join(", "))).with_code("lfs"));
            }
        }
        let index = r.git_dir.join("sync-index");
        let _ = std::fs::remove_file(&index);
        let ix = Repo { bin: r.bin.clone(), git_dir: r.git_dir.clone(), work: r.work.clone(), env: r.env.clone(), index: Some(index.clone()) };
        match &parent {
            Some(p) => ix.git(&["read-tree", p]).map_err(internal)?,
            None => ix.git(&["read-tree", "--empty"]).map_err(internal)?,
        };
        let mut head = parent.clone();
        let mut tags = Vec::new();
        let (sync_name, sync_email) = self.author_of(d, &c.id, h);
        let prefix = format!("{}/{tid}/{pid}", super::directory::TEAMS);
        // The template's files open an empty repository's history.
        if parent.is_none()
            && let Some(dir) = &h.template
        {
            let mut any = false;
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_file() && run::safe_path(&name) && !r.work.join(&name).exists() {
                    let blob = ix.line(&["hash-object", "-w", &format!("--path={name}"), "--", &e.path().to_string_lossy()]).map_err(internal)?;
                    ix.git(&["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{name}")]).map_err(internal)?;
                    // The project shows what the repository holds.
                    let _ = std::fs::copy(e.path(), r.work.join(&name));
                    any = true;
                }
            }
            if any {
                head = Some(self.commit(&ix, None, &h.template_message, (&sync_name, &sync_email, now()), (&sync_name, &sync_email))?);
            }
        }
        // One commit per version saved since the last sync, oldest first.
        let mut events: Vec<(u64, String, super::versions::Version)> = Vec::new();
        for (_, f) in &changed {
            for v in self.versions.list(&format!("{prefix}/{f}")).into_iter().filter(|v| v.commit.is_none()) {
                events.push((v.time, f.clone(), v));
            }
        }
        events.sort_by(|a, b| (a.0, &a.1, a.2.n).cmp(&(b.0, &b.1, b.2.n)));
        for (time, f, v) in events {
            let blob_file = self.versions.blob_path(&v.hash);
            if !blob_file.is_file() {
                continue;
            }
            let blob = ix.line(&["hash-object", "-w", &format!("--path={f}"), "--", &blob_file.to_string_lossy()]).map_err(internal)?;
            ix.git(&["update-index", "--add", "--cacheinfo", &format!("{},{blob},{f}", self.mode(&ix, &f))]).map_err(internal)?;
            // The STEP made from this version goes in the same commit, when it's what sits beside
            // the design now.
            if let Some(hash) = v.step.as_ref().and_then(|s| s.hash.as_deref())
                && let Some(side) = super::step::beside(&f)
                && changed.iter().any(|(_, c)| *c == side)
                && self.versions.blob_path(hash).is_file()
            {
                let step = self.versions.blob_path(hash);
                let blob = ix.line(&["hash-object", "-w", &format!("--path={side}"), "--", &step.to_string_lossy()]).map_err(internal)?;
                ix.git(&["update-index", "--add", "--cacheinfo", &format!("{},{blob},{side}", self.mode(&ix, &side))]).map_err(internal)?;
            }
            let by = v.by.clone().unwrap_or_else(|| c.id.clone());
            let (an, ae) = self.author_of(d, &by, h);
            let name = f.rsplit('/').next().unwrap_or(&f);
            // What the person said they changed is the message; else today's default.
            let msg = if v.note.is_empty() { format!("Save {name}") } else { v.note.clone() };
            let next = self.commit(&ix, head.as_deref(), &msg, (&an, &ae, time), (&sync_name, &sync_email))?;
            if Some(&next) != head.as_ref() {
                tags.push((f.clone(), v.n, next.clone()));
                head = Some(next);
            }
        }
        // What's left: files changed without a version (moved, deleted), and the newest bytes.
        for (_, f) in &changed {
            let abs = r.work.join(f);
            if abs.is_file() {
                let blob = ix.line(&["hash-object", "-w", &format!("--path={f}"), "--", &abs.to_string_lossy()]).map_err(internal)?;
                ix.git(&["update-index", "--add", "--cacheinfo", &format!("{},{blob},{f}", self.mode(&ix, f))]).map_err(internal)?;
            } else {
                ix.git(&["update-index", "--force-remove", "--", f]).map_err(internal)?;
            }
        }
        let msg = if message.is_empty() {
            format!("Sync from SolidCraft ({} file{})", changed.len(), if changed.len() == 1 { "" } else { "s" })
        } else {
            message.to_string()
        };
        let last = self.commit(&ix, head.as_deref(), &msg, (&sync_name, &sync_email, now()), (&sync_name, &sync_email))?;
        let _ = std::fs::remove_file(&index);
        let _ = env;
        if Some(&last) == parent.as_ref() {
            return Ok(None);
        }
        Ok(Some(Built { head: last, tags, files: changed.into_iter().map(|(_, f)| f).collect() }))
    }

    /// The mode `f` has in the index being built (executable kept), else a plain file's.
    fn mode(&self, ix: &Repo, f: &str) -> &'static str {
        match ix.line(&["ls-files", "-s", "--", f]) {
            Ok(l) if l.starts_with("100755") => "100755",
            _ => "100644",
        }
    }

    /// A commit of the index on `parent`; the parent itself when the tree didn't change.
    fn commit(&self, ix: &Repo, parent: Option<&str>, msg: &str, author: (&str, &str, u64), committer: (&str, &str)) -> Result<String, HttpError> {
        let tree = ix.line(&["write-tree"]).map_err(internal)?;
        if let Some(p) = parent
            && ix.object(&format!("{p}^{{tree}}")).as_deref() == Some(tree.as_str())
        {
            return Ok(p.to_string());
        }
        let mut args = vec!["commit-tree", tree.as_str()];
        if let Some(p) = parent {
            args.extend(["-p", p]);
        }
        let env = [
            ("GIT_AUTHOR_NAME", author.0.to_string()),
            ("GIT_AUTHOR_EMAIL", author.1.to_string()),
            ("GIT_AUTHOR_DATE", format!("@{} +0000", author.2)),
            ("GIT_COMMITTER_NAME", committer.0.to_string()),
            ("GIT_COMMITTER_EMAIL", committer.1.to_string()),
        ];
        let mut args_m = args.clone();
        args_m.extend(["-m", msg]);
        let out = ix.with_env(&args_m, &env, run::SHORT).map_err(internal)?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    fn push(&self, r: &Repo, head: &str, branch: &str) -> Result<(), Push> {
        if self.lfs_here() {
            r.long(&["lfs", "push", "origin", head]).map_err(|e| Push::Other(format!("the LFS files didn't upload: {e}")))?;
        }
        match r.long(&["push", "--no-verify", "--porcelain", "origin", &format!("{head}:refs/heads/{branch}")]) {
            Ok(_) => Ok(()),
            Err(e) => {
                let low = e.to_lowercase();
                if low.contains("protected") || low.contains("not allowed to push") {
                    Err(Push::Protected)
                } else if low.contains("non-fast-forward") || low.contains("fetch first") || low.contains("[rejected]") || low.contains("stale info")
                {
                    Err(Push::Moved)
                } else if low.contains("lock") {
                    Err(Push::Other(format!("the host refused the push because of a lock: {e}")))
                } else {
                    Err(Push::Other(e))
                }
            }
        }
    }

    /// `POST /api/v1/git/resolve/{file} {choice: mine|theirs|both}`.
    pub(super) fn git_resolve(&self, env: &Env, c: &Caller, path: &str, args: &Value) -> Result<Value, HttpError> {
        let (tid, pid, link, inside) = self.linked(path)?;
        let rel = path.trim_matches('/').to_string();
        let choice = need(args, "choice")?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.resolved_sees(&d, c, &rel, now()) {
                return Err(HttpError::new(404, format!("{rel}: no such file")));
            }
            if !self.may_item(&d, c, &rel, ItemAction::Save, now()) {
                return Err(forbidden(format!("{rel}: choosing a side needs write access")));
            }
        }
        self.check_reservation(c, &rel)?;
        let _busy = self.hold(&format!("{tid}/{pid}"))?;
        let mut st = self.load_state(&tid, &pid);
        let conflict = st.conflicts.iter().find(|x| x.path == inside).cloned().ok_or_else(|| HttpError::new(404, format!("{rel}: no conflict")))?;
        let d = self.dir.lock().map_err(|_| broken())?.clone();
        let mut made = None;
        match choice {
            "mine" => {}
            "theirs" => self.take_theirs(env, &d, &tid, &pid, &conflict, &c.id)?,
            "both" => {
                let theirs = conflict.theirs.as_ref().ok_or_else(|| bad("there's no copy of theirs to keep"))?;
                let hash = theirs.hash.as_ref().ok_or_else(|| bad("they deleted it: keep mine or take theirs"))?;
                let mut name = conflict_name(&rel, &theirs.author, theirs.time);
                let mut i = 2;
                while env.root.join(&name).exists() && i < 100 {
                    name = conflict_name(&rel, &format!("{} {i}", theirs.author), theirs.time);
                    i += 1;
                }
                let blob = self.versions.blob_path(hash);
                let staged = std::cell::RefCell::new(None);
                let hook = |tmp: &Path, _old: Option<&Path>| -> Result<(), HttpError> {
                    *staged.borrow_mut() = Some(self.versions.keep(tmp)?);
                    Ok(())
                };
                let resp = env.store.put_file(env.store.scope(), &name, &blob, Some(&hook))?;
                let etag = resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("ETag")).map(|(_, v)| v.clone());
                let by = self.user_for(&d, &theirs.email);
                if let Some(s) = staged.into_inner() {
                    self.versions.add(&name, &s, by.as_deref().or(Some(c.id.as_str())), theirs.time, theirs.message.clone(), None, etag)?;
                }
                self.set_owner_if_new(&name, &c.id);
                self.act(&c.id, "upload", &name, None, json!({"conflict_copy_of": rel}), Vec::new());
                made = Some(name);
            }
            _ => return Err(bad("`choice` is mine, theirs or both")),
        }
        st.conflicts.retain(|x| x.path != inside);
        self.save_state(&tid, &pid, &st)?;
        let mut l = line("git.resolve", &rel);
        l.insert("team".into(), json!(tid));
        l.insert("actor".into(), json!(c.id));
        l.insert("after".into(), json!({"choice": choice, "copy": made}));
        self.audit.append(l, now()).map_err(internal)?;
        self.presence.files_changed();
        let mut v = self.status_json(env, c, &tid, &pid, &link, &st)?;
        v["copy"] = json!(made);
        Ok(v)
    }

    /// The conflict on `rel`, if its project is linked and has one.
    pub(super) fn git_conflict(&self, rel: &str) -> Option<Conflict> {
        let (tid, pid, _, inside) = self.linked(rel).ok()?;
        self.load_state(&tid, &pid).conflicts.into_iter().find(|c| c.path == inside)
    }

    /// Where their bytes of the conflict on `rel` are kept.
    pub(super) fn git_theirs_blob(&self, rel: &str) -> Option<PathBuf> {
        let hash = self.git_conflict(rel)?.theirs?.hash?;
        let p = self.versions.blob_path(&hash);
        p.is_file().then_some(p)
    }

    /// `GET /api/v1/files/{file}?version=theirs`: their side of a conflict.
    pub fn git_theirs_file(&self, env: &Env, c: &Caller, path: &str) -> Result<Response, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::OpenVersion, now()) {
                return Err(forbidden(format!("{rel}: opening their version needs read access")));
            }
        }
        env.store.resolve(&c.scope, &rel, false, false)?;
        let blob = self.git_theirs_blob(&rel).ok_or_else(|| HttpError::new(404, format!("{rel}: no incoming version")))?;
        let file = std::fs::File::open(&blob).map_err(internal)?;
        let len = file.metadata().map(|m| m.len()).map_err(internal)?;
        Ok(Response { status: 200, headers: Vec::new(), body: Body::File(file, len) }
            .with("Content-Type", "application/octet-stream")
            .with("Cache-Control", "no-store"))
    }

    /// What a file's item and listing row add when its project is linked: its conflict, and an LFS
    /// lock someone holds outside the Hub.
    pub(super) fn git_item(&self, rel: &str) -> Value {
        let Ok((tid, pid, link, inside)) = self.linked(rel) else { return Value::Null };
        let st = self.load_state(&tid, &pid);
        let unsent = self.versions.list(rel).iter().filter(|v| v.commit.is_none()).count();
        json!({
            "repo": link.repo, "host": link.host,
            "conflict": st.conflicts.iter().find(|c| c.path == inside).map(|c| self.conflict_json(c)),
            "locked_by": st.locks.iter().find(|l| l.path == inside && l.ours.is_none()).map(|l| l.owner.clone()),
            "lock_lost_to": st.lock_lost.get(&inside),
            "unsent": unsent,
            "review": st.reviews.iter().find(|r| r.files.contains(&inside)).map(|r| json!({"branch": r.branch, "state": r.state, "number": r.number, "url": r.url, "by": r.by, "note": r.note})),
        })
    }

    /// Refuses a save of `rel` while someone holds its LFS lock outside the Hub.
    pub(super) fn git_check_lock(&self, c: &Caller, rel: &str) -> Result<(), HttpError> {
        let Ok((tid, pid, link, inside)) = self.linked(rel) else { return Ok(()) };
        let st = self.load_state(&tid, &pid);
        let mine = self.git.tokens.get(&c.id, &link.host).and_then(|k| k.login);
        match st.locks.iter().find(|l| l.path == inside && l.ours.as_deref() != Some(c.id.as_str()) && Some(&l.owner) != mine.as_ref()) {
            Some(l) => {
                Err(HttpError::new(423, format!("{rel}: locked in Git by {}; ask them to release it, or save a copy", l.owner)).with_code("reserved"))
            }
            None => Ok(()),
        }
    }

    /// After a reservation in the Hub: take (or drop) the file's LFS lock on the host too, when the
    /// repository has locking. Failing to is reported, never fatal to the reservation.
    pub(super) fn git_lock(&self, c: &Caller, rel: &str, take: bool, force: bool) -> Option<String> {
        let (tid, pid, link, inside) = self.linked(rel).ok()?;
        let _busy = self.hold(&format!("{tid}/{pid}")).ok()?;
        let mut st = self.load_state(&tid, &pid);
        let h = self.git_host(&link.host).ok()?.clone();
        let said = self.lock_op(&mut st, &h, &link, &c.id, &inside, take, force);
        let _ = self.save_state(&tid, &pid, &st);
        said
    }
}

struct Built {
    head: String,
    /// (file, version, commit) for each version sent.
    tags: Vec<(String, u64, String)>,
    files: Vec<String>,
}

enum Push {
    Moved,
    Protected,
    Other(String),
}

impl From<Push> for HttpError {
    fn from(p: Push) -> HttpError {
        match p {
            Push::Moved => HttpError::new(409, "someone pushed meanwhile; sync again").with_code("moved"),
            Push::Protected => HttpError::new(403, "the host doesn't let you push to that branch").with_code("protected"),
            Push::Other(e) => upstream(e),
        }
    }
}

struct Busy<'a> {
    set: &'a Mutex<BTreeSet<String>>,
    key: String,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        if let Ok(mut s) = self.set.lock() {
            s.remove(&self.key);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Commit {
    commit: String,
    author: String,
    email: String,
    time: u64,
    message: String,
}

impl Commit {
    fn parse(line: &str) -> Option<Commit> {
        let mut f = line.trim_end_matches('\n').split('\x1f');
        let commit = f.next()?.trim().to_string();
        (commit.len() >= 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())).then_some(())?;
        Some(Commit {
            commit,
            author: f.next().unwrap_or("").to_string(),
            email: f.next().unwrap_or("").to_lowercase(),
            time: f.next().and_then(|t| t.parse().ok()).unwrap_or(0),
            message: f.next().unwrap_or("").chars().take(MAX_MESSAGE).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        // RFC 4231 test case 2.
        assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn conflict_copies_are_named_for_who_and_when() {
        assert_eq!(
            conflict_name("teams/t/p/sub/gear.solidcraft", "Ann Lee", 1_766_102_400),
            "teams/t/p/sub/gear (conflict, Ann Lee, 2025-12-19).solidcraft"
        );
        assert_eq!(conflict_name("README", "a/b:c", 0), "README (conflict, abc, 1970-01-01)");
    }

    #[test]
    fn commit_lines_parse() {
        let c = Commit::parse("0123456789abcdef0123456789abcdef01234567\x1fAnn Lee\x1fAnn@Example.org\x1f1766102400\x1fFix the boss\n").unwrap();
        assert_eq!((c.author.as_str(), c.email.as_str(), c.time, c.message.as_str()), ("Ann Lee", "ann@example.org", 1_766_102_400, "Fix the boss"));
        assert!(Commit::parse("not a commit\x1fx").is_none());
    }
}
