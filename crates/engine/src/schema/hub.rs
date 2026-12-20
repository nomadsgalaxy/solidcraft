//! Backend-neutral Hub actions; hosts perform work after validation. An insert's `at` is where the
//! design goes (mm) when it was dropped on the view, else the origin.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Connect,
    Toggle {
        visible: Option<bool>,
    },
    View {
        view: String,
    },
    Choose {
        hub: String,
    },
    Browse {
        hub: String,
        node: Option<String>,
    },
    Search {
        hub: String,
        query: String,
    },
    Refresh {
        hub: String,
    },
    More {
        hub: String,
    },
    Open {
        hub: String,
        node: String,
        document: Option<u64>,
    },
    Insert {
        hub: String,
        node: String,
        document: Option<u64>,
        at: Option<[f64; 3]>,
    },
    Details {
        hub: String,
        node: String,
    },
    CreateFolder {
        hub: String,
        parent: Option<String>,
        name: String,
    },
    Rename {
        hub: String,
        node: String,
        name: String,
    },
    Delete {
        hub: String,
        node: String,
    },
    Notifications {
        hub: String,
    },
    /// Open one saved version of an item, read-only.
    OpenVersion {
        hub: String,
        node: String,
        version: String,
        document: Option<u64>,
    },
    /// Make an old version the current one again (a new version with its bytes).
    Promote {
        hub: String,
        node: String,
        version: String,
    },
    /// Show what changed between two versions of a design.
    Compare {
        hub: String,
        node: String,
        from: String,
        to: String,
    },
    /// Reserve an item so nobody else saves over it.
    Reserve {
        hub: String,
        node: String,
    },
    /// End a reservation: your own, or (with the right to) someone else's.
    Release {
        hub: String,
        node: String,
    },
    /// Stop the comparison under way.
    CancelCompare {
        hub: String,
    },
    /// Whether the next save of the open design also releases your reservation of it.
    ReleaseOnSave {
        on: bool,
    },
    /// A note on the version the next save of the open team design makes (empty: none).
    SaveNote {
        note: String,
    },
    /// Where a project linked to a Git repository stands with it.
    GitStatus {
        hub: String,
        node: String,
    },
    /// Bring in what changed in Git, then send what changed here.
    GitSync {
        hub: String,
        node: String,
        message: Option<String>,
    },
    /// Bring in what changed in Git only.
    GitPull {
        hub: String,
        node: String,
    },
    /// The Git hosts the server knows, and whether you keep your own token for each.
    GitHosts {
        hub: String,
    },
    /// The repositories a project could be linked to on one host.
    GitRepos {
        hub: String,
        node: String,
        host: String,
    },
    /// Link a project to a repository (`owner/name`, or `name` in the team's organisation).
    GitLink {
        hub: String,
        node: String,
        host: Option<String>,
        repo: String,
        branch: Option<String>,
    },
    /// Unlink a project, keeping its files and the repository.
    GitUnlink {
        hub: String,
        node: String,
    },
    /// Keep the token typed in the panel for a host, or forget yours. The token itself is never a
    /// parameter: commands are journalled in crash reports.
    GitToken {
        hub: String,
        host: String,
        forget: bool,
    },
    /// Settle a file changed here and in Git: `mine`, `theirs` or `both`.
    GitResolve {
        hub: String,
        node: String,
        choice: String,
    },
    /// Show the changes waiting for review.
    GitReviews {
        hub: String,
    },
    /// Approve, send back (with a note) or withdraw a review.
    GitReview {
        hub: String,
        project: String,
        branch: String,
        decision: String,
        note: Option<String>,
    },
    /// Compare a file as it is on the branch with how a review would leave it.
    GitReviewCompare {
        hub: String,
        file: String,
        branch: String,
    },
    /// Save the STEP the server keeps beside a design to `path` (a `.step` file).
    StepDownload {
        hub: String,
        node: String,
        path: String,
    },
}

impl Request {
    pub fn hub(&self) -> Option<&str> {
        match self {
            Self::Toggle { .. } | Self::View { .. } | Self::Connect | Self::ReleaseOnSave { .. } | Self::SaveNote { .. } => None,
            Self::Choose { hub }
            | Self::Browse { hub, .. }
            | Self::Search { hub, .. }
            | Self::Refresh { hub }
            | Self::More { hub }
            | Self::Open { hub, .. }
            | Self::Insert { hub, .. }
            | Self::Details { hub, .. }
            | Self::CreateFolder { hub, .. }
            | Self::Rename { hub, .. }
            | Self::Delete { hub, .. }
            | Self::Notifications { hub }
            | Self::OpenVersion { hub, .. }
            | Self::Promote { hub, .. }
            | Self::Compare { hub, .. }
            | Self::Reserve { hub, .. }
            | Self::Release { hub, .. }
            | Self::CancelCompare { hub }
            | Self::GitStatus { hub, .. }
            | Self::GitSync { hub, .. }
            | Self::GitPull { hub, .. }
            | Self::GitHosts { hub }
            | Self::GitRepos { hub, .. }
            | Self::GitLink { hub, .. }
            | Self::GitUnlink { hub, .. }
            | Self::GitToken { hub, .. }
            | Self::GitResolve { hub, .. }
            | Self::GitReviews { hub }
            | Self::GitReview { hub, .. }
            | Self::GitReviewCompare { hub, .. }
            | Self::StepDownload { hub, .. } => Some(hub),
        }
    }
}

/// A host's current Hub catalog. Optional backend features remain provider-owned data.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Inspection {
    pub visible: bool,
    pub active: Option<String>,
    pub folder: Option<String>,
    pub view: String,
    pub loading: bool,
    pub more: bool,
    pub limited: bool,
    pub error: Option<String>,
    pub hubs: Vec<serde_json::Value>,
}
