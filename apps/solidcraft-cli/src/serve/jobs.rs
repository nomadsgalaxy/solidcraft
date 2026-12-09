//! Optional background jobs of a SolidCraft Server (docs/solidcraft-server.md "Background jobs"),
//! each on a thread of its own, never in a request's way:
//!
//! - **History** (`--history-every MINUTES`): when the data folder is a git checkout, every change
//!   in it is committed, so a deleted or overwritten design can be got back. It calls the `git`
//!   program. Teams' own version history (a later Teams phase) replaces this when it lands.
//! - **Import** (`--import-command PROGRAM`): files of other formats in a folder are converted to
//!   designs by an external converter (Dutchman, for one), called as a separate program. Each
//!   source is converted again only when its content changes, a design someone edited after its
//!   import is never replaced, and a failed conversion publishes nothing.
//!
//! Both take `--jobs-lock FILE` when given: history skips its round while another program (an
//! rsync, a converter of its own) holds the lock, and import holds it while it publishes.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Paths named in a history commit's message.
const MESSAGE_PATHS: usize = 40;
/// Files one import round looks at, at most.
const MAX_FILES: usize = 100_000;
/// Folders deep, at most.
const MAX_DEPTH: usize = 64;
/// The ledger's name in `--state`.
pub const LEDGER: &str = "imports.json";

/// Hold `lock` (blocking with `wait`, else only if free) while `f` runs; no lock file, no wait.
fn locked<T>(lock: Option<&Path>, wait: bool, f: impl FnOnce() -> T) -> Result<Option<T>, String> {
    let Some(path) = lock else { return Ok(Some(f())) };
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if wait {
        file.lock().map_err(|e| format!("{}: {e}", path.display()))?;
    } else if file.try_lock().is_err() {
        return Ok(None);
    }
    let out = f();
    let _ = file.unlock();
    Ok(Some(out))
}

/// `f` with `lock` held, waiting for it.
fn hold<T>(lock: Option<&Path>, f: impl FnOnce() -> T) -> Result<T, String> {
    locked(lock, true, f)?.ok_or_else(|| "the lock was not taken".to_string())
}

fn every(name: &'static str, period: Duration, mut round: impl FnMut() -> Result<(), String> + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new()
        .name(format!("serve-{name}"))
        .spawn(move || {
            loop {
                std::thread::sleep(period);
                if let Err(e) = round() {
                    solidcraft_engine::note!("solidcraft serve: {name}: {e}");
                }
            }
        })
        .map(|_| ())
        .map_err(|e| format!("could not start the {name} job: {e}"))
}

/// The versioned history: `git add -A` and a commit when something changed.
pub struct History {
    pub dir: PathBuf,
    pub every: Duration,
    /// `Name <email>`.
    pub author: String,
    pub lock: Option<PathBuf>,
}

impl History {
    pub fn start(self) -> Result<(), String> {
        let ok = Command::new("git").arg("-C").arg(&self.dir).args(["rev-parse", "--is-inside-work-tree"]).output();
        if !ok.is_ok_and(|o| o.status.success()) {
            return Err(format!("--history-every: {} is not a git checkout (or git isn't installed)", self.dir.display()));
        }
        let (name, email) = self
            .author
            .split_once('<')
            .map(|(n, e)| (n.trim().to_string(), e.trim_end_matches('>').trim().to_string()))
            .filter(|(n, e)| !n.is_empty() && e.contains('@'))
            .ok_or_else(|| format!("--history-author {}: `Name <email>`", self.author))?;
        every("history", self.every, move || {
            // Another program holds the lock (an rsync, a converter): this round is skipped.
            locked(self.lock.as_deref(), false, || commit(&self.dir, &name, &email))?.unwrap_or(Ok(()))
        })
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).stdin(Stdio::null()).output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// One history round.
fn commit(dir: &Path, name: &str, email: &str) -> Result<(), String> {
    git(dir, &["add", "-A"])?;
    let changed = git(dir, &["diff", "--cached", "--name-status", "--no-renames"])?;
    let lines: Vec<&str> = changed.lines().filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return Ok(());
    }
    let mut message = format!("Autocommit: {} path(s) changed\n\n", lines.len());
    for l in lines.iter().take(MESSAGE_PATHS) {
        message.push_str(&l.replace('\t', " "));
        message.push('\n');
    }
    if lines.len() > MESSAGE_PATHS {
        message.push_str(&format!("… and {} more\n", lines.len() - MESSAGE_PATHS));
    }
    let (user, mail) = (format!("user.name={name}"), format!("user.email={email}"));
    git(dir, &["-c", &user, "-c", &mail, "commit", "-q", "--no-verify", "-m", &message])?;
    solidcraft_engine::note!("solidcraft serve: history: committed {} path(s)", lines.len());
    Ok(())
}

/// The scan-and-import hook.
pub struct Import {
    /// The data folder.
    pub root: PathBuf,
    /// Where sources are looked for, and where designs go (relative to the data folder).
    pub from: String,
    pub to: String,
    /// Source extensions, lower case without the dot.
    pub exts: Vec<String>,
    /// The converter and its arguments; `{in}` and `{out}` are the source and the design to write.
    pub command: Vec<String>,
    pub every: Duration,
    pub timeout: Duration,
    pub ledger: PathBuf,
    pub lock: Option<PathBuf>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Entry {
    /// The source's SHA-256 last tried.
    source: String,
    /// The design published from it (relative to the data folder), and its SHA-256 when published.
    #[serde(default)]
    output: String,
    #[serde(default)]
    output_hash: String,
    /// `ok`, `failed` or `kept` (the design was edited after its import, so it stays).
    status: String,
}

fn sha256(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(buf.get(..n)?);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The files under `dir` with one of `exts`, hidden entries and links skipped.
fn sources(dir: &Path, exts: &[String], depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if out.len() >= MAX_FILES {
            return;
        }
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(kind) = e.file_type() else { continue };
        let p = e.path();
        if kind.is_dir() && depth < MAX_DEPTH {
            sources(&p, exts, depth + 1, out);
        } else if kind.is_file() && p.extension().is_some_and(|x| exts.contains(&x.to_string_lossy().to_ascii_lowercase())) {
            out.push(p);
        }
    }
}

impl Import {
    pub fn start(self) -> Result<(), String> {
        if self.command.first().is_none_or(String::is_empty) {
            return Err("--import-command: the converter to run".into());
        }
        if self.exts.is_empty() {
            return Err("--import-ext: the source extensions to convert (f3d, step, …)".into());
        }
        for rel in [&self.from, &self.to] {
            if rel.split(['/', '\\']).any(|s| s == ".." || s.starts_with('.')) || Path::new(rel).is_absolute() {
                return Err(format!("--import-from/--import-to {rel}: a folder inside --dir"));
            }
        }
        every("import", self.every, move || self.round())
    }

    fn load(&self) -> HashMap<String, Entry> {
        std::fs::read(&self.ledger).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, ledger: &HashMap<String, Entry>) -> Result<(), String> {
        let tmp = self.ledger.with_extension("json.tmp");
        let text = serde_json::to_vec_pretty(ledger).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &self.ledger)).map_err(|e| format!("{}: {e}", self.ledger.display()))
    }

    /// One import round.
    fn round(&self) -> Result<(), String> {
        let from = self.root.join(&self.from);
        let mut found = Vec::new();
        sources(&from, &self.exts, 0, &mut found);
        found.sort();
        let mut ledger = self.load();
        for src in found {
            let Ok(rel_in) = src.strip_prefix(&self.root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            let Some(hash) = sha256(&src) else { continue };
            let entry = ledger.get(&rel_in).cloned().unwrap_or_default();
            if entry.source == hash {
                continue;
            }
            let Ok(under) = src.strip_prefix(&from) else { continue };
            let ext = solidcraft_engine::io::DESIGN_EXT;
            let mut rel_out = Path::new(&self.to).join(under).with_extension(ext).to_string_lossy().replace('\\', "/");
            // Another source already publishes that name (x.f3d and x.step): keep both.
            if ledger.iter().any(|(k, e)| *k != rel_in && e.output == rel_out) {
                rel_out = Path::new(&self.to).join(format!("{}.{ext}", under.to_string_lossy())).to_string_lossy().replace('\\', "/");
            }
            let out = self.root.join(&rel_out);
            // Someone edited (or made) that design since: it's theirs now.
            if out.exists() && sha256(&out).is_none_or(|h| h != entry.output_hash) {
                ledger.insert(rel_in, Entry { source: hash, output: rel_out, output_hash: entry.output_hash, status: "kept".into() });
                continue;
            }
            let (output_hash, status) = match self.convert(&src, &out) {
                Ok(()) => {
                    solidcraft_engine::note!("solidcraft serve: import: converted {rel_in}");
                    (sha256(&out).unwrap_or_default(), "ok")
                }
                Err(e) => {
                    solidcraft_engine::note!("solidcraft serve: import: {rel_in}: {e}");
                    (entry.output_hash.clone(), "failed")
                }
            };
            ledger.insert(rel_in, Entry { source: hash, output: rel_out, output_hash, status: status.into() });
            hold(self.lock.as_deref(), || self.save(&ledger))??;
        }
        hold(self.lock.as_deref(), || self.save(&ledger))?
    }

    /// Convert `src` into a hidden file beside `out`, then publish it under the lock.
    fn convert(&self, src: &Path, out: &Path) -> Result<(), String> {
        let dir = out.parent().ok_or("no folder")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let id = solidcraft_control::server::new_token().unwrap_or_default();
        let stage = dir.join(format!(".import-{}.{}", id.get(..12).unwrap_or("x"), solidcraft_engine::io::DESIGN_EXT));
        let args: Vec<String> =
            self.command.iter().skip(1).map(|a| a.replace("{in}", &src.to_string_lossy()).replace("{out}", &stage.to_string_lossy())).collect();
        let program = self.command.first().ok_or("no converter")?;
        let mut child = Command::new(program)
            .args(&args)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if started.elapsed() > self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&stage);
                return Err(format!("{program} took longer than {} s", self.timeout.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let made = std::fs::metadata(&stage).is_ok_and(|m| m.len() > 0);
        if !status.success() || !made {
            let _ = std::fs::remove_file(&stage);
            return Err(format!("{program} failed ({status}){}", if made { "" } else { ", no design written" }));
        }
        hold(self.lock.as_deref(), || std::fs::rename(&stage, out))?.map_err(|e| format!("{}: {e}", out.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn imports_convert_once_and_never_replace_an_edited_design() {
        let base = std::env::temp_dir().join(format!("solidcraft-serve-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("data");
        std::fs::create_dir_all(root.join("in/sub")).unwrap();
        std::fs::write(root.join("in/sub/a.f3d"), b"one").unwrap();
        std::fs::write(root.join("in/.hidden.f3d"), b"x").unwrap();
        let import = Import {
            root: root.clone(),
            from: "in".into(),
            to: "out".into(),
            exts: vec!["f3d".into()],
            // `cp {in} {out}` stands in for a converter.
            command: vec!["cp".into(), "{in}".into(), "{out}".into()],
            every: Duration::from_secs(3600),
            timeout: Duration::from_secs(30),
            ledger: base.join("imports.json"),
            lock: Some(base.join("jobs.lock")),
        };
        import.round().unwrap();
        let out = root.join("out/sub/a.sc");
        assert_eq!(std::fs::read(&out).unwrap(), b"one");
        assert!(!root.join("out/.hidden.sc").exists());
        // A changed source converts again.
        std::fs::write(root.join("in/sub/a.f3d"), b"two").unwrap();
        import.round().unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"two");
        // An edited design stays, even when its source changes.
        std::fs::write(&out, b"edited").unwrap();
        std::fs::write(root.join("in/sub/a.f3d"), b"three").unwrap();
        import.round().unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"edited");
        assert_eq!(import.load()["in/sub/a.f3d"].status, "kept");
        // A converter that fails publishes nothing.
        std::fs::write(root.join("in/b.f3d"), b"b").unwrap();
        let failing = Import { command: vec!["false".into()], ..import };
        failing.round().unwrap();
        assert!(!root.join("out/b.sc").exists());
        assert_eq!(failing.load()["in/b.f3d"].status, "failed");
        let _ = std::fs::remove_dir_all(&base);
    }
}
