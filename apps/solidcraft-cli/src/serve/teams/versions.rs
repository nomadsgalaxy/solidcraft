//! Versions and reservations of files (docs/design/hub-sources.md, "Versions and reservations come
//! first"; docs/design/permissions.md, "Versions and reservations"). Every save through the files
//! API is one the person asked for (autosave stays on their computer), so each one keeps its bytes
//! as a numbered version. The bytes live in `--state/versions/` by content hash, so the same bytes
//! are kept once, and the list per path in `--state/versions.json`. A design stays a plain file in
//! the data folder; nothing here changes it.
//!
//! A reservation says one person is working on a file: nobody else saves over it (admins
//! included) until its holder releases it or someone with `reservations.break` breaks it. It
//! lapses on its own once its holder can no longer write the file. Who may do what always comes
//! from the resolver at the file, never from team membership alone.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::http::{Body, HttpError, Response};
use super::directory::Directory;
use super::resolve::ItemAction;
use super::{Caller, Env, Teams, broken, line, need, now};

const FILE: &str = "versions.json";
const BLOBS: &str = "versions";
const MAX_FILE: u64 = 256 << 20;
/// The most files with versions or a reservation.
const MAX_PATHS: usize = 200_000;
/// The most versions one file keeps; past it the oldest are let go (their bytes stay while another
/// version shares them).
// shortcut: no retention setting yet (open question 2 in hub-sources.md): a file keeps its last
// MAX_PER_FILE versions and unreferenced bytes are never swept; add the admin setting and a sweep then.
const MAX_PER_FILE: usize = 10_000;
/// The most versions `GET /item` and `GET /versions` list, newest first.
pub const MAX_LISTED: usize = 200;
/// The largest version compared, in bytes.
const MAX_COMPARED: u64 = 128 << 20;
/// The longest note on a version, in characters.
const MAX_NOTE: usize = 500;

/// One kept state of a file.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Version {
    /// 1, 2, 3… per path; never reused.
    pub n: u64,
    /// SHA-256 of the bytes, in hex: their name under `versions/`.
    pub hash: String,
    pub size: u64,
    /// Who saved it; `None` for bytes found on the server that no save through the API made.
    pub by: Option<String>,
    pub time: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The version this one made current again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Reservation {
    pub by: String,
    pub since: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Record {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    versions: Vec<Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reservation: Option<Reservation>,
}

/// Bytes a save is about to make current, already kept by hash.
#[derive(Clone, Debug)]
pub struct Staged {
    hash: String,
    size: u64,
}

pub struct Versions {
    file: PathBuf,
    blobs: PathBuf,
    by_path: Mutex<BTreeMap<String, Record>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of the file at `path` and its size.
fn digest(path: &Path) -> Result<(String, u64), HttpError> {
    use sha2::Digest as _;
    let fail = |e: std::io::Error| HttpError::new(500, format!("could not read the saved bytes: {e}"));
    let mut f = std::fs::File::open(path).map_err(fail)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(fail)?;
        if n == 0 {
            break;
        }
        h.update(buf.get(..n).unwrap_or_default());
        size = size.saturating_add(n as u64);
    }
    Ok((hex(&h.finalize()), size))
}

impl Versions {
    pub fn open(state: &Path) -> Result<Versions, String> {
        let file = state.join(FILE);
        let blobs = state.join(BLOBS);
        std::fs::create_dir_all(&blobs).map_err(|e| format!("{}: {e}", blobs.display()))?;
        let by_path = match std::fs::metadata(&file) {
            Ok(m) if m.len() > MAX_FILE => return Err(format!("{}: too large", file.display())),
            Ok(_) => {
                let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        Ok(Versions { file, blobs, by_path: Mutex::new(by_path) })
    }

    fn save(&self, m: &BTreeMap<String, Record>) -> Result<(), HttpError> {
        let text = serde_json::to_vec(m).map_err(|e| HttpError::new(500, format!("could not write the versions: {e}")))?;
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, &self.file))
            .map_err(|e| HttpError::new(500, format!("could not keep the versions: {e}")))
    }

    /// Change `rel`'s record with `f`, saved; answers what `f` answered.
    fn change<T>(&self, rel: &str, f: impl FnOnce(&mut Record) -> Result<T, HttpError>) -> Result<T, HttpError> {
        let mut m = self.by_path.lock().map_err(|_| broken())?;
        if !m.contains_key(rel) && m.len() >= MAX_PATHS {
            return Err(HttpError::new(507, "this server keeps no more file histories"));
        }
        let mut r = m.get(rel).cloned().unwrap_or_default();
        let out = f(&mut r)?;
        let mut next = m.clone();
        if r.versions.is_empty() && r.reservation.is_none() {
            next.remove(rel);
        } else {
            next.insert(rel.to_string(), r);
        }
        self.save(&next)?;
        *m = next;
        Ok(out)
    }

    fn get(&self, rel: &str) -> Record {
        self.by_path.lock().ok().and_then(|m| m.get(rel).cloned()).unwrap_or_default()
    }

    /// The bytes at `path` kept by hash (a copy only when they aren't kept yet).
    fn keep(&self, path: &Path) -> Result<Staged, HttpError> {
        let (hash, size) = digest(path)?;
        let blob = self.blobs.join(&hash);
        if !blob.is_file() {
            let tmp = self.blobs.join(format!(".{hash}.{}.tmp", std::process::id()));
            std::fs::copy(path, &tmp).and_then(|_| std::fs::rename(&tmp, &blob)).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                HttpError::new(500, format!("could not keep the version: {e}"))
            })?;
        }
        Ok(Staged { hash, size })
    }

    /// A new version of `rel`, unless its bytes are the newest version's already (a save with no
    /// change). Answers its number.
    fn add(&self, rel: &str, s: &Staged, by: Option<&str>, time: u64, note: String, restored_from: Option<u64>) -> Result<Option<u64>, HttpError> {
        self.change(rel, |r| {
            if restored_from.is_none() && r.versions.last().is_some_and(|v| v.hash == s.hash) {
                return Ok(None);
            }
            let n = r.versions.last().map_or(1, |v| v.n.saturating_add(1));
            r.versions.push(Version { n, hash: s.hash.clone(), size: s.size, by: by.map(str::to_string), time, note, restored_from });
            if r.versions.len() > MAX_PER_FILE {
                let extra = r.versions.len() - MAX_PER_FILE;
                r.versions.drain(..extra);
            }
            Ok(Some(n))
        })
    }

    /// `rel`'s versions, oldest first.
    pub fn list(&self, rel: &str) -> Vec<Version> {
        self.get(rel).versions
    }

    /// Version `n` of `rel` and where its bytes are.
    fn find(&self, rel: &str, n: u64) -> Option<(Version, PathBuf)> {
        let v = self.get(rel).versions.into_iter().find(|v| v.n == n)?;
        let blob = self.blobs.join(&v.hash);
        blob.is_file().then_some((v, blob))
    }

    fn reservation(&self, rel: &str) -> Option<Reservation> {
        self.get(rel).reservation
    }

    fn set_reservation(&self, rel: &str, r: Option<Reservation>) -> Result<(), HttpError> {
        self.change(rel, |rec| {
            rec.reservation = r;
            Ok(())
        })
    }

    /// Follow a moved item: the history and reservation of `from` (or inside it) now belong to `to`.
    pub fn moved(&self, from: &str, to: &str) {
        if let Ok(mut m) = self.by_path.lock() {
            let keys: Vec<String> = m.keys().filter(|k| *k == from || k.starts_with(&format!("{from}/"))).cloned().collect();
            if keys.is_empty() {
                return;
            }
            let mut next = m.clone();
            for k in keys {
                if let Some(r) = next.remove(&k) {
                    next.insert(format!("{to}{}", k.get(from.len()..).unwrap_or("")), r);
                }
            }
            if self.save(&next).is_ok() {
                *m = next;
            }
        }
    }
}

impl Teams {
    /// `rel`'s reservation while it stands: it lapses, checked live, once its holder can no longer
    /// write the file.
    fn standing(&self, d: &Directory, rel: &str, t: u64) -> Option<Reservation> {
        self.versions.reservation(rel).filter(|r| d.reservation_holds(rel, &r.by, t))
    }

    /// Whether `c` may do `action` to the file at `rel`, by the resolver (or as an admin).
    fn may_item(&self, d: &Directory, c: &Caller, rel: &str, action: ItemAction, t: u64) -> bool {
        self.is_admin(d, c) || d.may(rel, &c.id, &c.groups, t, action)
    }

    /// What `c` sees of the person holding `r`: their name when they may see it, else nothing.
    fn holder_json(&self, d: &Directory, c: &Caller, rel: &str, r: &Reservation, t: u64) -> Value {
        if !self.sees_person(d, c, &r.by, rel, t) {
            return json!({"since": r.since, "mine": false, "hidden": true});
        }
        let name = d.users.get(&r.by).and_then(|u| u.name.clone());
        json!({"id": r.by, "name": name, "since": r.since, "mine": r.by == c.id})
    }

    /// Refuses to change `rel` while someone other than `c` holds it.
    pub fn check_reservation(&self, c: &Caller, rel: &str) -> Result<(), HttpError> {
        let rel = rel.trim_matches('/');
        let d = self.dir.lock().map_err(|_| broken())?;
        let t = now();
        match self.standing(&d, rel, t) {
            Some(r) if r.by != c.id => {
                let who = if self.sees_person(&d, c, &r.by, rel, t) {
                    d.users.get(&r.by).and_then(|u| u.name.clone()).unwrap_or_else(|| r.by.clone())
                } else {
                    "someone you can't see".to_string()
                };
                Err(HttpError::new(423, format!("{rel}: reserved by {who} since {}; ask them (or a manager) to release it, or save a copy", r.since))
                    .with_code("reserved"))
            }
            _ => Ok(()),
        }
    }

    /// Under the save lock, before `tmp` replaces `old` at `rel`: refuses a file someone else holds,
    /// keeps bytes found on the server that no version has yet, and keeps the new bytes.
    pub fn before_save(&self, c: &Caller, rel: &str, tmp: &Path, old: Option<&Path>) -> Result<Staged, HttpError> {
        let rel = rel.trim_matches('/');
        self.check_reservation(c, rel)?;
        if let Some(old) = old {
            let found = self.versions.keep(old)?;
            if self.versions.list(rel).last().is_none_or(|v| v.hash != found.hash) {
                let owner = self.owners.lock().ok().and_then(|o| o.get(rel).cloned());
                let time = std::fs::metadata(old).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                self.versions.add(rel, &found, owner.as_deref(), time.map_or_else(now, |d| d.as_secs()), String::new(), None)?;
            }
        }
        self.versions.keep(tmp)
    }

    /// After the save `before_save` staged: the version it made, and the caller's reservation let go
    /// when they asked (`?release=true`). Answers the version's number (`None`: no change).
    pub fn after_save(&self, c: &Caller, rel: &str, staged: &Staged, release: bool) -> Result<Option<u64>, HttpError> {
        let rel = rel.trim_matches('/');
        let n = self.versions.add(rel, staged, Some(&c.id), now(), String::new(), None)?;
        if release && self.versions.reservation(rel).is_some_and(|r| r.by == c.id) {
            self.versions.set_reservation(rel, None)?;
            self.act(&c.id, "release", rel, None, Value::Null, Vec::new());
        }
        Ok(n)
    }

    /// The file `rel` as `c` may see it (by the resolver, and present); anything else is 404.
    fn seen_file(&self, env: &Env, c: &Caller, rel: &str) -> Result<String, HttpError> {
        let rel = rel.trim_matches('/').to_string();
        let gone = || HttpError::new(404, format!("{rel}: no such file"));
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.resolved_sees(&d, c, &rel, now()) {
                return Err(gone());
            }
        }
        let abs =
            env.store.resolve(&c.reach.list_scope(env.root, &c.scope), &rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
        if !abs.is_file() {
            return Err(gone());
        }
        Ok(rel)
    }

    /// The versions of `rel` as `c` sees them, newest first (at most [`MAX_LISTED`]).
    fn versions_json(&self, d: &Directory, c: &Caller, rel: &str, t: u64) -> Value {
        let all = self.versions.list(rel);
        let newest = all.last().map(|v| v.n);
        let rows: Vec<Value> = all
            .iter()
            .rev()
            .take(MAX_LISTED)
            .map(|v| {
                let by = v.by.as_ref().map(|u| {
                    if self.sees_person(d, c, u, rel, t) {
                        json!({"id": u, "name": d.users.get(u).and_then(|x| x.name.clone())})
                    } else {
                        json!({"hidden": true})
                    }
                });
                json!({
                    "version": v.n,
                    "size": v.size,
                    "time": v.time,
                    "by": by,
                    "note": v.note,
                    "restored_from": v.restored_from,
                    "current": Some(v.n) == newest,
                })
            })
            .collect();
        json!(rows)
    }

    /// What `GET /item` adds for a file: its versions, its reservation, and what the caller may do
    /// with both.
    pub(super) fn item_versions(&self, c: &Caller, rel: &str) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        let t = now();
        let list = self.may_item(&d, c, rel, ItemAction::ListVersions, t);
        let standing = self.standing(&d, rel, t);
        let mine = standing.as_ref().is_some_and(|r| r.by == c.id);
        let free = standing.is_none() || mine;
        Ok(json!({
            "versions": if list { self.versions_json(&d, c, rel, t) } else { json!([]) },
            "version_count": if list { self.versions.list(rel).len() } else { 0 },
            "reserved_by": standing.as_ref().map(|r| self.holder_json(&d, c, rel, r, t)),
            "version_can": {
                "list": list,
                "open": self.may_item(&d, c, rel, ItemAction::OpenVersion, t),
                "restore": free && self.may_item(&d, c, rel, ItemAction::RestoreVersion, t),
                "reserve": standing.is_none() && self.may_item(&d, c, rel, ItemAction::Reserve, t),
                "release": mine,
                "break": standing.is_some() && !mine && (self.is_admin(&d, c) || d.may_release(rel, &c.id, &c.groups, standing.as_ref().map_or("", |r| r.by.as_str()), t)),
            },
        }))
    }

    /// What a listing row adds for a file: who holds it, as the caller may see them.
    pub(super) fn reserved_row(&self, c: &Caller, rel: &str) -> Value {
        let Ok(d) = self.dir.lock() else { return Value::Null };
        let t = now();
        self.standing(&d, rel, t).map_or(Value::Null, |r| self.holder_json(&d, c, rel, &r, t))
    }

    /// `GET /versions/{path}`.
    pub(super) fn versions_list(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let mut out = self.item_versions(c, &rel)?;
        out["path"] = json!(rel);
        Ok(out)
    }

    /// `GET /files/{path}?version=N`: the bytes of one version, for whoever may download the file.
    pub fn version_file(&self, env: &Env, c: &Caller, path: &str, n: &str) -> Result<Response, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let n: u64 = n.parse().map_err(|_| super::bad("`version` is a version number"))?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::OpenVersion, now()) {
                return Err(super::forbidden(format!("{rel}: opening an old version needs read access")));
            }
        }
        // Read access through the files API too (a view share sees the list only).
        env.store.resolve(&c.scope, &rel, false, false)?;
        let (v, blob) = self.versions.find(&rel, n).ok_or_else(|| HttpError::new(404, format!("{rel}: no version {n}")))?;
        let file = std::fs::File::open(&blob).map_err(|e| HttpError::new(500, format!("{rel}: version {n}: {e}")))?;
        let len = file.metadata().map(|m| m.len()).map_err(|e| HttpError::new(500, format!("{rel}: version {n}: {e}")))?;
        Ok(Response { status: 200, headers: Vec::new(), body: Body::File(file, len) }
            .with("Content-Type", "application/octet-stream")
            .with("Cache-Control", "no-store")
            .with("ETag", format!("\"v{n}-{}\"", v.hash.get(..16).unwrap_or(&v.hash))))
    }

    /// `POST /versions/{path}:promote {version, note?}`: an old version becomes the newest again,
    /// as a new save of its bytes (the versions after it stay).
    pub(super) fn version_promote(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, need(args, "path")?)?;
        let n = args.get("version").and_then(Value::as_u64).ok_or_else(|| super::bad("`version` is a version number"))?;
        let note = args.get("note").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if note.chars().count() > MAX_NOTE || note.chars().any(char::is_control) {
            return Err(super::bad(format!("a note is at most {MAX_NOTE} characters, without control characters")));
        }
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::RestoreVersion, now()) {
                return Err(super::forbidden(format!("{rel}: making an old version current needs write access")));
            }
        }
        let (_, blob) = self.versions.find(&rel, n).ok_or_else(|| HttpError::new(404, format!("{rel}: no version {n}")))?;
        let staged = std::cell::RefCell::new(None);
        let hook = |tmp: &Path, old: Option<&Path>| -> Result<(), HttpError> {
            *staged.borrow_mut() = Some(self.before_save(c, &rel, tmp, old)?);
            Ok(())
        };
        let r = env.store.put_file(&c.scope, &rel, &blob, Some(&hook))?;
        let Some(s) = staged.into_inner() else { return Err(HttpError::new(500, "the version was not kept")) };
        let made = self.versions.add(&rel, &s, Some(&c.id), now(), note, Some(n))?;
        self.act(&c.id, "save", &rel, None, json!({"restored_from": n}), Vec::new());
        let mut out = match &r.body {
            Body::Bytes(b) => serde_json::from_slice(b).unwrap_or_else(|_| json!({})),
            Body::File(..) => json!({}),
        };
        out["version"] = json!(made);
        out["restored_from"] = json!(n);
        Ok(out)
    }

    /// `GET /versions/{path}:compare?a=N&b=M[&tolerance=mm]`: what changed between two versions,
    /// from the preview meshes stored in each (added, removed and changed surface per body).
    pub(super) fn version_compare(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, need(args, "path")?)?;
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::OpenVersion, now()) {
                return Err(super::forbidden(format!("{rel}: comparing versions needs read access")));
            }
        }
        env.store.resolve(&c.scope, &rel, false, false)?;
        let number = |k: &str| -> Result<u64, HttpError> {
            let v = args.get(k);
            v.and_then(Value::as_u64)
                .or_else(|| v.and_then(Value::as_str).and_then(|t| t.parse().ok()))
                .ok_or_else(|| super::bad(format!("`{k}` is a version number")))
        };
        let tolerance = match args.get("tolerance") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|t| t.parse().ok()))
                    .filter(|t: &f64| t.is_finite() && (0.001..=10.0).contains(t))
                    .ok_or_else(|| super::bad("`tolerance` is 0.001 to 10 mm"))?,
            ),
        };
        let read = |n: u64| -> Result<Vec<u8>, HttpError> {
            let (v, blob) = self.versions.find(&rel, n).ok_or_else(|| HttpError::new(404, format!("{rel}: no version {n}")))?;
            if v.size > MAX_COMPARED {
                return Err(HttpError::new(413, format!("{rel}: version {n} is too large to compare")));
            }
            std::fs::read(blob).map_err(|e| HttpError::new(500, format!("{rel}: version {n}: {e}")))
        };
        let (a, b) = (number("a")?, number("b")?);
        let (a, b) = (read(a)?, read(b)?);
        // Both files are untrusted: a panic in the geometry is an error, never a dead server.
        let out = std::panic::catch_unwind(|| solidcraft_engine::version_compare::compare_design_bytes(&a, &b, tolerance))
            .map_err(|_| HttpError::new(500, format!("{rel}: these versions could not be compared")))?
            .map_err(|e| HttpError::new(422, format!("{rel}: {e}")))?;
        serde_json::to_value(out).map_err(|e| HttpError::new(500, format!("{rel}: {e}")))
    }

    /// `POST /reservations/{path}`: the caller reserves the file (again, when it's theirs).
    pub(super) fn reserve(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let t = now();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::Reserve, t) {
                return Err(super::forbidden(format!("{rel}: reserving needs write access")));
            }
        }
        self.check_reservation(c, &rel)?;
        let since = self.versions.reservation(&rel).filter(|r| r.by == c.id).map_or(t, |r| r.since);
        self.versions.set_reservation(&rel, Some(Reservation { by: c.id.clone(), since }))?;
        self.act(&c.id, "reserve", &rel, None, Value::Null, Vec::new());
        let mut out = self.item_versions(c, &rel)?;
        out["path"] = json!(rel);
        Ok(out)
    }

    /// `DELETE /reservations/{path}`: its holder releases it; anyone else with `reservations.break`
    /// there (or an admin) breaks it, which is audited and tells the holder. Nothing reserved: done.
    pub(super) fn release(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let Some(r) = self.versions.reservation(&rel) else {
            let mut out = self.item_versions(c, &rel)?;
            out["path"] = json!(rel);
            return Ok(out);
        };
        if r.by != c.id {
            let d = self.dir.lock().map_err(|_| broken())?;
            let t = now();
            let lapsed = !d.reservation_holds(&rel, &r.by, t);
            if !lapsed && !self.is_admin(&d, c) && !d.may_release(&rel, &c.id, &c.groups, &r.by, t) {
                return Err(super::forbidden(format!("{rel}: only its holder, a manager or an admin may release this reservation")));
            }
            drop(d);
            let mut l = line("reservation.break", &rel);
            if let Some(team) = Directory::team_of(&rel) {
                l.insert("team".into(), json!(team));
            }
            l.insert("before".into(), json!({"by": r.by, "since": r.since, "lapsed": lapsed}));
            l.insert("actor".into(), json!(if c.token { "token" } else { c.id.as_str() }));
            l.insert("via".into(), json!(c.via));
            self.audit.append(l, now()).map_err(|e| HttpError::new(500, e))?;
            self.versions.set_reservation(&rel, None)?;
            self.act(&c.id, "reservation.break", &rel, None, json!({"holder": r.by}), vec![r.by.clone()]);
        } else {
            self.versions.set_reservation(&rel, None)?;
            self.act(&c.id, "release", &rel, None, Value::Null, Vec::new());
        }
        let mut out = self.item_versions(c, &rel)?;
        out["path"] = json!(rel);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_bytes_make_no_version_and_are_kept_once() {
        let root = std::env::temp_dir().join(format!("solidcraft-versions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let v = Versions::open(&root).unwrap();
        let a = root.join("a.bin");
        std::fs::write(&a, b"one").unwrap();
        let s = v.keep(&a).unwrap();
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("ann"), 10, String::new(), None).unwrap(), Some(1));
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("ann"), 11, String::new(), None).unwrap(), None, "same bytes: no new version");
        std::fs::write(&a, b"two").unwrap();
        let s2 = v.keep(&a).unwrap();
        assert_eq!(v.add("teams/t/x.solidcraft", &s2, Some("bob"), 12, String::new(), None).unwrap(), Some(2));
        // Making version 1 current again is a new version with the same bytes as 1.
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("bob"), 13, "back".into(), Some(1)).unwrap(), Some(3));
        let list = v.list("teams/t/x.solidcraft");
        assert_eq!(list.iter().map(|x| x.n).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(list.first().map(|x| &x.hash), list.last().map(|x| &x.hash));
        assert_eq!(std::fs::read_dir(root.join(BLOBS)).unwrap().count(), 2, "two different contents, two blobs");
        // A move takes the history along, and it survives a reopen.
        v.moved("teams/t", "teams/u");
        let again = Versions::open(&root).unwrap();
        assert!(again.list("teams/t/x.solidcraft").is_empty());
        assert_eq!(again.list("teams/u/x.solidcraft").len(), 3);
        let (found, blob) = again.find("teams/u/x.solidcraft", 2).unwrap();
        assert_eq!((found.by.as_deref(), std::fs::read(blob).unwrap()), (Some("bob"), b"two".to_vec()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
