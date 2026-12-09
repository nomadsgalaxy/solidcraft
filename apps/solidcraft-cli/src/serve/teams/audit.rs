//! The Teams audit log, `--state/audit.jsonl`: one JSON line per change to users, roles, teams,
//! members, shares, grants, settings, tokens, sessions and the trash. Each line carries `prev`, the
//! SHA-256 of the line before it (64 zeros for the first), so an edited or removed line shows when
//! the chain is walked ([`verify`]).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const FILE: &str = "audit.jsonl";
/// The largest audit log read back (queries and the chain check).
const MAX_READ: u64 = 256 << 20;
const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub struct Audit {
    file: PathBuf,
    /// The next sequence number and the last line's hash.
    tail: Mutex<(u64, String)>,
}

fn hash(line: &str) -> String {
    Sha256::digest(line.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn read_lines(file: &Path) -> Result<Vec<String>, String> {
    match std::fs::metadata(file) {
        Ok(m) if m.len() > MAX_READ => return Err(format!("{}: larger than {} MB", file.display(), MAX_READ >> 20)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
        Ok(_) => {}
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(text.lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
}

impl Audit {
    pub fn open(state: &Path) -> Result<Audit, String> {
        let file = state.join(FILE);
        let lines = read_lines(&file)?;
        let tail = match lines.last() {
            Some(last) => {
                let seq = serde_json::from_str::<Value>(last).ok().and_then(|v| v.get("seq").and_then(Value::as_u64)).unwrap_or(lines.len() as u64);
                (seq + 1, hash(last))
            }
            None => (1, ZERO.to_string()),
        };
        Ok(Audit { file, tail: Mutex::new(tail) })
    }

    /// Append one line: `fields` plus `seq`, `time` and `prev`. A log that can't be written fails
    /// the change that asked for it.
    pub fn append(&self, mut fields: Map<String, Value>, now: u64) -> Result<u64, String> {
        let mut tail = self.tail.lock().map_err(|_| "the audit log lock is broken".to_string())?;
        let seq = tail.0;
        fields.insert("seq".into(), json!(seq));
        fields.insert("time".into(), json!(now));
        fields.insert("prev".into(), json!(tail.1));
        let line = Value::Object(fields).to_string();
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.file).map_err(|e| format!("the audit log: {e}"))?;
        writeln!(f, "{line}").map_err(|e| format!("the audit log: {e}"))?;
        *tail = (seq + 1, hash(&line));
        Ok(seq)
    }

    /// Lines matching every `(field, value)` given, oldest first, at most `limit` (the newest).
    pub fn query(&self, filters: &[(&str, &str)], since: u64, limit: usize) -> Result<Vec<Value>, String> {
        let _held = self.tail.lock().map_err(|_| "the audit log lock is broken".to_string())?;
        let mut out: Vec<Value> = read_lines(&self.file)?
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v.get("time").and_then(Value::as_u64).unwrap_or(0) >= since)
            .filter(|v| filters.iter().all(|(k, want)| v.get(*k).and_then(Value::as_str) == Some(want)))
            .collect();
        let skip = out.len().saturating_sub(limit);
        out.drain(..skip);
        Ok(out)
    }

    /// Walk the chain: `Ok(lines)` when whole, `Err(seq)` of the first line that doesn't follow.
    pub fn verify(&self) -> Result<Result<usize, u64>, String> {
        let _held = self.tail.lock().map_err(|_| "the audit log lock is broken".to_string())?;
        verify_file(&self.file)
    }
}

/// The chain check of the audit log at `file`.
pub fn verify_file(file: &Path) -> Result<Result<usize, u64>, String> {
    let lines = read_lines(file)?;
    let mut prev = ZERO.to_string();
    for (i, line) in lines.iter().enumerate() {
        let v: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let seq = v.get("seq").and_then(Value::as_u64).unwrap_or(i as u64 + 1);
        if v.get("prev").and_then(Value::as_str) != Some(prev.as_str()) || seq != i as u64 + 1 {
            return Ok(Err(seq));
        }
        prev = hash(line);
    }
    Ok(Ok(lines.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edited_or_removed_line_breaks_the_chain() {
        let dir = std::env::temp_dir().join(format!("solidcraft-teams-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audit = Audit::open(&dir).unwrap();
        for n in 0..3 {
            let mut m = Map::new();
            m.insert("action".into(), json!(format!("test.{n}")));
            audit.append(m, n).unwrap();
        }
        assert_eq!(audit.verify().unwrap(), Ok(3));
        // Reopened, it carries on the same chain.
        let again = Audit::open(&dir).unwrap();
        again.append(Map::new(), 9).unwrap();
        assert_eq!(again.verify().unwrap(), Ok(4));
        assert_eq!(again.query(&[("action", "test.1")], 0, 10).unwrap().len(), 1);
        let file = dir.join(FILE);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("test.1", "test.x")).unwrap();
        assert_eq!(verify_file(&file).unwrap(), Err(3));
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(&file, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        assert_eq!(verify_file(&file).unwrap(), Err(3));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
