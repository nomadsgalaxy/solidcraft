//! The Parts library's calls (docs/teams-api.md, "Phase 3a"): the sources a person can pick, one
//! page of a location with every row's abilities, Recent, and the attention summary. Everything
//! is narrowed by the caller's reach at read time, the same way as listings and activity.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::http::HttpError;
use super::collab::sees;
use super::{Caller, Env, Teams, arg, bad, broken, need, now};

/// Recent's file in `--state`.
const RECENT_FILE: &str = "recent.json";
/// Files each person's Recent keeps.
const MAX_RECENT: usize = 50;
/// People Recent keeps lists for.
const MAX_RECENT_PEOPLE: usize = 100_000;
const MAX_LIMIT: u64 = 200;
const DEFAULT_LIMIT: u64 = 100;
const MAX_LOCATION: usize = 1024;
const MAX_FILTER: usize = 256;

/// Each person's recently opened files, newest first: `(path, seconds since 1970)`.
pub struct Recent {
    file: PathBuf,
    lists: Mutex<BTreeMap<String, Vec<(String, u64)>>>,
}

impl Recent {
    pub fn open(state: &Path) -> Recent {
        let file = state.join(RECENT_FILE);
        let lists = std::fs::read(&file).ok().filter(|b| b.len() <= 64 << 20).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Recent { file, lists: Mutex::new(lists) }
    }

    fn save(&self, lists: &BTreeMap<String, Vec<(String, u64)>>) -> Result<(), HttpError> {
        let fail = |e: std::io::Error| HttpError::new(500, format!("could not keep Recent: {e}"));
        let text = serde_json::to_vec(lists).map_err(|e| HttpError::new(500, e.to_string()))?;
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, &self.file).map_err(fail)
    }

    fn get(&self, user: &str) -> Vec<(String, u64)> {
        self.lists.lock().ok().and_then(|l| l.get(user).cloned()).unwrap_or_default()
    }
}

/// A location's display name: a team's or project's name where there is one, else the folder's.
fn display(t: &Teams, rel: &str) -> Value {
    let parts: Vec<&str> = rel.split('/').collect();
    let named = t.dir.lock().ok().and_then(|d| match parts.as_slice() {
        ["teams", tid] => d.teams.get(*tid).map(|t| t.name.clone()),
        ["teams", tid, pid] => d.teams.get(*tid).and_then(|t| t.projects.get(*pid)).and_then(|p| p.name.clone()),
        _ => None,
    });
    json!(named.unwrap_or_else(|| parts.last().copied().unwrap_or("").to_string()))
}

/// The row for `rel` (a file or folder under the data folder), or `None` when it's gone.
pub(super) fn row(env: &Env, rel: &str) -> Option<Value> {
    let meta = std::fs::symlink_metadata(env.root.join(rel)).ok()?;
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if meta.is_dir() {
        return Some(json!({"id": rel, "name": name, "kind": "folder", "path": rel, "modified": null, "size": null, "etag": null}));
    }
    if !meta.is_file() {
        return None;
    }
    let mut v = super::super::files::describe(rel, &meta);
    v["id"] = json!(rel);
    v["name"] = json!(name);
    v["kind"] = json!("file");
    Some(v)
}

fn hex16(bytes: &[u8]) -> String {
    let d: [u8; 32] = Sha256::digest(bytes).into();
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

impl Teams {
    /// `GET /library` without a location: the sources a source menu lists.
    fn library_sources(&self, c: &Caller) -> Result<Value, HttpError> {
        let unread = self.attention(c)?["unread"].clone();
        let d = self.dir.lock().map_err(|_| broken())?;
        let mut teams: Vec<(&String, &super::directory::Team)> = d.teams.iter().filter(|(tid, _)| self.visible(&d, c, tid).is_ok()).collect();
        teams.sort_by_key(|(tid, t)| (t.name.to_lowercase(), (*tid).clone()));
        let mut sources = Vec::new();
        for (tid, t) in teams {
            let root = format!("teams/{tid}");
            let projects: Vec<(String, Value)> = t
                .projects
                .iter()
                .map(|(pid, p)| (format!("{root}/{pid}"), json!(p.name.clone().unwrap_or_else(|| pid.clone())), p.private, p.git.clone()))
                .filter(|(path, _, _, _)| sees(&c.reach, path))
                .map(|(path, name, private, git)| {
                    (path.clone(), json!({"location": format!("path:{path}"), "name": name, "private": private, "git": git}))
                })
                .collect();
            let role = d.team_roles(tid, &c.id, &c.groups).into_iter().min().map(|r| super::enum_name(&r));
            if sees(&c.reach, &root) {
                let projects: Vec<Value> = projects.into_iter().map(|(_, v)| v).collect();
                sources.push(json!({"location": format!("path:{root}"), "kind": "team", "name": t.name, "team": tid, "guest": false, "role": role, "projects": projects, "git": t.git}));
            } else if let Some((path, _)) = projects.first() {
                // A guest: their project is the team's whole source.
                sources.push(json!({"location": format!("path:{path}"), "kind": "team", "name": t.name, "team": tid, "guest": true, "role": null, "projects": []}));
            }
        }
        // Folders an admin granted outside any team: each its own source, with the access the
        // resolver gives there (the same reach that enforces it).
        let mut grants: BTreeMap<String, bool> = BTreeMap::new();
        let named = |w: &String| w == "*" || *w == c.id || w.strip_prefix("group:").is_some_and(|g| d.in_group(&c.id, g, &c.groups));
        for g in d.grants.iter().filter(|g| g.who.iter().any(named)) {
            let path = g.path.trim_matches('/');
            if !path.is_empty() && path != c.reach.home && super::directory::Directory::team_of(path).is_none() && sees(&c.reach, path) {
                grants.insert(path.to_string(), super::directory::level_at(&c.reach, path) == super::directory::Level::Write);
            }
        }
        drop(d);
        for (path, write) in grants {
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            sources.push(json!({"location": format!("path:{path}"), "kind": "grant", "name": name, "can": if write { "write" } else { "read" }}));
        }
        if !c.reach.home.is_empty() {
            sources.push(json!({"location": format!("path:{}", c.reach.home), "kind": "home", "name": null}));
        }
        sources.push(json!({"location": "recent", "kind": "recent", "name": null}));
        sources.push(json!({"location": "shared", "kind": "shared", "name": null}));
        Ok(json!({"account": {"id": c.id, "name": self.name(&c.id)}, "sources": sources, "unread": unread}))
    }

    /// `GET /library`: the sources, or one page of a location (docs/teams-api.md, "The library").
    pub(super) fn library(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let Some(location) = arg(args, "location").filter(|l| !l.is_empty()) else { return self.library_sources(c) };
        if location.len() > MAX_LOCATION {
            return Err(bad(format!("`location` is at most {MAX_LOCATION} bytes")));
        }
        let filter = arg(args, "filter").unwrap_or("");
        if filter.chars().count() > MAX_FILTER {
            return Err(bad(format!("`filter` is at most {MAX_FILTER} characters")));
        }
        let limit = match args.get("limit") {
            None => DEFAULT_LIMIT,
            Some(v) => v
                .as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .filter(|l| (1..=MAX_LIMIT).contains(l))
                .ok_or_else(|| bad("`limit` is 1 to 200"))?,
        };
        let sort = match arg(args, "sort").unwrap_or("name") {
            s @ ("name" | "modified") => s,
            _ => return Err(bad("`sort` is name or modified")),
        };
        let order = match arg(args, "order").unwrap_or("asc") {
            o @ ("asc" | "desc") => o,
            _ => return Err(bad("`order` is asc or desc")),
        };
        let not_found = || HttpError::new(404, "no such location");
        let (head, ancestors, can, mut rows, sortable) = match location {
            "recent" => {
                let rows: Vec<Value> = self
                    .recent
                    .get(&c.id)
                    .into_iter()
                    .filter(|(p, _)| sees(&c.reach, p))
                    .filter_map(|(p, at)| {
                        row(env, &p).filter(|r| r["kind"] == "file").map(|mut r| {
                            r["opened"] = json!(at);
                            r
                        })
                    })
                    .collect();
                (
                    json!({"location": "recent", "kind": "recent", "name": null}),
                    vec![],
                    json!({"list": true, "save": false, "create_folder": false}),
                    rows,
                    false,
                )
            }
            "shared" => (
                json!({"location": "shared", "kind": "shared", "name": null}),
                vec![],
                json!({"list": true, "save": false, "create_folder": false}),
                self.shared_rows(env, c)?,
                true,
            ),
            _ => {
                let rel = location.strip_prefix("path:").ok_or_else(|| bad("`location` is path:<folder>, recent or shared"))?.trim_matches('/');
                // Only a place the caller reaches itself: not the folders above a share or a project.
                if !sees(&c.reach, rel) {
                    return Err(not_found());
                }
                // Someone who hasn't saved anything yet has no folder on disk: theirs lists empty.
                if !rel.is_empty() && rel == c.reach.home {
                    let _ = std::fs::create_dir_all(env.root.join(rel));
                }
                let listed =
                    env.store.folder(&c.reach.list_scope(env.root, &c.scope), rel).map_err(|e| if e.status == 400 { e } else { not_found() })?;
                let super::super::http::Body::Bytes(bytes) = &listed.body else { return Err(not_found()) };
                let v: Value = serde_json::from_slice(bytes).map_err(|_| not_found())?;
                let mut rows = Vec::new();
                for (key, kind) in [("folders", "folder"), ("files", "file")] {
                    for e in v.get(key).and_then(Value::as_array).into_iter().flatten() {
                        let Some(p) = e["path"].as_str() else { continue };
                        if kind == "folder" && super::collab::dead_end(&c.reach, p) {
                            continue;
                        }
                        let mut r = e.clone();
                        r["id"] = json!(p);
                        r["kind"] = json!(kind);
                        if kind == "folder" {
                            for k in ["modified", "size", "etag"] {
                                r[k] = Value::Null;
                            }
                        }
                        rows.push(r);
                    }
                }
                // Breadcrumbs from the top the caller may list: never a hidden team or a share's parents.
                let mut ancestors = Vec::new();
                let mut at = String::new();
                for seg in rel.split('/').filter(|s| !s.is_empty()) {
                    at = if at.is_empty() { seg.to_string() } else { format!("{at}/{seg}") };
                    if sees(&c.reach, &at) {
                        ancestors.push(json!({"location": format!("path:{at}"), "name": display(self, &at)}));
                    }
                }
                let write = c.scope.check_new(&env.root.join(rel).to_string_lossy()).is_ok();
                let head = json!({"location": format!("path:{rel}"), "kind": "folder", "name": display(self, rel)});
                (head, ancestors, json!({"list": true, "save": write, "create_folder": write}), rows, true)
            }
        };
        for r in rows.iter_mut() {
            let item = r["path"].as_str().and_then(|p| self.item(env, c, p).ok());
            r["owner"] = item.as_ref().map_or(Value::Null, |i| i["owner"].clone());
            r["can"] = item.as_ref().map_or(Value::Null, |i| i["can"].clone());
            if r["kind"] == "file"
                && let Some(p) = r["path"].as_str().map(str::to_string)
            {
                let (people, hidden) = self.opened_by(c, &p);
                r["opened_by"] = people;
                r["opened_by_hidden"] = json!(hidden);
                r["reserved_by"] = self.reserved_row(c, &p);
                let git = self.git_item(&p);
                if !git.is_null() {
                    r["git"] = git;
                }
            }
        }
        let needle = filter.to_lowercase();
        rows.retain(|r| r["name"].as_str().is_some_and(|n| n.to_lowercase().contains(&needle)));
        if sortable {
            let key = |r: &Value| (r["kind"] != "folder", if sort == "modified" { r["modified"].as_u64().unwrap_or(0) } else { 0 });
            let name = |r: &Value| r["name"].as_str().unwrap_or("").to_lowercase();
            let path = |r: &Value| r["path"].as_str().unwrap_or("").to_string();
            rows.sort_by(|a, b| {
                let (fa, ka) = key(a);
                let (fb, kb) = key(b);
                let within = ka.cmp(&kb).then_with(|| name(a).cmp(&name(b))).then_with(|| path(a).cmp(&path(b)));
                fa.cmp(&fb).then(if order == "desc" { within.reverse() } else { within })
            });
        }
        let total = rows.len() as u64;
        let revision = hex16(json!([location, filter, sort, order, rows]).to_string().as_bytes());
        let sign = |offset: u64| hex16(format!("{}\n{location}\n{filter}\n{sort}\n{order}\n{revision}\n{offset}", c.id).as_bytes());
        let offset = match arg(args, "cursor").filter(|s| !s.is_empty()) {
            None => 0,
            Some(cur) => {
                let (n, sig) = cur.split_once('.').ok_or_else(|| bad("a bad cursor"))?;
                let n: u64 = n.parse().map_err(|_| bad("a bad cursor"))?;
                if sig != sign(n) {
                    return Err(HttpError::new(409, "the location changed since this page's first one; start again from the first page")
                        .with_code("stale_cursor"));
                }
                n
            }
        };
        let page: Vec<Value> = rows.into_iter().skip(offset as usize).take(limit as usize).collect();
        let end = offset + page.len() as u64;
        let next = (end < total).then(|| format!("{end}.{}", sign(end)));
        Ok(json!({"location": head, "ancestors": ancestors, "can": can, "entries": page, "total": total, "next_cursor": next, "revision": revision}))
    }

    /// The items others shared with the caller that the resolver still counts for them, once each,
    /// wherever they are (inside a private project too).
    fn shared_rows(&self, env: &Env, c: &Caller) -> Result<Vec<Value>, HttpError> {
        let t = now();
        let d = self.dir.lock().map_err(|_| broken())?;
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for team in d.teams.values() {
            for s in &team.shares {
                let to_me =
                    s.to.strip_prefix("user:") == Some(c.id.as_str()) || s.to.strip_prefix("team:").is_some_and(|o| d.member_of(o, &c.id, &c.groups));
                if !s.live(t) || !to_me || seen.contains(&s.path) {
                    continue;
                }
                let honoured = d
                    .access(&s.path, &c.id, &c.groups, t)
                    .origins
                    .iter()
                    .any(|o| o.kind == "share" && o.path == s.path && o.files != super::directory::Level::None && o.blocked_by.is_none());
                if !honoured {
                    continue;
                }
                seen.insert(s.path.clone());
                if let Some(mut r) = row(env, &s.path) {
                    r["shared"] = json!({"team": team.name, "by": s.by, "can": super::enum_name(&s.can)});
                    out.push(r);
                }
            }
        }
        Ok(out)
    }

    /// `POST /me/recent {path}`: the caller opened `path`.
    pub(super) fn recent_add(&self, env: &Env, c: &Caller, args: &Value) -> Result<(), HttpError> {
        let rel = need(args, "path")?.trim_matches('/').to_string();
        let gone = || HttpError::new(404, format!("{rel}: no such file"));
        if !sees(&c.reach, &rel) || row(env, &rel).is_none_or(|r| r["kind"] != "file") {
            return Err(gone());
        }
        // The text judged like every other path: nothing outside the data folder, no link out.
        env.store.resolve(&c.reach.list_scope(env.root, &c.scope), &rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
        let mut lists = self.recent.lists.lock().map_err(|_| broken())?;
        if !lists.contains_key(&c.id) && lists.len() >= MAX_RECENT_PEOPLE {
            return Err(HttpError::new(507, "this server keeps no more Recent lists"));
        }
        let list = lists.entry(c.id.clone()).or_default();
        list.retain(|(p, _)| *p != rel);
        list.insert(0, (rel, now()));
        list.truncate(MAX_RECENT);
        self.recent.save(&lists)
    }

    /// `DELETE /me/recent`: clear the caller's Recent.
    pub(super) fn recent_clear(&self, c: &Caller) -> Result<(), HttpError> {
        let mut lists = self.recent.lists.lock().map_err(|_| broken())?;
        if lists.remove(&c.id).is_some() {
            self.recent.save(&lists)?;
        }
        Ok(())
    }

    /// `GET /attention`: unread notifications, split by the source each belongs to.
    pub(super) fn attention(&self, c: &Caller) -> Result<Value, HttpError> {
        let n = self.notifications(c, &json!({}))?;
        let mut by: BTreeMap<String, u64> = BTreeMap::new();
        let mut seq = 0;
        for line in n["notifications"].as_array().into_iter().flatten() {
            seq = seq.max(line["seq"].as_u64().unwrap_or(0));
            let path = line["path"].as_str().unwrap_or("");
            let parts: Vec<&str> = path.split('/').collect();
            let location = match parts.as_slice() {
                ["teams", tid, ..] if sees(&c.reach, &format!("teams/{tid}")) => format!("path:teams/{tid}"),
                ["teams", tid, pid, _, ..] if sees(&c.reach, &format!("teams/{tid}/{pid}")) && self.is_project(&format!("teams/{tid}/{pid}")) => {
                    format!("path:teams/{tid}/{pid}")
                }
                ["users", id, ..] if format!("users/{id}") == c.reach.home => format!("path:{}", c.reach.home),
                _ => "shared".to_string(),
            };
            *by.entry(location).or_default() += 1;
        }
        let locations: Vec<Value> = by.into_iter().map(|(location, unread)| json!({"location": location, "unread": unread})).collect();
        Ok(json!({"unread": n["unread"], "seq": seq, "locations": locations}))
    }
}
