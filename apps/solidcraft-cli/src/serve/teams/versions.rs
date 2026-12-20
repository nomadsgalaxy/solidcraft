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

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::http::{Body, HttpError, Response};
use super::directory::{Directory, MAX_KEEP};
use super::resolve::ItemAction;
use super::{Caller, Env, Teams, broken, line, need, now};

const FILE: &str = "versions.json";
const BLOBS: &str = "versions";
const MAX_FILE: u64 = 256 << 20;
/// The most files with versions or a reservation.
const MAX_PATHS: usize = 200_000;
/// Seconds between retention sweeps of every file (a save prunes its own file each time).
const SWEEP_EVERY: u64 = 3600;
/// Kept bytes no version names are deleted only once they're this old (seconds): bytes a save is
/// staging right now are younger.
const UNUSED_AFTER: u64 = 600;
/// Compares running at once, and kept at once (running or finished, not yet collected).
const MAX_RUNNING: usize = 2;
const MAX_JOBS: usize = 64;
/// A finished compare nobody collects is let go after this long (seconds).
const KEEP_DONE: u64 = 600;
/// Past its time limit by this long, a compare that hasn't stopped is reported out of time anyway.
const GRACE: u64 = 5;
/// The most versions `GET /item` and `GET /versions` list, newest first.
pub const MAX_LISTED: usize = 200;
/// The largest version compared, in bytes.
const MAX_COMPARED: u64 = 128 << 20;
/// The largest compare result handed back, as JSON bytes: under what desktop and web clients read.
const MAX_RESULT: usize = 64 << 20;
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
    /// The file's ETag right after this save: an insert reference made then names it as its
    /// revision, and that pins this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// The Git commit this version is, once synced or pulled (docs/design/hub-sources.md, "Git
    /// behind the team server").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Who made it on the Git side, when they aren't a Teams user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The STEP made from it (docs/design/hub-sources.md, "A STEP beside every design").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<super::step::Step>,
}

/// Whether an insert reference's `revision` names version `v`: the file's ETag after that save, or
/// the ETag `GET /files/{path}?version=N` answers.
pub fn pins(revision: &str, v: &Version) -> bool {
    let r = revision.trim_start_matches("W/").trim_matches('"');
    v.etag.as_deref().is_some_and(|e| e.trim_matches('"') == r)
        || r.strip_prefix(&format!("v{}-", v.n)).is_some_and(|h| !h.is_empty() && v.hash.starts_with(h))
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
    pub(super) hash: String,
    size: u64,
}

pub struct Versions {
    file: PathBuf,
    blobs: PathBuf,
    by_path: Mutex<BTreeMap<String, Record>>,
    /// When every file was last pruned.
    swept: AtomicU64,
    /// When reservations were last checked for expiry.
    expired: AtomicU64,
    compares: Mutex<BTreeMap<String, Arc<Job>>>,
    running: Arc<AtomicUsize>,
    serial: AtomicU64,
}

/// A compare under way, or finished and not yet collected.
pub struct Job {
    owner: String,
    path: String,
    a: u64,
    b: u64,
    started: Instant,
    limit: u64,
    cancel: AtomicBool,
    /// How far it got, 0 to 1, as `f32` bits.
    progress: AtomicU32,
    /// What it came to, and when.
    outcome: Mutex<Option<(Outcome, Instant)>>,
}

/// How a compare ended: its result, or a code (`no_preview`, `timeout`, `cancelled`, `failed`) and
/// what to tell the person.
type Outcome = Result<Value, (&'static str, String)>;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of the file at `path` and its size.
pub(super) fn digest(path: &Path) -> Result<(String, u64), HttpError> {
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
        Ok(Versions {
            file,
            blobs,
            by_path: Mutex::new(by_path),
            swept: AtomicU64::new(0),
            expired: AtomicU64::new(0),
            compares: Mutex::new(BTreeMap::new()),
            running: Arc::new(AtomicUsize::new(0)),
            serial: AtomicU64::new(0),
        })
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
    pub(super) fn keep(&self, path: &Path) -> Result<Staged, HttpError> {
        let (hash, size) = digest(path)?;
        let blob = self.blobs.join(&hash);
        if blob.is_file() {
            // Young again, so a sweep under way doesn't take bytes this save is about to name.
            let _ = std::fs::File::options().write(true).open(&blob).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        } else {
            let tmp = self.blobs.join(format!(".{hash}.{}.tmp", std::process::id()));
            std::fs::copy(path, &tmp).and_then(|_| std::fs::rename(&tmp, &blob)).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                HttpError::new(500, format!("could not keep the version: {e}"))
            })?;
        }
        Ok(Staged { hash, size })
    }

    /// A new version of `rel`, unless its bytes are the newest version's already (a save with no
    /// change). Answers its number. Retention prunes past the cap afterwards
    /// ([`Teams::retain_versions`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add(
        &self,
        rel: &str,
        s: &Staged,
        by: Option<&str>,
        time: u64,
        note: String,
        restored_from: Option<u64>,
        etag: Option<String>,
    ) -> Result<Option<u64>, HttpError> {
        self.change(rel, |r| {
            if restored_from.is_none() && r.versions.last().is_some_and(|v| v.hash == s.hash) {
                if let Some(v) = r.versions.last_mut()
                    && etag.is_some()
                {
                    v.etag = etag;
                }
                return Ok(None);
            }
            let n = r.versions.last().map_or(1, |v| v.n.saturating_add(1));
            r.versions.push(Version {
                n,
                hash: s.hash.clone(),
                size: s.size,
                by: by.map(str::to_string),
                time,
                note,
                restored_from,
                etag,
                commit: None,
                author: None,
                step: None,
            });
            Ok(Some(n))
        })
    }

    /// Lets go of `rel`'s versions `gone` picks, never its newest; `gone` is given each version's
    /// place counted from the newest (0). Answers their numbers.
    fn drop_versions(&self, rel: &str, gone: impl Fn(usize, &Version) -> bool) -> Result<Vec<u64>, HttpError> {
        self.change(rel, |r| {
            let newest = r.versions.len().saturating_sub(1);
            let mut out = Vec::new();
            let mut i = 0usize;
            r.versions.retain(|v| {
                let from_newest = newest - i.min(newest);
                i += 1;
                let drop = from_newest > 0 && gone(from_newest, v);
                if drop {
                    out.push(v.n);
                }
                !drop
            });
            Ok(out)
        })
    }

    /// The files with versions.
    pub(super) fn paths(&self) -> Vec<String> {
        self.by_path.lock().map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    /// Deletes kept bytes no version names any more and that weren't kept just now.
    fn sweep_bytes(&self) {
        let Ok(m) = self.by_path.lock() else { return };
        // A version's STEP is kept the same way, and goes with it.
        let named: BTreeSet<&str> = m
            .values()
            .flat_map(|r| r.versions.iter().flat_map(|v| std::iter::once(v.hash.as_str()).chain(v.step.as_ref().and_then(|s| s.hash.as_deref()))))
            .collect();
        let Ok(entries) = std::fs::read_dir(&self.blobs) else { return };
        let old = |e: &std::fs::DirEntry| {
            e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() >= UNUSED_AFTER)
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && !named.contains(name.as_str()) && old(&e) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Where the kept bytes named `hash` are.
    pub(super) fn blob_path(&self, hash: &str) -> PathBuf {
        self.blobs.join(hash.chars().filter(char::is_ascii_hexdigit).collect::<String>())
    }

    /// Version `n` of `rel` is Git commit `commit` (by `author` on the Git side, if not a user).
    /// Changes what's known of version `n`'s STEP.
    pub(super) fn set_step(&self, rel: &str, n: u64, f: impl FnOnce(&mut super::step::Step)) -> Result<(), HttpError> {
        self.change(rel, |r| {
            if let Some(v) = r.versions.iter_mut().find(|v| v.n == n) {
                f(v.step.get_or_insert_with(Default::default));
            }
            Ok(())
        })
    }

    pub(super) fn tag(&self, rel: &str, n: u64, commit: &str, author: Option<&str>) -> Result<(), HttpError> {
        self.change(rel, |r| {
            if let Some(v) = r.versions.iter_mut().find(|v| v.n == n) {
                v.commit = Some(commit.to_string());
                if author.is_some() {
                    v.author = author.map(str::to_string);
                }
            }
            Ok(())
        })
    }

    /// Every version of `rel` not yet in Git is now covered by `commit` (sent with it, or replaced
    /// by it).
    pub(super) fn tag_unsynced(&self, rel: &str, commit: &str) -> Result<(), HttpError> {
        if self.get(rel).versions.iter().all(|v| v.commit.is_some()) {
            return Ok(());
        }
        self.change(rel, |r| {
            for v in r.versions.iter_mut().filter(|v| v.commit.is_none()) {
                v.commit = Some(commit.to_string());
            }
            Ok(())
        })
    }

    /// `rel`'s versions, oldest first.
    pub fn list(&self, rel: &str) -> Vec<Version> {
        self.get(rel).versions
    }

    /// Version `n` of `rel` and where its bytes are.
    pub(super) fn find(&self, rel: &str, n: u64) -> Option<(Version, PathBuf)> {
        let v = self.get(rel).versions.into_iter().find(|v| v.n == n)?;
        let blob = self.blobs.join(&v.hash);
        blob.is_file().then_some((v, blob))
    }

    pub(super) fn reservation(&self, rel: &str) -> Option<Reservation> {
        self.get(rel).reservation
    }

    pub(super) fn set_reservation(&self, rel: &str, r: Option<Reservation>) -> Result<(), HttpError> {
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

/// The message for a compare stopped by the time limit.
fn out_of_time(limit: u64) -> String {
    format!(
        "Comparing these versions took longer than the {limit} seconds this server allows. Try two versions closer together, or ask an admin to allow more time."
    )
}

/// How a compare's thread ended, as the job tells it.
fn finished(
    job: &Job,
    out: std::thread::Result<Result<solidcraft_engine::version_compare::VersionCompare, solidcraft_engine::version_compare::CompareError>>,
) -> Outcome {
    use solidcraft_engine::version_compare::{CompareError, Side};
    match out {
        Err(_) => Err(("failed", "These versions could not be compared.".into())),
        Ok(Ok(result)) => sent(&result, MAX_RESULT),
        Ok(Err(CompareError::Stopped)) if job.cancel.load(Ordering::Relaxed) => Err(("cancelled", "The comparison was cancelled.".into())),
        Ok(Err(CompareError::Stopped)) => Err(("timeout", out_of_time(job.limit))),
        Ok(Err(CompareError::NoPreview(side))) => {
            let n = if side == Side::A { job.a } else { job.b };
            Err((
                "no_preview",
                format!(
                    "Version {n} was saved without a preview, so it can't be compared. Open that version, save it again from SolidCraft, and compare the new version."
                ),
            ))
        }
        Ok(Err(CompareError::Invalid(e))) => Err(("failed", format!("These versions could not be compared: {e}"))),
    }
}

/// A finished compare as the job keeps it, unless its JSON would be over `max` bytes.
fn sent(result: &solidcraft_engine::version_compare::VersionCompare, max: usize) -> Outcome {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Count(0);
    if serde_json::to_writer(&mut size, result).is_ok() && size.0 > max {
        return Err((
            "too_large",
            format!(
                "These versions have too much geometry to show side by side ({} MB, and this server sends at most {} MB). Try a part with fewer bodies.",
                size.0 >> 20,
                max >> 20
            ),
        ));
    }
    serde_json::to_value(result).map_err(|e| ("failed", format!("The comparison could not be sent: {e}")))
}

/// A compare as `GET /compare/{job}` tells it.
fn job_json(id: &str, job: &Job, outcome: Option<Outcome>) -> Value {
    let mut out = json!({
        "job": id,
        "path": job.path,
        "a": job.a,
        "b": job.b,
        "progress": f32::from_bits(job.progress.load(Ordering::Relaxed)),
        "elapsed": job.started.elapsed().as_secs(),
        "limit": job.limit,
    });
    match outcome {
        None => out["state"] = json!("running"),
        Some(Ok(result)) => {
            out["state"] = json!("done");
            out["progress"] = json!(1.0);
            out["result"] = result;
        }
        Some(Err((code, message))) => {
            out["state"] = json!(if code == "cancelled" { "cancelled" } else { "failed" });
            out["error"] = json!({"code": code, "message": message});
        }
    }
    out
}

impl Teams {
    /// `rel`'s reservation while it stands: it lapses, checked live, once its holder can no longer
    /// write the file.
    pub(super) fn standing(&self, d: &Directory, rel: &str, t: u64) -> Option<Reservation> {
        self.versions.reservation(rel).filter(|r| d.reservation_holds(rel, &r.by, t))
    }

    /// Whether `c` may do `action` to the file at `rel`, by the resolver (or as an admin).
    pub(super) fn may_item(&self, d: &Directory, c: &Caller, rel: &str, action: ItemAction, t: u64) -> bool {
        self.is_admin(d, c) || d.may(rel, &c.id, &c.groups, t, action)
    }

    /// What `c` sees of the person holding `r`: their name when they may see it, else nothing.
    fn holder_json(&self, d: &Directory, c: &Caller, rel: &str, r: &Reservation, t: u64) -> Value {
        if !self.sees_person(d, c, &r.by, rel, t) {
            return json!({"since": r.since, "mine": false, "hidden": true});
        }
        let name = d.users.get(&r.by).and_then(|u| u.name.clone());
        json!({"id": r.by, "name": name, "since": r.since, "mine": r.by == c.id, "expires": Self::expires(d, rel, r)})
    }

    /// When the reservation `r` on `rel` ends by its team's setting; `None`: it doesn't.
    fn expires(d: &Directory, rel: &str, r: &Reservation) -> Option<u64> {
        let team = d.teams.get(Directory::team_of(rel)?)?;
        team.reservation_secs().map(|s| r.since.saturating_add(s))
    }

    /// Ends every reservation past its team's limit (docs/teams-api.md, "Reservations and LFS
    /// locks"), except one on a file whose change waits in a review. Audited; the holder is told.
    /// Runs at most once a minute unless `force`.
    pub(super) fn expire_reservations(&self, env: &Env, force: bool) {
        let t = now();
        let last = self.versions.expired.load(Ordering::Relaxed);
        if !force && t.saturating_sub(last) < 60 {
            return;
        }
        if self.versions.expired.compare_exchange(last, t, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return;
        }
        let Ok(d) = self.dir.lock().map(|d| d.clone()) else { return };
        let held: Vec<(String, Reservation)> = self
            .versions
            .by_path
            .lock()
            .map(|m| m.iter().filter_map(|(p, r)| r.reservation.clone().map(|x| (p.clone(), x))).collect())
            .unwrap_or_default();
        for (rel, r) in held {
            if Self::expires(&d, &rel, &r).is_none_or(|e| e > t) || self.git_in_review(&rel, &r.by) {
                continue;
            }
            if self.versions.reservation(&rel).as_ref() != Some(&r) || self.versions.set_reservation(&rel, None).is_err() {
                continue;
            }
            let mut l = line("reservation.expire", &rel);
            if let Some(team) = Directory::team_of(&rel) {
                l.insert("team".into(), json!(team));
            }
            l.insert("actor".into(), json!("expiry"));
            l.insert("via".into(), json!("expiry"));
            l.insert("before".into(), json!({"by": r.by, "since": r.since}));
            let _ = self.audit.append(l, t);
            self.act("expiry", "reservation.expire", &rel, None, json!({"holder": r.by, "since": r.since}), vec![r.by.clone()]);
            self.git_unlock_for(env, &rel, &r.by);
        }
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
                Err(HttpError::new(
                    423,
                    format!("{rel}: reserved by {who} since {}; ask them (or a manager) to release it, or save a copy", utc(r.since)),
                )
                .with_code("reserved"))
            }
            _ => {
                drop(d);
                self.git_check_lock(c, rel)
            }
        }
    }

    /// Under the save lock, before `tmp` replaces `old` at `rel`: refuses a file someone else holds,
    /// keeps bytes found on the server that no version has yet, and keeps the new bytes.
    pub fn before_save(&self, c: &Caller, rel: &str, tmp: &Path, old: Option<&Path>) -> Result<Staged, HttpError> {
        let rel = rel.trim_matches('/');
        self.check_reservation(c, rel)?;
        if let Some(old) = old {
            self.keep_found(rel, old)?;
        }
        self.versions.keep(tmp)
    }

    /// Keeps the bytes at `old` (the file `rel` as it is now) as a version when no version has
    /// them yet: bytes put on the server some other way.
    pub(super) fn keep_found(&self, rel: &str, old: &Path) -> Result<(), HttpError> {
        let found = self.versions.keep(old)?;
        if self.versions.list(rel).last().is_none_or(|v| v.hash != found.hash) {
            let owner = self.owners.lock().ok().and_then(|o| o.get(rel).cloned());
            let time = std::fs::metadata(old).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            let etag = std::fs::metadata(old).ok().map(|m| super::super::files::etag(&m));
            self.versions.add(rel, &found, owner.as_deref(), time.map_or_else(now, |d| d.as_secs()), String::new(), None, etag)?;
        }
        Ok(())
    }

    /// After the save `before_save` staged (the file's ETag now `etag`): the version it made,
    /// retention applied, and the caller's reservation let go when they asked (`?release=true`).
    /// Answers the version's number (`None`: no change).
    #[allow(clippy::too_many_arguments)]
    pub fn after_save(
        &self,
        root: &Path,
        c: &Caller,
        rel: &str,
        staged: &Staged,
        etag: Option<String>,
        release: bool,
        note: &str,
    ) -> Result<Option<u64>, HttpError> {
        let rel = rel.trim_matches('/');
        let note: String = note.trim().chars().filter(|c| !c.is_control()).take(MAX_NOTE).collect();
        let n = self.versions.add(rel, staged, Some(&c.id), now(), note, None, etag)?;
        if n.is_some() {
            self.step_queue(rel);
        }
        if release && self.versions.reservation(rel).is_some_and(|r| r.by == c.id) {
            self.versions.set_reservation(rel, None)?;
            self.act(&c.id, "release", rel, None, Value::Null, Vec::new());
        }
        // The save stands whatever retention does; a prune that fails is tried again next time.
        let _ = self.retain_versions(root, rel, "retention");
        self.sweep_versions(root, false);
        Ok(n)
    }

    /// Lets go of the versions of `rel` the retention settings no longer keep, except the current
    /// one, any someone has open and any an insert reference pins. Each prune is audited. Answers
    /// how many went.
    pub(super) fn retain_versions(&self, root: &Path, rel: &str, actor: &str) -> Result<usize, HttpError> {
        let rule = self.dir.lock().map_err(|_| broken())?.settings.versions.clone();
        let t = now();
        let keep = if rule.keep == 0 { MAX_KEEP } else { rule.keep.min(MAX_KEEP) } as usize;
        let cutoff = (rule.days > 0).then(|| t.saturating_sub(u64::from(rule.days).saturating_mul(86_400)));
        let past = |i: usize, v: &Version| i >= keep || cutoff.is_some_and(|c| v.time < c);
        let all = self.versions.list(rel);
        let newest = all.len().saturating_sub(1);
        if !all.iter().enumerate().any(|(i, v)| newest - i > 0 && past(newest - i, v)) {
            return Ok(0);
        }
        let open = self.presence.versions_open(rel, t);
        let revisions = self.presence.pinned(root, rel)?;
        let pinned = |v: &Version| revisions.iter().any(|r| pins(r, v));
        let held = std::cell::Cell::new(0usize);
        let gone = self.versions.drop_versions(rel, |i, v| {
            let protected = open.contains(&v.n) || pinned(v);
            if past(i, v) && protected {
                held.set(held.get() + 1);
            }
            past(i, v) && !protected
        })?;
        if gone.is_empty() {
            return Ok(0);
        }
        let mut l = line("versions.prune", rel);
        if let Some(team) = Directory::team_of(rel) {
            l.insert("team".into(), json!(team));
        }
        l.insert("actor".into(), json!(actor));
        l.insert("via".into(), json!("retention"));
        l.insert("before".into(), json!({"versions": gone}));
        l.insert("after".into(), json!({"kept": self.versions.list(rel).len(), "held": held.get()}));
        l.insert("rule".into(), json!({"keep": rule.keep, "days": rule.days}));
        self.audit.append(l, t).map_err(|e| HttpError::new(500, e))?;
        Ok(gone.len())
    }

    /// Prunes every file by the retention settings: now when `force`, else at most once every
    /// [`SWEEP_EVERY`]. Then deletes the bytes no version names any more.
    pub(super) fn sweep_versions(&self, root: &Path, force: bool) {
        let t = now();
        let last = self.versions.swept.load(Ordering::Relaxed);
        if !force && t.saturating_sub(last) < SWEEP_EVERY {
            return;
        }
        if self.versions.swept.compare_exchange(last, t, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return;
        }
        let mut pruned = 0;
        for rel in self.versions.paths() {
            pruned += self.retain_versions(root, &rel, "retention").unwrap_or(0);
        }
        if pruned > 0 || force {
            self.versions.sweep_bytes();
        }
    }

    /// The file `rel` as `c` may see it (by the resolver, and present); anything else is 404.
    pub(super) fn seen_file(&self, env: &Env, c: &Caller, rel: &str) -> Result<String, HttpError> {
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
                    "commit": v.commit,
                    "author": v.author,
                })
            })
            .collect();
        json!(rows)
    }

    /// What `GET /item` adds for a file: its versions, its reservation, and what the caller may do
    /// with both.
    pub(super) fn item_versions(&self, c: &Caller, rel: &str) -> Result<Value, HttpError> {
        // Before the directory lock: the Git state takes it itself.
        let git = self.git_item(rel);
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
            "git": git,
            "step": self.step_json(&d, rel),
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
        if n == "theirs" {
            return self.git_theirs_file(env, c, path);
        }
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
        let etag = r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("ETag")).map(|(_, v)| v.clone());
        let made = self.versions.add(&rel, &s, Some(&c.id), now(), note, Some(n), etag)?;
        let _ = self.retain_versions(env.root, &rel, "retention");
        self.act(&c.id, "save", &rel, None, json!({"restored_from": n}), Vec::new());
        let mut out = match &r.body {
            Body::Bytes(b) => serde_json::from_slice(b).unwrap_or_else(|_| json!({})),
            Body::File(..) => json!({}),
        };
        out["version"] = json!(made);
        out["restored_from"] = json!(n);
        Ok(out)
    }

    /// `POST /versions/{path}:compare {a, b, tolerance?}`: starts comparing two versions, from the
    /// preview meshes stored in each, on a thread of its own with the server's time limit. Answers
    /// the job; `GET /compare/{job}` follows it and `DELETE /compare/{job}` cancels it.
    pub(super) fn version_compare(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, need(args, "path")?)?;
        let limit = {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.may_item(&d, c, &rel, ItemAction::OpenVersion, now()) {
                return Err(super::forbidden(format!("{rel}: comparing versions needs read access")));
            }
            u64::from(d.settings.versions.compare_seconds)
        };
        env.store.resolve(&c.scope, &rel, false, false)?;
        // `theirs` (the incoming side of a Git conflict), `main` (the file on its project's branch)
        // and `review:BRANCH` (on a review branch) come from Git; they're 0 in the job.
        let git_side = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| matches!(*s, "theirs" | "main") || s.starts_with("review:"));
        let number = |k: &str| -> Result<u64, HttpError> {
            let v = args.get(k);
            if git_side(k).is_some() {
                return Ok(0);
            }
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
        let read = |k: &str, n: u64| -> Result<Vec<u8>, HttpError> {
            if let Some(side) = git_side(k) {
                return self.git_bytes(env, &rel, side);
            }
            let (v, blob) = self.versions.find(&rel, n).ok_or_else(|| HttpError::new(404, format!("{rel}: no version {n}")))?;
            if v.size > MAX_COMPARED {
                return Err(HttpError::new(413, format!("{rel}: version {n} is too large to compare")));
            }
            std::fs::read(blob).map_err(|e| HttpError::new(500, format!("{rel}: version {n}: {e}")))
        };
        let (a, b) = (number("a")?, number("b")?);
        let (bytes_a, bytes_b) = (read("a", a)?, read("b", b)?);
        let busy = || HttpError::new(503, "the server is comparing other versions right now; try again in a moment").with_code("busy");
        let mut jobs = self.versions.compares.lock().map_err(|_| broken())?;
        jobs.retain(|_, j| j.outcome.lock().ok().and_then(|o| o.as_ref().map(|(_, at)| at.elapsed().as_secs() < KEEP_DONE)).unwrap_or(true));
        if self.versions.running.load(Ordering::Relaxed) >= MAX_RUNNING || jobs.len() >= MAX_JOBS {
            return Err(busy());
        }
        let id = format!("cmp-{:x}-{:x}", now(), self.versions.serial.fetch_add(1, Ordering::Relaxed));
        let job = Arc::new(Job {
            owner: c.id.clone(),
            path: rel.clone(),
            a,
            b,
            started: Instant::now(),
            limit,
            cancel: AtomicBool::new(false),
            progress: AtomicU32::new(0),
            outcome: Mutex::new(None),
        });
        let (mine, running) = (job.clone(), self.versions.running.clone());
        running.fetch_add(1, Ordering::Relaxed);
        let spawned = std::thread::Builder::new().name("solidcraft-compare".into()).spawn(move || {
            let job = mine;
            let deadline = job.started + Duration::from_secs(job.limit);
            let stop = || job.cancel.load(Ordering::Relaxed) || Instant::now() >= deadline;
            let progress = |f: f32| job.progress.store(f.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            let watch = solidcraft_engine::version_compare::Watch { stop: &stop, progress: &progress };
            // Both files are untrusted: a panic in the geometry is an error, never a dead server.
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                solidcraft_engine::version_compare::compare_design_bytes_watched(&bytes_a, &bytes_b, tolerance, &watch)
            }));
            let outcome = finished(&job, out);
            if let Ok(mut o) = job.outcome.lock()
                && o.is_none()
            {
                *o = Some((outcome, Instant::now()));
            }
            running.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_err() {
            self.versions.running.fetch_sub(1, Ordering::Relaxed);
            return Err(busy());
        }
        jobs.insert(id.clone(), job.clone());
        drop(jobs);
        Ok(job_json(&id, &job, None))
    }

    /// The caller's compare `id`; anyone else's is no such job.
    fn job(&self, c: &Caller, id: &str) -> Result<Arc<Job>, HttpError> {
        let jobs = self.versions.compares.lock().map_err(|_| broken())?;
        jobs.get(id).filter(|j| j.owner == c.id).cloned().ok_or_else(|| super::missing("compare", id))
    }

    /// `GET /compare/{job}`: how far it got; once it's done, its result (or why there's none),
    /// given once.
    pub(super) fn compare_status(&self, c: &Caller, id: &str) -> Result<Value, HttpError> {
        let job = self.job(c, id)?;
        // Past its limit and still not stopped (stuck between two checks): out of time anyway.
        if job.started.elapsed().as_secs() >= job.limit + GRACE {
            job.cancel.store(true, Ordering::Relaxed);
            if let Ok(mut o) = job.outcome.lock()
                && o.is_none()
            {
                *o = Some((Err(("timeout", out_of_time(job.limit))), Instant::now()));
            }
        }
        let outcome = job.outcome.lock().map_err(|_| broken())?.as_ref().map(|(o, _)| o.clone());
        if outcome.is_some()
            && let Ok(mut jobs) = self.versions.compares.lock()
        {
            jobs.remove(id);
        }
        Ok(job_json(id, &job, outcome))
    }

    /// `DELETE /compare/{job}`: stops it; its thread ends at its next check.
    pub(super) fn compare_cancel(&self, c: &Caller, id: &str) -> Result<Value, HttpError> {
        let job = self.job(c, id)?;
        job.cancel.store(true, Ordering::Relaxed);
        if let Ok(mut jobs) = self.versions.compares.lock() {
            jobs.remove(id);
        }
        Ok(json!({"job": id, "state": "cancelled", "path": job.path, "a": job.a, "b": job.b}))
    }

    /// `POST /reservations/{path}?open=true`: the caller is opening the file to edit. When its
    /// team reserves on open, it's reserved as by [`Self::reserve`]; reserved by someone else (or
    /// not theirs to change), it opens read-only. `opened` says which: `edit` or `read_only`.
    pub(super) fn reserve_on_open(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let t = now();
        let (on, may) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let on = Directory::team_of(&rel).and_then(|tid| d.teams.get(tid)).is_some_and(|tm| tm.reserve_on_open);
            (on, self.may_item(&d, c, &rel, ItemAction::Save, t))
        };
        let mut held = false;
        let mut out = if may && on {
            match self.reserve(env, c, &rel) {
                Ok(v) => v,
                Err(e) if matches!(e.code, Some("reserved" | "locked")) => {
                    held = true;
                    self.item_versions(c, &rel)?
                }
                Err(e) => return Err(e),
            }
        } else {
            self.item_versions(c, &rel)?
        };
        let theirs = held || out["reserved_by"].get("mine").is_some_and(|m| m == false);
        out["path"] = json!(rel);
        out["reserve_on_open"] = json!(on);
        out["opened"] = json!(if may && !theirs { "edit" } else { "read_only" });
        Ok(out)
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
        let lock = self.git_lock(c, &rel, true, false);
        let mut out = self.item_versions(c, &rel)?;
        out["path"] = json!(rel);
        if let Some(w) = lock {
            out["warning"] = json!(w);
        }
        Ok(out)
    }

    /// `DELETE /reservations/{path}[?mine=true]`: its holder releases it; anyone else with
    /// `reservations.break` there (or an admin) breaks it, which is audited and tells the holder.
    /// Nothing reserved, or `only_mine` and someone else's: nothing changes.
    pub(super) fn release(&self, env: &Env, c: &Caller, path: &str, only_mine: bool) -> Result<Value, HttpError> {
        let rel = self.seen_file(env, c, path)?;
        let Some(r) = self.versions.reservation(&rel).filter(|r| !only_mine || r.by == c.id) else {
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
        let lock = self.git_lock(c, &rel, false, r.by != c.id);
        let mut out = self.item_versions(c, &rel)?;
        out["path"] = json!(rel);
        if let Some(w) = lock {
            out["warning"] = json!(w);
        }
        Ok(out)
    }
}

/// `t` (Unix seconds) as `2026-12-19 14:03 UTC`, for messages people read.
fn utc(t: u64) -> String {
    let (y, m, d) = super::git::civil((t / 86_400) as i64);
    let s = t % 86_400;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", s / 3600, s % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_messages_read_as_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_797_728_414), "2026-12-20 01:00 UTC");
    }

    #[test]
    fn a_compare_too_big_to_send_says_so() {
        let result = solidcraft_engine::version_compare::VersionCompare { pieces: vec![], bodies: vec![], tolerance: 0.01, limited: false };
        assert!(sent(&result, 1 << 20).is_ok());
        let (code, message) = sent(&result, 10).unwrap_err();
        assert_eq!(code, "too_large");
        assert!(message.contains("too much geometry"), "{message}");
    }

    #[test]
    fn unchanged_bytes_make_no_version_and_are_kept_once() {
        let root = std::env::temp_dir().join(format!("solidcraft-versions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let v = Versions::open(&root).unwrap();
        let a = root.join("a.bin");
        std::fs::write(&a, b"one").unwrap();
        let s = v.keep(&a).unwrap();
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("ann"), 10, String::new(), None, None).unwrap(), Some(1));
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("ann"), 11, String::new(), None, None).unwrap(), None, "same bytes: no new version");
        std::fs::write(&a, b"two").unwrap();
        let s2 = v.keep(&a).unwrap();
        assert_eq!(v.add("teams/t/x.solidcraft", &s2, Some("bob"), 12, String::new(), None, Some("\"3-1\"".into())).unwrap(), Some(2));
        // Making version 1 current again is a new version with the same bytes as 1.
        assert_eq!(v.add("teams/t/x.solidcraft", &s, Some("bob"), 13, "back".into(), Some(1), None).unwrap(), Some(3));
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
        // An insert reference pins a version by the file's ETag after that save, or by the ETag an
        // old version is downloaded with.
        assert!(pins("\"3-1\"", &found) && pins("W/\"3-1\"", &found));
        assert!(pins(&format!("\"v2-{}\"", &found.hash[..16]), &found));
        assert!(!pins("\"v2-\"", &found) && !pins("\"3-2\"", &found) && !pins(&format!("\"v1-{}\"", &found.hash[..16]), &found));
        // Dropping never takes the newest; the rest go as picked.
        assert_eq!(again.drop_versions("teams/u/x.solidcraft", |_, _| true).unwrap(), [1, 2]);
        assert_eq!(again.list("teams/u/x.solidcraft").iter().map(|x| x.n).collect::<Vec<_>>(), [3]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
