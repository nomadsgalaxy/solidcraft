//! The Git hosts a team server knows (`serve --git FILE`), the tokens people keep for them, and the
//! few host API calls import and the link picker need (Forgejo and Gitea share them).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The largest `--git` file and token file read.
const MAX_CONFIG: u64 = 1 << 20;
const MAX_SECRET: u64 = 8192;
/// The most pages of organisations or repositories read (50 a page).
const MAX_PAGES: usize = 40;
const PAGE: usize = 50;
const TOKENS: &str = "git-tokens.json";

fn ten() -> u32 {
    10
}
fn git_bin() -> String {
    "git".into()
}

/// `serve --git FILE`, written by the server's operator. It names where secrets are read from,
/// never the secrets themselves.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Minutes between pulls of every linked project; 0 pulls only on demand and by webhook.
    #[serde(default = "ten")]
    pub pull_minutes: u32,
    /// The `git` program.
    #[serde(default = "git_bin")]
    pub git: String,
    #[serde(default, rename = "host")]
    pub hosts: Vec<Host>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// Short id used in links and the API (`[a-z0-9-]`).
    pub id: String,
    /// Base URL, such as `https://git.example.org`.
    pub url: String,
    /// `forgejo` or `gitea` (the same API).
    #[serde(default = "forgejo")]
    pub kind: String,
    /// What people see.
    #[serde(default)]
    pub name: Option<String>,
    /// The service account's login, which pushes when the person syncing has no token of their own.
    #[serde(default)]
    pub service_user: Option<String>,
    /// A file holding the service account's token.
    #[serde(default)]
    pub service_token_file: Option<PathBuf>,
    /// A file holding the secret the host signs its webhooks with.
    #[serde(default)]
    pub webhook_secret_file: Option<PathBuf>,
    /// A folder whose files make the first commit of an empty repository a project is linked to
    /// (a `.gitattributes` with the team's LFS rules and a README, say). None: the first sync
    /// commits only what people saved.
    #[serde(default)]
    pub template: Option<PathBuf>,
    /// The commit message of that first commit.
    #[serde(default = "new_project")]
    pub template_message: String,
    /// Teams on the host (in each organisation) to the Teams role their members get when an admin
    /// imports the organisation with its people.
    #[serde(default = "default_roles")]
    pub roles: BTreeMap<String, String>,
    /// The prefix of the branch a sync pushes to when the person may not push to the project's
    /// branch; their login follows it, and a pull request asks to merge it.
    #[serde(default = "work_prefix")]
    pub review_prefix: String,
    /// Organisations (or `*`) where every change goes for review, a Teams manager's too.
    #[serde(default)]
    pub review_all: Vec<String>,
}

fn new_project() -> String {
    "New CAD project".into()
}
fn work_prefix() -> String {
    "work/".into()
}
fn default_roles() -> BTreeMap<String, String> {
    [("Approvers", "manager"), ("Editors", "worker"), ("Owners", "manager")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn forgejo() -> String {
    "forgejo".into()
}

impl Config {
    pub fn load(path: &str) -> Result<Config, String> {
        let bytes = solidcraft_engine::io::vfs::read(path, MAX_CONFIG as usize).map_err(|e| format!("--git {path}: {e}"))?;
        let c: Config = toml::from_str(&String::from_utf8_lossy(&bytes)).map_err(|e| format!("--git {path}: {e}"))?;
        c.check().map_err(|e| format!("--git {path}: {e}"))?;
        Ok(c)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.pull_minutes > 7 * 24 * 60 {
            return Err("pull_minutes is at most a week".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for h in &self.hosts {
            if h.id.is_empty() || h.id.len() > 32 || !h.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(format!("host id `{}`: 1 to 32 of a-z, 0-9 and -", h.id));
            }
            if !seen.insert(&h.id) {
                return Err(format!("host `{}` is named twice", h.id));
            }
            if !(h.url.starts_with("https://") || h.url.starts_with("http://") || h.url.starts_with("file:///"))
                || h.url.contains(['@', ' ', '?', '#'])
            {
                return Err(format!("host `{}`: url is http(s)://name[:port][/path] (or file:///folder), without a user or query", h.id));
            }
            if !h.review_prefix.is_empty() && !h.review_prefix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.')) {
                return Err(format!("host `{}`: review_prefix is letters, digits, -, _, . and /", h.id));
            }
            for r in h.roles.values() {
                if !matches!(r.as_str(), "manager" | "creator" | "worker" | "viewer") {
                    return Err(format!("host `{}`: a role is manager, creator, worker or viewer", h.id));
                }
            }
            if !matches!(h.kind.as_str(), "forgejo" | "gitea") {
                return Err(format!("host `{}`: kind is forgejo or gitea", h.id));
            }
        }
        Ok(())
    }

    pub fn host(&self, id: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }
}

/// An organisation or repository name on a host: what Forgejo and Gitea allow, and nothing that
/// could change a URL.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && !s.starts_with('.')
}

impl Host {
    pub fn base(&self) -> &str {
        self.url.trim_end_matches('/')
    }

    pub fn clone_url(&self, repo: &str) -> String {
        format!("{}/{repo}.git", self.base())
    }

    fn read_secret(file: Option<&Path>) -> Option<String> {
        let f = file?;
        let bytes = solidcraft_engine::io::vfs::read(&f.to_string_lossy(), MAX_SECRET as usize).ok()?;
        let s = String::from_utf8_lossy(&bytes).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    /// The service account's login and token, read now (so a rotated token is picked up).
    pub fn service(&self) -> Option<(String, String)> {
        let token = Self::read_secret(self.service_token_file.as_deref())?;
        Some((self.service_user.clone().unwrap_or_else(|| "solidcraft".into()), token))
    }

    pub fn webhook_secret(&self) -> Option<String> {
        Self::read_secret(self.webhook_secret_file.as_deref())
    }

    /// GET a host API path with `token`: the JSON answer, or what went wrong.
    pub fn api(&self, path: &str, token: Option<&str>) -> Result<Value, String> {
        self.send("GET", path, token, None).map(|(_, v)| v)
    }

    /// The host's own name, for author addresses (`login@noreply.NAME`).
    pub fn hostname(&self) -> &str {
        let rest = self.base().split_once("://").map_or(self.base(), |(_, r)| r);
        rest.split(['/', ':']).next().filter(|h| !h.is_empty()).unwrap_or("localhost")
    }

    fn agent() -> ureq::Agent {
        use std::time::Duration;
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .user_agent("SolidCraft-server")
            .max_redirects(0)
            .build()
            .into()
    }

    /// One call to the host's REST API (`/api/v1/PATH`) with `token`: the status and JSON answer
    /// of a 2xx, or what went wrong.
    pub fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Result<(u16, Value), String> {
        let url = format!("{}/api/v1/{}", self.base(), path.trim_start_matches('/'));
        let auth = token.map(|t| format!("token {t}"));
        self.call(method, &url, auth.as_deref(), "application/json", body)
    }

    /// One call to `url` on the host with an `Authorization` value and media type.
    pub fn call(&self, method: &str, url: &str, auth: Option<&str>, media: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        if !url.starts_with("http") {
            return Err(format!("{}: a host on this server's disk has no API", self.id));
        }
        let fail = |e: ureq::Error| format!("{}: {e}", self.id);
        let agent = Self::agent();
        let mut r = match (method, body) {
            ("GET", _) => {
                let mut q = agent.get(url).header("Accept", media);
                if let Some(a) = auth {
                    q = q.header("Authorization", a);
                }
                q.call().map_err(fail)?
            }
            (m, b) => {
                let mut q = match m {
                    "POST" => agent.post(url),
                    "PATCH" => agent.patch(url),
                    "PUT" => agent.put(url),
                    _ => return Err(format!("{m}: not a method this client sends")),
                };
                q = q.header("Accept", media).header("Content-Type", media);
                if let Some(a) = auth {
                    q = q.header("Authorization", a);
                }
                let text = b.map(Value::to_string).unwrap_or_else(|| "{}".into());
                q.send(text.as_bytes()).map_err(fail)?
            }
        };
        let status = r.status().as_u16();
        let body = r.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(fail)?;
        let said = || serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_default();
        match status {
            200..=299 => Ok((
                status,
                if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).map_err(|e| format!("{}: not JSON: {e}", self.id))? },
            )),
            401 | 403 => Err(format!("{} refused (HTTP {status}) {}", self.id, said())),
            404 => Err(format!("{}: not found", self.id)),
            409 => Err(format!("{}: conflict: {}", self.id, said())),
            s => Err(format!("{} answered HTTP {s} {}", self.id, said())),
        }
    }

    /// Every page of a list call.
    fn pages(&self, path: &str, token: Option<&str>) -> Result<Vec<Value>, String> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let sep = if path.contains('?') { '&' } else { '?' };
            let v = self.api(&format!("{path}{sep}limit={PAGE}&page={page}"), token)?;
            let rows = v.as_array().cloned().unwrap_or_default();
            let n = rows.len();
            all.extend(rows);
            if n < PAGE {
                break;
            }
        }
        Ok(all)
    }

    pub fn orgs(&self, token: Option<&str>) -> Result<Vec<Org>, String> {
        Ok(self.pages("orgs", token)?.iter().filter_map(Org::from_api).collect())
    }

    pub fn repos(&self, org: &str, token: Option<&str>) -> Result<Vec<RepoInfo>, String> {
        if !valid_name(org) {
            return Err(format!("`{org}` is not an organisation name"));
        }
        Ok(self.pages(&format!("orgs/{org}/repos"), token)?.iter().filter_map(RepoInfo::from_api).collect())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Org {
    pub name: String,
    pub full_name: String,
    pub description: String,
}

impl Org {
    pub fn from_api(v: &Value) -> Option<Org> {
        let name = v["username"].as_str().or_else(|| v["name"].as_str())?.to_string();
        valid_name(&name).then(|| Org {
            full_name: v["full_name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&name).to_string(),
            description: v["description"].as_str().unwrap_or("").to_string(),
            name,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RepoInfo {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub empty: bool,
    pub archived: bool,
    pub default_branch: String,
    /// In KiB, as the host counts it.
    pub size: u64,
    /// Whether the account asking may push.
    pub push: bool,
}

impl RepoInfo {
    pub fn from_api(v: &Value) -> Option<RepoInfo> {
        let name = v["name"].as_str()?.to_string();
        let full_name = v["full_name"].as_str()?.to_string();
        let (o, n) = full_name.split_once('/')?;
        (valid_name(&name) && valid_name(o) && n == name).then(|| RepoInfo {
            description: v["description"].as_str().unwrap_or("").to_string(),
            empty: v["empty"].as_bool().unwrap_or(false),
            archived: v["archived"].as_bool().unwrap_or(false),
            default_branch: v["default_branch"].as_str().unwrap_or("main").to_string(),
            size: v["size"].as_u64().unwrap_or(0),
            push: v["permissions"]["push"].as_bool().unwrap_or(false),
            name,
            full_name,
        })
    }
}

/// Tokens people keep for a host (`--state/git-tokens.json`, readable by the server only): their own
/// sign-in to the host, so a sync pushes as them. The OAuth sign-in to the host stores one here;
/// until then a person can paste one.
#[derive(Default, Deserialize, Serialize, Clone)]
pub struct Kept {
    pub token: String,
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub since: u64,
}

pub struct Tokens {
    file: PathBuf,
    by_user: Mutex<BTreeMap<String, BTreeMap<String, Kept>>>,
}

impl Tokens {
    pub fn open(state: &Path) -> Tokens {
        let file = state.join(TOKENS);
        let by_user = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Tokens { file, by_user: Mutex::new(by_user) }
    }

    /// The Teams user who keeps a token whose host login is `login`.
    pub fn user_with_login(&self, login: &str) -> Option<String> {
        let m = self.by_user.lock().ok()?;
        m.iter().find(|(_, hosts)| hosts.values().any(|k| k.login.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(login)))).map(|(u, _)| u.clone())
    }

    pub fn get(&self, user: &str, host: &str) -> Option<Kept> {
        self.by_user.lock().ok()?.get(user)?.get(host).cloned()
    }

    pub fn set(&self, user: &str, host: &str, kept: Option<Kept>) -> Result<(), String> {
        let mut m = self.by_user.lock().map_err(|_| "the token lock is broken".to_string())?;
        let mut next = m.clone();
        match kept {
            Some(k) => {
                next.entry(user.to_string()).or_default().insert(host.to_string(), k);
            }
            None => {
                if let Some(u) = next.get_mut(user) {
                    u.remove(host);
                    if u.is_empty() {
                        next.remove(user);
                    }
                }
            }
        }
        let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        let tmp = self.file.with_extension("json.tmp");
        write_private(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &self.file)).map_err(|e| format!("could not keep the token: {e}"))?;
        *m = next;
        Ok(())
    }
}

/// A file only the server's account may read.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        Host {
            id: "cad".into(),
            url: "https://git.example.org/".into(),
            kind: "forgejo".into(),
            name: None,
            service_user: None,
            service_token_file: None,
            webhook_secret_file: None,
            template: None,
            template_message: new_project(),
            roles: default_roles(),
            review_prefix: work_prefix(),
            review_all: Vec::new(),
        }
    }

    #[test]
    fn the_config_is_checked() {
        let c: Config = toml::from_str("[[host]]\nid = \"cad\"\nurl = \"https://git.example.org\"\n").unwrap();
        assert!(c.check().is_ok());
        assert_eq!((c.pull_minutes, c.git.as_str()), (10, "git"));
        for bad in [
            "[[host]]\nid = \"CAD\"\nurl = \"https://git.example.org\"\n",
            "[[host]]\nid = \"cad\"\nurl = \"ftp://git.example.org\"\n",
            "[[host]]\nid = \"cad\"\nurl = \"https://user@git.example.org\"\n",
            "[[host]]\nid = \"cad\"\nurl = \"https://git.example.org\"\nkind = \"github\"\n",
            "[[host]]\nid = \"cad\"\nurl = \"https://git.example.org\"\n[[host]]\nid = \"cad\"\nurl = \"https://git.example.org\"\n",
            "[[host]]\nid = \"cad\"\nurl = \"https://git.example.org\"\nprevious = \"x\"\n",
        ] {
            assert!(toml::from_str::<Config>(bad).map_err(|e| e.to_string()).and_then(|c| c.check()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_hostname_names_noreply_addresses() {
        assert_eq!(host().hostname(), "git.example.org");
        let mut h = host();
        h.url = "http://localhost:3300".into();
        assert_eq!(h.hostname(), "localhost");
    }

    #[test]
    fn names_that_could_change_a_url_are_refused() {
        for bad in ["", "a/b", "a b", "..", ".hidden", "a?b", "a%2f", "é"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(valid_name("R-and_D.2"));
        assert_eq!(host().clone_url("research/gearbox"), "https://git.example.org/research/gearbox.git");
    }

    /// The host's real replies (a Forgejo 11 instance: `GET /api/v1/orgs`, `GET
    /// /api/v1/orgs/research/repos`).
    #[test]
    fn real_host_replies_parse() {
        let orgs: Value = serde_json::from_str(include_str!("../../../../../../tests/fixtures/teams/git/forgejo-orgs.json")).unwrap();
        let orgs: Vec<Org> = orgs.as_array().unwrap().iter().filter_map(Org::from_api).collect();
        assert_eq!(orgs.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["facilities", "materials", "research"]);
        let repos: Value = serde_json::from_str(include_str!("../../../../../../tests/fixtures/teams/git/forgejo-org-repos.json")).unwrap();
        let repos: Vec<RepoInfo> = repos.as_array().unwrap().iter().filter_map(RepoInfo::from_api).collect();
        let names: Vec<(&str, bool)> = repos.iter().map(|r| (r.full_name.as_str(), r.empty)).collect();
        assert!(names.contains(&("research/gearbox", false)) && names.contains(&("research/empty-start", true)), "{names:?}");
        assert!(repos.iter().all(|r| r.default_branch == "main" && r.push));
    }
}
