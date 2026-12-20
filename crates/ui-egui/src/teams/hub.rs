//! SolidCraft-server adapter for the backend-neutral Hub model.
use super::provider::{self, Connection, Entry, Intent, LocationId, Source, SourceId};
use crate::{SolveApp, hub::provider as view};
use serde_json::json;
use solidcraft_engine::schema::hub_git;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
const MAX_NODES: usize = 2_000;
const MAX_SEARCH_PAGES: usize = 128;
/// The parent of the designs a details card links to (Uses, Used in): never a folder, so they
/// show in no list, only on the card.
const LINKED: view::NodeId = view::NodeId::MAX;
/// Designs a card lists under Uses or Used in.
const MAX_LINKS: usize = 100;
#[derive(Clone)]
struct Binding {
    source: Source,
    location: LocationId,
    entry: Option<Entry>,
}
struct Mutation {
    hub: String,
    source: Source,
    target: Option<view::NodeId>,
    /// The item whose details are asked for again once it's done (a reservation or a version
    /// changed), with what to say when it went through.
    describe: Option<(Entry, &'static str)>,
    /// What was asked, so a reservation's answer reaches the open file it's about.
    endpoint: String,
    answer: std::sync::mpsc::Receiver<Result<serde_json::Value, String>>,
}
/// Two versions being compared on the server: what the view will be called, the job once the
/// server named it, and the answer being waited for (none between two polls).
struct Comparing {
    hub: String,
    title: String,
    source: Source,
    job: Option<String>,
    answer: Option<std::sync::mpsc::Receiver<Result<serde_json::Value, String>>>,
    /// When to ask how far it got next (`ctx` time).
    next: f64,
    /// Cancel was pressed before the server named the job: cancel it as soon as it does.
    cancelled: bool,
}
/// What a Git call was for, so its answer lands in the right place.
enum GitAsk {
    /// A project's status, by its node key.
    Status(String),
    /// A pull's or sync's answer, by the project's node key.
    Outcome(String),
    Hosts,
    Repos(String),
    /// A project linked (with its link) or unlinked (`None`): its node key and location.
    Linked(String, LocationId, Option<Box<hub_git::ItemGit>>),
    Token,
    Resolved(Box<Entry>),
    Reviews,
    Reviewed,
    /// A design's STEP saved where the person picked.
    StepSaved,
}
struct GitCall {
    hub: String,
    source: Source,
    ask: GitAsk,
    answer: std::sync::mpsc::Receiver<Result<serde_json::Value, String>>,
}
/// Git calls under way at once, at most.
const MAX_GIT_CALLS: usize = 8;
/// Seconds between two questions about a compare under way.
const COMPARE_POLL_S: f64 = 0.25;
#[derive(Default)]
struct Scan {
    queue: VecDeque<(Source, LocationId)>,
    visited: HashSet<(SourceId, LocationId)>,
    pages: usize,
    waiting: bool,
}
#[derive(Clone, PartialEq, Eq)]
struct Topology {
    sources: Vec<(String, String, String, String)>,
    projects: Vec<(String, String, String, String)>,
}
#[derive(Default)]
pub struct Adapter {
    topology: Option<Topology>,
    catalog_revision: u64,
    dirty: bool,
    known_roots: HashSet<SourceId>,
    hubs: BTreeMap<String, view::Hub>,
    bindings: HashMap<(String, view::NodeId), Binding>,
    ids: HashMap<(String, SourceId, LocationId), view::NodeId>,
    serial: u32,
    active: Option<String>,
    folder: Option<view::NodeId>,
    seen: Option<(SourceId, LocationId, String, usize)>,
    mutation: Option<Mutation>,
    comparing: Option<Comparing>,
    scan: Option<Scan>,
    limited: bool,
    /// Each team project's repository by (origin, account, location); `None`: not linked.
    project_git: HashMap<(String, String, String), Option<hub_git::ItemGit>>,
    git_calls: Vec<GitCall>,
}
/// One request to `source`'s server; `None` when this host can't send any.
fn send(
    app: &SolveApp,
    source: &Source,
    method: &'static str,
    endpoint: String,
    body: Option<serde_json::Value>,
) -> Option<std::sync::mpsc::Receiver<Result<serde_json::Value, String>>> {
    let transport = app.services.team_http.as_ref()?;
    let (sender, answer) = std::sync::mpsc::channel();
    transport(crate::review_pins::server::Request { origin: source.origin.clone(), account: source.account.clone(), method, endpoint, body }, sender);
    Some(answer)
}
fn identity(source: &Source) -> String {
    format!("solidcraft-server:{}", serde_json::to_string(&(&source.origin, &source.account.0)).unwrap_or_default())
}
fn connection(value: &Connection) -> view::Connection {
    match value {
        Connection::Connected => view::Connection::Connected,
        Connection::Disconnected => view::Connection::Disconnected,
        Connection::SignedOut => view::Connection::SignedOut,
        Connection::Expired => view::Connection::Expired,
    }
}
impl Adapter {
    fn add(
        &mut self,
        source: &Source,
        location: LocationId,
        parent: Option<view::NodeId>,
        name: String,
        entry: Option<Entry>,
    ) -> Option<view::NodeId> {
        let key = identity(source);
        if !self.hubs.contains_key(&key) {
            return None;
        }
        let slot = (key.clone(), source.id.clone(), location.clone());
        let id = if let Some(id) = self.ids.get(&slot) {
            *id
        } else {
            if self.ids.len() >= MAX_NODES {
                self.limited = true;
                return None;
            }
            self.serial = self.serial.checked_add(1)?;
            self.ids.insert(slot, self.serial);
            self.serial
        };
        // A listing row says nothing of versions: what the item's details said stays until the
        // file changes.
        let mut entry = entry;
        if let Some(new) = entry.as_mut()
            && new.kept.versions.is_empty()
            && new.kept.version_can == provider::VersionCan::default()
            && let Some(old) = self.bindings.get(&(key.clone(), id)).and_then(|binding| binding.entry.as_ref())
            && old.modified == new.modified
        {
            new.kept.versions = old.kept.versions.clone();
            new.kept.version_can = old.kept.version_can;
        }
        let folder = entry.as_ref().is_none_or(|entry| entry.kind == "folder");
        let ready = source.connection == Connection::Connected;
        let capabilities = entry.as_ref().map(|entry| entry.can).unwrap_or_default();
        let kind = if folder {
            view::Kind::Folder
        } else if entry.as_ref().is_some_and(|entry| solidcraft_engine::io::is_design_path(&entry.locator)) {
            view::Kind::Design { form: view::Form::Unknown }
        } else {
            view::Kind::File
        };
        if parent == Some(id) || self.hubs.get(&key).is_some_and(|hub| hub.path(parent).contains(&id)) {
            return None;
        }
        // The designs it inserts and those that insert it, each a node of its own the card opens.
        let mut link = |list: &[Entry]| -> Vec<view::NodeId> {
            list.iter()
                .take(MAX_LINKS)
                .filter_map(|e| self.add(source, LocationId(format!("link:{}", e.id.0)), Some(LINKED), e.name.clone(), Some(e.clone())))
                .collect()
        };
        let empty = Vec::new();
        let uses = link(entry.as_ref().map_or(&empty, |entry| &entry.links.uses));
        let used_in = link(entry.as_ref().map_or(&empty, |entry| &entry.links.used_in));
        let opened_by = entry
            .as_ref()
            .map(|entry| {
                entry
                    .links
                    .opened_by
                    .iter()
                    .map(|o| view::Opener {
                        name: o.name.clone().unwrap_or_else(|| o.id.clone()),
                        since: Some(view::Saved::Timestamp(o.since.saturating_mul(1000))),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let kept = entry.as_ref().map(|entry| entry.kept.clone()).unwrap_or_default();
        let may = kept.version_can;
        let reservation = kept.reserved_by.as_ref().map(|r| view::Reservation {
            name: r.name.clone().or_else(|| r.id.clone()),
            since: Some(view::Saved::Timestamp(r.since.saturating_mul(1000))),
            mine: r.mine,
            expires: r.expires.map(|at| view::Saved::Timestamp(at.saturating_mul(1000))),
        });
        let project = self.project_git.get(&(source.origin.clone(), source.account.0.clone(), location.0.clone()));
        let git = if folder { project.cloned().flatten() } else { kept.git.clone() };
        // Oldest first, as the card lists them from the end.
        let versions = kept
            .versions
            .iter()
            .rev()
            .map(|v| view::Version {
                id: v.version.to_string(),
                label: v.version.to_string(),
                author: Some(v.by.as_ref().and_then(|by| by.name.clone().or_else(|| by.id.clone())).unwrap_or_else(|| tr!("hub.someone").to_owned())),
                saved: Some(view::Saved::Timestamp(v.time.saturating_mul(1000))),
                note: match (v.note.is_empty(), v.restored_from) {
                    (true, Some(from)) => tr!("hub.version_restored", n = &from.to_string()),
                    _ => v.note.clone(),
                },
            })
            .collect();
        let hidden = entry.as_ref().map_or_else(Default::default, |entry| view::Hidden {
            opened_by: entry.links.opened_by_hidden,
            uses: entry.links.uses_hidden,
            used_in: entry.links.used_in_hidden,
        });
        let node = view::Node {
            key: entry.as_ref().map(|entry| entry.id.0.clone()).unwrap_or_else(|| name_of_location(&location)),
            id,
            parent,
            name,
            kind,
            abilities: view::Abilities {
                open: ready && (entry.is_none() || capabilities.view || capabilities.list),
                insert: ready && capabilities.download && matches!(kind, view::Kind::Design { .. }),
                rename: ready && entry.is_some() && capabilities.moving,
                delete: ready && entry.is_some() && capabilities.delete,
                edit: capabilities.edit,
                download: capabilities.download,
                open_version: ready && may.open,
                restore: ready && may.restore,
                reserve: ready && may.reserve,
                release: ready && may.release,
                break_reservation: ready && may.break_reservation,
                link_git: ready && folder && project.is_some(),
            },
            owner: entry.as_ref().and_then(|entry| entry.owner.clone()),
            modified: entry.as_ref().and_then(|entry| entry.modified.map(view::Saved::Timestamp)),
            size: entry.as_ref().and_then(|entry| entry.size),
            location: entry.as_ref().map(|entry| entry.locator.clone()).unwrap_or_else(|| name_of_location(&location)),
            count: entry.as_ref().and_then(|entry| entry.count),
            sync: None,
            versions_known: entry
                .as_ref()
                .is_some_and(|entry| entry.kept.version_can != provider::VersionCan::default() || !entry.kept.versions.is_empty()),
            versions,
            uses,
            drawings: Vec::new(),
            used_in,
            opened_by,
            reservation,
            hidden,
            git,
            step: kept.step.clone(),
        };
        if let Some(hub) = self.hubs.get_mut(&key) {
            // A server that keeps versions says what each item allows; an older one says nothing.
            if node.git.is_some() && !hub.capabilities.git {
                hub.capabilities.git = true;
                self.dirty = true;
            }
            if (may.list || node.reservation.is_some()) && !hub.capabilities.versions {
                hub.capabilities.versions = true;
                hub.capabilities.locks = true;
                hub.capabilities.compare = true;
                self.dirty = true;
            }
            if let Some(old) = hub.nodes.iter_mut().find(|node| node.id == id) {
                if *old != node {
                    *old = node;
                    self.dirty = true;
                }
            } else {
                hub.nodes.push(node);
                self.dirty = true;
            }
        }
        self.bindings.insert((key, id), Binding { source: source.clone(), location, entry });
        Some(id)
    }
    fn sources(&mut self, app: &SolveApp) {
        let mut sources = app.teams.provider.sources.clone();
        sources.sort_by_key(|source| self.active.as_deref() != Some(identity(source).as_str()));
        let mut signature = sources
            .iter()
            .map(|source| (source.id.0.clone(), source.account.0.clone(), source.label.clone(), source.location.0.clone()))
            .collect::<Vec<_>>();
        signature.sort();
        if self.catalog_revision != app.teams.catalog_revision || self.topology.as_ref().is_none_or(|topology| topology.sources != signature) {
            let mut topology = Topology {
                sources: signature,
                projects: app
                    .teams
                    .project_names
                    .iter()
                    .map(|((origin, account, location), name)| (origin.clone(), account.0.clone(), location.0.clone(), name.clone()))
                    .collect(),
            };
            topology.projects.sort();
            if self.topology.as_ref() != Some(&topology) {
                for hub in self.hubs.values_mut() {
                    hub.nodes.clear();
                }
                self.bindings.clear();
                self.ids.clear();
                self.known_roots.clear();
                self.seen = None;
                self.folder = None;
                self.scan = None;
                self.limited = false;
                self.dirty = true;
            }
            self.topology = Some(topology);
            self.catalog_revision = app.teams.catalog_revision;
        }
        let git: HashMap<_, _> = app
            .teams
            .project_git
            .iter()
            .map(|((origin, account, location), git)| ((origin.clone(), account.0.clone(), location.0.clone()), git.clone()))
            .collect();
        if git != self.project_git {
            self.project_git = git;
            self.relink();
        }
        let live: HashSet<_> = sources.iter().map(identity).collect();
        self.hubs.retain(|key, _| live.contains(key));
        self.ids.retain(|(key, _, _), _| live.contains(key));
        self.bindings.retain(|(key, _), _| live.contains(key));
        for source in &sources {
            let key = identity(source);
            let unread = app.teams.attention_counts.get(&(source.origin.clone(), source.account.clone())).copied().unwrap_or(0);
            if !self.hubs.contains_key(&key) {
                self.dirty = true;
            }
            let hub = self.hubs.entry(key.clone()).or_insert_with(|| view::Hub {
                id: key.clone(),
                name: format!("{} · {}", source.origin, source.account.0),
                nodes: Vec::new(),
                connection: connection(&source.connection),
                attention: unread,
                capabilities: view::Capabilities { uses: true, ..Default::default() },
            });
            let changed = hub.connection != connection(&source.connection);
            let attention_changed = hub.attention != unread;
            hub.connection = connection(&source.connection);
            hub.attention = unread;
            if changed || attention_changed {
                self.seen = None;
                self.dirty = true;
            }

            if matches!(source.connection, Connection::SignedOut | Connection::Expired) {
                if !hub.nodes.is_empty() {
                    hub.nodes.clear();
                    self.dirty = true;
                }
                self.bindings.retain(|(account, _), _| account != &key);
                continue;
            }
            for ((_, _), binding) in self.bindings.iter_mut() {
                if binding.source.id == source.id {
                    binding.source = source.clone();
                }
            }
            if changed {
                for node in &mut hub.nodes {
                    if let Some(binding) = self.bindings.get(&(key.clone(), node.id)) {
                        let can = binding.entry.as_ref().map(|entry| entry.can).unwrap_or_default();
                        node.abilities.open = source.connection == Connection::Connected && (binding.entry.is_none() || can.view || can.list);
                        node.abilities.rename = source.connection == Connection::Connected && binding.entry.is_some() && can.moving;
                        node.abilities.delete = source.connection == Connection::Connected && binding.entry.is_some() && can.delete;
                        node.abilities.insert =
                            source.connection == Connection::Connected && can.download && matches!(node.kind, view::Kind::Design { .. });
                    }
                }
            }
            let root = self.add(source, source.location.clone(), None, source.label.clone(), None);
            if !self.known_roots.contains(&source.id)
                && app.teams.team_sources.contains(&source.id)
                && let Some(root) = root
            {
                for ((origin, account, location), name) in &app.teams.project_names {
                    if origin == &source.origin && account == &source.account && location.0.starts_with(&(source.location.0.clone() + "/")) {
                        self.add(source, location.clone(), Some(root), name.clone(), None);
                    }
                }
            }
        }
        if self.active.as_ref().is_none_or(|key| !self.hubs.contains_key(key)) {
            self.active = self.hubs.keys().next().cloned();
            self.folder = None;
            self.scan = None;
        }
    }
    fn activate(&mut self, app: &mut SolveApp, binding: &Binding) {
        if app.teams.provider.active.as_ref() != Some(&binding.source.id) {
            super::switch_source(app, Some(binding.source.id.clone()));
        }
    }
    fn browse(&mut self, app: &mut SolveApp, hub: &str, node: Option<view::NodeId>) {
        self.scan = None;
        self.active = Some(hub.into());
        self.folder = node;
        if let Some(binding) = node.and_then(|node| self.bindings.get(&(hub.into(), node))).cloned() {
            if !matches!(binding.source.connection, Connection::Connected | Connection::Disconnected) {
                return;
            }
            self.activate(app, &binding);
            app.teams.provider.filter.clear();
            app.teams.provider.browse(binding.location);
        } else if node.is_none() {
            let preferred = app
                .teams
                .provider
                .sources
                .iter()
                .find(|source| identity(source) == hub && source.location.0.starts_with("path:users/"))
                .or_else(|| app.teams.provider.sources.iter().find(|source| identity(source) == hub))
                .map(|source| source.id.clone());
            super::switch_source(app, preferred);
        }
        self.seen = None;
    }
    fn search(&mut self, app: &mut SolveApp, hub: &str, query: &str) {
        self.scan = None;
        if query.trim().is_empty() {
            self.browse(app, hub, self.folder);
            return;
        }
        let mut scan = Scan::default();
        for source in &app.teams.provider.sources {
            if identity(source) == hub && source.connection == Connection::Connected && source.location.0 != "recent" {
                scan.queue.push_back((source.clone(), source.location.clone()));
            }
        }
        app.teams.provider.filter.clear();
        self.scan = Some(scan);
        self.seen = None;
        // Starting a new scan cancels the previous list, not an open document or save.
        app.teams.provider.invalidate();
    }
    fn resolve(&self, hub: &str, key: &str) -> Option<(view::NodeId, Binding)> {
        let id = self.hubs.get(hub)?.nodes.iter().find(|node| node.key == key)?.id;
        Some((id, self.bindings.get(&(hub.into(), id))?.clone()))
    }
    fn action(&mut self, app: &mut SolveApp, request: view::Request) {
        use view::Request::*;
        app.hub.error = None;
        app.teams.error = None;
        let target = match &request {
            Open { document, .. } | Insert { document, .. } => document.unwrap_or(app.session.uid),
            _ => app.session.uid,
        };
        let request_kind = if matches!(&request, Reserve { .. }) { RequestKind::Reserve } else { RequestKind::Other };
        let details = matches!(&request, Details { .. });
        let insert = matches!(&request, Insert { .. });
        let at = if let Insert { at: Some(at), .. } = &request { *at } else { [0.0; 3] };
        match request {
            Choose { hub } => {
                if self.hubs.contains_key(&hub) {
                    if self.active.as_deref() != Some(&hub) {
                        for old in self.hubs.values_mut() {
                            old.nodes.clear();
                        }
                        self.ids.clear();
                        self.bindings.clear();
                        self.known_roots.clear();
                        self.seen = None;
                        self.limited = false;
                        self.dirty = true;
                        self.active = Some(hub.clone());
                        self.sources(app);
                    }
                    self.browse(app, &hub, None);
                }
            }
            Browse { hub, node } => {
                if self.hubs.contains_key(&hub) {
                    let target = node.as_deref().and_then(|key| self.resolve(&hub, key)).map(|(id, _)| id);
                    if node.is_none() || target.is_some() {
                        self.browse(app, &hub, target);
                    }
                }
            }
            Search { hub, query } => {
                if self.active.as_deref() == Some(&hub) {
                    self.search(app, &hub, &query);
                }
            }
            Refresh { hub } => {
                if self.active.as_deref() == Some(&hub) {
                    if self.folder.is_none()
                        && let Some(source) = app.teams.provider.sources.iter().find(|source| identity(source) == hub)
                    {
                        app.teams.account_actions.push(super::AccountAction::Refresh(source.id.clone()));
                    }
                    self.seen = None;
                    self.browse(app, &hub, self.folder);
                    app.teams.attention_at = 0.0;
                }
            }
            More { hub } => {
                if self.active.as_deref() == Some(&hub)
                    && let Some(listing) = &app.teams.provider.listing
                    && let Some(cursor) = listing.next_cursor.clone()
                {
                    app.teams.provider.list(listing.location.id.clone(), Some(cursor), "name".into(), false);
                }
            }
            Open { hub, node, .. } | Details { hub, node } | Insert { hub, node, .. } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.clone() else { return };
                if binding.source.connection != Connection::Connected || !entry.can.view || (!details && target != app.session.uid) {
                    return;
                }
                self.scan = None;
                self.activate(app, &binding);
                if details {
                    app.teams.provider.queue(Intent::Describe { item: entry.id, locator: entry.locator });
                } else if insert && entry.can.download {
                    app.teams.provider.queue(Intent::Insert { item: entry, target_document: target, at });
                } else if !insert {
                    app.teams.provider.queue(Intent::Open { item: entry, target_document: target });
                }
            }
            CreateFolder { hub, parent, name } => {
                let Some((_, binding)) = parent.as_deref().and_then(|key| self.resolve(&hub, key)) else { return };
                if self.mutation.is_some() || binding.source.connection != Connection::Connected {
                    return;
                }
                let valid = app.teams.provider.source().is_some_and(|source| source.id == binding.source.id)
                    && app
                        .teams
                        .provider
                        .listing
                        .as_ref()
                        .is_some_and(|listing| listing.location.id == binding.location && listing.can.create_folder);
                if !valid {
                    return;
                }
                let Some(folder) = binding.location.0.strip_prefix("path:") else { return };
                let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                self.mutate(app, hub, binding.source, "PUT", format!("/folder/{}", provider::path(&path)), None, None);
            }
            Rename { hub, node, name } => {
                let Some((node, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.filter(|entry| entry.can.moving) else { return };
                let parent = entry.locator.rsplit_once('/').map_or("", |(parent, _)| parent);
                let to = if parent.is_empty() { name } else { format!("{parent}/{name}") };
                self.mutate(
                    app,
                    hub,
                    binding.source,
                    "POST",
                    format!("/files/{}:move", provider::path(&entry.locator)),
                    Some(json!({"to":to})),
                    Some(node),
                );
            }
            Delete { hub, node } => {
                let Some((node, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.filter(|entry| entry.can.delete) else { return };
                let kind = if entry.kind == "folder" { "folder" } else { "files" };
                self.mutate(app, hub, binding.source, "DELETE", format!("/{kind}/{}", provider::path(&entry.locator)), None, Some(node));
            }
            Notifications { hub } => {
                if self.active.as_deref() == Some(&hub)
                    && let Some(source) = app
                        .teams
                        .provider
                        .sources
                        .iter()
                        .find(|source| identity(source) == hub && source.connection == Connection::Connected)
                        .cloned()
                {
                    self.activate(app, &Binding { location: source.location.clone(), source, entry: None });
                    super::notifications::begin(app);
                }
            }
            OpenVersion { hub, node, version, document } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(mut entry) = binding.entry.clone() else { return };
                let Ok(n) = version.parse::<u64>() else { return };
                if binding.source.connection != Connection::Connected
                    || !entry.kept.version_can.open
                    || document.is_some_and(|document| document != app.session.uid)
                {
                    return;
                }
                // Read-only, under its own name, so it never saves over the current file.
                entry.version = Some(n);
                entry.can.edit = false;
                entry.can.save = false;
                entry.can.moving = false;
                entry.can.delete = false;
                entry.name = version_name(&entry.name, n);
                self.scan = None;
                self.activate(app, &binding);
                app.teams.provider.queue(Intent::Open { item: entry, target_document: app.session.uid });
            }
            Promote { hub, node, version } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.clone().filter(|entry| entry.kept.version_can.restore) else { return };
                let Ok(n) = version.parse::<u64>() else { return };
                let endpoint = format!("/versions/{}:promote", provider::path(&entry.locator));
                self.mutate(app, hub, binding.source, "POST", endpoint, Some(json!({"version": n})), None);
                if let Some(pending) = &mut self.mutation {
                    pending.describe = Some((entry, tr!("hub.promoted")));
                }
            }
            Reserve { hub, node } | Release { hub, node } => {
                let reserve = matches!(request_kind, RequestKind::Reserve);
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let can = binding.entry.as_ref().map(|entry| entry.kept.version_can).unwrap_or_default();
                let allowed = if reserve { can.reserve } else { can.release || can.break_reservation };
                let Some(entry) = binding.entry.clone().filter(|_| allowed) else { return };
                let said = match (reserve, can.release) {
                    (true, _) => tr!("hub.reserved_now"),
                    (false, true) => tr!("hub.released_now"),
                    (false, false) => tr!("hub.broken_now"),
                };
                let endpoint = format!("/reservations/{}", provider::path(&entry.locator));
                self.mutate(app, hub, binding.source, if reserve { "POST" } else { "DELETE" }, endpoint, None, None);
                if let Some(pending) = &mut self.mutation {
                    pending.describe = Some((entry, said));
                }
            }
            Compare { hub, node, from, to } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.clone().filter(|entry| entry.kept.version_can.open) else { return };
                let (a, b, title) = match (from.parse::<u64>(), to.parse::<u64>()) {
                    (Ok(a), Ok(b)) => {
                        // Older first, so additions are what the newer one has.
                        let (a, b) = (a.min(b), a.max(b));
                        (json!(a), json!(b), tr!("hub.compare_title", name = &entry.name, a = &a.to_string(), b = &b.to_string()))
                    }
                    // Git's side of a conflict (`theirs`), the branch (`main`) or a review: the server names them.
                    _ => (hub_git::version_value(&from), hub_git::version_value(&to), tr!("hub.git_compare_theirs_title", name = &entry.name)),
                };
                self.start_compare(app, hub, binding.source, hub_git::compare(&entry.locator, a, b), title);
            }
            CancelCompare { hub } => {
                let Some(pending) = self.comparing.as_mut().filter(|pending| pending.hub == hub) else { return };
                match pending.job.clone() {
                    Some(job) => {
                        let source = pending.source.clone();
                        // Nothing to wait for: the job is gone whatever the server answers.
                        drop(send(app, &source, "DELETE", format!("/compare/{}", provider::path(&job)), None));
                        self.comparing = None;
                        app.hub.comparing = None;
                        app.set_status(tr!("hub.compare_cancelled"), false);
                    }
                    None => pending.cancelled = true,
                }
            }
            GitStatus { hub, node } => self.git_project(app, hub, &node, hub_git::status, GitAsk::Status),
            GitPull { hub, node } => {
                if app.hub.git.busy.is_none() {
                    self.git_project(app, hub, &node, hub_git::pull, GitAsk::Outcome);
                }
            }
            GitSync { hub, node, message } => {
                if app.hub.git.busy.is_none() {
                    self.git_project(app, hub, &node, |path| hub_git::sync(path, message.as_deref()), GitAsk::Outcome);
                    if self.git_calls.iter().any(|call| matches!(&call.ask, GitAsk::Outcome(key) if *key == node)) {
                        app.hub.git.message.clear();
                    }
                }
            }
            GitHosts { hub } => {
                let Some(source) = self.any_source(app, &hub) else { return };
                self.git_call(app, hub, source, hub_git::hosts(), GitAsk::Hosts);
            }
            GitRepos { hub, node, host } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(team) = binding.location.0.strip_prefix("path:").and_then(hub_git::team_of) else { return };
                let call = hub_git::repos(&host, team);
                self.git_call(app, hub, binding.source, call, GitAsk::Repos(host));
            }
            GitLink { hub, node, host, repo, branch } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(call) = hub_git::link(name_of_location(&binding.location).as_str(), host.as_deref(), &repo, branch.as_deref()) else {
                    return;
                };
                let link = hub_git::ItemGit { repo, host: host.unwrap_or_default(), branch, ..Default::default() };
                self.git_call(app, hub, binding.source, call, GitAsk::Linked(node, binding.location, Some(Box::new(link))));
            }
            GitUnlink { hub, node } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(call) = hub_git::unlink(&name_of_location(&binding.location)) else { return };
                self.git_call(app, hub, binding.source, call, GitAsk::Linked(node, binding.location, None));
            }
            GitToken { hub, host, forget } => {
                let Some(source) = self.any_source(app, &hub) else { return };
                if forget {
                    self.git_call(app, hub, source, hub_git::token(&host, None), GitAsk::Token);
                } else {
                    // The token is what was typed in account settings, for this host only.
                    let token = std::mem::take(&mut app.hub.git.token);
                    if token.is_empty() || app.hub.git.token_host.take().as_deref() != Some(host.as_str()) {
                        return app.set_status(tr!("hub.git_token_type_first"), true);
                    }
                    self.git_call(app, hub, source, hub_git::token(&host, Some(&token)), GitAsk::Token);
                }
            }
            GitResolve { hub, node, choice } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(entry) = binding.entry.clone().filter(|entry| entry.can.edit) else { return };
                let call = hub_git::resolve(&entry.locator, &choice);
                self.git_call(app, hub, binding.source, call, GitAsk::Resolved(Box::new(entry)));
            }
            GitReviews { hub } => {
                let Some(source) = self.any_source(app, &hub) else { return };
                self.git_call(app, hub, source, hub_git::reviews(), GitAsk::Reviews);
            }
            GitReview { hub, project, branch, decision, note } => {
                let Some(source) = self.any_source(app, &hub) else { return };
                let call = hub_git::review(&project, &branch, &decision, note.as_deref());
                self.git_call(app, hub, source, call, GitAsk::Reviewed);
            }
            GitReviewCompare { hub, file, branch } => {
                let Some(source) = self.any_source(app, &hub) else { return };
                let name = file.rsplit('/').next().unwrap_or(&file).to_owned();
                let title = tr!("hub.git_compare_review_title", name = &name, branch = &branch);
                self.start_compare(app, hub, source, hub_git::compare_review(&file, &branch), title);
            }
            StepDownload { hub, node, path } => {
                let Some((_, binding)) = self.resolve(&hub, &node) else { return };
                let Some(step) = binding.entry.as_ref().and_then(|entry| entry.kept.step.clone()).filter(|step| step.state == "ready") else {
                    return app.set_status(tr!("hub.step_not_ready").to_owned(), true);
                };
                self.git_call(app, hub, binding.source, hub_git::step_file(&step.path, &path), GitAsk::StepSaved);
            }
            Toggle { .. } | View { .. } | Connect | ReleaseOnSave { .. } | SaveNote { .. } => {}
        }
    }
    /// Two states of the file at `locator` compared on the server; the result opens as a view.
    fn start_compare(&mut self, app: &mut SolveApp, hub: String, source: Source, call: hub_git::Call, title: String) {
        if self.comparing.is_some() || source.connection != Connection::Connected {
            return;
        }
        let Some(answer) = send(app, &source, call.method, call.endpoint, call.body) else { return };
        app.hub.comparing = Some(crate::hub::compare::Progress { title: title.clone(), fraction: 0.0, elapsed: 0, limit: 0 });
        self.comparing = Some(Comparing { hub, title, source, job: None, answer: Some(answer), next: 0.0, cancelled: false });
    }
    /// A connected source of `hub`, for calls about the hub rather than one of its items.
    fn any_source(&self, app: &SolveApp, hub: &str) -> Option<Source> {
        app.teams.provider.sources.iter().find(|source| identity(source) == hub && source.connection == Connection::Connected).cloned()
    }
    /// A Git call about the project `node`, built from its path.
    fn git_project(
        &mut self,
        app: &mut SolveApp,
        hub: String,
        node: &str,
        call: impl FnOnce(&str) -> hub_git::Call,
        ask: impl FnOnce(String) -> GitAsk,
    ) {
        let Some((_, binding)) = self.resolve(&hub, node) else { return };
        let Some(path) = binding.location.0.strip_prefix("path:").filter(|path| !path.is_empty()) else { return };
        let call = call(path);
        let outcome = call.method == "POST";
        self.git_call(app, hub, binding.source, call, ask(node.to_owned()));
        if outcome && self.git_calls.iter().any(|call| matches!(&call.ask, GitAsk::Outcome(key) if key == node)) {
            app.hub.git.busy = Some(node.to_owned());
        }
    }
    fn git_call(&mut self, app: &mut SolveApp, hub: String, source: Source, call: hub_git::Call, ask: GitAsk) {
        if self.git_calls.len() >= MAX_GIT_CALLS || source.connection != Connection::Connected {
            return;
        }
        let Some(answer) = send(app, &source, call.method, call.endpoint, call.body) else { return };
        self.git_calls.push(GitCall { hub, source, ask, answer });
    }
    /// Projects' Git links changed: every project row says so.
    fn relink(&mut self) {
        for hub in self.hubs.values_mut() {
            for node in &mut hub.nodes {
                let Some(binding) = self.bindings.get(&(hub.id.clone(), node.id)) else { continue };
                if binding.entry.as_ref().is_some_and(|entry| entry.kind != "folder") {
                    continue;
                }
                let key = (binding.source.origin.clone(), binding.source.account.0.clone(), binding.location.0.clone());
                let project = self.project_git.get(&key);
                let git = project.cloned().flatten();
                let link = binding.source.connection == Connection::Connected && project.is_some();
                if node.git != git || node.abilities.link_git != link {
                    node.git = git;
                    node.abilities.link_git = link;
                    self.dirty = true;
                }
                if node.git.is_some() && !hub.capabilities.git {
                    hub.capabilities.git = true;
                    self.dirty = true;
                }
            }
        }
    }
    /// What came of the Git calls under way.
    fn poll_git(&mut self, app: &mut SolveApp, ctx: &egui::Context) {
        use crate::hub::git;
        let mut waiting = Vec::new();
        for call in std::mem::take(&mut self.git_calls) {
            let result = match call.answer.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    waiting.push(call);
                    continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(tr!("library.unavailable").to_owned()),
                Ok(result) => result,
            };
            if matches!(call.ask, GitAsk::Outcome(_)) {
                app.hub.git.busy = None;
            }
            // An answer for a hub no longer shown has nowhere to go.
            if self.active.as_deref() != Some(&call.hub) {
                continue;
            }
            let parse =
                |value: serde_json::Value| serde_json::from_value::<git::Status>(value).map_err(|_| tr!("library.invalid_response").to_owned());
            match (call.ask, result) {
                (GitAsk::Status(key), result) => {
                    let status = result.and_then(parse).unwrap_or_else(|error| git::Status { error: Some(error), ..Default::default() });
                    app.hub.git.statuses.insert(key, status);
                }
                (GitAsk::Outcome(key), Ok(value)) => match parse(value) {
                    Ok(status) => {
                        let said = git::outcome(&status);
                        app.set_status(said.clone(), false);
                        app.hub.git.results.insert(key.clone(), said);
                        app.hub.git.statuses.insert(key, status);
                        // What came in from Git is in the folder's files now.
                        self.seen = None;
                        let (hub, folder) = (call.hub.clone(), self.folder);
                        self.browse(app, &hub, folder);
                    }
                    Err(error) => app.set_status(error, true),
                },
                (GitAsk::Hosts, Ok(value)) => {
                    app.hub.git.hosts = Some(serde_json::from_value(value).unwrap_or_default());
                }
                (GitAsk::Hosts, Err(error)) => {
                    app.hub.git.hosts = Some(Vec::new());
                    app.hub.error = Some(error);
                }
                (GitAsk::Repos(host), result) => {
                    let repos =
                        result.and_then(|value| serde_json::from_value::<git::Repos>(value).map_err(|_| tr!("library.invalid_response").to_owned()));
                    app.hub.git.repos = Some(repos.unwrap_or_else(|error| {
                        app.hub.error = Some(error);
                        git::Repos { host: host.clone(), ..Default::default() }
                    }));
                    if let Some(repos) = &mut app.hub.git.repos {
                        repos.host = host;
                    }
                }
                (GitAsk::Linked(key, location, link), Ok(_)) => {
                    let link = link.map(|link| *link);
                    let said = if link.is_some() { tr!("hub.git_linked") } else { tr!("hub.git_unlinked") };
                    app.set_status(said.to_owned(), false);
                    let slot = (call.source.origin.clone(), call.source.account.clone(), location.clone());
                    app.teams.project_git.insert(slot, link.clone());
                    self.project_git.insert((call.source.origin.clone(), call.source.account.0.clone(), location.0), link);
                    self.relink();
                    app.hub.git.asked.remove(&key);
                    app.hub.git.statuses.remove(&key);
                    app.hub.git.results.remove(&key);
                    // An empty project got the repository's files.
                    app.teams.account_actions.push(super::AccountAction::Refresh(call.source.id.clone()));
                    self.seen = None;
                    let (hub, folder) = (call.hub.clone(), self.folder);
                    self.browse(app, &hub, folder);
                }
                (GitAsk::Token, Ok(_)) => {
                    app.set_status(tr!("hub.git_token_saved").to_owned(), false);
                    app.hub.git.token.clear();
                    app.hub.git.token_host = None;
                    self.git_call(app, call.hub, call.source, hub_git::hosts(), GitAsk::Hosts);
                }
                (GitAsk::Resolved(entry), Ok(value)) => {
                    let said = match value["copy"].as_str() {
                        Some(copy) => tr!("hub.git_resolved_copy", name = copy.rsplit('/').next().unwrap_or(copy)),
                        None => tr!("hub.git_resolved").to_owned(),
                    };
                    app.set_status(said, false);
                    app.hub.git.asked.clear();
                    app.teams.provider.queue(Intent::Describe { item: entry.id, locator: entry.locator });
                    self.seen = None;
                    let (hub, folder) = (call.hub.clone(), self.folder);
                    self.browse(app, &hub, folder);
                }
                (GitAsk::Reviews, result) => {
                    let reviews = result
                        .and_then(|value| serde_json::from_value::<git::Reviews>(value).map_err(|_| tr!("library.invalid_response").to_owned()));
                    app.hub.git.reviews = Some(reviews.map(|r| r.reviews).unwrap_or_else(|error| {
                        app.hub.error = Some(error);
                        Vec::new()
                    }));
                }
                (GitAsk::Reviewed, Ok(_)) => {
                    app.set_status(tr!("hub.git_review_done").to_owned(), false);
                    app.hub.git.notes.clear();
                    app.hub.git.asked.clear();
                    self.git_call(app, call.hub, call.source, hub_git::reviews(), GitAsk::Reviews);
                }
                (GitAsk::StepSaved, Ok(value)) => {
                    let saved = value["saved"].as_str().unwrap_or_default();
                    app.set_status(tr!("hub.step_saved", path = saved), false);
                }
                (_, Err(error)) => app.set_status(error, true),
            }
        }
        if !waiting.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        waiting.append(&mut self.git_calls);
        self.git_calls = waiting;
    }
    fn mutate(
        &mut self,
        app: &mut SolveApp,
        hub: String,
        source: Source,
        method: &'static str,
        endpoint: String,
        body: Option<serde_json::Value>,
        target: Option<view::NodeId>,
    ) {
        if self.mutation.is_some() || source.connection != Connection::Connected {
            return;
        }
        let Some(transport) = &app.services.team_http else { return };
        self.scan = None;
        let (sender, answer) = std::sync::mpsc::channel();
        transport(
            crate::review_pins::server::Request {
                origin: source.origin.clone(),
                account: source.account.clone(),
                method,
                endpoint: endpoint.clone(),
                body,
            },
            sender,
        );
        self.mutation = Some(Mutation { hub, source, target, describe: None, endpoint, answer });
    }
    fn poll_mutation(&mut self, app: &mut SolveApp, ctx: &egui::Context) {
        let Some(pending) = self.mutation.take() else { return };
        match pending.answer.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.mutation = Some(pending);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            result => {
                let current = app.teams.provider.sources.iter().any(|source| {
                    source.id == pending.source.id && source.account == pending.source.account && source.connection == Connection::Connected
                });
                if !current || self.active.as_deref() != Some(&pending.hub) {
                    return;
                }
                match result {
                    Ok(Ok(value)) if pending.describe.is_some() => {
                        super::note_reservation(app, (&pending.source.origin, &pending.source.account.0), &pending.endpoint, &value);
                        // The item's card shows its versions and reservation as they are now.
                        if let Some((entry, said)) = pending.describe {
                            app.set_status(said.to_owned(), false);
                            app.teams.provider.queue(Intent::Describe { item: entry.id, locator: entry.locator });
                        }
                        self.seen = None;
                    }
                    Ok(Ok(_)) => {
                        // A path is an identity: refresh the parent instead of retargeting a tab.
                        let back = if pending.target.is_some() && pending.target == self.folder {
                            pending.target.and_then(|node| self.hubs.get(&pending.hub).and_then(|hub| hub.node(node))).and_then(|node| node.parent)
                        } else {
                            self.folder
                        };
                        self.seen = None;
                        app.hub.folder = back;
                        self.browse(app, &pending.hub, back);
                    }
                    Ok(Err(error)) => app.hub.error = Some(error),
                    Err(_) => app.hub.error = Some(tr!("library.unavailable").into()),
                }
            }
        }
    }
    /// Follows the compare under way: asks how far it got every [`COMPARE_POLL_S`], shows that,
    /// and opens the result once it's done, or says plainly why there's none.
    fn poll_compare(&mut self, app: &mut SolveApp, ctx: &egui::Context) {
        let Some(mut pending) = self.comparing.take() else { return };
        let now = app.now;
        let Some(answer) = pending.answer.take() else {
            if now >= pending.next {
                let Some(job) = pending.job.clone() else {
                    app.hub.comparing = None;
                    return;
                };
                pending.answer = send(app, &pending.source, "GET", format!("/compare/{}", provider::path(&job)), None);
                if pending.answer.is_none() {
                    app.hub.comparing = None;
                    return;
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(COMPARE_POLL_S));
            self.comparing = Some(pending);
            return;
        };
        let result = match answer.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                pending.answer = Some(answer);
                self.comparing = Some(pending);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(tr!("library.unavailable").to_owned()),
            Ok(result) => result,
        };
        if self.active.as_deref() != Some(&pending.hub) {
            app.hub.comparing = None;
            return;
        }
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                app.hub.comparing = None;
                return app.set_status(error, true);
            }
        };
        match reply["state"].as_str() {
            Some("running") => {
                let job = reply["job"].as_str().map(str::to_owned);
                if pending.cancelled
                    && let Some(job) = &job
                {
                    drop(send(app, &pending.source, "DELETE", format!("/compare/{}", provider::path(job)), None));
                    app.hub.comparing = None;
                    return app.set_status(tr!("hub.compare_cancelled"), false);
                }
                pending.job = job.or(pending.job);
                pending.next = now + COMPARE_POLL_S;
                app.hub.comparing = Some(crate::hub::compare::Progress {
                    title: pending.title.clone(),
                    fraction: reply["progress"].as_f64().unwrap_or(0.0) as f32,
                    elapsed: reply["elapsed"].as_u64().unwrap_or(0),
                    limit: reply["limit"].as_u64().unwrap_or(0),
                });
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(COMPARE_POLL_S));
                self.comparing = Some(pending);
            }
            Some("done") => {
                app.hub.comparing = None;
                let opened = serde_json::from_value(reply["result"].clone())
                    .map_err(|_| tr!("library.invalid_response").to_owned())
                    .and_then(|result| crate::hub::compare::open(app, pending.title, result));
                if let Err(error) = opened {
                    app.set_status(error, true);
                }
            }
            Some("cancelled") => {
                app.hub.comparing = None;
                app.set_status(tr!("hub.compare_cancelled"), false);
            }
            _ => {
                app.hub.comparing = None;
                // The server's own words: which version has no preview, or that it ran out of time.
                let said = reply["error"]["message"].as_str().filter(|m| !m.is_empty()).map(str::to_owned);
                app.set_status(said.unwrap_or_else(|| tr!("hub.compare_failed").to_owned()), true);
            }
        }
    }
    fn listing(&mut self, app: &mut SolveApp) {
        let (Some(source), Some(listing)) = (app.teams.provider.source(), app.teams.provider.listing.as_ref()) else { return };
        let stamp = (source.id.clone(), listing.location.id.clone(), listing.listing_revision.clone(), listing.entries.len());
        if self.seen.as_ref() == Some(&stamp) {
            return;
        }
        self.seen = Some(stamp);
        let (source, listing) = (source.clone(), listing.clone());
        if source.connection != Connection::Connected && source.connection != Connection::Disconnected {
            return;
        }
        let mut parent = None;
        for ancestor in &listing.ancestors {
            let name = ancestor.name.clone().unwrap_or_else(|| source.label.clone());
            parent = self.add(&source, ancestor.id.clone(), parent, name, None);
        }
        if parent.is_none() {
            parent =
                self.add(&source, listing.location.id.clone(), None, listing.location.name.clone().unwrap_or_else(|| source.label.clone()), None);
        }
        if listing.location.id == source.location {
            self.known_roots.insert(source.id.clone());
        }
        if let Some(parent) = parent {
            let keep =
                listing
                    .entries
                    .iter()
                    .map(|entry| {
                        if entry.kind == "folder" {
                            LocationId(format!("path:{}", entry.locator))
                        } else {
                            LocationId(format!("item:{}", entry.id.0))
                        }
                    })
                    .collect::<HashSet<_>>();
            self.prune(&identity(&source), parent, &keep);
        }
        let mut listed = Vec::new();
        for entry in &listing.entries {
            let location =
                if entry.kind == "folder" { LocationId(format!("path:{}", entry.locator)) } else { LocationId(format!("item:{}", entry.id.0)) };
            let name = app
                .teams
                .project_names
                .get(&(source.origin.clone(), source.account.clone(), location.clone()))
                .cloned()
                .unwrap_or_else(|| entry.name.clone());
            let node = self.add(&source, location.clone(), parent, name, Some(entry.clone()));
            listed.extend(node);
            if let (Some(scan), Some(_)) = (&mut self.scan, node)
                && entry.kind == "folder"
            {
                scan.queue.push_back((source.clone(), location));
            }
        }
        // A file new since the last listing (an upload) takes its place in the server's order.
        if let Some(hub) = self.hubs.get_mut(&identity(&source))
            && order_as_listed(&mut hub.nodes, &listed)
        {
            self.dirty = true;
        }
        if let Some(scan) = &mut self.scan {
            scan.waiting = false;
            if let Some(cursor) = listing.next_cursor.clone()
                && listing.entries.len() < provider::MAX_ITEMS
                && scan.pages < MAX_SEARCH_PAGES
            {
                scan.pages += 1;
                scan.waiting = true;
                app.teams.provider.list(listing.location.id, Some(cursor), "name".into(), false);
            }
        }
        // Detail responses are applied separately and never change the listing's navigation.
        if let Some(detail) = app.teams.provider.detail.clone() {
            let location = LocationId(format!("item:{}", detail.id.0));
            self.add(&source, location, parent, detail.name.clone(), Some(detail));
        }
    }
    fn prune(&mut self, hub_id: &str, parent: view::NodeId, keep: &HashSet<LocationId>) {
        let Some(hub) = self.hubs.get(hub_id) else { return };
        let gone = hub
            .nodes
            .iter()
            .filter(|node| node.parent == Some(parent))
            .filter_map(|node| {
                let binding = self.bindings.get(&(hub_id.into(), node.id))?;
                (!keep.contains(&binding.location)).then_some(node.id)
            })
            .collect::<HashSet<_>>();
        if gone.is_empty() {
            return;
        }
        self.dirty = true;
        let all =
            hub.nodes.iter().filter(|node| hub.path(Some(node.id)).iter().any(|id| gone.contains(id))).map(|node| node.id).collect::<HashSet<_>>();
        if let Some(hub) = self.hubs.get_mut(hub_id) {
            hub.nodes.retain(|node| !all.contains(&node.id));
        }
        self.bindings.retain(|(hub, id), _| hub != hub_id || !all.contains(id));
        self.ids.retain(|(hub, _, _), id| hub != hub_id || !all.contains(id));
    }
    fn advance_scan(&mut self, app: &mut SolveApp) {
        let Some(mut scan) = self.scan.take() else { return };
        if scan.waiting && app.teams.provider.loading {
            self.scan = Some(scan);
            return;
        }
        if scan.waiting {
            scan.waiting = false;
        }
        if scan.pages >= MAX_SEARCH_PAGES || self.ids.len() >= MAX_NODES {
            self.limited = true;
            return;
        }
        while let Some((source, location)) = scan.queue.pop_front() {
            if !scan.visited.insert((source.id.clone(), location.clone())) {
                continue;
            }
            let binding = Binding { source, location: location.clone(), entry: None };
            self.activate(app, &binding);
            app.teams.provider.filter.clear();
            app.teams.provider.browse(location);
            scan.pages += 1;
            scan.waiting = true;
            self.scan = Some(scan);
            return;
        }
    }
    pub fn tick(&mut self, app: &mut SolveApp, ctx: &egui::Context) {
        self.sources(app);
        if app.hub.open
            && app.teams.provider.active.is_none()
            && let Some(hub) = self.active.clone()
        {
            self.browse(app, &hub, None);
        }
        for request in crate::hub::take_requests(&mut app.hub, "solidcraft-server") {
            self.action(app, request);
        }
        self.poll_mutation(app, ctx);
        self.poll_compare(app, ctx);
        self.poll_git(app, ctx);
        if app.teams.provider.listing.is_none()
            && matches!(app.teams.provider.error, Some(provider::Failure::Unavailable | provider::Failure::InvalidResponse))
            && let (Some(source), Some(location)) = (app.teams.provider.source(), app.teams.provider.location.as_ref())
            && let Some(parent) = self.ids.get(&(identity(source), source.id.clone(), location.clone())).copied()
        {
            self.prune(&identity(source), parent, &HashSet::new());
            self.limited |= self.scan.is_some();
        }
        self.listing(app);
        self.advance_scan(app);
        if let (Some(source), Some(entry)) = (app.teams.provider.source().cloned(), app.teams.provider.detail.clone()) {
            let key = (identity(&source), source.id.clone(), LocationId(format!("item:{}", entry.id.0)));
            let parent = self.ids.get(&key).and_then(|id| self.hubs.get(&key.0).and_then(|hub| hub.node(*id))).and_then(|node| node.parent);
            let mut entry = entry;
            if let Some(cached) =
                self.ids.get(&key).and_then(|id| self.bindings.get(&(key.0.clone(), *id))).and_then(|binding| binding.entry.as_ref())
            {
                entry.owner = entry.owner.or_else(|| cached.owner.clone());
                entry.modified = entry.modified.or(cached.modified);
                entry.size = entry.size.or(cached.size);
                entry.etag = entry.etag.or_else(|| cached.etag.clone());
            }
            self.add(&source, key.2, parent, entry.name.clone(), Some(entry));
        }
        let current = app.teams.bindings.get(&app.session.uid);
        for hub in self.hubs.values_mut() {
            for node in &mut hub.nodes {
                let Some(source) = self.bindings.get(&(hub.id.clone(), node.id)) else { continue };
                let allowed = source.source.connection == Connection::Connected
                    && source.entry.as_ref().is_some_and(|entry| entry.can.download)
                    && matches!(node.kind, view::Kind::Design { .. })
                    && current.is_none_or(|binding| {
                        binding.origin != source.source.origin || source.entry.as_ref().is_none_or(|entry| entry.id != binding.item.id)
                    });
                if node.abilities.insert != allowed {
                    node.abilities.insert = allowed;
                    self.dirty = true;
                }
            }
        }
        if self.dirty {
            let hubs = self.hubs.values().cloned().collect::<Vec<_>>();
            crate::hub::install_provider(&mut app.hub, "solidcraft-server", hubs, self.active.as_deref());
            self.dirty = false;
        }
        if app.hub.identity().as_ref().is_none_or(|id| !self.hubs.contains_key(id)) {
            self.scan = None;
            return;
        }
        app.hub.loading = app.teams.provider.loading || self.scan.is_some() || self.mutation.is_some();
        app.hub.limited = self.limited;
        if let Some(error) = &app.teams.error {
            app.hub.error = Some(error.clone());
        }
        app.hub.more = !self.limited
            && !app.hub.is_searching()
            && self.scan.is_none()
            && (app.hub.tree_view() || self.folder == app.hub.folder && self.folder.is_some())
            && app
                .teams
                .provider
                .listing
                .as_ref()
                .is_some_and(|listing| listing.next_cursor.is_some() && listing.entries.len() < provider::MAX_ITEMS);
        app.hub.can_create_folder = self.folder == app.hub.folder
            && self.folder.is_some()
            && self.scan.is_none()
            && self.mutation.is_none()
            && app.teams.provider.listing.as_ref().is_some_and(|listing| listing.can.create_folder);
        app.hub.pictures.retain(|(hub, _), _| !self.hubs.contains_key(hub));
        if let Some(hub) = self.active.clone() {
            for node in app.hub.visible.clone() {
                let Some(binding) = self.bindings.get(&(hub.clone(), node)).cloned() else { continue };
                let Some(entry) = binding.entry else { continue };
                if entry.thumbnail
                    && app
                        .teams
                        .provider
                        .source()
                        .is_some_and(|source| source.account == binding.source.account && source.origin == binding.source.origin)
                    && let Some(art) = super::thumbnail(&mut app.teams, &entry)
                {
                    app.hub.pictures.insert((hub.clone(), entry.id.0.clone()), art);
                }
            }
        }
    }
}
enum RequestKind {
    Reserve,
    Other,
}

/// What a saved version is called when it's open: `Bracket (version 3).solidcraft`.
fn version_name(name: &str, n: u64) -> String {
    let (stem, extension) = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).unwrap_or((name, ""));
    let named = tr!("hub.version_file", name = stem, n = &n.to_string());
    if extension.is_empty() { named } else { format!("{named}.{extension}") }
}

/// Puts the nodes `listed` in the order the server listed them, in the places they already take
/// among the others. Whether anything moved.
fn order_as_listed(nodes: &mut [view::Node], listed: &[view::NodeId]) -> bool {
    let rank: HashMap<view::NodeId, usize> = listed.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let slots: Vec<usize> = nodes.iter().enumerate().filter(|(_, node)| rank.contains_key(&node.id)).map(|(i, _)| i).collect();
    let mut ordered: Vec<view::Node> = slots.iter().map(|&i| nodes[i].clone()).collect();
    ordered.sort_by_key(|node| rank.get(&node.id).copied().unwrap_or(usize::MAX));
    let mut moved = false;
    for (slot, node) in slots.into_iter().zip(ordered) {
        if nodes[slot].id != node.id {
            nodes[slot] = node;
            moved = true;
        }
    }
    moved
}

fn name_of_location(location: &LocationId) -> String {
    location.0.strip_prefix("path:").unwrap_or(&location.0).to_owned()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (SolveApp, Adapter, egui::Context) {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        let context = crate::fonts::test_context();
        super::super::install_sources(&mut app,"https://cad.example.org",serde_json::from_value(json!({"account":{"id":"member","name":null},"unread":2,"sources":[{"kind":"team","name":"Example team","location":"path:teams/example","projects":[{"name":"Fixture project","location":"path:teams/example/fixture"}]}]})).unwrap());
        let mut adapter = Adapter::default();
        adapter.tick(&mut app, &context);
        (app, adapter, context)
    }
    fn listing(app: &mut SolveApp, ctx: &egui::Context, revision: &str, entries: serde_json::Value) {
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::List { .. })).unwrap();
        let Intent::List { location, .. } = request.intent else { panic!("listing required") };
        let listing=serde_json::from_value(json!({"location":{"location":location.0,"name":"Fixture project"},"ancestors":[{"location":"path:teams/example","name":"Example team"},{"location":"path:teams/example/fixture","name":"Fixture project"}],"can":{"list":true,"save":true,"create_folder":true},"entries":entries,"next_cursor":null,"revision":revision})).unwrap();
        super::super::accept_response(app, ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Listing(listing)) });
    }
    #[test]
    fn refreshing_server_previews_preserves_another_providers_art() {
        let (mut app, mut adapter, ctx) = fixture();
        let mut other = app.hub.hubs[0].clone();
        other.id = "other-backend".into();
        let key = (other.id.clone(), other.nodes[0].key.clone());
        crate::hub::install_provider(&mut app.hub, "other-provider", vec![other], None);
        let picture = crate::ui_kit::PreviewTextures::load(
            &ctx,
            "other-preview",
            crate::ui_kit::PreviewImage { picture: egui::ColorImage::filled([1, 1], egui::Color32::WHITE), shadow: None },
        );
        app.hub.pictures.insert(key.clone(), picture.art());
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.pictures.contains_key(&key));
    }
    #[test]
    fn metadata_uses_the_real_wire_fields_and_optional_abilities() {
        let (mut app, mut adapter, ctx) = fixture();
        let id = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        app.run("hub.action", json!({"action":"browse","hub":id,"node":"teams/example/fixture"})).unwrap();
        adapter.tick(&mut app, &ctx);
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":"teams/example/fixture/Bracket.sc","path":"teams/example/fixture/Bracket.sc","name":"Bracket.sc","kind":"file","owner":"member","modified":1797000000000_u64,"size":2048,"etag":"\"one\"","can":{"view":true,"download":true,"move":true,"delete":false}}]),
        );
        adapter.tick(&mut app, &ctx);
        let item = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Bracket.sc").unwrap();
        assert_eq!(item.owner.as_deref(), Some("member"));
        assert_eq!(item.modified, Some(view::Saved::Timestamp(1797000000000)));
        assert!(item.abilities.open && item.abilities.insert && item.abilities.rename);
        assert!(!item.abilities.delete);
        assert!(item.versions.is_empty() && item.sync.is_none());
        assert_eq!(app.hub.folder, Some(project));
        assert!(app.hub.can_create_folder);
        assert!(
            adapter.bindings.values().filter_map(|binding| binding.entry.as_ref()).any(|entry| entry.thumbnail),
            "an absent thumbnail flag means try the optional endpoint"
        );
    }
    #[test]
    fn fresh_pages_remove_old_path_identities_and_private_children() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":"teams/example/fixture/Old.sc","path":"teams/example/fixture/Old.sc","name":"Old.sc","kind":"file","can":{"view":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        let old = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Old.sc").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(
            &mut app,
            &ctx,
            "two",
            json!([{"id":"teams/example/fixture/New.sc","path":"teams/example/fixture/New.sc","name":"New.sc","kind":"file","can":{"view":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.hubs[0].nodes.iter().all(|node| node.id != old));
        assert!(!adapter.bindings.contains_key(&(hub.clone(), old)));
        assert!(app.hub.hubs[0].nodes.iter().find(|node| node.name == "New.sc").unwrap().id != old);
        super::super::sign_out_origin(&mut app, "https://cad.example.org");
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.hubs[0].nodes.is_empty());
    }
    #[test]
    fn an_upload_takes_its_place_in_the_listing_and_its_versions_load_first() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        let row = |name: &str| json!({"id": format!("teams/example/fixture/{name}"), "path": format!("teams/example/fixture/{name}"), "name": name, "kind": "file", "modified": 1, "can": {"view": true, "download": true, "edit": true}});
        adapter.browse(&mut app, &hub, Some(project));
        listing(&mut app, &ctx, "one", json!([row("Arm.sc"), row("Lid.sc")]));
        adapter.tick(&mut app, &ctx);
        // Bracket.sc was uploaded: the server lists it between the two.
        adapter.browse(&mut app, &hub, Some(project));
        listing(&mut app, &ctx, "two", json!([row("Arm.sc"), row("Bracket.sc"), row("Lid.sc")]));
        adapter.tick(&mut app, &ctx);
        let catalog = &app.hub.hubs[0];
        let names: Vec<&str> = catalog.children(Some(project)).into_iter().filter_map(|id| catalog.node(id)).map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["Arm.sc", "Bracket.sc", "Lid.sc"]);
        // A listing row says nothing of versions: the card loads them before it says there are none.
        assert!(catalog.nodes.iter().filter(|node| node.parent == Some(project)).all(|node| !node.versions_known));
    }
    #[test]
    fn folder_creation_keeps_the_browse_location_and_checks_its_abilities() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        app.hub.folder = Some(project);
        adapter.browse(&mut app, &hub, Some(project));
        listing(&mut app, &ctx, "one", json!([]));
        adapter.tick(&mut app, &ctx);
        let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = requests.clone();
        app.services.team_http = Some(Box::new(move |request, done| {
            captured.borrow_mut().push(request);
            let _ = done.send(Ok(json!({})));
        }));
        adapter
            .action(&mut app, view::Request::CreateFolder { hub: hub.clone(), parent: Some("teams/example/fixture".into()), name: "Parts".into() });
        let request = requests.borrow()[0].clone();
        assert_eq!(request.endpoint, "/folder/teams/example/fixture/Parts");
        assert_eq!(request.account.0, "member");
        adapter.tick(&mut app, &ctx);
        assert_eq!(app.hub.folder, Some(project));
        assert_eq!(app.teams.provider.location.as_ref().unwrap().0, "path:teams/example/fixture");
    }
    #[test]
    fn granted_folders_are_roots_that_say_their_access_and_keep_read_only() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let sources = json!({"account":{"id":"member","name":null},"unread":0,"sources":[
            {"kind":"team","name":"Example team","location":"path:teams/example","projects":[]},
            {"kind":"grant","name":"standard","can":"read","location":"path:standard"},
            {"kind":"grant","name":"rnd","can":"write","location":"path:rnd"},
            {"kind":"home","name":null,"location":"path:users/member"},
            {"kind":"recent","name":null,"location":"recent"},
            {"kind":"shared","name":null,"location":"shared"}]});
        super::super::install_sources(&mut app, "https://cad.example.org", serde_json::from_value(sources).unwrap());
        let mut adapter = Adapter::default();
        adapter.tick(&mut app, &ctx);
        let roots: Vec<String> = app.hub.hubs[0].nodes.iter().filter(|node| node.parent.is_none()).map(|node| node.name.clone()).collect();
        for name in ["Example team", "standard · Read only", "rnd · Can edit"] {
            assert!(roots.iter().any(|root| root == name), "{name} in {roots:?}");
        }
        // A read grant browses like a team folder; its page says no saving, so nothing offers it.
        let hub = app.hub.hubs[0].id.clone();
        let standard = app.hub.hubs[0].nodes.iter().find(|node| node.name.starts_with("standard")).unwrap().id;
        app.hub.folder = Some(standard);
        adapter.browse(&mut app, &hub, Some(standard));
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::List { .. })).unwrap();
        let listing = serde_json::from_value(json!({"location":{"location":"path:standard","name":"standard"},"ancestors":[],
            "can":{"list":true,"save":false,"create_folder":false},"next_cursor":null,"revision":"one",
            "entries":[{"id":"standard/Bolt.sc","path":"standard/Bolt.sc","name":"Bolt.sc","kind":"file","can":{"view":true,"download":true,"edit":false,"move":false,"delete":false}}]}))
        .unwrap();
        super::super::accept_response(&mut app, &ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Listing(listing)) });
        adapter.tick(&mut app, &ctx);
        let bolt = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Bolt.sc").unwrap();
        assert!(bolt.abilities.open && bolt.abilities.insert);
        assert!(!bolt.abilities.edit && !bolt.abilities.rename && !bolt.abilities.delete);
        assert!(!app.hub.can_create_folder);
        app.home.open = false;
        app.preferences.library_open = false;
        app.hub.open = true;
        app.hub.folder = None;
        capture(&mut app, "hub-grants");
    }
    #[test]
    fn an_untrusted_certificate_reads_as_one_in_account_settings() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        let message = tr!("library.certificate_untrusted", host = "cad.example.org");
        assert!(message.contains("cad.example.org") && message.contains("root certificate"), "{message}");
        app.home.open = false;
        app.teams.accounts_open = true;
        app.teams.server_url = "https://cad.example.org".into();
        app.teams.account_status = Some(message);
        capture(&mut app, "hub-certificate-error");
    }
    /// With `SOLIDCRAFT_HUB_CAPTURE_DIR` set, the window in light and dark as `<name>-<theme>.png`.
    fn capture(app: &mut SolveApp, name: &str) {
        use crate::ui_kit::{test_raster, test_textures_update};
        let Ok(directory) = std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR") else { return };
        let previous = solidcraft_theme::is_dark();
        for dark in [false, true] {
            solidcraft_theme::set_dark(dark);
            app.preferences.theme = if dark { "dark" } else { "light" }.into();
            app.ui.dark = dark;
            let ctx = crate::fonts::test_context();
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
            let (mut textures, mut image) = (HashMap::new(), None);
            for frame in 0..20 {
                let mut output =
                    ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), time: Some(frame as f64 / 60.0), ..Default::default() }, |ui| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    });
                test_textures_update(&mut textures, &output.textures_delta);
                output.textures_delta.clear();
                if frame == 19 {
                    image = Some(test_raster(&ctx, output.shapes, output.pixels_per_point, bounds, &textures));
                }
            }
            std::fs::create_dir_all(&directory).unwrap();
            image.unwrap().save(std::path::Path::new(&directory).join(format!("{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
        solidcraft_theme::set_dark(previous);
    }
    #[test]
    fn insertion_intents_never_follow_a_later_tab_switch() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":"teams/example/fixture/Bracket.sc","path":"teams/example/fixture/Bracket.sc","name":"Bracket.sc","kind":"file","can":{"view":true,"download":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        let wrong = app.session.uid.saturating_add(1);
        adapter.action(&mut app, view::Request::Insert { hub, node: "teams/example/fixture/Bracket.sc".into(), document: Some(wrong), at: None });
        assert!(app.teams.provider.drain().iter().all(|request| !matches!(request.intent, Intent::Insert { .. })));
    }
    #[test]
    fn a_read_only_grant_can_still_be_inserted_where_it_was_dropped() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        // Read only: it can be seen and downloaded, not changed, moved or deleted.
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":"teams/example/fixture/Bracket.sc","path":"teams/example/fixture/Bracket.sc","name":"Bracket.sc","kind":"file","etag":"\"one\"","can":{"view":true,"download":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        let item = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Bracket.sc").unwrap();
        assert!(item.abilities.insert && !item.abilities.edit && !item.abilities.rename && !item.abilities.delete);
        let document = app.session.uid;
        let node = "teams/example/fixture/Bracket.sc".to_string();
        adapter.action(&mut app, view::Request::Insert { hub, node: node.clone(), document: Some(document), at: Some([12.0, -4.0, 0.0]) });
        let queued = app.teams.provider.drain();
        assert!(
            queued.iter().any(|request| matches!(&request.intent,
                Intent::Insert { item, target_document, at } if item.locator == node && *target_document == document && *at == [12.0, -4.0, 0.0])),
            "{queued:?}"
        );
    }
    #[test]
    fn details_show_who_has_it_open_and_the_designs_that_use_it() {
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        let bracket = "teams/example/fixture/Bracket.sc";
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":bracket,"path":bracket,"name":"Bracket.sc","kind":"file","can":{"view":true,"download":true},
                "opened_by":[{"id":"ann","name":"Ann","since":1797000000}],"opened_by_hidden":0}]),
        );
        adapter.tick(&mut app, &ctx);
        let row = app.hub.hubs[0].nodes.iter().find(|node| node.key == bracket).unwrap();
        assert_eq!(row.opened_by.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["Ann"]);
        assert_eq!(row.opened_by[0].since, Some(view::Saved::Timestamp(1_797_000_000_000)));
        adapter.action(&mut app, view::Request::Details { hub: hub.clone(), node: bracket.into() });
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::Describe { .. })).unwrap();
        let frame = "teams/example/fixture/Frame.sc";
        let detail = provider::detail(json!({"path":bracket,"name":"Bracket.sc","kind":"file","can":{"view":true,"download":true},
            "opened_by":[{"id":"ann","name":"Ann","since":1797000000}],"opened_by_hidden":2,
            "used_in":[{"id":frame,"path":frame,"name":"Frame.sc","kind":"file","can":{"view":true,"download":true}}],"used_in_hidden":1,
            "uses":[],"uses_hidden":0}))
        .unwrap();
        super::super::accept_response(&mut app, &ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Detail(detail)) });
        adapter.tick(&mut app, &ctx);
        let catalog = &app.hub.hubs[0];
        let node = catalog.nodes.iter().find(|node| node.key == bracket && node.parent != Some(LINKED)).unwrap();
        assert_eq!((node.hidden.used_in, node.hidden.opened_by), (1, 2));
        let linked = catalog.node(node.used_in[0]).unwrap();
        assert_eq!(linked.name, "Frame.sc");
        assert!(catalog.children(Some(project)).iter().all(|id| *id != linked.id), "a linked design shows on the card, not in the folder");
        assert!(catalog.capabilities.uses);
        // Opening it from the card opens that design.
        let document = app.session.uid;
        adapter.action(&mut app, view::Request::Open { hub, node: frame.into(), document: Some(document) });
        assert!(app.teams.provider.drain().iter().any(|request| matches!(&request.intent, Intent::Open { item, .. } if item.locator == frame)));
    }
    #[test]
    fn the_servers_real_item_reply_fills_the_card() {
        // What `solidcraft-cli serve` really answers for GET /item (pinned by its own test).
        let reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reply.json")).unwrap();
        let bracket = "teams/alpha/bracket.solidcraft";
        assert_eq!(reply["path"], json!(bracket));
        // A server from before `name` was in the reply (the staging one): the path's last part.
        let mut nameless = reply.clone();
        nameless.as_object_mut().unwrap().remove("name");
        assert_eq!(provider::detail(nameless).unwrap().name, "bracket.solidcraft");
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":bracket,"path":bracket,"name":"bracket.solidcraft","kind":"file","can":{"view":true,"download":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        adapter.action(&mut app, view::Request::Details { hub, node: bracket.into() });
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::Describe { .. })).unwrap();
        let detail = provider::detail(reply).unwrap();
        super::super::accept_response(&mut app, &ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Detail(detail)) });
        adapter.tick(&mut app, &ctx);
        let catalog = &app.hub.hubs[0];
        let node = catalog.nodes.iter().find(|node| node.key == bracket && node.parent != Some(LINKED)).unwrap();
        assert_eq!(node.opened_by.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["ANN"]);
        assert_eq!(node.hidden.used_in, 1, "the private project's design is counted");
        assert_eq!(node.used_in.iter().map(|id| catalog.node(*id).unwrap().name.as_str()).collect::<Vec<_>>(), ["frame.solidcraft"]);
        assert!(app.teams.provider.error.is_none(), "{:?}", app.teams.provider.error);
    }
    #[test]
    fn the_servers_real_versions_and_reservation_fill_the_card_and_open_read_only() {
        // What `solidcraft-cli serve` answers a viewer for GET /item while Ann holds the file, with
        // the version abilities a worker gets from GET /versions (both pinned by the server's test).
        let mut reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reserved-reply.json")).unwrap();
        let worker: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/versions-reply.json")).unwrap();
        let viewer = provider::detail(reply.clone()).unwrap();
        assert!(viewer.kept.version_can.list && !viewer.kept.version_can.open && !viewer.kept.version_can.reserve);
        reply["version_can"] = worker["version_can"].clone();
        // A worker could write it, were it not reserved.
        reply["can"]["edit"] = json!(true);
        reply["can"]["download"] = json!(true);
        let bracket = reply["path"].as_str().unwrap().to_owned();
        let (mut app, mut adapter, ctx) = fixture();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(
            &mut app,
            &ctx,
            "one",
            json!([{"id":bracket,"path":bracket,"name":"bracket.solidcraft","kind":"file","can":{"view":true,"download":true}}]),
        );
        adapter.tick(&mut app, &ctx);
        adapter.action(&mut app, view::Request::Details { hub: hub.clone(), node: bracket.clone() });
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::Describe { .. })).unwrap();
        let detail = provider::detail(reply).unwrap();
        super::super::accept_response(&mut app, &ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Detail(detail)) });
        adapter.tick(&mut app, &ctx);
        let node = app.hub.hubs[0].nodes.iter().find(|node| node.key == bracket && node.parent != Some(LINKED)).unwrap();
        let held = node.reservation.as_ref().expect("Ann's reservation shows");
        assert_eq!((held.name.as_deref(), held.mine), (Some("ANN"), false));
        assert_eq!(node.versions.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["1", "2"], "oldest first");
        // A worker may open old versions, but not make one current or reserve while Ann holds it.
        assert!(node.abilities.open_version && !node.abilities.restore && !node.abilities.reserve && !node.abilities.break_reservation);
        // Access says why it's read-only for now, rather than Writable.
        assert_eq!(crate::hub::details::access(node), "Read-only for you: reserved by ANN");
        let mut free = node.clone();
        free.reservation = None;
        assert_eq!(crate::hub::details::access(&free), "Writable");
        // Opening version 1 downloads that version, read-only, under its own name.
        adapter.action(&mut app, view::Request::OpenVersion { hub, node: bracket.clone(), version: "1".into(), document: None });
        let open = app.teams.provider.drain().into_iter().find_map(|request| match request.intent {
            Intent::Open { item, .. } => Some(item),
            _ => None,
        });
        let item = open.expect("an Open is queued");
        assert_eq!((item.version, item.can.edit, item.locator.as_str()), (Some(1), false, bracket.as_str()));
        assert_ne!(item.name, "bracket.solidcraft", "named as the old version");
    }
    /// The fixture's bracket on the card, as a worker sees it: two versions it may open.
    fn bracket_with_versions(app: &mut SolveApp, adapter: &mut Adapter, ctx: &egui::Context) -> (String, String) {
        let mut reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reserved-reply.json")).unwrap();
        let worker: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/versions-reply.json")).unwrap();
        reply["version_can"] = worker["version_can"].clone();
        let bracket = reply["path"].as_str().unwrap().to_owned();
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(app, &hub, Some(project));
        listing(
            app,
            ctx,
            "one",
            json!([{"id":bracket,"path":bracket,"name":"bracket.solidcraft","kind":"file","can":{"view":true,"download":true}}]),
        );
        adapter.tick(app, ctx);
        adapter.action(app, view::Request::Details { hub: hub.clone(), node: bracket.clone() });
        let request = app.teams.provider.drain().into_iter().find(|request| matches!(request.intent, Intent::Describe { .. })).unwrap();
        let detail = provider::detail(reply).unwrap();
        super::super::accept_response(app, ctx, provider::Response { ticket: request.ticket, result: Ok(provider::Payload::Detail(detail)) });
        adapter.tick(app, ctx);
        (hub, bracket)
    }
    #[test]
    fn a_compare_runs_on_the_server_shows_how_far_it_got_and_can_be_cancelled() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        // What `solidcraft-cli serve` answers once a compare is done, and for a version with no
        // preview (both pinned by the server's own test).
        let mut done: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/compare-job-reply.json")).unwrap();
        done["result"] = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/compare-reply.json")).unwrap();
        let no_preview: serde_json::Value =
            serde_json::from_str(include_str!("../../../../tests/fixtures/teams/compare-no-preview-reply.json")).unwrap();
        let mut running = done.clone();
        running.as_object_mut().unwrap().remove("result");
        running["state"] = json!("running");
        running["progress"] = json!(0.4);
        running["elapsed"] = json!(3);
        let (mut app, mut adapter, ctx) = fixture();
        let (hub, bracket) = bracket_with_versions(&mut app, &mut adapter, &ctx);
        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let replies = std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new()));
        let (captured, answers) = (sent.clone(), replies.clone());
        app.services.team_http = Some(Box::new(move |request: crate::review_pins::server::Request, done| {
            captured.borrow_mut().push((request.method, request.endpoint, request.body));
            let _ = done.send(Ok(answers.borrow_mut().pop_front().unwrap_or_else(|| json!({}))));
        }));
        let compare = |app: &mut SolveApp, adapter: &mut Adapter| {
            adapter.action(app, view::Request::Compare { hub: hub.clone(), node: bracket.clone(), from: "2".into(), to: "1".into() });
        };

        // Started, older first; while it runs the progress shows; once done the tab opens.
        replies.borrow_mut().extend([running.clone(), done]);
        compare(&mut app, &mut adapter);
        assert_eq!(sent.borrow()[0], ("POST", format!("/versions/{bracket}:compare"), Some(json!({"a": 1, "b": 2}))));
        adapter.tick(&mut app, &ctx);
        let shown = app.hub.comparing.as_ref().expect("progress shows");
        assert_eq!((shown.fraction, shown.elapsed, shown.limit), (0.4, 3, 60));
        app.now += 1.0;
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[1].1, format!("/compare/{}", running["job"].as_str().unwrap()));
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.comparing.is_none());
        assert!(app.hub.compare.is_some(), "{:?}", app.status);

        // Cancel while it runs: the server is told, and the progress goes.
        sent.borrow_mut().clear();
        replies.borrow_mut().push_back(running.clone());
        compare(&mut app, &mut adapter);
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.comparing.is_some());
        adapter.action(&mut app, view::Request::CancelCompare { hub: hub.clone() });
        assert_eq!(sent.borrow().last().map(|s| (s.0, s.1.clone())), Some(("DELETE", format!("/compare/{}", running["job"].as_str().unwrap()))));
        assert!(app.hub.comparing.is_none());
        assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Comparison cancelled"));

        // A version saved with no preview: the server's own words, not a bare error code.
        replies.borrow_mut().push_back(no_preview);
        compare(&mut app, &mut adapter);
        adapter.tick(&mut app, &ctx);
        let (text, _, error) = app.status.clone().unwrap();
        assert!(error && text.starts_with("Version 6 was saved without a preview"), "{text}");
        assert!(app.hub.comparing.is_none());
    }
    #[test]
    fn the_compare_tab_follows_a_theme_switch() {
        let (mut app, mut adapter, ctx) = fixture();
        let _ = (&mut adapter, &ctx);
        let result: solidcraft_engine::version_compare::VersionCompare =
            serde_json::from_str(include_str!("../../../../tests/fixtures/teams/compare-reply.json")).unwrap();
        crate::hub::compare::open(&mut app, "bracket.solidcraft: versions 2 and 4".into(), result).unwrap();
        // As if painted under another theme: the next frame paints it again in this one's colours.
        if let Some(view) = app.hub.compare.as_mut() {
            view.colours = [egui::Color32::BLACK; 3];
        }
        let uid = app.session.uid;
        crate::hub::compare::follow_theme(&mut app);
        let view = app.hub.compare.as_ref().unwrap();
        let [removed, changed, added, ..] = solidcraft_theme::Tokens::get().library_highlights;
        assert_eq!((view.colours, app.session.uid), ([removed, changed, added], uid), "same tab, new colours");
    }
    #[test]
    fn a_team_file_that_wont_open_is_named_as_the_team_has_it() {
        let reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reply.json")).unwrap();
        let item = provider::detail(reply).unwrap();
        let mut h = crate::scenario::Harness::new();
        let sources = json!({"account":{"id":"member","name":null},"unread":0,"sources":[{"kind":"team","name":"Alpha","location":"path:teams/alpha","projects":[]}]});
        super::super::install_sources(&mut h.app, "https://cad.example.org", serde_json::from_value(sources).unwrap());
        // The app's private download of the team file, which isn't a design.
        let cache = std::env::temp_dir().join(format!("solidcraft-team-files-{}", std::process::id()));
        std::fs::create_dir_all(&cache).unwrap();
        let path = cache.join("4f1c0a-cached.solidcraft").to_string_lossy().into_owned();
        std::fs::write(&path, b"not a design").unwrap();
        let bound = path.clone();
        h.app.services.remote_binding = Some(Box::new(move |asked| {
            (asked == bound).then(|| provider::DocumentBinding {
                origin: "https://cad.example.org".into(),
                account: provider::AccountId("member".into()),
                source: provider::SourceId("alpha".into()),
                item: item.clone(),
                engine_path: bound.clone(),
            })
        }));
        h.app.open_chosen_file(&path);
        for _ in 0..200 {
            h.frames(5);
            if h.app.status.as_ref().is_some_and(|s| s.2) {
                break;
            }
        }
        let (text, _, error) = h.app.status.clone().unwrap();
        assert!(error, "{text}");
        assert!(text.contains("bracket.solidcraft") && !text.contains(&path) && !text.contains("cached"), "{text}");
        let _ = std::fs::remove_dir_all(&cache);
    }
    #[test]
    fn a_design_dragged_in_shows_its_link_like_one_from_the_menu() {
        for drag in [false, true] {
            let mut h = crate::scenario::Harness::new();
            h.app.home.open = false;
            h.app.preferences.library_open = false;
            let sources = json!({"account":{"id":"member","name":null},"unread":0,"sources":[{"kind":"team","name":"Example team","location":"path:teams/example","projects":[{"name":"Fixture project","location":"path:teams/example/fixture"}]}]});
            super::super::install_sources(&mut h.app, "https://cad.example.org", serde_json::from_value(sources).unwrap());
            h.app.hub.open = true;
            h.frames(5);
            let hub = h.app.hub.hubs[0].id.clone();
            h.app.run("hub.action", json!({"action":"browse","hub":hub,"node":"teams/example/fixture"})).unwrap();
            h.frames(2);
            let bracket = "teams/example/fixture/Bracket.sc";
            listing(
                &mut h.app,
                &h.ctx,
                "one",
                json!([{"id":bracket,"path":bracket,"name":"Bracket.sc","kind":"file","etag":"\"one\"","can":{"view":true,"download":true}}]),
            );
            h.frames(20);
            let item = crate::scenario::rect_of("hub:item:Bracket.sc").expect("the design is listed").center();
            if drag {
                let view = h.app.viewport.rect.unwrap();
                let panel = crate::scenario::rect_of("hub:panel").unwrap();
                let to = egui::pos2((panel.right() + view.right()) / 2.0, view.center().y);
                h.step(&json!({"drag":[[item.x, item.y], [to.x, to.y]], "steps": 12})).unwrap();
            } else {
                h.step(&json!({"click":{"handle":"hub:item:Bracket.sc"},"button":"right"})).unwrap();
                h.frames(2);
                h.step(&json!({"widget": tr!("hub.insert_into_assembly")})).unwrap();
            }
            h.frames(3);
            let request =
                h.app.teams.provider.drain().into_iter().find(|r| matches!(r.intent, Intent::Insert { .. })).expect("an insert was asked for");
            let Intent::Insert { item, target_document, at } = request.intent.clone() else { panic!("an insert was asked for") };
            // The bytes the server sends: a real design.
            let mut part = solidcraft_engine::Session::default();
            part.execute("solid.box", &json!({"length": 10, "width": 20, "height": 5})).unwrap();
            let design_data = solidcraft_engine::doc::canvas::base64_encode(part.doc.to_json_checked().unwrap().as_bytes());
            let mut item = item;
            item.etag = Some("\"one\"".into());
            let ready = provider::Payload::ReadyToInsert { item, design_data, target_document, at };
            super::super::accept_response(&mut h.app, &h.ctx, provider::Response { ticket: request.ticket, result: Ok(ready) });
            h.frames(3);
            let component = h.app.session.doc.links.iter().find(|(_, link)| link.reference.is_some()).map(|(id, _)| *id);
            let component = component.unwrap_or_else(|| panic!("drag {drag}: the insert keeps its reference: {:?}", h.app.status));
            for _ in 0..100 {
                if h.app.tree.links.get(component).is_some() {
                    break;
                }
                h.frames(3);
            }
            let badge = h.app.tree.links.get(component).unwrap_or_else(|| panic!("drag {drag}: no link badge"));
            assert!(badge.file.contains(bracket), "drag {drag}: {badge:?}");
        }
    }
    type Sent = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, String, Option<serde_json::Value>)>>>;
    /// A transport that keeps what was sent and answers each call with the next reply.
    fn answering(app: &mut SolveApp, replies: Vec<Result<serde_json::Value, String>>) -> Sent {
        let sent: Sent = Default::default();
        let replies = std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::from(replies)));
        let captured = sent.clone();
        app.services.team_http = Some(Box::new(move |request: crate::review_pins::server::Request, done| {
            captured.borrow_mut().push((request.method, request.endpoint, request.body));
            let _ = done.send(replies.borrow_mut().pop_front().unwrap_or_else(|| Ok(json!({}))));
        }));
        sent
    }
    /// A team whose project is linked to a repository, as the library's sources say.
    fn linked() -> (SolveApp, Adapter, egui::Context) {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        let ctx = crate::fonts::test_context();
        super::super::install_sources(&mut app, "https://cad.example.org", serde_json::from_value(json!({"account":{"id":"member","name":null},"unread":0,"sources":[{"kind":"team","name":"Example team","location":"path:teams/example","projects":[
            {"name":"Fixture project","location":"path:teams/example/fixture","git":{"host":"cad","repo":"research/gearbox","branch":"main"}},
            {"name":"Loose project","location":"path:teams/example/loose","git":null}]}]})).unwrap());
        let mut adapter = Adapter::default();
        adapter.tick(&mut app, &ctx);
        (app, adapter, ctx)
    }
    #[test]
    fn a_linked_project_shows_its_git_mark_status_sync_and_link() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let (mut app, mut adapter, ctx) = linked();
        let hub = app.hub.hubs[0].id.clone();
        assert!(app.hub.hubs[0].capabilities.git);
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().clone();
        assert_eq!(project.git.as_ref().map(|g| g.repo.as_str()), Some("research/gearbox"));
        assert!(project.abilities.link_git);
        let loose = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Loose project").unwrap().clone();
        assert!(loose.git.is_none() && loose.abilities.link_git);
        let status = json!({"path": "teams/example/fixture", "host": "cad", "repo": "research/gearbox", "branch": "main", "last_sync": 1766102400, "error": null,
            "outgoing": [], "incoming": [{"path": "arm.solidcraft", "change": "M", "author": "Bob Example", "time": 1766102400, "message": "Longer arm"}],
            "conflicts": [], "reviews": [], "can": {"sync": true, "pull": true, "resolve": true}, "push_as": "you"});
        let mut synced = status.clone();
        synced["incoming"] = json!([]);
        synced["sent"] = json!(["lid.solidcraft"]);
        synced["review"] = json!("work/member");
        let sent = answering(&mut app, vec![Ok(status), Ok(synced), Ok(json!({})), Err("Linking projects needs projects.manage".into())]);
        adapter.action(&mut app, view::Request::GitStatus { hub: hub.clone(), node: project.key.clone() });
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[0].1, "/git/status/teams/example/fixture?fetch=1");
        assert_eq!(app.hub.git.statuses[&project.key].incoming.len(), 1);
        app.hub.git.message = "Longer lid".into();
        adapter.action(&mut app, view::Request::GitSync { hub: hub.clone(), node: project.key.clone(), message: Some("Longer lid".into()) });
        assert_eq!(app.hub.git.busy.as_deref(), Some(project.key.as_str()));
        adapter.tick(&mut app, &ctx);
        assert!(app.hub.git.busy.is_none());
        assert_eq!(sent.borrow()[1].1, "/git/sync/teams/example/fixture");
        assert_eq!(sent.borrow()[1].2, Some(json!({"message": "Longer lid"})));
        assert!(app.hub.git.results[&project.key].contains("sent for review on work/member"), "{:?}", app.hub.git.results);
        adapter.action(&mut app, view::Request::GitUnlink { hub: hub.clone(), node: project.key.clone() });
        adapter.tick(&mut app, &ctx);
        assert!(sent.borrow().iter().any(|(m, e, _)| *m == "DELETE" && e == "/teams/example/projects/fixture/git"));
        assert!(app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().git.is_none());
        adapter
            .action(&mut app, view::Request::GitLink { hub, node: loose.key, host: Some("cad".into()), repo: "research/loose".into(), branch: None });
        adapter.tick(&mut app, &ctx);
        let link = sent.borrow().iter().find(|(m, _, _)| *m == "PUT").cloned().unwrap();
        assert_eq!(
            (link.1.as_str(), link.2),
            ("/teams/example/projects/loose/git", Some(json!({"repo": "research/loose", "host": "cad", "branch": null})))
        );
        assert!(app.hub.hubs[0].nodes.iter().find(|node| node.name == "Loose project").unwrap().git.is_none(), "a refused link changes nothing");
    }
    #[test]
    fn a_conflict_settles_and_compares_with_git_and_reviews_are_decided() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let (mut app, mut adapter, ctx) = fixture();
        let (hub, bracket) = bracket_with_versions(&mut app, &mut adapter, &ctx);
        let key = app.hub.hubs[0].nodes.iter().find(|node| node.key == bracket).unwrap().key.clone();
        // Settling needs the right to save the file.
        for binding in adapter.bindings.values_mut() {
            if let Some(entry) = binding.entry.as_mut().filter(|entry| entry.locator == bracket) {
                entry.can.edit = true;
            }
        }
        let sent =
            answering(&mut app, vec![Ok(json!({"copy": "teams/alpha/bracket (Git).solidcraft"})), Ok(json!({"state": "running", "job": "j1"}))]);
        adapter.action(&mut app, view::Request::GitResolve { hub: hub.clone(), node: key.clone(), choice: "both".into() });
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[0].1, format!("/git/resolve/{bracket}"));
        assert_eq!(sent.borrow()[0].2, Some(json!({"choice": "both"})));
        assert!(app.status.as_ref().is_some_and(|s| s.0.contains("bracket (Git).solidcraft")), "{:?}", app.status);
        adapter.action(&mut app, view::Request::Compare { hub: hub.clone(), node: key, from: "3".into(), to: "theirs".into() });
        let compare = sent.borrow().iter().find(|(_, e, _)| e.ends_with(":compare")).cloned().unwrap();
        assert_eq!(compare.2, Some(json!({"a": 3, "b": "theirs"})));
        adapter.action(&mut app, view::Request::CancelCompare { hub: hub.clone() });
        adapter.comparing = None;
        let sent = answering(&mut app, vec![Ok(json!({})), Ok(json!({"reviews": []}))]);
        adapter.action(
            &mut app,
            view::Request::GitReview {
                hub: hub.clone(),
                project: "teams/example/fixture".into(),
                branch: "work/ann".into(),
                decision: "send_back".into(),
                note: Some("Wall too thin".into()),
            },
        );
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[0].1, "/git/review/teams/example/fixture");
        assert_eq!(sent.borrow()[0].2, Some(json!({"branch": "work/ann", "action": "send_back", "note": "Wall too thin"})));
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[1].1, "/git/reviews");
        assert_eq!(app.hub.git.reviews.as_ref().map(Vec::len), Some(0));
        let sent = answering(&mut app, vec![]);
        adapter.action(
            &mut app,
            view::Request::GitReviewCompare { hub, file: "teams/example/fixture/arm.solidcraft".into(), branch: "work/ann".into() },
        );
        let compare = sent.borrow()[0].clone();
        assert_eq!(
            (compare.1.as_str(), compare.2),
            ("/versions/teams/example/fixture/arm.solidcraft:compare", Some(json!({"a": "main", "b": "review:work/ann"})))
        );
    }
    #[test]
    fn an_item_carries_its_git_state_and_when_its_reservation_ends() {
        let (mut app, mut adapter, ctx) = fixture();
        let mut reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reserved-reply.json")).unwrap();
        reply["reserved_by"]["expires"] = json!(1797300000);
        reply["git"] = json!({"repo": "research/gearbox", "host": "cad", "conflict": {"path": "bracket.solidcraft", "kind": "changed", "since": 1, "theirs": {"author": "Bob", "time": 2, "message": "Thicker"}}, "locked_by": "bob", "unsent": 2, "review": null});
        let bracket = reply["path"].as_str().unwrap().to_owned();
        // A listing row carries its id; the item reply only its path.
        reply["id"] = json!(bracket);
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        let step: Option<solidcraft_engine::schema::hub_git::Step> = serde_json::from_value(reply["step"].clone()).unwrap();
        listing(&mut app, &ctx, "one", json!([reply]));
        adapter.tick(&mut app, &ctx);
        let node = app.hub.hubs[0].nodes.iter().find(|node| node.key == bracket).unwrap();
        let git = node.git.as_ref().unwrap();
        assert_eq!((git.locked_by.as_deref(), git.unsent), (Some("bob"), 2));
        assert_eq!(git.conflict.as_ref().map(|c| c.kind.as_str()), Some("changed"));
        assert_eq!(node.reservation.as_ref().and_then(|r| r.expires), Some(view::Saved::Timestamp(1_797_300_000_000)));
        // The server's recorded reply carries the STEP beside the design as it was then.
        assert_eq!(node.step, step);
        if let Ok(text) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/teams/git/item-git-conflict-reply.json"))
        {
            let entry = provider::detail(serde_json::from_str(&text).unwrap()).unwrap();
            assert!(entry.kept.git.is_some_and(|git| git.conflict.is_some()));
        }
    }
    #[test]
    fn a_ready_step_beside_a_design_is_saved_where_the_person_picks() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let (mut app, mut adapter, ctx) = fixture();
        let mut reply: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/item-reply.json")).unwrap();
        let bracket = reply["path"].as_str().unwrap().to_owned();
        reply["id"] = json!(bracket);
        reply["step"] = json!({"path": "teams/example/fixture/Bracket.step", "state": "pending", "version": null, "error": null});
        let hub = app.hub.hubs[0].id.clone();
        let project = app.hub.hubs[0].nodes.iter().find(|node| node.name == "Fixture project").unwrap().id;
        adapter.browse(&mut app, &hub, Some(project));
        listing(&mut app, &ctx, "one", json!([reply.clone()]));
        adapter.tick(&mut app, &ctx);
        let node = app.hub.hubs[0].nodes.iter().find(|node| node.key == bracket).unwrap();
        assert_eq!(node.step.as_ref().map(|step| step.state.as_str()), Some("pending"));
        let save_to = if cfg!(windows) { "C:\\work\\Bracket.step" } else { "/work/Bracket.step" };
        // Not made yet: nothing is asked for.
        let sent = answering(&mut app, vec![]);
        adapter.action(&mut app, view::Request::StepDownload { hub: hub.clone(), node: bracket.clone(), path: save_to.into() });
        assert!(sent.borrow().is_empty());
        assert!(app.status.as_ref().is_some_and(|s| s.2), "{:?}", app.status);
        reply["step"]["state"] = json!("ready");
        adapter.browse(&mut app, &hub, Some(project));
        listing(&mut app, &ctx, "two", json!([reply]));
        adapter.tick(&mut app, &ctx);
        let sent = answering(&mut app, vec![Ok(json!({"saved": save_to}))]);
        adapter.action(&mut app, view::Request::StepDownload { hub, node: bracket, path: save_to.into() });
        adapter.tick(&mut app, &ctx);
        assert_eq!(sent.borrow()[0].0, "GET");
        assert_eq!(sent.borrow()[0].1, "/files/teams/example/fixture/Bracket.step");
        assert_eq!(sent.borrow()[0].2, Some(json!({"save_to": save_to})));
        assert!(app.status.as_ref().is_some_and(|s| !s.2 && s.0.contains(save_to)), "{:?}", app.status);
    }
    #[test]
    fn a_file_opened_to_edit_is_reserved_or_opens_read_only_and_is_released_when_closed() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let (mut app, _, ctx) = fixture();
        let source = app.teams.provider.sources[0].clone();
        let item: provider::Entry = serde_json::from_value(json!({"id":"teams/example/fixture/Bracket.sc","path":"teams/example/fixture/Bracket.sc","name":"Bracket.sc","kind":"file","can":{"view":true,"download":true,"edit":true}})).unwrap();
        // Someone else holds it: it opens read-only and says who.
        let held = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/teams/reserve-on-open-reply.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .filter(|reply| reply["opened"] == "read_only")
            .unwrap_or_else(|| json!({"path": "teams/example/fixture/Bracket.sc", "opened": "read_only", "reserve_on_open": true, "reserved_by": {"id": "ann", "name": "Ann", "mine": false, "since": 1, "expires": null}}));
        // Opening a file also tells the server it's recent: that call is answered first.
        let sent = answering(&mut app, vec![Ok(json!({})), Ok(held.clone())]);
        app.session.path = Some("/cache/Bracket.sc".into());
        super::super::bind_document(&mut app, source.clone(), item.clone());
        super::super::tick(&mut app, &ctx);
        assert!(
            sent.borrow().iter().any(|(m, e, _)| *m == "POST" && e == "/reservations/teams/example/fixture/Bracket.sc?open=true"),
            "{:?}",
            sent.borrow()
        );
        assert!(app.session.read_only);
        let name = held["reserved_by"]["name"].as_str().unwrap_or("Ann");
        assert!(app.status.as_ref().is_some_and(|s| s.0.contains(name)), "{:?}", app.status);
        assert!(app.teams.held_on_open.is_empty());
        // Free, on a team that reserves on open: it's reserved, then released when its tab closes.
        app.session.read_only = false;
        app.teams.bindings.clear();
        let sent = answering(
            &mut app,
            vec![
                Ok(json!({})),
                Ok(
                    json!({"path": "teams/example/fixture/Bracket.sc", "opened": "edit", "reserve_on_open": true, "reserved_by": {"id": "member", "mine": true, "since": 1, "expires": 1797300000}}),
                ),
            ],
        );
        super::super::bind_document(&mut app, source, item);
        super::super::tick(&mut app, &ctx);
        assert!(!app.session.read_only);
        assert!(app.teams.held_on_open.contains_key(&app.session.uid));
        app.teams.bindings.clear();
        super::super::tick(&mut app, &ctx);
        assert!(
            sent.borrow().iter().any(|(m, e, _)| *m == "DELETE" && e == "/reservations/teams/example/fixture/Bracket.sc?mine=true"),
            "{:?}",
            sent.borrow()
        );
        assert!(app.teams.held_on_open.is_empty());
    }
    #[test]
    fn the_open_file_knows_its_reservation_from_each_reservation_reply() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let (mut app, _, ctx) = fixture();
        let source = app.teams.provider.sources[0].clone();
        let path = "teams/example/fixture/Bracket.sc";
        let item: provider::Entry = serde_json::from_value(
            json!({"id": path, "path": path, "name": "Bracket.sc", "kind": "file", "can": {"view": true, "download": true, "edit": true}}),
        )
        .unwrap();
        let mine = json!({"path": path, "opened": "edit", "reserve_on_open": true, "reserved_by": {"id": "member", "mine": true, "since": 1, "expires": null}});
        // Reserved as it opens: the File menu offers to release it on save straight away.
        answering(&mut app, vec![Ok(json!({})), Ok(mine)]);
        app.session.path = Some("/cache/Bracket.sc".into());
        super::super::bind_document(&mut app, source.clone(), item);
        assert!(!super::super::holds_reservation(&app));
        super::super::tick(&mut app, &ctx);
        assert!(super::super::holds_reservation(&app));
        // Released with the save: it no longer does.
        answering(&mut app, vec![Ok(json!({"path": path, "reserved_by": null}))]);
        let uid = app.session.uid;
        app.teams.release_on_save.insert(uid);
        super::super::release_after_save(&mut app, uid);
        super::super::tick(&mut app, &ctx);
        assert!(!super::super::holds_reservation(&app));
        // A reply about another file, another account or not about reservations changes nothing.
        let taken = json!({"path": path, "reserved_by": {"id": "member", "mine": true, "since": 2}});
        let binding = app.teams.bindings.get_mut(&app.session.uid).unwrap();
        assert!(!super::super::take_reservation(binding, (&source.origin, "someone-else"), path, &Some(Default::default())));
        assert!(super::super::reservation_reply("/item/teams/example/fixture/Bracket.sc", &taken).is_none());
        let (other, holder) =
            super::super::reservation_reply("/reservations/x", &json!({"path": "teams/example/fixture/Lid.sc", "reserved_by": taken["reserved_by"]}))
                .unwrap();
        assert!(!super::super::take_reservation(binding, (&source.origin, &source.account.0), &other, &holder));
        assert!(!super::super::holds_reservation(&app));
    }
}
