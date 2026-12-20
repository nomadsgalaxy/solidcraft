//! The Hub's backend-neutral read model. Locators and credentials belong to adapters.
use serde::Serialize;
use std::collections::HashSet;

pub type NodeId = u32;
pub use solidcraft_engine::schema::hub::Request;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Connection {
    #[default]
    Connected,
    Disconnected,
    SignedOut,
    Expired,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Abilities {
    pub open: bool,
    pub insert: bool,
    pub rename: bool,
    pub delete: bool,
    pub edit: bool,
    pub download: bool,
    /// Open a saved version read-only.
    pub open_version: bool,
    /// Make an old version current again.
    pub restore: bool,
    pub reserve: bool,
    /// End this account's own reservation.
    pub release: bool,
    /// End someone else's reservation (a manager's or an admin's right).
    pub break_reservation: bool,
    /// Link a project to a Git repository, or unlink it (the server checks who may).
    pub link_git: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub versions: bool,
    pub uses: bool,
    pub drawings: bool,
    pub upload: bool,
    pub copy: bool,
    pub moving: bool,
    pub sync_state: bool,
    /// Reservations: someone can keep others from saving over an item.
    pub locks: bool,
    /// Two versions can be compared in 3D.
    pub compare: bool,
    /// Projects can be kept in Git repositories behind the hub.
    pub git: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Form {
    Unknown,
    Part,
    Assembly,
    Unified,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    Folder,
    Design { form: Form },
    Drawing,
    File,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NameError {
    Empty,
    Taken,
    Invalid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Sync {
    Synced,
    ToSend,
    ToReceive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Saved {
    Timestamp(u64),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Version {
    pub id: String,
    pub label: String,
    pub author: Option<String>,
    pub saved: Option<Saved>,
    pub note: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Node {
    /// Backend identity, distinct from the row id used by a view.
    pub key: String,
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub kind: Kind,
    pub abilities: Abilities,
    pub owner: Option<String>,
    pub modified: Option<Saved>,
    pub size: Option<u64>,
    pub location: String,
    pub count: Option<usize>,
    pub sync: Option<Sync>,
    pub versions: Vec<Version>,
    /// Whether the hub has said which versions it keeps: a listing row doesn't, an item's details
    /// do. Until then the Versions tab is loading rather than empty.
    pub versions_known: bool,
    pub uses: Vec<NodeId>,
    pub drawings: Vec<NodeId>,
    /// The designs that insert this one.
    pub used_in: Vec<NodeId>,
    /// Who else has it open, longest first.
    pub opened_by: Vec<Opener>,
    /// Who has it reserved, if anyone.
    pub reservation: Option<Reservation>,
    /// What the hub knows is there but this account may not see.
    pub hidden: Hidden,
    /// A project's repository, or where a file stands with it.
    pub git: Option<super::git::ItemGit>,
    /// The STEP the hub keeps beside a design, when it keeps one.
    pub step: Option<solidcraft_engine::schema::hub_git::Step>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Opener {
    pub name: String,
    pub since: Option<Saved>,
}
/// A reservation: `name` is `None` when this account may not see who holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reservation {
    pub name: Option<String>,
    pub since: Option<Saved>,
    pub mine: bool,
    /// When the server ends it, if it does.
    pub expires: Option<Saved>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Hidden {
    pub opened_by: usize,
    pub uses: usize,
    pub used_in: usize,
}
impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }
    pub fn latest(&self) -> Option<&Version> {
        self.versions.last()
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Hub {
    /// Opaque to the panel; an adapter chooses its own identity scheme.
    pub id: String,
    pub name: String,
    pub nodes: Vec<Node>,
    pub connection: Connection,
    pub attention: usize,
    pub capabilities: Capabilities,
}
impl Hub {
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }
    pub fn children(&self, parent: Option<NodeId>) -> Vec<NodeId> {
        self.nodes.iter().filter(|node| node.parent == parent).map(|node| node.id).collect()
    }
    pub fn path(&self, mut id: Option<NodeId>) -> Vec<NodeId> {
        let mut path = Vec::new();
        let mut visited = HashSet::new();
        while let Some(next) = id {
            if path.len() >= 32 || !visited.insert(next) {
                break;
            }
            let Some(node) = self.node(next) else { break };
            path.push(next);
            id = node.parent;
        }
        path.reverse();
        path
    }
    pub fn search(&self, query: &str) -> Vec<NodeId> {
        let query = query.to_lowercase();
        let mut seen = HashSet::new();
        self.nodes.iter().filter(|node| node.name.to_lowercase().contains(&query) && seen.insert(node.key.clone())).map(|node| node.id).collect()
    }
    pub fn files_in(&self, id: NodeId) -> usize {
        self.node(id)
            .and_then(|node| node.count)
            .unwrap_or_else(|| self.nodes.iter().filter(|node| node.parent == Some(id) && !node.is_folder()).count())
    }
}
