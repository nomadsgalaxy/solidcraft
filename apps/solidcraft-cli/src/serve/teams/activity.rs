//! The activity feed (docs/teams-api.md "Activity and notifications"): `--state/activity.jsonl`,
//! one line per save, upload, delete, restore, move, comment and link change, and
//! `--state/notifications.json`, how far each person has read. Who sees a line is decided when
//! it's read, from their reach then.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};

const FILE: &str = "activity.jsonl";
const READ: &str = "notifications.json";
/// Past this size the oldest half of the feed goes.
const MAX_FILE: u64 = 16 << 20;
/// The most lines one query returns.
pub const MAX_LIMIT: usize = 500;

pub struct Activity {
    file: PathBuf,
    read_file: PathBuf,
    /// The next sequence number, and how far each person has read.
    state: Mutex<(u64, BTreeMap<String, u64>)>,
}

fn lines(file: &Path) -> Vec<Value> {
    match std::fs::metadata(file) {
        Ok(m) if m.len() <= MAX_FILE * 2 => {}
        _ => return Vec::new(),
    }
    std::fs::read_to_string(file).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

impl Activity {
    pub fn open(state: &Path) -> Activity {
        let file = state.join(FILE);
        let next = lines(&file).last().and_then(|v| v.get("seq").and_then(Value::as_u64)).unwrap_or(0) + 1;
        let read_file = state.join(READ);
        let read = std::fs::read(&read_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Activity { file, read_file, state: Mutex::new((next, read)) }
    }

    /// Append one line (`seq` and `time` added). The feed is a convenience: a line that can't be
    /// written doesn't fail the change it describes.
    pub fn add(&self, mut fields: Map<String, Value>, now: u64) {
        let Ok(mut st) = self.state.lock() else { return };
        fields.insert("seq".into(), json!(st.0));
        fields.insert("time".into(), json!(now));
        if std::fs::metadata(&self.file).is_ok_and(|m| m.len() > MAX_FILE) {
            let all = lines(&self.file);
            let keep: String = all.iter().skip(all.len() / 2).map(|v| format!("{v}\n")).collect();
            let tmp = self.file.with_extension("jsonl.tmp");
            if std::fs::write(&tmp, keep).is_ok() {
                let _ = std::fs::rename(&tmp, &self.file);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.file)
            && writeln!(f, "{}", Value::Object(fields)).is_ok()
        {
            st.0 += 1;
        }
    }

    /// Every line, newest first.
    pub fn all(&self) -> Vec<Value> {
        let _held = self.state.lock();
        let mut v = lines(&self.file);
        v.reverse();
        v
    }

    pub fn read_up_to(&self, user: &str) -> u64 {
        self.state.lock().ok().and_then(|s| s.1.get(user).copied()).unwrap_or(0)
    }

    pub fn mark_read(&self, user: &str, seq: Option<u64>) -> u64 {
        let Ok(mut st) = self.state.lock() else { return 0 };
        let upto = seq.unwrap_or(st.0.saturating_sub(1)).min(st.0.saturating_sub(1));
        let e = st.1.entry(user.to_string()).or_insert(0);
        *e = (*e).max(upto);
        let out = *e;
        if let Ok(text) = serde_json::to_vec(&st.1) {
            let tmp = self.read_file.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.read_file);
            }
        }
        out
    }
}

/// One activity line's fields.
pub fn line(actor: &str, kind: &str, path: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("actor".into(), json!(actor));
    m.insert("kind".into(), json!(kind));
    m.insert("team".into(), json!(super::Directory::team_of(path)));
    m.insert("path".into(), json!(path));
    m
}
