//! `/s/<token>/…`: what a share link's holder reaches (docs/teams-api.md, "`/s/`"). Anonymous by
//! design: nothing here reads who is signed in, and every answer reaches only the link's target.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use solidcraft_engine::io::vfs::PathScope;

use super::super::files::Store;
use super::super::http::{self, Head, HttpError, Response};
use super::links::{self, Link, Mode};
use super::{Teams, now};

/// The one answer for every link that doesn't work, whatever the reason.
fn gone() -> HttpError {
    HttpError::new(404, "no such link")
}
/// The one answer for a path the link doesn't reach; it names no path.
fn no_file() -> HttpError {
    HttpError::new(404, "no such file")
}

fn limited(wait: u64) -> Response {
    Response::error(&HttpError::new(429, format!("too many requests; try again in {wait} seconds")).with_code("rate_limited"))
        .with("Retry-After", wait.to_string())
}

/// `rel` inside link `l`'s target, or `None` when it leads anywhere else.
fn inside(l: &Link, rel: &str) -> Option<String> {
    if rel.is_empty() {
        return Some(l.path.clone());
    }
    if l.kind != "folder" || rel.starts_with('/') || rel.contains('\\') || rel.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return None;
    }
    Some(format!("{}/{rel}", l.path))
}

/// A download's `Content-Disposition`, safe for any file name.
pub fn disposition(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' { c } else { '_' }).collect();
    let encoded: String =
        name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

impl Teams {
    /// One `/s/<token>/<what>` request from `client`.
    pub fn public(&self, root: &Path, store: &Store, head: &Head, token: &str, what: &str, client: &str) -> Response {
        let t = now();
        if let Err(wait) = self.links.limits().request(client, t) {
            return limited(wait);
        }
        let live = self.links.by_token(token).filter(|l| self.dir.lock().is_ok_and(|d| self.link_live(&d, l, t)));
        let Some(link) = live else {
            let mut lim = self.links.limits();
            if let Some(wait) = lim.client_blocked(client, t) {
                return limited(wait);
            }
            lim.refused(client, t);
            return Response::error(&gone());
        };
        if let Some(p) = &link.password {
            if let Some(wait) = self.links.limits().link_locked(&link.id, t) {
                return limited(wait);
            }
            let given = head.header("x-link-password").unwrap_or("");
            // No password yet is the page asking for one, not a guess.
            if given.is_empty() {
                return Response::error(&HttpError::new(401, "this link has a password").with_code("password"));
            }
            // Browsers can't send every password as a header value (emoji, spaces at either end), so
            // a client may percent-encode its UTF-8 and say so.
            let decoded = match head.header("x-link-password-encoding") {
                Some(e) if e.eq_ignore_ascii_case("percent") => http::percent_decode(given),
                Some(_) => None,
                None => Some(given.to_string()),
            };
            if !decoded.is_some_and(|given| links::password_ok(p, &given)) {
                self.links.limits().wrong_password(&link.id, t);
                return Response::error(&HttpError::new(401, "this link has a password").with_code("password"));
            }
        }
        if head.method != "GET" && head.method != "HEAD" {
            return Response::error(&HttpError::new(405, "GET only"));
        }
        self.serve_link(root, store, head, &link, what).unwrap_or_else(|e| Response::error(&e))
    }

    fn serve_link(&self, root: &Path, store: &Store, head: &Head, link: &Link, what: &str) -> Result<Response, HttpError> {
        let rel = head.query.iter().find(|(k, _)| k == "path").map_or("", |(_, v)| v.as_str());
        let full = inside(link, rel).ok_or_else(no_file)?;
        // The target only, without the team's private projects inside it.
        let private: Vec<PathBuf> = self
            .dir
            .lock()
            .ok()
            .and_then(|d| {
                d.teams
                    .get(&link.team)
                    .map(|t| t.projects.iter().filter(|(_, p)| p.private).map(|(id, _)| format!("teams/{}/{id}", link.team)).collect::<Vec<_>>())
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.starts_with(&format!("{}/", link.path)))
            .map(|p| root.join(p))
            .collect();
        let scope = PathScope::new(Vec::<PathBuf>::new()).with_read_only([root.join(&link.path)]).with_denied(private);
        // Through links too: what `full` resolves to stays inside what the link's path resolves to.
        let (target, real) = (std::fs::canonicalize(root.join(&link.path)), std::fs::canonicalize(root.join(&full)));
        if !matches!((&target, &real), (Ok(t), Ok(r)) if r.starts_with(t)) {
            return Err(no_file());
        }
        match what {
            "info" => {
                let team_name = self.dir.lock().ok().and_then(|d| d.teams.get(&link.team).map(|t| t.name.clone()));
                self.links.opened(&link.id, now());
                Ok(Response::json(
                    200,
                    &json!({"name": link.path.rsplit('/').next().unwrap_or(""), "kind": link.kind, "mode": link.mode, "expires": link.expires, "team_name": team_name}),
                ))
            }
            "folder" => {
                if link.kind != "folder" {
                    return Err(no_file());
                }
                let listed = store.folder(&scope, &full).map_err(|_| no_file())?;
                let http::Body::Bytes(bytes) = &listed.body else { return Err(no_file()) };
                let mut v: Value = serde_json::from_slice(bytes).map_err(|_| no_file())?;
                // Paths relative to the link's target: the team's layout above it is never sent.
                let strip = |p: &str| p.strip_prefix(&link.path).unwrap_or("").trim_start_matches('/').to_string();
                v["path"] = json!(rel);
                for key in ["folders", "files"] {
                    if let Some(list) = v.get_mut(key).and_then(Value::as_array_mut) {
                        for e in list {
                            let p = strip(e["path"].as_str().unwrap_or(""));
                            e["path"] = json!(p);
                        }
                    }
                }
                Ok(Response::json(200, &v))
            }
            "preview" | "thumbnail" | "download" => {
                let file = store.resolve(&scope, &full, false, false).map_err(|_| no_file())?;
                if what == "download" {
                    if link.mode != Mode::Download {
                        return Err(HttpError::new(403, "this link is for viewing only").with_code("view_only"));
                    }
                    let name = full.rsplit('/').next().unwrap_or("design");
                    return store.get(&scope, &full).map(|r| r.with("Content-Disposition", disposition(name))).map_err(|_| no_file());
                }
                let bytes =
                    solidcraft_engine::io::vfs::read(&file.to_string_lossy(), solidcraft_engine::io::MAX_DESIGN_BYTES).map_err(|_| no_file())?;
                if what == "preview" {
                    let p = solidcraft_engine::io::read_design_preview(&bytes).ok_or_else(|| HttpError::new(404, "saved without a preview"))?;
                    Ok(Response::json(200, &json!({"meshes": p.meshes})))
                } else {
                    let png = solidcraft_engine::io::read_design_thumbnail(&bytes).ok_or_else(|| HttpError::new(404, "saved without a picture"))?;
                    Ok(Response::new(200, "image/png", png))
                }
            }
            _ => Err(HttpError::new(404, "no such call")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_name_cant_break_the_header() {
        let d = disposition("a\"\r\nSet-Cookie: x=y.sc");
        assert!(!d.contains('\r') && !d.contains('\n'), "{d}");
        assert_eq!(d, "attachment; filename=\"a___Set-Cookie: x=y.sc\"; filename*=UTF-8''a%22%0D%0ASet-Cookie%3A%20x%3Dy.sc");
        assert!(disposition("plaque é.sc").starts_with("attachment; filename=\"plaque _.sc\""));
        let l = Link {
            id: "l".into(),
            digest: String::new(),
            team: "t".into(),
            path: "teams/t/box".into(),
            kind: "folder".into(),
            mode: Mode::View,
            by: "a".into(),
            time: 0,
            expires: 1,
            password: None,
            state: links::State::Active,
            decided_by: None,
            decided_at: None,
            opened: 0,
            last_opened: None,
        };
        assert_eq!(inside(&l, "a/b.sc").as_deref(), Some("teams/t/box/a/b.sc"));
        for bad in ["../x.sc", "a/../../x.sc", "/etc/passwd", "a\\..\\x", "a//b", "./a"] {
            assert_eq!(inside(&l, bad), None, "{bad}");
        }
    }
}
