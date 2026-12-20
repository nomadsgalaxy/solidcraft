//! A STEP beside every design (docs/design/hub-sources.md, "A STEP beside every design"): when a
//! save makes a new version of a design in a team, the server exports it to STEP with its own
//! engine, keeps the STEP with that version, and writes it next to the design as `<name>.step`, so
//! people and programs without SolidCraft can open it. On a project linked to Git, the sync
//! commits it with the design.
//!
//! The export runs this program (`solidcraft-cli run --in DESIGN --out STEP`) as a child process,
//! one at a time and within the compare time limit, so a huge or hostile design can't stall or
//! crash the server. A failed export never blocks the save: the version says why its STEP is
//! missing, and it's tried again later.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::directory::Directory;
use super::{Env, Teams, now};

/// What became of a version's STEP.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Step {
    /// The STEP's SHA-256: its name among the kept versions' bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// Why there's no STEP, or why the one beside the design isn't this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Exports tried.
    #[serde(default)]
    pub tries: u32,
    /// When the last one ended.
    #[serde(default)]
    pub at: u64,
}

/// Exports tried for one version before it's left as missing.
const TRIES: u32 = 3;
/// How long after a failure the next try waits.
const RETRY_SECS: u64 = 3600;
/// How often every design is looked at for a missing STEP.
const SWEEP_SECS: u64 = 600;
/// The most versions waiting for an export; the sweep picks up the rest later.
const QUEUE: usize = 1000;

/// The file next to the design at `rel` that holds its STEP: same folder, same name.
pub fn beside(rel: &str) -> Option<String> {
    let (stem, _) = rel.rsplit_once('.')?;
    (!stem.is_empty() && !stem.ends_with('/')).then(|| format!("{stem}.step"))
}

struct Running {
    rel: String,
    n: u64,
    child: Child,
    work: PathBuf,
    deadline: Instant,
    limit: u64,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<String>,
    running: Option<Running>,
    swept: u64,
}

/// The exports waiting and the one running.
#[derive(Default)]
pub struct Steps(Mutex<Queue>);

impl Drop for Steps {
    fn drop(&mut self) {
        if let Ok(q) = self.0.get_mut()
            && let Some(r) = q.running.as_mut()
        {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }
}

impl Teams {
    /// Whether designs at `rel` keep a STEP beside them: in a team, unless the team turned it off.
    fn step_on(d: &Directory, rel: &str) -> bool {
        solidcraft_engine::io::is_design_path(rel)
            && Directory::team_of(rel).and_then(|t| d.teams.get(t)).is_some_and(|t| t.step_beside.unwrap_or(true))
    }

    /// After a save made a new version of `rel`: its STEP is made next.
    pub(super) fn step_queue(&self, rel: &str) {
        if let Ok(mut q) = self.steps.0.lock()
            && q.waiting.len() < QUEUE
            && !q.waiting.iter().any(|r| r == rel)
        {
            q.waiting.push_back(rel.to_string());
        }
    }

    /// Moves the exports along: ends the one running when it's done or out of time, now and then
    /// queues every design whose newest version lacks a STEP, and starts the next. Runs on every
    /// call, so it never blocks: an export is a child process.
    pub(super) fn step_tick(&self, env: &Env) {
        // The directory first: the item reply holds it while it asks about the queue.
        let Ok(d) = self.dir.lock().map(|d| d.clone()) else { return };
        let Ok(mut q) = self.steps.0.lock() else { return };
        if let Some(r) = q.running.as_mut() {
            let ended = match r.child.try_wait() {
                Ok(Some(status)) if status.success() => Some(Ok(())),
                Ok(Some(_)) => Some(Err(last_line(&r.work.join("err.txt")).unwrap_or_else(|| "the export failed".into()))),
                Ok(None) if Instant::now() >= r.deadline => {
                    let _ = r.child.kill();
                    let _ = r.child.wait();
                    Some(Err(format!("the export took longer than {} seconds (the compare limit), so it was stopped", r.limit)))
                }
                Ok(None) => None,
                Err(e) => Some(Err(e.to_string())),
            };
            match ended {
                None => return,
                Some(result) => {
                    if let Some(r) = q.running.take() {
                        self.step_done(env, &r, result);
                        let _ = std::fs::remove_dir_all(&r.work);
                    }
                }
            }
        }
        let t = now();
        if t.saturating_sub(q.swept) >= SWEEP_SECS {
            q.swept = t;
            for rel in self.versions.paths() {
                if q.waiting.len() >= QUEUE {
                    break;
                }
                let Some(v) = self.versions.list(&rel).pop() else { continue };
                let due = match &v.step {
                    None => true,
                    Some(s) => s.hash.is_none() && s.tries < TRIES && t.saturating_sub(s.at) >= RETRY_SECS,
                };
                if due && Self::step_on(&d, &rel) && !q.waiting.iter().any(|r| *r == rel) {
                    q.waiting.push_back(rel);
                }
            }
        }
        while let Some(rel) = q.waiting.pop_front() {
            if let Some(r) = self.step_start(env, &d, &rel) {
                q.running = Some(r);
                break;
            }
        }
    }

    /// Starts exporting the newest version of `rel` (a save while it waited only moves it on),
    /// unless it has its STEP or the team turned STEPs off.
    fn step_start(&self, env: &Env, d: &Directory, rel: &str) -> Option<Running> {
        let v = self.versions.list(rel).pop()?;
        let n = v.n;
        if !Self::step_on(d, rel) || v.step.as_ref().is_some_and(|s| s.hash.is_some()) {
            return None;
        }
        let blob = self.versions.blob_path(&v.hash);
        let work = self.state.join("steps").join(format!("{n}-{}", &v.hash[..v.hash.len().min(16)]));
        let _ = std::fs::remove_dir_all(&work);
        let fail = |e: String| {
            let _ = self.versions.set_step(rel, n, |s| {
                s.error = Some(e);
                s.tries = s.tries.saturating_add(1);
                s.at = now();
            });
        };
        if let Err(e) = std::fs::create_dir_all(&work) {
            fail(e.to_string());
            return None;
        }
        let ext = rel.rsplit_once('.').map_or("solidcraft", |(_, e)| e);
        let input = work.join(format!("design.{ext}"));
        if std::fs::hard_link(&blob, &input).or_else(|_| std::fs::copy(&blob, &input).map(|_| ())).is_err() {
            fail("the version's bytes are gone".into());
            return None;
        }
        let err = std::fs::File::create(work.join("err.txt")).ok();
        let exe = std::env::current_exe().map_err(|e| e.to_string());
        let limit = u64::from(d.settings.versions.compare_seconds);
        let child = exe.and_then(|exe| {
            Command::new(exe)
                .args(["run", "--quiet", "--in"])
                .arg(&input)
                .arg("--out")
                .arg(work.join("out.step"))
                .current_dir(&work)
                .env("SOLIDCRAFT_GPU", "cpu")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(err.map_or_else(Stdio::null, Stdio::from))
                .spawn()
                .map_err(|e| e.to_string())
        });
        let _ = env;
        match child {
            Ok(child) => Some(Running { rel: rel.to_string(), n, child, work, deadline: Instant::now() + Duration::from_secs(limit), limit }),
            Err(e) => {
                fail(format!("the export couldn't start: {e}"));
                let _ = std::fs::remove_dir_all(&work);
                None
            }
        }
    }

    /// Keeps the STEP an export made with its version, and puts it beside the design while that's
    /// still the newest version, unless a different STEP someone else saved is there.
    fn step_done(&self, env: &Env, r: &Running, result: Result<(), String>) {
        let out = r.work.join("out.step");
        let kept = result.and_then(|()| match std::fs::metadata(&out) {
            Ok(m) if m.len() > 0 => self.versions.keep(&out).map_err(|e| e.message),
            _ => Err("the design has no bodies to export".into()),
        });
        let staged = match kept {
            Ok(s) => s,
            Err(e) => {
                let _ = self.versions.set_step(&r.rel, r.n, |s| {
                    s.error = Some(e);
                    s.tries = s.tries.saturating_add(1);
                    s.at = now();
                });
                return;
            }
        };
        let hash = staged.hash.clone();
        let mut note = None;
        let newest = self.versions.list(&r.rel).last().is_some_and(|v| v.n == r.n);
        if newest && let Some(side) = beside(&r.rel) {
            let target = env.root.join(&side);
            // Ours when it's absent or holds a STEP one of this design's versions made.
            let ours = match self.versions_digest(&target) {
                None => true,
                Some(h) => {
                    h == hash || self.versions.list(&r.rel).iter().any(|v| v.step.as_ref().and_then(|s| s.hash.as_deref()) == Some(h.as_str()))
                }
            };
            if ours {
                let tmp = target.with_extension("step.tmp");
                let put = std::fs::copy(self.versions.blob_path(&hash), &tmp).and_then(|_| std::fs::rename(&tmp, &target));
                if let Err(e) = put {
                    let _ = std::fs::remove_file(&tmp);
                    note = Some(format!("the STEP is kept with the version, but writing {side} failed: {e}"));
                }
            } else {
                note = Some(format!("{side} is a STEP someone else saved, so it was left as it is"));
            }
        }
        let _ = self.versions.set_step(&r.rel, r.n, |s| {
            s.hash = Some(hash);
            s.error = note;
            s.tries = s.tries.saturating_add(1);
            s.at = now();
        });
    }

    fn versions_digest(&self, path: &Path) -> Option<String> {
        path.is_file().then(|| super::versions::digest(path).ok().map(|(h, _)| h)).flatten()
    }

    /// What the item reply says about the STEP beside the design at `rel`: where it is, and
    /// whether it's `ready`, `pending`, `missing` (with why) or `off`. Null for other files.
    pub(super) fn step_json(&self, d: &Directory, rel: &str) -> Value {
        if !solidcraft_engine::io::is_design_path(rel) || Directory::team_of(rel).is_none() {
            return Value::Null;
        }
        let Some(side) = beside(rel) else { return Value::Null };
        if !Self::step_on(d, rel) {
            return json!({"path": side, "state": "off"});
        }
        let v = self.versions.list(rel).pop();
        let busy = self.steps.0.lock().is_ok_and(|q| q.waiting.iter().any(|r| r == rel) || q.running.as_ref().is_some_and(|x| x.rel == rel));
        let step = v.as_ref().and_then(|v| v.step.clone());
        let state = match (&step, busy) {
            (Some(s), _) if s.hash.is_some() => "ready",
            (_, true) | (None, _) => "pending",
            (Some(_), false) => "missing",
        };
        json!({
            "path": side,
            "state": state,
            "version": v.map(|v| v.n),
            "error": step.and_then(|s| s.error),
        })
    }
}

/// The last line a failed export wrote, for the person.
fn last_line(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    Some(line.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_sits_beside_its_design() {
        assert_eq!(beside("teams/a/p/arm.solidcraft").as_deref(), Some("teams/a/p/arm.step"));
        assert_eq!(beside("teams/a/arm.v2.sc").as_deref(), Some("teams/a/arm.v2.step"));
        assert_eq!(beside("teams/a/.solidcraft"), None);
        assert_eq!(beside("noext"), None);
    }
}
