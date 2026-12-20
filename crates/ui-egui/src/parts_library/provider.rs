//! Account-scoped, asynchronous library protocol. Hosts own I/O and credentials.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MAX_ITEMS: usize = 2_000;
pub const PAGE_SIZE: usize = 100;
pub const MAX_PICTURE_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LocationId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    Connected,
    Disconnected,
    SignedOut,
    Expired,
}
#[derive(Clone, Debug)]
pub struct Source {
    pub id: SourceId,
    pub account: AccountId,
    pub label: String,
    pub origin: String,
    pub location: LocationId,
    pub connection: Connection,
    pub unread: usize,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Capabilities {
    pub view: bool,
    pub download: bool,
    pub edit: bool,
    pub comment: bool,
    pub list: bool,
    pub save: bool,
    pub create_folder: bool,
    #[serde(rename = "move")]
    pub moving: bool,
    pub delete: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Location {
    #[serde(rename = "location")]
    pub id: LocationId,
    pub name: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub id: ItemId,
    pub name: String,
    pub kind: String,
    #[serde(rename = "path")]
    pub locator: String,
    pub modified: Option<u64>,
    pub modified_by: Option<String>,
    pub owner: Option<String>,
    pub size: Option<u64>,
    pub count: Option<usize>,
    pub etag: Option<String>,
    #[serde(default = "thumbnail_possible")]
    pub thumbnail: bool,
    #[serde(default)]
    pub can: Capabilities,
    /// Who has it open and the designs it's linked with (empty where the server doesn't say).
    #[serde(flatten, default)]
    pub links: Links,
    /// Its saved versions and reservation (empty where the server doesn't keep them).
    #[serde(flatten, default)]
    pub kept: Kept,
    /// The saved version this entry stands for, when it isn't the current file: it opens
    /// read-only. Never on the wire from the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}
/// An item's versions and reservation as the server reports them (`GET /item`, listing rows).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Kept {
    /// Who has it reserved; `None`: nobody (or a reservation that lapsed).
    #[serde(default)]
    pub reserved_by: Option<Holder>,
    /// Newest first (`GET /item` only).
    #[serde(default)]
    pub versions: Vec<KeptVersion>,
    #[serde(default)]
    pub version_can: VersionCan,
    /// Where it stands with the Git repository its project is kept in.
    #[serde(default)]
    pub git: Option<crate::hub::git::ItemGit>,
    /// The STEP the server keeps beside a design.
    #[serde(default)]
    pub step: Option<solidcraft_engine::schema::hub_git::Step>,
}
/// Who holds a reservation: no id or name when the caller may not see them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Holder {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub mine: bool,
    /// When the server ends it (seconds since 1970), if it does.
    #[serde(default)]
    pub expires: Option<u64>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct KeptVersion {
    pub version: u64,
    #[serde(default)]
    pub time: u64,
    #[serde(default)]
    pub by: Option<Author>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub restored_from: Option<u64>,
    #[serde(default)]
    pub current: bool,
}
/// Who saved a version: no id or name when the caller may not see them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Author {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}
/// What the caller may do with an item's versions and reservation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VersionCan {
    pub list: bool,
    pub open: bool,
    pub restore: bool,
    pub reserve: bool,
    pub release: bool,
    #[serde(rename = "break")]
    pub break_reservation: bool,
}
/// Who else has an item open, as far as the caller may see them, and how many more there are.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Links {
    #[serde(default)]
    pub opened_by: Vec<Opener>,
    #[serde(default)]
    pub opened_by_hidden: usize,
    /// The designs that insert it, and the files it inserts (`GET /item` only), each with how many
    /// more the caller can't see.
    #[serde(default)]
    pub used_in: Vec<Entry>,
    #[serde(default)]
    pub used_in_hidden: usize,
    #[serde(default)]
    pub uses: Vec<Entry>,
    #[serde(default)]
    pub uses_hidden: usize,
}
/// Someone who has a file open on the server, since when (seconds since 1970).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Opener {
    pub id: String,
    pub name: Option<String>,
    pub since: u64,
}
fn thumbnail_possible() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Listing {
    pub location: Location,
    pub ancestors: Vec<Location>,
    #[serde(default)]
    pub can: Capabilities,
    pub entries: Vec<Entry>,
    pub next_cursor: Option<String>,
    #[serde(rename = "revision")]
    pub listing_revision: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub request: u64,
    pub source: SourceId,
    pub account: AccountId,
    pub generation: u64,
}
#[derive(Clone, Debug)]
pub enum Intent {
    List {
        location: LocationId,
        cursor: Option<String>,
        filter: String,
        sort: String,
        descending: bool,
    },
    Thumbnail {
        item: ItemId,
        locator: String,
        revision: Option<String>,
    },
    Describe {
        item: ItemId,
        locator: String,
    },
    Open {
        item: Entry,
        target_document: u64,
    },
    /// Download saved design bytes for a portable provider-managed linked component.
    Insert {
        item: Entry,
        target_document: u64,
        at: [f64; 3],
    },
    Connect,
    SignOut,
}
#[derive(Clone, Debug)]
pub struct Request {
    pub ticket: Ticket,
    pub intent: Intent,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    AccountChanged,
    Unavailable,
    Disconnected,
    Expired,
    CursorExpired,
    InvalidResponse,
    Other(String),
}
#[derive(Clone, Debug)]
pub enum Payload {
    Listing(Listing),
    Picture {
        item: ItemId,
        bytes: Option<Vec<u8>>,
    },
    Detail(Entry),
    ReadyToInsert {
        item: Entry,
        design_data: String,
        target_document: u64,
        at: [f64; 3],
    },
    /// Host-owned engine path, never a URL or permanent remote identity.
    Opened {
        item: Entry,
        path: String,
        target_document: u64,
    },
}
#[derive(Clone, Debug)]
pub struct Response {
    pub ticket: Ticket,
    pub result: Result<Payload, Failure>,
}

#[derive(Clone, Debug, Default)]
struct Navigation {
    location: Option<LocationId>,
    filter: String,
}

#[derive(Default)]
pub struct Controller {
    pub sources: Vec<Source>,
    pub active: Option<SourceId>,
    pub listing: Option<Listing>,
    pub location: Option<LocationId>,
    pub detail: Option<Entry>,
    pub error: Option<Failure>,
    pub loading: bool,
    pub filter: String,
    generation: u64,
    serial: u64,
    pending: HashMap<u64, Intent>,
    requests: Vec<Request>,
    navigation: HashMap<(SourceId, AccountId), Navigation>,
    pictures: HashSet<ItemId>,
}
impl Controller {
    pub fn source(&self) -> Option<&Source> {
        self.sources.iter().find(|s| Some(&s.id) == self.active.as_ref())
    }
    pub fn select_source(&mut self, id: Option<SourceId>) {
        if id.as_ref().is_some_and(|id| !self.sources.iter().any(|source| &source.id == id)) {
            return;
        }
        if let Some(key) = self.source().map(|s| (s.id.clone(), s.account.clone())) {
            self.navigation.insert(key, Navigation { location: self.location.clone(), filter: self.filter.clone() });
        }
        self.invalidate();
        self.active = id;
        self.location = None;
        let nav = self.source().and_then(|s| self.navigation.get(&(s.id.clone(), s.account.clone()))).cloned().unwrap_or_default();
        self.filter = nav.filter;
        if let Some(location) = nav.location.or_else(|| self.source().map(|s| s.location.clone())) {
            self.browse(location);
        }
    }
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.requests.clear();
        self.listing = None;
        self.detail = None;
        self.error = None;
        self.loading = false;
        self.pictures.clear();
    }
    pub fn browse(&mut self, location: LocationId) {
        self.list(location, None, "name".into(), false);
    }
    pub fn list(&mut self, location: LocationId, cursor: Option<String>, sort: String, descending: bool) {
        if cursor.is_none() {
            let retained = self.listing.take().filter(|listing| {
                listing.location.id == location
                    && self.source().is_some_and(|source| matches!(source.connection, Connection::Connected | Connection::Disconnected))
            });
            self.invalidate();
            self.listing = retained;
        } else if self.pending.values().any(|request| matches!(request, Intent::List { .. }))
            || self.listing.as_ref().is_some_and(|listing| listing.entries.len() >= MAX_ITEMS)
        {
            return;
        }
        if self.source().is_none_or(|s| matches!(s.connection, Connection::SignedOut | Connection::Expired)) {
            self.loading = false;
            return;
        }
        self.loading = true;
        self.location = Some(location.clone());
        self.queue(Intent::List { location, cursor, filter: self.filter.clone(), sort, descending });
    }
    pub fn clear_detail(&mut self) {
        self.detail = None;
        self.pending.retain(|_, intent| !matches!(intent, Intent::Describe { .. }));
        self.requests.retain(|request| !matches!(request.intent, Intent::Describe { .. }));
    }
    pub fn queue(&mut self, intent: Intent) {
        if matches!(intent, Intent::Describe { .. }) {
            self.clear_detail();
        }
        if matches!(intent, Intent::Open { .. }) && self.pending.values().any(|request| matches!(request, Intent::Open { .. })) {
            return;
        }
        let Some(source) = self.source() else { return };
        if matches!(source.connection, Connection::SignedOut | Connection::Expired)
            || (source.connection == Connection::Disconnected && !matches!(intent, Intent::List { .. } | Intent::Connect | Intent::SignOut))
        {
            return;
        }
        let (source, account) = (source.id.clone(), source.account.clone());
        if self.pending.len() >= PAGE_SIZE {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        let ticket = Ticket { request: self.serial, source, account, generation: self.generation };
        self.pending.insert(ticket.request, intent.clone());
        self.requests.push(Request { ticket, intent });
    }
    pub fn thumbnail(&mut self, entry: &Entry) {
        if self.pictures.len() >= 128 {
            self.pictures.clear();
        }
        if entry.kind != "folder" && entry.can.view && entry.thumbnail && self.pictures.insert(entry.id.clone()) {
            self.queue(Intent::Thumbnail { item: entry.id.clone(), locator: entry.locator.clone(), revision: entry.etag.clone() });
        }
    }
    pub fn idle(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn drain(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }
    pub fn is_current(&self, ticket: &Ticket) -> bool {
        self.source().is_some_and(|s| ticket.source == s.id && ticket.account == s.account && ticket.generation == self.generation)
            && self.pending.contains_key(&ticket.request)
    }
    pub fn accept(&mut self, response: Response) -> Option<Payload> {
        let source = self.source()?;
        if response.ticket.source != source.id || response.ticket.account != source.account || response.ticket.generation != self.generation {
            return None;
        }
        let intent = self.pending.remove(&response.ticket.request)?;
        let paging = matches!(&intent, Intent::List { cursor: Some(_), .. });
        if matches!(intent, Intent::List { .. }) {
            self.loading = false;
        }
        let payload = match response.result {
            Ok(payload) => payload,
            Err(error) => {
                if matches!(error, Failure::Expired) {
                    let account = self.source().map(|source| (source.origin.clone(), source.account.clone()));
                    self.invalidate();
                    self.location = None;
                    if let Some((origin, account)) = account {
                        let ids: HashSet<_> =
                            self.sources.iter().filter(|s| s.origin == origin && s.account == account).map(|s| s.id.clone()).collect();
                        self.navigation.retain(|(id, _), _| !ids.contains(id));
                        for source in self.sources.iter_mut().filter(|s| s.origin == origin && s.account == account) {
                            source.connection = Connection::Expired;
                        }
                    }
                }
                if matches!(error, Failure::Disconnected)
                    && let Some((origin, account)) = self.source().map(|source| (source.origin.clone(), source.account.clone()))
                {
                    for source in self.sources.iter_mut().filter(|source| source.origin == origin && source.account == account) {
                        source.connection = Connection::Disconnected;
                    }
                }
                if matches!((&intent, &error), (Intent::List { .. }, Failure::Unavailable)) {
                    self.invalidate();
                }
                self.error = Some(error);
                return None;
            }
        };
        let matches_request = match (&intent, &payload) {
            (Intent::List { location, .. }, Payload::Listing(listing)) => *location == listing.location.id,
            (Intent::Describe { item, .. }, Payload::Detail(detail)) => *item == detail.id,
            (Intent::Thumbnail { item, .. }, Payload::Picture { item: returned, .. }) => item == returned,
            (
                Intent::Insert { item, target_document, at },
                Payload::ReadyToInsert { item: returned, target_document: target, at: returned_at, .. },
            ) => item.id == returned.id && target_document == target && at == returned_at,
            (Intent::Open { item, target_document }, Payload::Opened { item: returned, target_document: target, .. }) => {
                item.id == returned.id && target_document == target
            }
            _ => false,
        };
        if !matches_request {
            self.error = Some(Failure::InvalidResponse);
            return None;
        }
        match &payload {
            Payload::Listing(listing) => {
                if listing.entries.len() > 200 || listing.ancestors.len() > 128 {
                    self.error = Some(Failure::InvalidResponse);
                    return None;
                }
                let mut listing = listing.clone();
                if paging {
                    let previous = self.listing.as_mut()?;
                    if previous.location.id != listing.location.id || previous.listing_revision != listing.listing_revision {
                        self.error = Some(Failure::CursorExpired);
                        return None;
                    }
                    let mut ids: HashSet<ItemId> = previous.entries.iter().map(|e| e.id.clone()).collect();
                    previous.entries.extend(
                        listing.entries.into_iter().filter(|e| ids.insert(e.id.clone())).take(MAX_ITEMS.saturating_sub(previous.entries.len())),
                    );
                    previous.next_cursor = if previous.entries.len() < MAX_ITEMS { listing.next_cursor } else { None };
                } else {
                    let mut ids = HashSet::new();
                    listing.entries.retain(|e| ids.insert(e.id.clone()));
                    self.listing = Some(listing);
                }
                self.error = None;
                if let Some((origin, account)) = self.source().map(|source| (source.origin.clone(), source.account.clone())) {
                    for source in self.sources.iter_mut().filter(|source| source.origin == origin && source.account == account) {
                        source.connection = Connection::Connected;
                    }
                }
            }
            Payload::Detail(entry) => {
                let mut detail = entry.clone();
                if let Some(listed) = self.listing.as_ref().and_then(|l| l.entries.iter().find(|e| e.id == detail.id)) {
                    detail.size = detail.size.or(listed.size);
                    detail.modified = detail.modified.or(listed.modified);
                    detail.etag = detail.etag.or(listed.etag.clone());
                    detail.modified_by = detail.modified_by.or(listed.modified_by.clone());
                    detail.owner = detail.owner.or(listed.owner.clone());
                }
                self.detail = Some(detail);
            }
            Payload::Picture { bytes: Some(bytes), .. } if bytes.len() > MAX_PICTURE_BYTES => {
                return None;
            }
            _ => {}
        }
        Some(payload)
    }
    pub fn disconnect(&mut self, id: &SourceId) {
        if self.active.as_ref() == Some(id) {
            self.invalidate();
            self.filter.clear();
            self.location = None;
        }
        self.navigation.retain(|(source, _), _| source != id);
        if let Some(source) = self.sources.iter_mut().find(|s| &s.id == id) {
            source.connection = Connection::SignedOut;
            source.unread = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn controller() -> Controller {
        let mut c = Controller::default();
        c.sources.push(Source {
            id: SourceId("server".into()),
            account: AccountId("person".into()),
            label: "Example Team".into(),
            origin: "https://cad.example".into(),
            location: LocationId("teams".into()),
            connection: Connection::Connected,
            unread: 0,
        });
        c.select_source(Some(SourceId("server".into())));
        c
    }
    #[test]
    fn source_switch_rejects_old_and_duplicate_results() {
        let mut c = controller();
        let ticket = c.drain().remove(0).ticket;
        c.select_source(None);
        assert!(c.accept(Response { ticket, result: Err(Failure::Disconnected) }).is_none());
        assert!(c.error.is_none());
    }
    #[test]
    fn sign_out_drops_private_navigation_and_pending_work() {
        let mut c = controller();
        c.filter = "private".into();
        c.disconnect(&SourceId("server".into()));
        assert!(c.drain().is_empty());
        assert!(c.listing.is_none());
        assert!(c.navigation.is_empty());
    }
}

#[derive(Deserialize)]
pub struct Sources {
    pub account: Account,
    pub sources: Vec<SourceLocation>,
    pub unread: usize,
}
#[derive(Deserialize)]
pub struct Account {
    pub id: String,
    pub name: Option<String>,
}
#[derive(Deserialize)]
pub struct SourceLocation {
    pub location: LocationId,
    pub kind: String,
    pub name: Option<String>,
    /// A grant's access: `read` or `write`.
    #[serde(default)]
    pub can: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectLocation>,
}
#[derive(Deserialize)]
pub struct ProjectLocation {
    pub location: LocationId,
    pub name: Option<String>,
    /// The repository it's kept in, if it's linked to one.
    #[serde(default)]
    pub git: Option<crate::hub::git::ItemGit>,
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
pub fn path(value: &str) -> String {
    value.split('/').map(encode).collect::<Vec<_>>().join("/")
}
pub fn endpoint(intent: &Intent) -> Option<String> {
    match intent {
        Intent::List { location, cursor, filter, sort, descending } => Some(format!(
            "/library?location={}&limit={PAGE_SIZE}&sort={}&order={}&filter={}{}",
            encode(&location.0),
            encode(sort),
            if *descending { "desc" } else { "asc" },
            encode(filter),
            cursor.as_ref().map(|c| format!("&cursor={}", encode(c))).unwrap_or_default()
        )),
        Intent::Thumbnail { locator, .. } => Some(format!("/thumbnail/{}", path(locator))),
        Intent::Describe { locator, .. } => Some(format!("/item/{}", path(locator))),
        _ => None,
    }
}

/// Per-tab identity is separate from the provider's current source and folder.
#[derive(Clone, Debug)]
pub struct DocumentBinding {
    pub origin: String,
    pub account: AccountId,
    pub source: SourceId,
    pub item: Entry,
    pub engine_path: String,
}
impl DocumentBinding {
    pub fn matches_path(&self, path: Option<&str>) -> bool {
        path == Some(self.engine_path.as_str()) || (!self.item.can.download && self.engine_path.is_empty() && path.is_none())
    }
}

#[cfg(test)]
mod acceptance_tests {
    use super::*;
    use serde_json::json;
    fn controller() -> Controller {
        let mut c = Controller::default();
        c.sources.push(Source {
            id: SourceId("example".into()),
            account: AccountId("one".into()),
            origin: "https://cad.example.com".into(),
            label: "Example".into(),
            location: LocationId("shared".into()),
            connection: Connection::Connected,
            unread: 0,
        });
        c.select_source(Some(SourceId("example".into())));
        c
    }
    fn listing(ids: &[&str], revision: &str) -> Listing {
        serde_json::from_value(json!({"location":{"location":"shared","name":"Shared with me"},"ancestors":[],"entries":ids.iter().map(|id| json!({"id":id,"path":id,"name":id,"kind":"file","can":{"view":true}})).collect::<Vec<_>>(),"revision":revision,"next_cursor":"next"})).unwrap()
    }
    #[test]
    fn a_disconnected_refresh_keeps_only_the_current_scopes_stale_listing() {
        let mut c = controller();
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Ok(Payload::Listing(listing(&["one"], "1"))) });
        let item = c.listing.as_ref().unwrap().entries[0].clone();
        c.list(LocationId("shared".into()), None, "name".into(), false);
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Err(Failure::Disconnected) });
        assert_eq!(c.listing.as_ref().unwrap().entries.len(), 1);
        c.queue(Intent::Open { item, target_document: 1 });
        assert!(c.drain().is_empty());
        c.list(LocationId("recent".into()), None, "name".into(), false);
        assert!(c.listing.is_none());
    }
    #[test]
    fn account_switch_rejects_an_old_response_even_for_the_same_source_id() {
        let mut c = controller();
        let ticket = c.drain().remove(0).ticket;
        c.sources[0].account = AccountId("two".into());
        assert!(c.accept(Response { ticket, result: Ok(Payload::Listing(listing(&["hidden"], "1"))) }).is_none());
        assert!(c.listing.is_none());
    }
    #[test]
    fn pages_deduplicate_ids_and_refuse_a_changed_snapshot() {
        let mut c = controller();
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket: ticket.clone(), result: Ok(Payload::Listing(listing(&["one", "two"], "1"))) });
        assert!(c.accept(Response { ticket, result: Err(Failure::Disconnected) }).is_none(), "a response is accepted once");
        c.list(LocationId("shared".into()), Some("next".into()), "name".into(), false);
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Ok(Payload::Listing(listing(&["two", "three"], "1"))) });
        assert_eq!(c.listing.as_ref().unwrap().entries.len(), 3);
        c.list(LocationId("shared".into()), Some("next".into()), "name".into(), false);
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Ok(Payload::Listing(listing(&["four"], "2"))) });
        assert!(matches!(c.error, Some(Failure::CursorExpired)));
        assert_eq!(c.listing.as_ref().unwrap().entries.len(), 3);
    }
    #[test]
    fn a_direct_share_needs_no_parent_or_invented_metadata() {
        let listing = listing(&["one"], "1");
        assert!(listing.ancestors.is_empty());
        let item = &listing.entries[0];
        assert!(item.size.is_none() && item.modified.is_none() && item.modified_by.is_none());
    }
    #[test]
    fn an_absent_thumbnail_is_not_repeatedly_requested() {
        let mut c = controller();
        c.drain();
        let mut item = listing(&["one"], "1").entries.remove(0);
        item.thumbnail = true;
        c.thumbnail(&item);
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Ok(Payload::Picture { item: item.id.clone(), bytes: None }) });
        c.thumbnail(&item);
        assert!(c.drain().is_empty());
    }
}

#[cfg(test)]
mod nullable_metadata_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn nullable_names_are_supported_in_locations_and_accounts() {
        let sources: Sources = serde_json::from_value(json!({"account":{"id":"example","name":null},"sources":[],"unread":0})).unwrap();
        assert!(sources.account.name.is_none());
        let location: Location = serde_json::from_value(json!({"location":"recent","name":null})).unwrap();
        assert!(location.name.is_none());
    }
    #[test]
    fn a_missing_item_does_not_expire_its_source() {
        let mut c = Controller::default();
        c.sources.push(Source {
            id: SourceId("example".into()),
            account: AccountId("person".into()),
            label: "Example".into(),
            origin: "https://cad.example.com".into(),
            location: LocationId("shared".into()),
            connection: Connection::Connected,
            unread: 0,
        });
        c.select_source(Some(SourceId("example".into())));
        c.drain();
        c.queue(Intent::Describe { item: ItemId("removed".into()), locator: "removed".into() });
        let ticket = c.drain().remove(0).ticket;
        c.accept(Response { ticket, result: Err(Failure::Unavailable) });
        assert_eq!(c.source().unwrap().connection, Connection::Connected);
    }
}

/// The phase-3a server declares path identity; older `/item` replies omit the duplicate id.
pub fn detail(mut value: serde_json::Value) -> Result<Entry, Failure> {
    let locator = value.get("path").and_then(serde_json::Value::as_str).ok_or(Failure::InvalidResponse)?.to_owned();
    let object = value.as_object_mut().ok_or(Failure::InvalidResponse)?;
    // An item's name is its path's last part; a server that doesn't send one still has it.
    let name = locator.rsplit('/').next().unwrap_or(&locator).to_owned();
    object.entry("name").or_insert(serde_json::Value::String(name));
    object.entry("id").or_insert(serde_json::Value::String(locator));
    serde_json::from_value(value).map_err(|_| Failure::InvalidResponse)
}

#[cfg(test)]
mod ordering_tests {
    use super::*;
    #[test]
    fn new_queries_and_selections_cancel_the_previous_slot_before_it_answers() {
        let mut controller = Controller::default();
        controller.sources.push(Source {
            id: SourceId("example".into()),
            account: AccountId("person".into()),
            label: "Example".into(),
            origin: "https://cad.example.com".into(),
            location: LocationId("shared".into()),
            connection: Connection::Connected,
            unread: 0,
        });
        controller.select_source(Some(SourceId("example".into())));
        let old_list = controller.drain().remove(0).ticket;
        controller.list(LocationId("shared".into()), None, "modified".into(), true);
        let new_list = controller.drain().remove(0).ticket;
        assert!(!controller.is_current(&old_list));
        assert!(controller.is_current(&new_list));
        controller.queue(Intent::Describe { item: ItemId("first".into()), locator: "first".into() });
        let first = controller.drain().remove(0).ticket;
        controller.queue(Intent::Describe { item: ItemId("second".into()), locator: "second".into() });
        let second = controller.drain().remove(0).ticket;
        assert!(!controller.is_current(&first));
        assert!(controller.is_current(&second));
        controller.clear_detail();
        assert!(!controller.is_current(&second));
    }
}
