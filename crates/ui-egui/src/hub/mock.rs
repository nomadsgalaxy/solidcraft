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
        form: Form,
        sample: Option<usize>,
    },
    /// A drawing of the design `of`, which stands for `sample`.
    Drawing {
        of: NodeId,
        sample: Option<usize>,
    },
}

/// What a design is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Part,
    Assembly,
    /// Bodies of its own and components in one design.
    Unified,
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

/// One saved version of a design or drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub number: u32,
    pub author: &'static str,
    pub saved: Saved,
    /// What its author wrote about it.
    pub note: &'static str,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: NodeId,
    /// The folder it is in; `None` at the top of the hub.
    pub parent: Option<NodeId>,
    pub name: String,
    pub kind: Kind,
    pub sync: Sync,
    /// Every version, the oldest first; none for a folder.
    pub versions: Vec<Version>,
    /// The designs an assembly places.
    pub uses: Vec<NodeId>,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }

    /// The version shown: the last one saved.
    pub fn latest(&self) -> Option<&Version> {
        self.versions.last()
    }

    fn add_version(&mut self, author: &'static str, note: &'static str) {
        let number = self.latest().map_or(0, |v| v.number) + 1;
        self.versions.push(Version { number, author, saved: Saved::Now, note });
    }
}

/// Why a name was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Taken,
}

/// Why something can't be moved to a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveError {
    /// It is there already.
    Here,
    /// The folder has another of its name.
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
        let mut node = Node { id, parent, name: name.to_string(), kind, sync: Sync::Synced, versions: Vec::new(), uses: Vec::new() };
        if !node.is_folder() {
            node.add_version(ME, FIRST_NOTE);
        }
        self.nodes.push(node);
        id
    }

    fn folder(&mut self, parent: Option<NodeId>, name: &str) -> NodeId {
        self.push(parent, name, Kind::Folder)
    }

    /// A design standing for built-in sample `sample`: its version, who saved it and when.
    fn design(
        &mut self,
        parent: Option<NodeId>,
        name: &str,
        (form, sample): (Form, usize),
        (version, author): (u32, &'static str),
        on: (u8, u8),
        sync: Sync,
    ) -> NodeId {
        let id = self.push(parent, name, Kind::Design { form, sample: Some(sample) });
        self.saved_as(id, version, author, on, sync);
        id
    }

    /// Give a made-up design or drawing its past: `last` versions, the last by `author`.
    fn saved_as(&mut self, id: NodeId, last: u32, author: &'static str, on: (u8, u8), sync: Sync) {
        if let Some(node) = self.node_mut(id) {
            (node.versions, node.sync) = (history(last, author, on), sync);
        }
    }

    /// A drawing of `of`, beside it, under the first free name.
    pub fn create_drawing(&mut self, of: NodeId) -> Option<NodeId> {
        let node = self.node(of)?;
        let Kind::Design { sample, .. } = node.kind else { return None };
        let (parent, name) = (node.parent, self.free_name(node.parent, &format!("{} drawing", node.name)));
        let id = self.push(parent, &name, Kind::Drawing { of, sample });
        if let Some(node) = self.node_mut(id) {
            node.sync = Sync::ToSend;
        }
        Some(id)
    }

    /// The drawings made of `of`, by name.
    pub fn drawings_of(&self, design: NodeId) -> Vec<NodeId> {
        let mut found: Vec<&Node> = self.nodes.iter().filter(|n| matches!(n.kind, Kind::Drawing { of, .. } if of == design)).collect();
        found.sort_by_cached_key(|n| n.name.to_lowercase());
        found.iter().map(|n| n.id).collect()
    }

    /// Save a version of `id` here, to send at the next synchronisation.
    pub fn new_version(&mut self, id: NodeId) {
        if let Some(node) = self.node_mut(id).filter(|n| !n.is_folder()) {
            node.add_version(ME, "Saved from the hub");
            node.sync = Sync::ToSend;
        }
    }

    /// `id` and everything under it.
    pub fn subtree(&self, id: NodeId) -> Vec<NodeId> {
        let mut found = vec![id];
        let mut next = 0;
        while let Some(parent) = found.get(next).copied() {
            found.extend(self.nodes.iter().filter(|n| n.parent == Some(parent)).map(|n| n.id));
            next += 1;
        }
        found
    }

    pub fn delete(&mut self, id: NodeId) {
        let gone = self.subtree(id);
        self.nodes.retain(|n| !gone.contains(&n.id));
        for node in &mut self.nodes {
            node.uses.retain(|used| !gone.contains(used));
        }
    }

    /// Copy `id`, with all a folder holds, into `to` under a free name: the copy first, then what
    /// it holds, each with the node it was copied from. A copy starts its own versions, and
    /// references between copied designs lead to the copies.
    pub fn copy(&mut self, id: NodeId, to: Option<NodeId>) -> Vec<(NodeId, NodeId)> {
        let mut made: Vec<(NodeId, NodeId)> = Vec::new();
        for from in self.subtree(id) {
            let Some(node) = self.node(from).cloned() else { continue };
            let copied = |id: NodeId| made.iter().find(|(old, _)| *old == id).map(|(_, new)| *new);
            let (parent, name) = if from == id { (to, self.free_name(to, &node.name)) } else { (node.parent.and_then(copied), node.name) };
            let new = self.push(parent, &name, node.kind);
            made.push((from, new));
            if let Some(copy) = self.node_mut(new).filter(|n| !n.is_folder()) {
                (copy.uses, copy.sync) = (node.uses, Sync::ToSend);
            }
        }
        for (_, new) in &made {
            let copied = |id: &mut NodeId| {
                if let Some((_, new)) = made.iter().find(|(old, _)| old == id) {
                    *id = *new;
                }
            };
            if let Some(node) = self.nodes.iter_mut().find(|n| n.id == *new) {
                node.uses.iter_mut().for_each(copied);
                if let Kind::Drawing { of, .. } = &mut node.kind {
                    copied(of);
                }
            }
        }
        made
    }

    /// Whether `id` can go into `to`: not where it is already, nor beside another of its name.
    pub fn can_move(&self, id: NodeId, to: Option<NodeId>) -> Result<(), MoveError> {
        let Some(node) = self.node(id) else { return Err(MoveError::Here) };
        if node.parent == to || self.path(to).contains(&id) {
            return Err(MoveError::Here);
        }
        self.checked_name(to, &node.name, Some(id)).map(|_| ()).map_err(|_| MoveError::Taken)
    }

    pub fn move_to(&mut self, id: NodeId, to: Option<NodeId>) -> Result<(), MoveError> {
        self.can_move(id, to)?;
        if let Some(node) = self.node_mut(id) {
            node.parent = to;
        }
        Ok(())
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

    /// How many designs and drawings a folder holds, those in its subfolders included.
    pub fn files_in(&self, folder: NodeId) -> usize {
        self.children(Some(folder)).into_iter().map(|id| if self.node(id).is_some_and(Node::is_folder) { self.files_in(id) } else { 1 }).sum()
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

    /// `name`, with a number when `parent` has it already.
    fn free_name(&self, parent: Option<NodeId>, name: &str) -> String {
        let base = if name.trim().is_empty() { "Untitled" } else { name.trim() };
        let mut free = base.to_string();
        let mut n = 2;
        while self.checked_name(parent, &free, None).is_err() && n < 1000 {
            free = format!("{base} {n}");
            n += 1;
        }
        free
    }

    /// Add a design uploaded from the window; a name already there gets a number.
    pub fn upload(&mut self, parent: Option<NodeId>, name: &str, form: Form) -> NodeId {
        let name = self.free_name(parent, name);
        self.push(parent, &name, Kind::Design { form, sample: None })
    }

    /// The designs a synchronisation has to send or receive, in the order they are listed.
    pub fn unsynced(&self) -> Vec<NodeId> {
        self.nodes.iter().filter(|n| n.sync != Sync::Synced).map(|n| n.id).collect()
    }

    /// One design sent or received: a newer version brings its number with it.
    pub fn settle(&mut self, id: NodeId) {
        if let Some(node) = self.node_mut(id) {
            if node.sync == Sync::ToReceive {
                let author = node.latest().map_or(ME, |v| v.author);
                node.add_version(author, "Updated after review");
            }
            node.sync = Sync::Synced;
        }
    }
}

/// The person using the app, as an author; the panel shows its own word for it.
pub const ME: &str = "";

const FIRST_NOTE: &str = "First version";

/// A made-up past: `last` versions a few days apart, the last one by `author` on the day `on`.
fn history(last: u32, author: &'static str, on: (u8, u8)) -> Vec<Version> {
    const NOTES: [&str; 7] = [
        "Thicker walls",
        "Holes moved 2 mm",
        "Larger fillets",
        "Clearance for the screws",
        "Lighter, same stiffness",
        "Parameters renamed",
        "Fits the new motor",
    ];
    let people = [author, ME, "Tom", author, "Maya"];
    let (mut day, mut month) = on;
    let mut versions = Vec::new();
    for back in 0..last {
        let number = last - back;
        let note = if number == 1 { FIRST_NOTE } else { NOTES[(number as usize * 3) % NOTES.len()] };
        versions.push(Version { number, author: people[back as usize % people.len()], saved: Saved::On(day, month), note });
        let step = 1 + (number * 5 % 4) as u8;
        if day > step {
            day -= step;
        } else {
            // Months of 28 days: close enough for an invented past.
            day = day + 28 - step;
            month = if month > 1 { month - 1 } else { 12 };
        }
    }
    versions.reverse();
    versions
}

/// The hubs the panel starts with. The people, projects and designs are invented; sample numbers
/// are those of `solidcraft_engine::sample::samples`.
pub fn hubs() -> Vec<Hub> {
    use self::Sync::{Synced, ToReceive, ToSend};
    const PLATE: (Form, usize) = (Form::Part, 0);
    const BRACKET: (Form, usize) = (Form::Part, 1);
    const HINGE: (Form, usize) = (Form::Assembly, 2);
    const ENCLOSURE: (Form, usize) = (Form::Unified, 3);
    const FLANGE: (Form, usize) = (Form::Part, 4);
    const VENT: (Form, usize) = (Form::Part, 5);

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
    let flange = team.design(None, "Motor flange", FLANGE, (12, "Tom"), (5, 12), Synced);
    team.design(None, "Mounting plate", PLATE, (5, ME), (8, 12), ToSend);
    let hinge = team.design(Some(rover), "Rover hinge", HINGE, (21, "Maya"), (9, 12), Synced);
    let wheel = team.design(Some(rover), "Wheel hub", FLANGE, (14, ME), (7, 12), ToSend);
    let bracket = team.design(Some(chassis), "Side bracket", BRACKET, (6, "Tom"), (1, 12), Synced);
    let base = team.design(Some(chassis), "Base plate", PLATE, (9, ME), (4, 12), Synced);
    team.design(Some(chassis), "Air grille", VENT, (2, "Maya"), (19, 11), ToReceive);
    let elbow = team.design(Some(arm), "Elbow joint", HINGE, (17, "Tom"), (6, 12), Synced);
    let wrist = team.design(Some(arm), "Wrist flange", FLANGE, (4, "Maya"), (30, 11), Synced);
    team.design(Some(electronics), "Battery box", ENCLOSURE, (11, ME), (3, 12), Synced);
    team.design(Some(electronics), "Fan grille", VENT, (3, "Tom"), (22, 11), Synced);
    team.design(Some(jigs), "Drill guide", PLATE, (2, "Tom"), (14, 10), Synced);
    team.design(Some(jigs), "Bending stop", BRACKET, (1, "Maya"), (9, 10), Synced);
    team.design(Some(printer), "Extruder vent", VENT, (7, ME), (26, 11), Synced);
    team.design(Some(printer), "Control box", ENCLOSURE, (4, ME), (11, 11), Synced);
    for (assembly, parts) in [(hinge, vec![wheel, bracket, base]), (elbow, vec![wrist, bracket])] {
        if let Some(node) = team.node_mut(assembly) {
            node.uses = parts;
        }
    }
    for (of, version, author, on) in [(flange, 3, "Tom", (6, 12)), (hinge, 5, "Maya", (9, 12)), (bracket, 2, "Tom", (2, 12))] {
        if let Some(id) = team.create_drawing(of) {
            team.saved_as(id, version, author, on, Synced);
        }
    }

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
        assert_eq!(names, ["Arm", "Chassis", "Electronics", "Rover hinge", "Rover hinge drawing", "Wheel hub"]);
        assert_eq!(hub.path(Some(named(&hub, "Arm"))), [rover, named(&hub, "Arm")]);
        assert_eq!(hub.files_in(rover), 11);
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
        assert_eq!(found, ["Bench hinge", "Rover hinge", "Rover hinge drawing"]);
        assert!(hub.search("no such part").is_empty());
    }

    #[test]
    fn an_upload_takes_a_free_name_and_a_sync_settles_every_design() {
        let mut hub = hubs().remove(0);
        let (first, second) = (hub.upload(None, "Untitled", Form::Part), hub.upload(None, "Untitled", Form::Part));
        assert_eq!((hub.node(first).unwrap().name.as_str(), hub.node(second).unwrap().name.as_str()), ("Untitled", "Untitled 2"));
        let bench = named(&hub, "Bench hinge");
        for id in hub.unsynced() {
            hub.settle(id);
        }
        assert!(hub.unsynced().is_empty());
        assert_eq!(hub.node(bench).unwrap().latest().unwrap().number, 9, "the newer version was received");
    }

    #[test]
    fn a_past_counts_up_to_the_version_shown() {
        let hub = hubs().remove(0);
        let node = hub.node(named(&hub, "Rover hinge")).unwrap();
        let numbers: Vec<u32> = node.versions.iter().map(|v| v.number).collect();
        assert_eq!(numbers, (1..=21).collect::<Vec<_>>());
        assert_eq!((node.latest().unwrap().author, node.latest().unwrap().saved), ("Maya", Saved::On(9, 12)));
        for version in hub.nodes.iter().flat_map(|n| &n.versions) {
            assert!(matches!(version.saved, Saved::On(1..=31, 1..=12)), "{version:?}");
        }
    }

    #[test]
    fn a_new_version_and_a_new_drawing_wait_to_be_sent() {
        let mut hub = hubs().remove(0);
        let flange = named(&hub, "Motor flange");
        hub.new_version(flange);
        assert_eq!((hub.node(flange).unwrap().latest().unwrap().number, hub.node(flange).unwrap().sync), (13, Sync::ToSend));
        let drawing = hub.create_drawing(flange).unwrap();
        assert_eq!(hub.node(drawing).unwrap().name, "Motor flange drawing 2");
        assert_eq!(hub.drawings_of(flange), [named(&hub, "Motor flange drawing"), drawing]);
        assert_eq!(hub.create_drawing(drawing), None, "a drawing has no drawing of its own");
    }

    #[test]
    fn a_folder_is_copied_with_what_it_holds_and_the_copies_belong_together() {
        let mut hub = hubs().remove(0);
        let rover = named(&hub, "Rover");
        let before = hub.nodes.len();
        let made = hub.copy(rover, None);
        assert_eq!(hub.nodes.len(), before + made.len());
        let (_, copy) = made[0];
        assert_eq!((hub.node(copy).unwrap().name.as_str(), hub.files_in(copy)), ("Rover 2", hub.files_in(rover)));
        let new = |name: &str| made.iter().find(|(old, _)| *old == named(&hub, name)).unwrap().1;
        assert_eq!(hub.node(new("Rover hinge")).unwrap().uses, [new("Wheel hub"), new("Side bracket"), new("Base plate")]);
        assert_eq!(hub.drawings_of(new("Rover hinge")), [new("Rover hinge drawing")]);
        // Into itself: the copy holds what the folder held, not the copy again.
        let inside = hub.copy(rover, Some(rover));
        assert_eq!(inside.len(), made.len());
    }

    #[test]
    fn a_move_is_refused_into_its_own_folder_and_beside_its_namesake() {
        let mut hub = hubs().remove(0);
        let (rover, arm, wheel) = (named(&hub, "Rover"), named(&hub, "Arm"), named(&hub, "Wheel hub"));
        assert_eq!(hub.move_to(wheel, Some(rover)), Err(MoveError::Here));
        assert_eq!(hub.move_to(rover, Some(arm)), Err(MoveError::Here), "a folder can't go into itself");
        assert_eq!(hub.move_to(wheel, Some(arm)), Ok(()));
        let copy = hub.copy(wheel, Some(rover))[0].1;
        assert_eq!(hub.move_to(copy, Some(arm)), Err(MoveError::Taken));
    }

    #[test]
    fn deleting_a_folder_takes_what_it_holds_and_leaves_no_reference() {
        let mut hub = hubs().remove(0);
        let chassis = named(&hub, "Chassis");
        let gone = hub.subtree(chassis);
        assert!(gone.contains(&named(&hub, "Side bracket")));
        hub.delete(chassis);
        assert!(hub.nodes.iter().all(|n| !gone.contains(&n.id) && n.uses.iter().all(|used| !gone.contains(used))));
        assert_eq!(hub.node(named(&hub, "Rover hinge")).unwrap().uses, [named(&hub, "Wheel hub")]);
    }
}
