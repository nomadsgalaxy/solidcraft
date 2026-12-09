//! Comments on files (docs/teams-api.md "Comments"), kept in `--state/comments.json` by path.
//! Text only: nothing here or in any client renders a comment as HTML.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::super::http::HttpError;

const FILE: &str = "comments.json";
const MAX_FILE: u64 = 64 << 20;
/// The longest comment, in characters.
pub const MAX_TEXT: usize = 4000;
/// The most comments on one file.
pub const MAX_PER_FILE: usize = 1000;
/// The most files with comments.
const MAX_FILES: usize = 100_000;
/// The largest coordinate a pin may have (millimetres).
const MAX_COORD: f64 = 1e7;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct View {
    pub eye: [f64; 3],
    pub target: [f64; 3],
    pub up: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub point: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
}

impl Pin {
    pub fn ok(&self) -> bool {
        let fine = |v: &[f64; 3]| v.iter().all(|x| x.is_finite() && x.abs() <= MAX_COORD);
        fine(&self.point)
            && self.normal.as_ref().is_none_or(fine)
            && self.view.as_ref().is_none_or(|v| fine(&v.eye) && fine(&v.target) && fine(&v.up))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Comment {
    pub id: String,
    pub path: String,
    pub author: String,
    pub time: u64,
    #[serde(default)]
    pub edited: Option<u64>,
    pub text: String,
    #[serde(default)]
    pub pin: Option<Pin>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub resolved_by: Option<String>,
    #[serde(default)]
    pub resolved_at: Option<u64>,
    #[serde(default)]
    pub mentions: Vec<String>,
}

/// Comment text as kept: 1 to [`MAX_TEXT`] characters, no control characters but newline and tab.
pub fn text(raw: &str) -> Result<String, HttpError> {
    let t = raw.trim();
    let n = t.chars().count();
    if n == 0 || n > MAX_TEXT {
        return Err(HttpError::new(400, format!("a comment is 1 to {MAX_TEXT} characters")).with_code("bad_request"));
    }
    if t.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(HttpError::new(400, "a comment can't hold control characters").with_code("bad_request"));
    }
    Ok(t.to_string())
}

/// The `@id`s in `text` (user-id characters after an `@` at a word's start).
pub fn mentioned(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut prev = ' ';
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '@' && !prev.is_alphanumeric() {
            let id: String = chars
                .get(i + 1..)
                .unwrap_or(&[])
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || "-_.".contains(**c))
                .collect::<String>()
                .to_lowercase();
            let id = id.trim_end_matches('.').to_string();
            if !id.is_empty() && !out.contains(&id) && out.len() < 20 {
                out.push(id);
            }
        }
        prev = *c;
    }
    out
}

pub struct Comments {
    file: PathBuf,
    by_path: Mutex<BTreeMap<String, Vec<Comment>>>,
}

fn lock_err() -> HttpError {
    HttpError::new(500, "the comments lock is broken")
}

impl Comments {
    pub fn open(state: &Path) -> Result<Comments, String> {
        let file = state.join(FILE);
        let by_path = match std::fs::metadata(&file) {
            Ok(m) if m.len() > MAX_FILE => return Err(format!("{}: too large", file.display())),
            Ok(_) => {
                let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        Ok(Comments { file, by_path: Mutex::new(by_path) })
    }

    fn save(&self, m: &BTreeMap<String, Vec<Comment>>) -> Result<(), HttpError> {
        let text = serde_json::to_vec(m).map_err(|e| HttpError::new(500, format!("could not write the comments: {e}")))?;
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, &self.file))
            .map_err(|e| HttpError::new(500, format!("could not keep the comments: {e}")))
    }

    pub fn list(&self, path: &str) -> Vec<Comment> {
        self.by_path.lock().ok().and_then(|m| m.get(path).cloned()).unwrap_or_default()
    }

    /// Change `path`'s comments with `f`, saved; answers what `f` answered.
    pub fn change<T>(&self, path: &str, f: impl FnOnce(&mut Vec<Comment>) -> Result<T, HttpError>) -> Result<T, HttpError> {
        let mut m = self.by_path.lock().map_err(|_| lock_err())?;
        if !m.contains_key(path) && m.len() >= MAX_FILES {
            return Err(HttpError::new(409, "this server keeps no more comments"));
        }
        let mut list = m.get(path).cloned().unwrap_or_default();
        let out = f(&mut list)?;
        let mut next = m.clone();
        if list.is_empty() {
            next.remove(path);
        } else {
            next.insert(path.to_string(), list);
        }
        self.save(&next)?;
        *m = next;
        Ok(out)
    }

    /// Follow a moved item: comments on `from` (or inside it) now belong to `to`.
    pub fn moved(&self, from: &str, to: &str) {
        if let Ok(mut m) = self.by_path.lock() {
            let keys: Vec<String> = m.keys().filter(|k| *k == from || k.starts_with(&format!("{from}/"))).cloned().collect();
            if keys.is_empty() {
                return;
            }
            for k in keys {
                if let Some(mut list) = m.remove(&k) {
                    let new = format!("{to}{}", k.get(from.len()..).unwrap_or(""));
                    for c in &mut list {
                        c.path = new.clone();
                    }
                    m.insert(new, list);
                }
            }
            let _ = self.save(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_mentions_and_pins_are_checked() {
        assert!(text("").is_err());
        assert!(text(&"x".repeat(MAX_TEXT + 1)).is_err());
        assert!(text("a\u{7}b").is_err());
        assert_eq!(text(" <b>hi</b>\n").unwrap(), "<b>hi</b>", "kept as text, never cleaned up as HTML");
        assert_eq!(mentioned("hi @Bob and @ann.lee. mail x@y.org @bob"), ["bob", "ann.lee"]);
        let pin = |p: [f64; 3]| Pin { point: p, normal: None, view: None };
        assert!(pin([1.0, 2.0, 3.0]).ok());
        assert!(!pin([f64::NAN, 0.0, 0.0]).ok());
        assert!(!pin([1e9, 0.0, 0.0]).ok());
    }
}
