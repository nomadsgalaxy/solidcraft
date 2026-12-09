//! The trash, `--state/trash/<id>/`: a deleted file or folder (`item`) and `meta.json` (its path,
//! who deleted it, when, its team). Outside `--dir`, so it's never served or listed. Items older
//! than the retention setting go whenever the trash is used.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::super::http::HttpError;

const DIR: &str = "trash";
const ITEM: &str = "item";
const META: &str = "meta.json";
/// The most items listed.
const MAX_LISTED: usize = 10_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Meta {
    pub id: String,
    /// Where it was, relative to `--dir`.
    pub path: String,
    pub kind: String,
    pub by: String,
    pub time: u64,
    pub size: u64,
    #[serde(default)]
    pub team: Option<String>,
}

pub struct Trash {
    dir: PathBuf,
}

fn io(what: &str, e: std::io::Error) -> HttpError {
    HttpError::new(500, format!("{what}: {e}"))
}

/// Bytes under `p` (a file or a folder), not following links.
pub fn size_of(p: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(p) else { return 0 };
    if meta.is_dir() { std::fs::read_dir(p).map(|d| d.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0) } else { meta.len() }
}

/// `from` moved to `to`: a rename, or a copy and a remove across filesystems.
pub fn move_item(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_all(from, to)?;
    if from.is_dir() { std::fs::remove_dir_all(from) } else { std::fs::remove_file(from) }
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else if meta.is_file() {
        std::fs::copy(from, to).map(|_| ())
    } else {
        // Links stay behind: the trash keeps files and folders only.
        Ok(())
    }
}

impl Trash {
    pub fn open(state: &Path) -> Result<Trash, String> {
        let dir = state.join(DIR);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Trash { dir })
    }

    /// Move `abs` (the item at `rel` in `--dir`) into the trash.
    pub fn put(&self, abs: &Path, rel: &str, by: &str, team: Option<&str>, now: u64) -> Result<Meta, HttpError> {
        let id = solidcraft_control::server::new_token()
            .map(|t| t.chars().take(16).collect::<String>())
            .ok_or_else(|| HttpError::new(500, "no random numbers for a trash id"))?;
        let slot = self.dir.join(&id);
        std::fs::create_dir(&slot).map_err(|e| io("the trash", e))?;
        let kind = if abs.is_dir() { "folder" } else { "file" };
        let meta =
            Meta { id, path: rel.to_string(), kind: kind.into(), by: by.into(), time: now, size: size_of(abs), team: team.map(str::to_string) };
        let text = serde_json::to_vec_pretty(&meta).map_err(|e| HttpError::new(500, e.to_string()))?;
        std::fs::write(slot.join(META), text).map_err(|e| io("the trash", e))?;
        if let Err(e) = move_item(abs, &slot.join(ITEM)) {
            let _ = std::fs::remove_dir_all(&slot);
            return Err(io(rel, e));
        }
        Ok(meta)
    }

    /// Every item, newest first; those older than `days` are purged on the way.
    pub fn list(&self, days: u32, now: u64) -> Vec<Meta> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return out };
        for e in entries.flatten().take(MAX_LISTED) {
            let Some(meta) = std::fs::read(e.path().join(META)).ok().and_then(|b| serde_json::from_slice::<Meta>(&b).ok()) else { continue };
            if now.saturating_sub(meta.time) > u64::from(days) * 24 * 3600 {
                let _ = std::fs::remove_dir_all(e.path());
                continue;
            }
            out.push(meta);
        }
        out.sort_by_key(|m| std::cmp::Reverse(m.time));
        out
    }

    pub fn get(&self, id: &str) -> Option<Meta> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        std::fs::read(self.dir.join(id).join(META)).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    /// Put item `meta` back under `root`: at its path, or next to it as `name (restored)` when
    /// that's taken. Answers the path it went to.
    pub fn restore(&self, meta: &Meta, root: &Path) -> Result<String, HttpError> {
        let mut rel = meta.path.clone();
        if root.join(&rel).exists() {
            let (dir, name) = rel.rsplit_once('/').map_or(("", rel.as_str()), |(d, n)| (d, n));
            let restored = match name.rsplit_once('.') {
                Some((stem, ext)) if meta.kind == "file" => format!("{stem} (restored).{ext}"),
                _ => format!("{name} (restored)"),
            };
            rel = if dir.is_empty() { restored } else { format!("{dir}/{restored}") };
            if root.join(&rel).exists() {
                return Err(HttpError::new(409, format!("{rel}: taken too; move it first")));
            }
        }
        let target = root.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io(&rel, e))?;
        }
        let slot = self.dir.join(&meta.id);
        move_item(&slot.join(ITEM), &target).map_err(|e| io(&rel, e))?;
        let _ = std::fs::remove_dir_all(&slot);
        Ok(rel)
    }

    pub fn purge(&self, id: &str) -> Result<(), HttpError> {
        let meta = self.get(id).ok_or_else(|| HttpError::new(404, "no such item in the trash"))?;
        std::fs::remove_dir_all(self.dir.join(&meta.id)).map_err(|e| io("the trash", e))
    }

    /// Bytes the trash holds.
    pub fn bytes(&self) -> u64 {
        size_of(&self.dir)
    }
}
