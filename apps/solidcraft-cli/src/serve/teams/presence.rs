//! Who has a file open, and which designs insert which (docs/teams-api.md, "Presence and where
//! used"). Presence lives in memory only: an app says it opened or closed a file and repeats the
//! open every 30 seconds, so a crashed app drops off on its own. Nothing here locks a file;
//! reservations will build on it. Every answer is narrowed by the resolver to what the caller may
//! see, and the rest is only counted.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::super::files::gone;
use super::super::http::HttpError;
use super::directory::{Directory, Level};
use super::{Caller, Env, Teams, broken, need, now};

/// Seconds without a heartbeat before someone no longer has a file open.
pub const STALE_S: u64 = 90;
/// Files with someone in them, and people per file, the server keeps track of.
const MAX_FILES: usize = 100_000;
const MAX_PEOPLE: usize = 256;
/// The designs the where-used index reads, and the largest one it reads.
const MAX_DESIGNS: usize = 200_000;
const MAX_DESIGN_BYTES: u64 = 64 << 20;
/// Folders deep the index walks.
const MAX_DEPTH: usize = 32;

#[derive(Default)]
pub struct Presence {
    /// Path → person → (opened since, last heard from), seconds since 1970.
    open: Mutex<BTreeMap<String, BTreeMap<String, (u64, u64)>>>,
    /// Old versions open read-only: (path, version) → person → last heard from. Retention keeps them.
    versions: Mutex<BTreeMap<(String, u64), BTreeMap<String, u64>>>,
    /// Design → the team files it inserts → the revisions its references name; `None` until it's
    /// needed or after a file changed. With it, whether every design could be read.
    uses: Mutex<Option<(Index, bool)>>,
}

/// Design → team file → the revisions (file ETags) its insert references were made from.
type Index = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

impl Presence {
    /// Someone opened `rel` (or is still in it), or closed it.
    fn mark(&self, rel: &str, user: &str, open: bool, t: u64, version: Option<u64>) -> Result<(), HttpError> {
        if let Some(n) = version {
            let mut all = self.versions.lock().map_err(|_| broken())?;
            all.retain(|_, people| {
                people.retain(|_, seen| t.saturating_sub(*seen) <= STALE_S);
                !people.is_empty()
            });
            let key = (rel.to_string(), n);
            if open && (all.contains_key(&key) || all.len() < MAX_FILES) {
                let people = all.entry(key).or_default();
                if people.contains_key(user) || people.len() < MAX_PEOPLE {
                    people.insert(user.to_string(), t);
                }
            } else if let Some(people) = all.get_mut(&key) {
                people.remove(user);
            }
        }
        let mut all = self.open.lock().map_err(|_| broken())?;
        all.retain(|_, people| {
            people.retain(|_, (_, seen)| t.saturating_sub(*seen) <= STALE_S);
            !people.is_empty()
        });
        if !open {
            if let Some(people) = all.get_mut(rel) {
                people.remove(user);
                if people.is_empty() {
                    all.remove(rel);
                }
            }
            return Ok(());
        }
        if !all.contains_key(rel) && all.len() >= MAX_FILES {
            return Err(HttpError::new(507, "this server keeps track of no more open files"));
        }
        let people = all.entry(rel.to_string()).or_default();
        if !people.contains_key(user) && people.len() >= MAX_PEOPLE {
            return Err(HttpError::new(507, "too many people have this file open"));
        }
        let since = people.get(user).map_or(t, |(since, _)| *since);
        people.insert(user.to_string(), (since, t));
        Ok(())
    }

    /// Who has `rel` open now, longest first: `(person, since)`.
    fn on(&self, rel: &str, t: u64) -> Vec<(String, u64)> {
        let all = self.open.lock().map(|all| all.get(rel).cloned().unwrap_or_default()).unwrap_or_default();
        let mut people: Vec<(String, u64)> =
            all.into_iter().filter(|(_, (_, seen))| t.saturating_sub(*seen) <= STALE_S).map(|(u, (since, _))| (u, since)).collect();
        people.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        people
    }

    /// The old versions of `rel` someone has open now.
    pub fn versions_open(&self, rel: &str, t: u64) -> BTreeSet<u64> {
        let Ok(all) = self.versions.lock() else { return BTreeSet::new() };
        all.range((rel.to_string(), 0)..=(rel.to_string(), u64::MAX))
            .filter(|(_, people)| people.values().any(|seen| t.saturating_sub(*seen) <= STALE_S))
            .map(|((_, n), _)| *n)
            .collect()
    }

    /// The revisions of `rel` that insert references under `root` were made from. An error when a
    /// design couldn't be read: it may be the one that still needs a version, so none is let go.
    pub fn pinned(&self, root: &Path, rel: &str) -> Result<BTreeSet<String>, HttpError> {
        let (index, whole) = self.read(root)?;
        if !whole {
            return Err(HttpError::new(500, "not every design could be read, so no version was let go"));
        }
        Ok(index.values().filter_map(|items| items.get(rel)).flatten().cloned().collect())
    }

    /// A file changed: the where-used index is read again the next time it's asked for.
    pub fn files_changed(&self) {
        if let Ok(mut uses) = self.uses.lock() {
            *uses = None;
        }
    }

    fn index(&self, root: &Path) -> Result<Index, HttpError> {
        Ok(self.read(root)?.0)
    }

    /// The index, read from the designs under `root` when it isn't current, and whether it is whole.
    fn read(&self, root: &Path) -> Result<(Index, bool), HttpError> {
        let mut uses = self.uses.lock().map_err(|_| broken())?;
        if uses.is_none() {
            let (index, whole) = read_index(root);
            if !whole {
                solidcraft_engine::note!("solidcraft serve: some designs couldn't be read, so old versions are kept until they can be");
            }
            *uses = Some((index, whole));
        }
        Ok(uses.clone().unwrap_or_default())
    }
}

/// The team files each design under `root` inserts, from the reference each linked component
/// keeps (`component.insert_design`'s `reference`, backend `solidcraft-server`), and whether all of
/// them could be read. A design deleted meanwhile, or one that is no design inside, needs nothing.
// shortcut: reads every design again after any change, fine for a team's server; keep the index
// up to date per saved file when servers hold tens of thousands of designs.
fn read_index(root: &Path) -> (Index, bool) {
    let mut out = BTreeMap::new();
    let mut whole = true;
    let mut folders = vec![(root.to_path_buf(), 0usize)];
    let mut read = 0usize;
    while let Some((folder, depth)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) => {
                whole &= gone(&e);
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                whole = false;
                break;
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(e) => {
                    whole &= gone(&e);
                    continue;
                }
            };
            let path = entry.path();
            if kind.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    if depth < MAX_DEPTH { folders.push((path, depth + 1)) } else { whole = false }
                }
                continue;
            }
            if !kind.is_file() || !solidcraft_engine::io::is_design_path(&path.to_string_lossy()) {
                continue;
            }
            if read >= MAX_DESIGNS {
                return (out, false);
            }
            read += 1;
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let Some(items) = references(&path) else {
                whole = false;
                continue;
            };
            if !items.is_empty() {
                out.insert(rel, items);
            }
        }
    }
    (out, whole)
}

/// The team files the design at `path` inserts, with the revisions each reference names; `None`
/// when it couldn't be read (or is larger than this reads).
fn references(path: &Path) -> Option<BTreeMap<String, BTreeSet<String>>> {
    let bytes = match std::fs::metadata(path).and_then(|m| if m.len() <= MAX_DESIGN_BYTES { std::fs::read(path).map(Some) } else { Ok(None) }) {
        Ok(bytes) => bytes?,
        Err(e) => return gone(&e).then(BTreeMap::new),
    };
    let Ok(doc) = solidcraft_engine::io::read_design(&bytes) else { return Some(BTreeMap::new()) };
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in doc.links.values().filter_map(|link| link.reference.as_ref()).filter(|r| r.backend == "solidcraft-server") {
        let item = r.item.trim_matches('/');
        if !item.is_empty() {
            out.entry(item.to_string()).or_default().extend(r.revision.clone());
        }
    }
    Some(out)
}

impl Teams {
    /// Whether the caller may see the file or design at `rel`, by the resolver: at least View there,
    /// or an admin.
    pub(super) fn resolved_sees(&self, d: &Directory, c: &Caller, rel: &str, t: u64) -> bool {
        if self.is_admin(d, c) {
            return true;
        }
        let a = d.access(rel, &c.id, &c.groups, t);
        a.admin || a.level >= Level::View
    }

    /// Whether the caller may see person `u` by name where `rel` is open: themself, an admin, or
    /// both of them resolve to at least View at the folder of the team `rel` is in (so a guest on
    /// one project, or someone with only a share, is counted rather than named, and doesn't see
    /// names either).
    pub(super) fn sees_person(&self, d: &Directory, c: &Caller, u: &str, rel: &str, t: u64) -> bool {
        if u == c.id || self.is_admin(d, c) {
            return true;
        }
        let Some(tid) = Directory::team_of(rel) else { return false };
        let root = format!("teams/{tid}");
        let groups = d.groups_of(u);
        d.access(&root, &c.id, &c.groups, t).level >= Level::View && d.access(&root, u, &groups, t).level >= Level::View
    }

    /// The others who have `rel` open, as the caller may see them, and how many more there are.
    pub(super) fn opened_by(&self, c: &Caller, rel: &str) -> (Value, usize) {
        let t = now();
        let Ok(d) = self.dir.lock() else { return (json!([]), 0) };
        let mut shown = Vec::new();
        let mut hidden = 0;
        for (u, since) in self.presence.on(rel, t) {
            if u == c.id {
                continue;
            }
            if self.sees_person(&d, c, &u, rel, t) {
                let name = d.users.get(&u).and_then(|x| x.name.clone());
                shown.push(json!({"id": u, "name": name, "since": since}));
            } else {
                hidden += 1;
            }
        }
        (json!(shown), hidden)
    }

    /// `POST /presence {path, open}`: the caller opened `path` (or is still in it), or closed it.
    /// Answers who else has it open, as `GET /item` does.
    pub(super) fn presence_mark(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = need(args, "path")?.trim_matches('/').to_string();
        let open = args.get("open").and_then(Value::as_bool).ok_or_else(|| super::bad("`open` is true or false"))?;
        // An old version open read-only: retention keeps it while it's open.
        let version = match args.get("version") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_u64().ok_or_else(|| super::bad("`version` is a version number"))?),
        };
        let gone = || HttpError::new(404, format!("{rel}: no such file"));
        let visible = self.dir.lock().map_err(|_| broken())?;
        if !self.resolved_sees(&visible, c, &rel, now()) || !env.root.join(&rel).is_file() {
            return Err(gone());
        }
        drop(visible);
        env.store.resolve(&c.reach.list_scope(env.root, &c.scope), &rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
        self.presence.mark(&rel, &c.id, open, now(), version)?;
        let (people, hidden) = self.opened_by(c, &rel);
        Ok(json!({"path": rel, "opened_by": people, "opened_by_hidden": hidden}))
    }

    /// What `GET /item` adds for a file: who has it open, the designs that insert it and the files
    /// it inserts, each narrowed to what the caller sees, with the rest counted.
    pub(super) fn where_used(&self, env: &Env, c: &Caller, rel: &str) -> Result<Value, HttpError> {
        let index = self.presence.index(env.root)?;
        let t = now();
        let shown = |paths: Vec<&String>| {
            let paths: Vec<&String> = paths.into_iter().filter(|p| env.root.join(p).is_file()).collect();
            let (seen, hidden): (Vec<&String>, Vec<&String>) = match self.dir.lock() {
                Ok(d) => paths.into_iter().partition(|p| self.resolved_sees(&d, c, p, t)),
                Err(_) => (Vec::new(), paths),
            };
            let rows: Vec<Value> = seen
                .into_iter()
                .filter_map(|p| self.item(env, c, p).ok().map(|item| (p, item)))
                .map(|(p, item)| {
                    let mut r = super::library::row(env, p).unwrap_or_else(|| json!({"id": p, "path": p, "kind": "file"}));
                    r["owner"] = item["owner"].clone();
                    r["can"] = item["can"].clone();
                    r
                })
                .collect();
            (rows, hidden.len())
        };
        let (used_in, used_in_hidden) = shown(index.iter().filter(|(_, items)| items.contains_key(rel)).map(|(design, _)| design).collect());
        let (uses, uses_hidden) = shown(index.get(rel).map(|items| items.keys().collect()).unwrap_or_default());
        let (people, hidden) = self.opened_by(c, rel);
        Ok(json!({
            "opened_by": people,
            "opened_by_hidden": hidden,
            "used_in": used_in,
            "used_in_hidden": used_in_hidden,
            "uses": uses,
            "uses_hidden": uses_hidden,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_drops_someone_who_stops_saying_they_are_there() {
        let p = Presence::default();
        p.mark("teams/a/x.solidcraft", "ann", true, 1000, None).unwrap();
        p.mark("teams/a/x.solidcraft", "bob", true, 1010, None).unwrap();
        p.mark("teams/a/x.solidcraft", "ann", true, 1060, None).unwrap();
        // Ann keeps her first time; Bob hasn't been heard from in more than STALE_S.
        assert_eq!(p.on("teams/a/x.solidcraft", 1060 + STALE_S), vec![("ann".to_string(), 1000)]);
        // Ann closes it; Bob is still in it until he goes quiet for longer than STALE_S.
        p.mark("teams/a/x.solidcraft", "ann", false, 1070, None).unwrap();
        assert_eq!(p.on("teams/a/x.solidcraft", 1070), vec![("bob".to_string(), 1010)]);
        assert!(p.on("teams/a/x.solidcraft", 1010 + STALE_S + 1).is_empty());
    }

    #[test]
    fn an_old_version_open_counts_until_it_is_closed_or_goes_quiet() {
        let p = Presence::default();
        p.mark("teams/a/x.solidcraft", "ann", true, 1000, Some(2)).unwrap();
        p.mark("teams/a/x.solidcraft", "bob", true, 1000, Some(3)).unwrap();
        p.mark("teams/a/xy.solidcraft", "bob", true, 1000, Some(9)).unwrap();
        assert_eq!(p.versions_open("teams/a/x.solidcraft", 1010), BTreeSet::from([2, 3]));
        p.mark("teams/a/x.solidcraft", "bob", false, 1020, Some(3)).unwrap();
        assert_eq!(p.versions_open("teams/a/x.solidcraft", 1020), BTreeSet::from([2]));
        assert!(p.versions_open("teams/a/x.solidcraft", 1000 + STALE_S + 1).is_empty());
    }

    /// Old versions go only when every design was asked whether it still needs them.
    #[test]
    fn no_version_is_let_go_while_a_design_cannot_be_read() {
        let root = std::env::temp_dir().join(format!("solidcraft-uses-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("teams/t")).unwrap();
        // No design inside: it needs nothing, now or later.
        std::fs::write(root.join("teams/t/broken.sc"), b"not a design").unwrap();
        let p = Presence::default();
        assert!(p.pinned(&root, "teams/t/x.sc").unwrap().is_empty());
        // One too large to read could need any version.
        let large = std::fs::File::create(root.join("teams/t/large.sc")).unwrap();
        large.set_len(MAX_DESIGN_BYTES + 1).unwrap();
        p.files_changed();
        assert_eq!(p.pinned(&root, "teams/t/x.sc").unwrap_err().status, 500);
        assert!(p.index(&root).unwrap().is_empty(), "where-used still answers with what it read");
        std::fs::remove_file(root.join("teams/t/large.sc")).unwrap();
        p.files_changed();
        assert!(p.pinned(&root, "teams/t/x.sc").is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
