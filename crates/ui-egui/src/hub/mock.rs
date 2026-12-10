//! Made-up hubs for the Hub panel prototype. Everything lives in memory: no file, repository or
//! network is read or written, and a restart brings the same hubs back.

/// A folder or design in a hub.
pub type NodeId = u32;

/// Most characters in a folder's or design's name.
pub const MAX_NAME: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    /// A design, standing for one of the app's built-in samples; `None` for one uploaded from the
    /// window.
    Design {
        sample: Option<usize>,
    },
}

/// Where a design stands between this computer and the hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sync {
    Synced,
    /// Saved here, not sent yet.
    ToSend,
    /// Somebody else saved a newer version.
    ToReceive,
}

/// The day a node was last saved: day and month (1 to 12), or today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    Now,
    On(u8, u8),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: NodeId,
    /// The folder it is in; `None` at the top of the hub.
    pub parent: Option<NodeId>,
    pub name: String,
    pub kind: Kind,
    pub sync: Sync,
    pub version: u32,
    pub author: &'static str,
    pub saved: Saved,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }
}

/// Why a name was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Taken,
}

#[derive(Clone, Debug)]
pub struct Hub {
    pub name: &'static str,
    pub nodes: Vec<Node>,
    next: NodeId,
}

impl Hub {
    fn new(name: &'static str) -> Self {
        Hub { name, nodes: Vec::new(), next: 1 }
    }

    fn push(&mut self, parent: Option<NodeId>, name: &str, kind: Kind) -> NodeId {
        let id = self.next;
        self.next += 1;
        let node = Node { id, parent, name: name.to_string(), kind, sync: Sync::Synced, version: 1, author: ME, saved: Saved::Now };
        self.nodes.push(node);
        id
    }

    fn folder(&mut self, parent: Option<NodeId>, name: &str) -> NodeId {
        self.push(parent, name, Kind::Folder)
    }

    /// A design standing for built-in sample `sample`: its version, who saved it and when.
    fn design(&mut self, parent: Option<NodeId>, name: &str, sample: usize, (version, author): (u32, &'static str), on: (u8, u8), sync: Sync) {
        let id = self.push(parent, name, Kind::Design { sample: Some(sample) });
        if let Some(node) = self.node_mut(id) {
            (node.version, node.author, node.saved, node.sync) = (version, author, Saved::On(on.0, on.1), sync);
        }
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// What `parent` holds: folders first, each by name.
    pub fn children(&self, parent: Option<NodeId>) -> Vec<NodeId> {
        let mut nodes: Vec<&Node> = self.nodes.iter().filter(|n| n.parent == parent).collect();
        nodes.sort_by_cached_key(|n| (!n.is_folder(), n.name.to_lowercase()));
        nodes.iter().map(|n| n.id).collect()
    }

    /// The folders from the top of the hub down to `id`, itself included.
    pub fn path(&self, id: Option<NodeId>) -> Vec<NodeId> {
        let mut path = Vec::new();
        let mut at = id;
        while let Some(node) = at.and_then(|id| self.node(id)) {
            path.push(node.id);
            at = node.parent;
        }
        path.reverse();
        path
    }

    /// How many designs a folder holds, those in its subfolders included.
    pub fn designs_in(&self, folder: NodeId) -> usize {
        self.children(Some(folder)).into_iter().map(|id| if self.node(id).is_some_and(Node::is_folder) { self.designs_in(id) } else { 1 }).sum()
    }

    /// Every folder and design of the hub whose name holds `query`, folders first.
    pub fn search(&self, query: &str) -> Vec<NodeId> {
        let query = query.trim().to_lowercase();
        let mut found: Vec<&Node> = self.nodes.iter().filter(|n| n.name.to_lowercase().contains(&query)).collect();
        found.sort_by_cached_key(|n| (!n.is_folder(), n.name.to_lowercase()));
        found.iter().map(|n| n.id).collect()
    }

    /// The name as it would be kept, or why it can't be: names are told apart ignoring case, as
    /// files on Windows and macOS are.
    fn checked_name(&self, parent: Option<NodeId>, name: &str, but: Option<NodeId>) -> Result<String, NameError> {
        let name: String = name.trim().chars().take(MAX_NAME).collect();
        if name.is_empty() {
            return Err(NameError::Empty);
        }
        let key = name.to_lowercase();
        let taken = self.nodes.iter().any(|n| n.parent == parent && Some(n.id) != but && n.name.to_lowercase() == key);
        if taken { Err(NameError::Taken) } else { Ok(name) }
    }

    pub fn create_folder(&mut self, parent: Option<NodeId>, name: &str) -> Result<NodeId, NameError> {
        let name = self.checked_name(parent, name, None)?;
        Ok(self.folder(parent, &name))
    }

    pub fn rename(&mut self, id: NodeId, name: &str) -> Result<(), NameError> {
        let parent = self.node(id).and_then(|n| n.parent);
        let name = self.checked_name(parent, name, Some(id))?;
        if let Some(node) = self.node_mut(id) {
            node.name = name;
        }
        Ok(())
    }

    /// Add a design uploaded from the window; a name already there gets a number.
    pub fn upload(&mut self, parent: Option<NodeId>, name: &str) -> NodeId {
        let base = if name.trim().is_empty() { "Untitled" } else { name.trim() };
        let mut free = base.to_string();
        let mut n = 2;
        while self.checked_name(parent, &free, None).is_err() && n < 1000 {
            free = format!("{base} {n}");
            n += 1;
        }
        self.push(parent, &free, Kind::Design { sample: None })
    }

    /// The designs a synchronisation has to send or receive, in the order they are listed.
    pub fn unsynced(&self) -> Vec<NodeId> {
        self.nodes.iter().filter(|n| n.sync != Sync::Synced).map(|n| n.id).collect()
    }

    /// One design sent or received: a newer version brings its number with it.
    pub fn settle(&mut self, id: NodeId) {
        if let Some(node) = self.node_mut(id) {
            if node.sync == Sync::ToReceive {
                node.version += 1;
                node.saved = Saved::Now;
            }
            node.sync = Sync::Synced;
        }
    }
}

/// The person using the app, as an author; the panel shows its own word for it.
pub const ME: &str = "";

/// The hubs the panel starts with. The people, projects and designs are invented; sample numbers
/// are those of `solidcraft_engine::sample::samples`.
pub fn hubs() -> Vec<Hub> {
    use self::Sync::{Synced, ToReceive, ToSend};
    const PLATE: usize = 0;
    const BRACKET: usize = 1;
    const HINGE: usize = 2;
    const ENCLOSURE: usize = 3;
    const FLANGE: usize = 4;
    const VENT: usize = 5;

    let mut team = Hub::new("Workshop team");
    let rover = team.folder(None, "Rover");
    let chassis = team.folder(Some(rover), "Chassis");
    let arm = team.folder(Some(rover), "Arm");
    let electronics = team.folder(Some(rover), "Electronics");
    let jigs = team.folder(None, "Jigs and fixtures");
    let printer = team.folder(None, "Printer upgrades");
    team.folder(None, "Archive");
    team.design(None, "Bench hinge", HINGE, (8, "Maya"), (2, 12), ToReceive);
    team.design(None, "Cable cover", ENCLOSURE, (3, ME), (28, 11), Synced);
    team.design(None, "Motor flange", FLANGE, (12, "Tom"), (5, 12), Synced);
    team.design(None, "Mounting plate", PLATE, (5, ME), (8, 12), ToSend);
    team.design(Some(rover), "Rover hinge", HINGE, (21, "Maya"), (9, 12), Synced);
    team.design(Some(rover), "Wheel hub", FLANGE, (14, ME), (7, 12), ToSend);
    team.design(Some(chassis), "Side bracket", BRACKET, (6, "Tom"), (1, 12), Synced);
    team.design(Some(chassis), "Base plate", PLATE, (9, ME), (4, 12), Synced);
    team.design(Some(chassis), "Air grille", VENT, (2, "Maya"), (19, 11), ToReceive);
    team.design(Some(arm), "Elbow joint", HINGE, (17, "Tom"), (6, 12), Synced);
    team.design(Some(arm), "Wrist flange", FLANGE, (4, "Maya"), (30, 11), Synced);
    team.design(Some(electronics), "Battery box", ENCLOSURE, (11, ME), (3, 12), Synced);
    team.design(Some(electronics), "Fan grille", VENT, (3, "Tom"), (22, 11), Synced);
    team.design(Some(jigs), "Drill guide", PLATE, (2, "Tom"), (14, 10), Synced);
    team.design(Some(jigs), "Bending stop", BRACKET, (1, "Maya"), (9, 10), Synced);
    team.design(Some(printer), "Extruder vent", VENT, (7, ME), (26, 11), Synced);
    team.design(Some(printer), "Control box", ENCLOSURE, (4, ME), (11, 11), Synced);

    let mut club = Hub::new("Robotics club");
    let season = club.folder(None, "Season 2027");
    club.folder(None, "Season 2026");
    let shared = club.folder(None, "Shared parts");
    club.design(Some(season), "Gripper bracket", BRACKET, (10, "Lena"), (8, 12), ToReceive);
    club.design(Some(season), "Sensor housing", ENCLOSURE, (6, "Omar"), (6, 12), Synced);
    club.design(Some(shared), "Servo plate", PLATE, (3, "Lena"), (17, 9), Synced);
    club.design(None, "Field marker", FLANGE, (1, "Omar"), (12, 11), Synced);

    let mut personal = Hub::new("Personal");
    let house = personal.folder(None, "House");
    personal.design(Some(house), "Shelf bracket", BRACKET, (2, ME), (3, 8), Synced);
    personal.design(None, "Desk vent", VENT, (4, ME), (21, 10), Synced);

    vec![team, club, personal]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(hub: &Hub, name: &str) -> NodeId {
        hub.nodes.iter().find(|n| n.name == name).unwrap().id
    }

    #[test]
    fn a_folder_lists_its_folders_then_its_designs_by_name() {
        let hub = hubs().remove(0);
        let rover = named(&hub, "Rover");
        let names: Vec<&str> = hub.children(Some(rover)).into_iter().map(|id| hub.node(id).unwrap().name.as_str()).collect();
        assert_eq!(names, ["Arm", "Chassis", "Electronics", "Rover hinge", "Wheel hub"]);
        assert_eq!(hub.path(Some(named(&hub, "Arm"))), [rover, named(&hub, "Arm")]);
        assert_eq!(hub.designs_in(rover), 9);
    }

    #[test]
    fn names_are_trimmed_and_an_empty_or_taken_one_is_refused() {
        let mut hub = hubs().remove(0);
        assert_eq!(hub.create_folder(None, "  "), Err(NameError::Empty));
        assert_eq!(hub.create_folder(None, "rover"), Err(NameError::Taken));
        let made = hub.create_folder(None, " Gearbox ").unwrap();
        assert_eq!(hub.node(made).unwrap().name, "Gearbox");
        assert_eq!(hub.rename(made, "Archive"), Err(NameError::Taken));
        assert_eq!(hub.rename(made, "GEARBOX"), Ok(()), "a node may change its own name's case");
        let rover = named(&hub, "Rover");
        assert!(hub.create_folder(Some(rover), "Archive").is_ok(), "the same name is free in another folder");
    }

    #[test]
    fn the_search_looks_in_every_folder() {
        let hub = hubs().remove(0);
        let found: Vec<&str> = hub.search(" HINGE ").into_iter().map(|id| hub.node(id).unwrap().name.as_str()).collect();
        assert_eq!(found, ["Bench hinge", "Rover hinge"]);
        assert!(hub.search("no such part").is_empty());
    }

    #[test]
    fn an_upload_takes_a_free_name_and_a_sync_settles_every_design() {
        let mut hub = hubs().remove(0);
        let (first, second) = (hub.upload(None, "Untitled"), hub.upload(None, "Untitled"));
        assert_eq!((hub.node(first).unwrap().name.as_str(), hub.node(second).unwrap().name.as_str()), ("Untitled", "Untitled 2"));
        let bench = named(&hub, "Bench hinge");
        for id in hub.unsynced() {
            hub.settle(id);
        }
        assert!(hub.unsynced().is_empty());
        assert_eq!(hub.node(bench).unwrap().version, 9, "the newer version was received");
    }
}
