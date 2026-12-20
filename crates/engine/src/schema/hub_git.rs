//! Git behind the team server, as the server speaks it (docs/teams-api.md, "Git behind the team
//! server"): the replies' shapes and the calls a Hub makes. No UI and no transport: a host sends
//! each [`Call`] with its own credentials, and any Hub view parses the answers with these types.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Most characters the server keeps in a save note or a sync message.
pub const MAX_NOTE: usize = 500;

/// Where a file or a project stands with its repository: a listing row's or `GET /item`'s `git`,
/// or a project's link in the library's sources.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ItemGit {
    pub repo: String,
    pub host: String,
    /// A project's branch, when it isn't the repository's default.
    pub branch: Option<String>,
    pub conflict: Option<Conflict>,
    /// The login holding the file's LFS lock outside the Hub.
    pub locked_by: Option<String>,
    /// Versions not in Git yet.
    pub unsent: u64,
    /// The review branch its changes wait in.
    pub review: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Conflict {
    pub path: String,
    /// `changed` (both sides), `reserved` (changed in Git while reserved here) or `locked`.
    pub kind: String,
    pub since: u64,
    pub deleted_here: bool,
    pub deleted_there: bool,
    pub theirs: Option<Commit>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Commit {
    pub commit: Option<String>,
    pub author: Option<String>,
    pub time: u64,
    pub message: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Outgoing {
    pub path: String,
    /// Git's status code: `??` new, `M` changed, `D` deleted.
    pub change: String,
    pub versions: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Incoming {
    pub path: String,
    pub change: String,
    pub author: Option<String>,
    pub time: u64,
    pub message: Option<String>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct StatusCan {
    pub sync: bool,
    pub pull: bool,
    pub resolve: bool,
}
/// `GET /git/status/{project}`, and what a pull or sync answers on top of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Status {
    pub path: String,
    pub host: String,
    pub host_name: Option<String>,
    pub repo: String,
    pub branch: Option<String>,
    pub url: Option<String>,
    pub last_pull: Option<u64>,
    pub last_sync: Option<u64>,
    pub error: Option<String>,
    pub outgoing: Vec<Outgoing>,
    pub incoming: Vec<Incoming>,
    pub conflicts: Vec<Conflict>,
    pub skipped: BTreeMap<String, String>,
    pub reviews: Vec<Value>,
    pub can: StatusCan,
    /// `you`, `service` or `nobody`.
    pub push_as: String,
    /// A pull's or sync's answer: the paths sent, the commits received, the new conflicts and the
    /// review branch the changes went to.
    pub sent: Vec<String>,
    pub received: Vec<Value>,
    pub new_conflicts: Vec<String>,
    pub review: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Host {
    pub id: String,
    pub name: Option<String>,
    pub url: Option<String>,
    pub kind: Option<String>,
    /// Whether the caller keeps their own token for it.
    pub token: bool,
    pub login: Option<String>,
    /// Whether the server has a service account to fall back on.
    pub service: bool,
    pub lfs: bool,
}
impl Host {
    /// What it's called: its name, else its id.
    pub fn label(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.id)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Repo {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub empty: bool,
    pub archived: bool,
    pub default_branch: String,
    pub push: bool,
}
/// `GET /git/hosts/{host}/repos`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Repos {
    pub host: String,
    pub org: Option<String>,
    pub repos: Vec<Repo>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Person {
    pub id: Option<String>,
    pub name: Option<String>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ReviewCan {
    pub approve: bool,
    pub send_back: bool,
    pub withdraw: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Review {
    pub project: String,
    pub repo: String,
    pub branch: String,
    pub number: Option<u64>,
    pub url: Option<String>,
    pub by: Person,
    pub files: Vec<String>,
    pub since: u64,
    /// `waiting` or `sent_back`.
    pub state: String,
    pub note: Option<String>,
    /// Why it can't be approved now, else `None`.
    pub blocked: Option<String>,
    pub can: ReviewCan,
}
/// `GET /git/reviews`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Reviews {
    pub reviews: Vec<Review>,
}
/// Who holds a reservation, as an open-to-edit answer names them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Holder {
    pub id: Option<String>,
    pub name: Option<String>,
    pub mine: bool,
    pub since: u64,
    pub expires: Option<u64>,
}
/// `POST /reservations/{file}?open=true`: whether the file opens to edit or read-only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenReply {
    pub path: String,
    /// `edit` or `read_only`.
    pub opened: String,
    /// Whether the team reserves files opened to edit (so this open took a reservation).
    pub reserve_on_open: bool,
    pub reserved_by: Option<Holder>,
}
impl OpenReply {
    /// This open took a reservation that closing the file gives back.
    pub fn holds(&self) -> bool {
        self.opened == "edit" && self.reserve_on_open
    }
    pub fn read_only(&self) -> bool {
        self.opened == "read_only"
    }
}

/// The STEP the server keeps beside a design (an item reply's `step`; null for other files).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Step {
    /// The data-folder path of the `.step` file.
    pub path: String,
    /// `ready`, `pending`, `missing` or `off`.
    pub state: String,
    pub version: Option<u64>,
    pub error: Option<String>,
}

/// One call to the server: a host adds `/api/v1` and its credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub method: &'static str,
    pub endpoint: String,
    pub body: Option<Value>,
}
fn call(method: &'static str, endpoint: String, body: Option<Value>) -> Call {
    Call { method, endpoint, body }
}
/// Exact byte encoding for a query value or one path segment.
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}
/// A data-folder path, each name encoded and the `/` between them kept.
pub fn path(value: &str) -> String {
    value.split('/').map(encode).collect::<Vec<_>>().join("/")
}
/// `GET /git/status/{project}?fetch=1`: also asks the host what came in.
pub fn status(project: &str) -> Call {
    call("GET", format!("/git/status/{}?fetch=1", path(project)), None)
}
pub fn pull(project: &str) -> Call {
    call("POST", format!("/git/pull/{}", path(project)), None)
}
pub fn sync(project: &str, message: Option<&str>) -> Call {
    let message = message.map(str::trim).filter(|m| !m.is_empty()).map(|m| m.chars().take(MAX_NOTE).collect::<String>());
    call("POST", format!("/git/sync/{}", path(project)), Some(json!({ "message": message })))
}
pub fn hosts() -> Call {
    call("GET", "/git/hosts".into(), None)
}
/// The team a project path (`teams/{team}/{project}`) belongs to.
pub fn team_of(project: &str) -> Option<&str> {
    project.strip_prefix("teams/")?.split('/').next().filter(|t| !t.is_empty())
}
/// The repositories a project in `team` could be linked to on `host`.
pub fn repos(host: &str, team: &str) -> Call {
    call("GET", format!("/git/hosts/{}/repos?team={}", encode(host), encode(team)), None)
}
/// `/teams/{team}/projects/{project}/git` for a project path; `None` for anything else.
fn link_endpoint(project: &str) -> Option<String> {
    let mut parts = project.strip_prefix("teams/")?.split('/');
    let (team, name) = (parts.next().filter(|t| !t.is_empty())?, parts.next().filter(|p| !p.is_empty())?);
    if parts.next().is_some() {
        return None;
    }
    Some(format!("/teams/{}/projects/{}/git", encode(team), encode(name)))
}
pub fn link(project: &str, host: Option<&str>, repo: &str, branch: Option<&str>) -> Option<Call> {
    Some(call("PUT", link_endpoint(project)?, Some(json!({ "repo": repo, "host": host, "branch": branch }))))
}
pub fn unlink(project: &str) -> Option<Call> {
    Some(call("DELETE", link_endpoint(project)?, None))
}
/// Keep the caller's own token for `host`, or (`None`) forget it.
pub fn token(host: &str, token: Option<&str>) -> Call {
    let endpoint = format!("/git/hosts/{}/token", encode(host));
    match token {
        Some(token) => call("PUT", endpoint, Some(json!({ "token": token }))),
        None => call("DELETE", endpoint, None),
    }
}
/// Settle a conflict: `mine`, `theirs` or `both`.
pub fn resolve(file: &str, choice: &str) -> Call {
    call("POST", format!("/git/resolve/{}", path(file)), Some(json!({ "choice": choice })))
}
pub fn reviews() -> Call {
    call("GET", "/git/reviews".into(), None)
}
/// `approve`, `send_back` (with a note) or `withdraw` a review.
pub fn review(project: &str, branch: &str, decision: &str, note: Option<&str>) -> Call {
    call("POST", format!("/git/review/{}", path(project)), Some(json!({ "branch": branch, "action": decision, "note": note })))
}
/// A version number as a number; anything else (`theirs`, `main`, `review:BRANCH`) as text.
pub fn version_value(value: &str) -> Value {
    value.parse::<u64>().map_or_else(|_| json!(value), |n| json!(n))
}
/// Compare two states of `file`: version numbers, `theirs`, `main` or `review:BRANCH`.
pub fn compare(file: &str, a: Value, b: Value) -> Call {
    call("POST", format!("/versions/{}:compare", path(file)), Some(json!({ "a": a, "b": b })))
}
/// The file as it is on the branch, and as a review would leave it.
pub fn compare_review(file: &str, branch: &str) -> Call {
    compare(file, json!("main"), json!(format!("review:{branch}")))
}
/// Sent when a team file is opened to edit: the server reserves it when its team asks for that.
pub fn reserve_on_open(file: &str) -> Call {
    call("POST", format!("/reservations/{}?open=true", path(file)), None)
}
/// Ends the caller's own reservation only, never someone else's.
pub fn release_mine(file: &str) -> Call {
    call("DELETE", format!("/reservations/{}?mine=true", path(file)), None)
}
/// The STEP beside a design, saved by the host to `save_to` (a `.step` file the person picked).
pub fn step_file(step: &str, save_to: &str) -> Call {
    call("GET", format!("/files/{}", path(step)), Some(json!({ "save_to": save_to })))
}
/// The query that keeps `note` on the version a save makes; empty for no note.
pub fn note_query(note: Option<&str>) -> String {
    match note.map(str::trim).filter(|note| !note.is_empty()) {
        Some(note) => format!("?note={}", encode(&note.chars().take(MAX_NOTE).collect::<String>())),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calls_are_the_documented_ones() {
        assert_eq!(status("teams/research/gear box").endpoint, "/git/status/teams/research/gear%20box?fetch=1");
        assert_eq!(sync("teams/r/g", Some("  ")).body, Some(json!({"message": null})));
        assert_eq!(
            link("teams/r/g", Some("cad"), "research/g", None).map(|c| (c.method, c.endpoint)),
            Some(("PUT", "/teams/r/projects/g/git".into()))
        );
        assert!(link("teams/r/g/sub", None, "x", None).is_none() && unlink("users/ann").is_none());
        assert_eq!(team_of("teams/research/gearbox"), Some("research"));
        assert_eq!(repos("cad", "research").endpoint, "/git/hosts/cad/repos?team=research");
        assert_eq!(token("cad", None).method, "DELETE");
        assert_eq!(
            review("teams/r/g", "work/ann", "send_back", Some("thin")).body,
            Some(json!({"branch":"work/ann","action":"send_back","note":"thin"}))
        );
        assert_eq!(compare("teams/r/g/a.sc", version_value("3"), version_value("theirs")).body, Some(json!({"a": 3, "b": "theirs"})));
        assert_eq!(compare_review("a.sc", "work/ann").body, Some(json!({"a": "main", "b": "review:work/ann"})));
        assert_eq!(reserve_on_open("teams/r/a.sc").endpoint, "/reservations/teams/r/a.sc?open=true");
        assert_eq!(release_mine("teams/r/a.sc").endpoint, "/reservations/teams/r/a.sc?mine=true");
        assert_eq!(note_query(Some("Thicker wall & lid")), "?note=Thicker%20wall%20%26%20lid");
        assert_eq!(note_query(Some(&"é".repeat(600))).matches("%C3%A9").count(), MAX_NOTE);
        let open: OpenReply = serde_json::from_value(
            json!({"opened": "edit", "reserve_on_open": true, "reserved_by": {"id": "ann", "mine": true, "since": 1, "expires": null}}),
        )
        .unwrap();
        assert!(open.holds() && !open.read_only());
    }
}
