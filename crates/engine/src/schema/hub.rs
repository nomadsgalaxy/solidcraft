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
}

impl Request {
    pub fn hub(&self) -> Option<&str> {
        match self {
            Self::Toggle { .. } | Self::View { .. } | Self::Connect | Self::ReleaseOnSave { .. } => None,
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
            | Self::CancelCompare { hub } => Some(hub),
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
