//! Phase 2's signed-in calls (docs/teams-api.md "Phase 2: collaboration"): comments, share links,
//! the activity feed and notifications, and where a member's role comes from.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::super::access::Reach;
use super::super::http::HttpError;
use super::comments::{self, Comment, Pin};
use super::directory::{self, Ability, Directory, GlobalRole, Level, SharePolicy, TeamRole, UserState};
use super::links::{self, Link, Mode};
use super::{Caller, Env, Teams, arg, bad, broken, enum_name, forbidden, line, missing, need, now, num, parse};

/// Whether `r` sees `rel` at all (view, read or write, not denied). Text only: it decides what a
/// feed shows, never what may be opened.
pub fn sees(r: &Reach, rel: &str) -> bool {
    if r.admin {
        return true;
    }
    let under = |p: &String| p.is_empty() || rel == p || rel.starts_with(&format!("{p}/"));
    // `home` is in `write` already; an empty reach (Reach::default) sees nothing.
    !r.deny.iter().any(under) && (r.write.iter().any(under) || r.read.iter().any(under) || r.view.iter().any(under))
}

/// A folder row `r` can't open: a private project they're not on (or a folder a deny entry left
/// nothing in), listed only because something inside it reaches them. What's inside is reached
/// another way (Shared with me, a granted folder), so listing it would be a dead end that also
/// gives away its name.
pub fn dead_end(r: &Reach, rel: &str) -> bool {
    let under = |p: &String| rel == p || rel.starts_with(&format!("{p}/"));
    r.deny.iter().any(under) && super::directory::level_at(r, rel) == super::directory::Level::None
}

fn new_id(prefix: &str) -> Result<String, HttpError> {
    solidcraft_control::server::new_token()
        .map(|t| format!("{prefix}{}", t.chars().take(12).collect::<String>()))
        .ok_or_else(|| HttpError::new(500, "no random numbers"))
}

impl Teams {
    /// One audit line for `c`.
    pub(super) fn log(&self, c: &Caller, mut l: Map<String, Value>) -> Result<(), HttpError> {
        l.insert("actor".into(), json!(if c.token { "token" } else { c.id.as_str() }));
        l.insert("via".into(), json!(c.via));
        self.audit.append(l, now()).map(|_| ()).map_err(|e| HttpError::new(500, e))
    }

    /// One activity line: `kind` by `c` on `path` (`to`: a move's new path), for `notify`.
    pub(super) fn act(&self, actor: &str, kind: &str, path: &str, to: Option<&str>, detail: Value, notify: Vec<String>) {
        // A move, a restore or a delete can change which designs insert which.
        self.presence.files_changed();
        let mut l = super::activity::line(actor, kind, path);
        l.insert("to".into(), json!(to));
        l.insert("detail".into(), detail);
        let mut notify: Vec<String> = notify.into_iter().filter(|u| u != actor).collect();
        notify.sort();
        notify.dedup();
        l.insert("notify".into(), json!(notify));
        self.activity.add(l, now());
    }

    /// A file's save, upload or delete through the files API, for the feed.
    pub fn file_changed(&self, c: &Caller, kind: &str, rel: &str) {
        self.presence.files_changed();
        self.act(&c.id, kind, rel.trim_matches('/'), None, Value::Null, Vec::new());
    }

    /// Whether active user `u` sees `rel` now.
    fn user_sees(d: &Directory, u: &str, rel: &str, t: u64) -> bool {
        d.users.get(u).is_some_and(|x| x.state == UserState::Active) && sees(&d.reach(u, &d.groups_of(u), t), rel)
    }

    // ---------------------------------------------------------------- comments

    /// The file `rel` when `c` can see it; anything else is 404.
    fn comment_file(&self, env: &Env, c: &Caller, rel: &str) -> Result<String, HttpError> {
        let rel = rel.trim_matches('/').to_string();
        let gone = || HttpError::new(404, format!("{rel}: no such file"));
        let list = c.reach.list_scope(env.root, &c.scope);
        let abs = env.store.resolve(&list, &rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
        if !abs.is_file() {
            return Err(gone());
        }
        Ok(rel)
    }

    /// The comment abilities `c` has on `rel`: (may comment, may manage everyone's).
    fn comment_rights(&self, c: &Caller, rel: &str) -> Result<(bool, bool), HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?;
        if self.is_admin(&d, c) {
            return Ok((true, true));
        }
        if Directory::team_of(rel).is_none() {
            // A home or a grant: seeing it is enough to talk about it.
            return Ok((true, false));
        }
        let a = d.abilities_at(rel, &c.id, &c.groups);
        Ok((a.contains(&Ability::CommentsWrite), a.contains(&Ability::CommentsManage)))
    }

    fn comment_json(&self, cm: &Comment) -> Value {
        let mut v = serde_json::to_value(cm).unwrap_or_default();
        v["author_name"] = json!(self.name(&cm.author));
        v
    }

    pub(super) fn comments_list(&self, env: &Env, c: &Caller, path: &str) -> Result<Value, HttpError> {
        let rel = self.comment_file(env, c, path)?;
        Ok(json!(self.comments.list(&rel).iter().map(|cm| self.comment_json(cm)).collect::<Vec<_>>()))
    }

    pub(super) fn comments_add(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.comment_file(env, c, need(args, "path")?)?;
        if !self.comment_rights(c, &rel)?.0 {
            return Err(forbidden("commenting here needs comments.write"));
        }
        let text = comments::text(need(args, "text")?)?;
        let pin: Option<Pin> = match args.get("pin") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse(v, "pin")?),
        };
        if pin.as_ref().is_some_and(|p| !p.ok()) {
            return Err(bad("a pin's numbers are finite and at most 1e7"));
        }
        let parent = arg(args, "parent").map(str::to_string);
        if parent.is_some() && pin.is_some() {
            return Err(bad("a reply has no pin; pin the thread's first comment"));
        }
        let t = now();
        let mentions: Vec<String> = {
            let d = self.dir.lock().map_err(|_| broken())?;
            comments::mentioned(&text).into_iter().filter(|u| Teams::user_sees(&d, u, &rel, t)).collect()
        };
        let cm = Comment {
            id: new_id("c-")?,
            path: rel.clone(),
            author: c.id.clone(),
            time: t,
            edited: None,
            text,
            pin,
            parent: parent.clone(),
            resolved: false,
            resolved_by: None,
            resolved_at: None,
            mentions: mentions.clone(),
        };
        let thread = self.comments.change(&rel, |list| {
            if list.len() >= comments::MAX_PER_FILE {
                return Err(HttpError::new(409, format!("a file keeps at most {} comments", comments::MAX_PER_FILE)).with_code("conflict"));
            }
            let mut thread = Vec::new();
            if let Some(p) = &parent {
                let top = list.iter().find(|x| &x.id == p).ok_or_else(|| missing("comment", p))?;
                if top.parent.is_some() {
                    return Err(bad("reply to the thread's first comment"));
                }
                thread = list.iter().filter(|x| &x.id == p || x.parent.as_ref() == Some(p)).map(|x| x.author.clone()).collect();
            }
            list.push(cm.clone());
            Ok(thread)
        })?;
        let owner = self.owners.lock().ok().and_then(|o| o.get(&rel).cloned());
        let mut notify: Vec<String> = mentions.into_iter().chain(thread).chain(owner).collect();
        {
            let d = self.dir.lock().map_err(|_| broken())?;
            notify.retain(|u| Teams::user_sees(&d, u, &rel, t));
        }
        self.act(&c.id, "comment", &rel, None, json!({"comment": cm.id, "parent": cm.parent}), notify);
        Ok(self.comment_json(&cm))
    }

    pub(super) fn comments_update(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.comment_file(env, c, need(args, "path")?)?;
        let id = need(args, "id")?.to_string();
        let text = comments::text(need(args, "text")?)?;
        let (_, manage) = self.comment_rights(c, &rel)?;
        let cm = self.comments.change(&rel, |list| {
            let cm = list.iter_mut().find(|x| x.id == id).ok_or_else(|| missing("comment", &id))?;
            if cm.author != c.id && !manage {
                return Err(forbidden("only its author edits a comment"));
            }
            cm.text = text;
            cm.edited = Some(now());
            Ok(cm.clone())
        })?;
        Ok(self.comment_json(&cm))
    }

    pub(super) fn comments_resolve(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let rel = self.comment_file(env, c, need(args, "path")?)?;
        let id = need(args, "id")?.to_string();
        let resolved = match args.get("resolved") {
            None | Some(Value::Null) => true,
            Some(v) => v.as_bool().or_else(|| v.as_str().map(|s| s == "true")).unwrap_or(false),
        };
        if !self.comment_rights(c, &rel)?.0 {
            return Err(forbidden("resolving needs comments.write"));
        }
        let cm = self.comments.change(&rel, |list| {
            let cm = list.iter_mut().find(|x| x.id == id).ok_or_else(|| missing("comment", &id))?;
            if cm.parent.is_some() {
                return Err(bad("resolve the thread's first comment"));
            }
            cm.resolved = resolved;
            cm.resolved_by = resolved.then(|| c.id.clone());
            cm.resolved_at = resolved.then(now);
            Ok(cm.clone())
        })?;
        let kind = if resolved { "comment.resolve" } else { "comment.reopen" };
        self.act(&c.id, kind, &rel, None, json!({"comment": id}), vec![cm.author.clone()]);
        Ok(self.comment_json(&cm))
    }

    pub(super) fn comments_delete(&self, env: &Env, c: &Caller, args: &Value) -> Result<(), HttpError> {
        let rel = self.comment_file(env, c, need(args, "path")?)?;
        let id = need(args, "id")?.to_string();
        let (_, manage) = self.comment_rights(c, &rel)?;
        let author = self.comments.change(&rel, |list| {
            let cm = list.iter().find(|x| x.id == id).ok_or_else(|| missing("comment", &id))?;
            if cm.author != c.id && !manage {
                return Err(forbidden("deleting someone else's comment needs comments.manage"));
            }
            let author = cm.author.clone();
            list.retain(|x| x.id != id && x.parent.as_ref() != Some(&id));
            Ok(author)
        })?;
        if author != c.id {
            let mut l = line("comment.delete", &rel);
            if let Some(t) = Directory::team_of(&rel) {
                l.insert("team".into(), json!(t));
            }
            l.insert("before".into(), json!({"id": id, "author": author}));
            self.log(c, l)?;
        }
        self.act(&c.id, "comment.delete", &rel, None, json!({"comment": id}), Vec::new());
        Ok(())
    }

    // ---------------------------------------------------------------- share links

    /// Whether link `l` works now: active, not expired, and its maker could still make it.
    pub(super) fn link_live(&self, d: &Directory, l: &Link, t: u64) -> bool {
        let level = if l.mode == Mode::Download { Level::Read } else { Level::View };
        l.state == links::State::Active
            && t < l.expires
            && d.teams.contains_key(&l.team)
            && Directory::team_of(&l.path) == Some(l.team.as_str())
            && d.may_share(&l.team, &l.by, &l.path, level, true, t)
    }

    pub(super) fn links_list(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?;
        let d = self.dir.lock().map_err(|_| broken())?;
        self.visible(&d, c, tid)?;
        if d.is_guest(tid, &c.id, &c.groups) && !self.is_admin(&d, c) {
            return Err(forbidden("a project's guests don't see the team's links"));
        }
        let all = self.can(&d, c, tid, Ability::SharesApprove) || self.roles(&d, c).contains(&GlobalRole::Auditor);
        let t = now();
        let path = arg(args, "path").map(|p| p.trim_matches('/'));
        let state = arg(args, "state");
        let out: Vec<Value> = self
            .links
            .all()
            .iter()
            .filter(|l| l.team == tid && (all || l.by == c.id))
            .filter(|l| path.is_none_or(|p| l.path == p))
            .map(|l| l.json(t))
            .filter(|v| state.is_none_or(|s| v["state"] == json!(s)))
            .collect();
        Ok(json!(out))
    }

    /// The links on `rel` that `c` may see, for `GET /item`.
    pub(super) fn links_on(&self, d: &Directory, c: &Caller, rel: &str) -> Vec<Value> {
        let Some(tid) = Directory::team_of(rel) else { return Vec::new() };
        let all = self.can(d, c, tid, Ability::SharesApprove) || self.roles(d, c).contains(&GlobalRole::Auditor);
        let t = now();
        self.links.all().iter().filter(|l| l.path == rel && (all || l.by == c.id)).map(|l| l.json(t)).collect()
    }

    pub(super) fn links_create(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let path = need(args, "path")?.trim_matches('/').to_string();
        let mode: Mode = parse(args.get("mode").unwrap_or(&json!("view")), "mode")?;
        let t = now();
        let expires = match num(args, "expires") {
            None if args.get("expires").is_some_and(|v| !v.is_null()) => return Err(bad("`expires` is seconds since 1970")),
            None => t + links::DEFAULT_DAYS * 86_400,
            Some(e) if e <= t => return Err(bad("`expires` is in the past")),
            Some(e) if e > t + links::MAX_DAYS * 86_400 => return Err(bad(format!("a link lasts at most {} days", links::MAX_DAYS))),
            Some(e) => e,
        };
        let password = match args.get("password") {
            None | Some(Value::Null) => None,
            Some(Value::String(p)) if (8..=256).contains(&p.chars().count()) => {
                Some(links::password(p).ok_or_else(|| HttpError::new(500, "no random numbers"))?)
            }
            Some(_) => return Err(bad("a link's password is 8 to 256 characters")),
        };
        let share = if mode == Mode::Download { Ability::ShareRead } else { Ability::ShareView };
        {
            // Who may make links here comes first, so a hidden team says nothing about its files.
            let d = self.dir.lock().map_err(|_| broken())?;
            let team = self.visible(&d, c, &tid)?;
            if !self.is_admin(&d, c) {
                if team.share_policy == SharePolicy::Off {
                    return Err(forbidden("sharing is off in this team"));
                }
                let a = d.abilities(&tid, &c.id, &c.groups);
                if !a.contains(&Ability::LinksCreate) || !a.contains(&share) {
                    return Err(forbidden(format!("your role in this team can't make {} links", enum_name(&mode))));
                }
            }
        }
        super::super::files::check_folder(&path).map_err(|e| bad(e.message))?;
        let team_root = format!("{}/{tid}", directory::TEAMS);
        if !path.starts_with(&format!("{team_root}/")) {
            return Err(bad(format!("a link of team `{tid}` is to something inside {team_root}/")));
        }
        let abs = env.root.join(&path);
        let real = std::fs::canonicalize(&abs).map_err(|_| HttpError::new(404, format!("{path}: no such file or folder")))?;
        let real_root = std::fs::canonicalize(env.root.join(&team_root)).map_err(|_| missing("team", &tid))?;
        if !real.starts_with(&real_root) || real == real_root || env.store.scope().check_new(&abs.to_string_lossy()).is_err() {
            return Err(bad(format!("{path} leads out of the team's folder, or to something hidden in it")));
        }
        let kind = if real.is_dir() { "folder" } else { "file" };
        if kind == "file" && super::super::files::check_relative(&path).is_err() {
            return Err(bad(format!("{path}: only designs and models are linked")));
        }
        let is_owner = self.owners.lock().map(|o| o.get(&path) == Some(&c.id)).unwrap_or(false);
        let editor = c.scope.check_new(&abs.to_string_lossy()).is_ok();
        let (pending, approvers) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            let team = self.visible(&d, c, &tid)?;
            let admin = self.is_admin(&d, c);
            let approver = d.abilities(&tid, &c.id, &c.groups).contains(&Ability::SharesApprove);
            if !admin && !is_owner && !editor && !approver {
                return Err(forbidden("only the item's owner or its editors may share it"));
            }
            let pending = !admin && !approver && team.share_policy == SharePolicy::Approval;
            let approvers: Vec<String> = if pending {
                d.users.keys().filter(|u| d.abilities(&tid, u, &d.groups_of(u)).contains(&Ability::SharesApprove)).cloned().collect()
            } else {
                Vec::new()
            };
            (pending, approvers)
        };
        let token = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers"))?;
        let link = Link {
            id: new_id("l-")?,
            digest: links::digest(&token),
            team: tid.clone(),
            path: path.clone(),
            kind: kind.into(),
            mode,
            by: c.id.clone(),
            time: t,
            expires,
            password,
            state: if pending { links::State::Pending } else { links::State::Active },
            decided_by: None,
            decided_at: None,
            opened: 0,
            last_opened: None,
        };
        let shown = link.json(t);
        let mut l = line("link.create", &path);
        l.insert("team".into(), json!(tid));
        l.insert("after".into(), shown.clone());
        self.log(c, l)?;
        self.links.add(link)?;
        self.act(&c.id, "link.create", &path, None, json!({"link": shown["id"], "mode": shown["mode"], "state": shown["state"]}), approvers);
        Ok(json!({"link": shown, "url": format!("/s/{token}"), "token": token}))
    }

    pub(super) fn links_decide(&self, c: &Caller, op: &str, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?.to_string();
        let id = need(args, "id")?.to_string();
        let approver = {
            let d = self.dir.lock().map_err(|_| broken())?;
            self.visible(&d, c, &tid)?;
            self.can(&d, c, &tid, Ability::SharesApprove)
        };
        let (state, action) = match op {
            "links.approve" => (links::State::Active, "link.approve"),
            "links.deny" => (links::State::Denied, "link.deny"),
            _ => (links::State::Revoked, "link.revoke"),
        };
        let gone = || missing("link", &id);
        let link = self.links.all().into_iter().find(|l| l.id == id && l.team == tid && (approver || l.by == c.id)).ok_or_else(gone)?;
        if op != "links.revoke" {
            if !approver {
                return Err(forbidden("deciding links needs shares.approve"));
            }
            if link.state != links::State::Pending {
                return Err(super::conflict("that link isn't waiting for a decision"));
            }
        }
        let before = link.json(now())["state"].clone();
        let after = self.links.update(&id, |l| {
            l.state = state;
            l.decided_by = Some(c.id.clone());
            l.decided_at = Some(now());
            Ok(l.json(now()))
        })?;
        let mut l = line(action, &link.path);
        l.insert("team".into(), json!(tid));
        l.insert("before".into(), json!({"state": before}));
        l.insert("after".into(), json!({"id": id, "state": after["state"]}));
        self.log(c, l)?;
        let kind = if op == "links.revoke" { "link.revoke" } else { "link.decide" };
        self.act(&c.id, kind, &link.path, None, json!({"link": id, "state": after["state"]}), vec![link.by.clone()]);
        Ok(after)
    }

    // ---------------------------------------------------------------- activity

    /// Whether reader `c` may see activity line `v`: its path (and a move's new path) in reach now.
    fn line_visible(c: &Caller, v: &Value) -> bool {
        let Some(path) = v.get("path").and_then(Value::as_str) else { return false };
        sees(&c.reach, path) && v.get("to").and_then(Value::as_str).is_none_or(|to| sees(&c.reach, to))
    }

    pub(super) fn activity_feed(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let team = arg(args, "team");
        let path = arg(args, "path").map(|p| p.trim_matches('/'));
        let since = num(args, "since").unwrap_or(0);
        let limit = num(args, "limit").map_or(100, |l| (l as usize).clamp(1, super::activity::MAX_LIMIT));
        let wanted = |v: &Value| {
            v.get("seq").and_then(Value::as_u64).unwrap_or(0) > since
                && team.is_none_or(|t| v.get("team").and_then(Value::as_str) == Some(t))
                && path.is_none_or(|p| {
                    let under = |x: Option<&str>| x.is_some_and(|x| x == p || x.starts_with(&format!("{p}/")));
                    under(v.get("path").and_then(Value::as_str)) || under(v.get("to").and_then(Value::as_str))
                })
                && Teams::line_visible(c, v)
        };
        let out: Vec<Value> = self
            .activity
            .scan(wanted, limit)
            .into_iter()
            .map(|mut v| {
                if let Some(m) = v.as_object_mut() {
                    m.remove("notify");
                }
                v
            })
            .collect();
        Ok(json!(out))
    }

    pub(super) fn notifications(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let all = args.get("all").is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("true"));
        let read = self.activity.read_up_to(&c.id);
        let mut unread = 0;
        let mine = |v: &Value| {
            v.get("notify").and_then(Value::as_array).is_some_and(|n| n.iter().any(|u| u.as_str() == Some(c.id.as_str())))
                && Teams::line_visible(c, v)
        };
        let list: Vec<Value> = self
            .activity
            .scan(mine, usize::MAX)
            .into_iter()
            .filter_map(|mut v| {
                let is_unread = v.get("seq").and_then(Value::as_u64).unwrap_or(0) > read;
                unread += usize::from(is_unread);
                if !all && !is_unread {
                    return None;
                }
                if let Some(m) = v.as_object_mut() {
                    m.remove("notify");
                    m.insert("unread".into(), json!(is_unread));
                }
                Some(v)
            })
            .take(super::activity::MAX_LIMIT)
            .collect();
        Ok(json!({"notifications": list, "unread": unread}))
    }

    pub(super) fn notifications_read(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        Ok(json!({"read": self.activity.mark_read(&c.id, num(args, "seq"))}))
    }

    // ---------------------------------------------------------------- members

    /// `GET /access?path=&user=`: someone's effective access at a path, with where each part comes
    /// from (docs/design/permissions.md). Anyone may ask about themselves; asking about someone else
    /// takes admin, auditor, or `members.manage` or `projects.manage` effective at the path.
    pub(super) fn access_get(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let path = need(args, "path")?.trim_matches('/');
        super::super::files::check_folder(path).map_err(|e| bad(e.message))?;
        let d = self.dir.lock().map_err(|_| broken())?;
        let user = arg(args, "user").unwrap_or(c.id.as_str());
        let groups = if user == c.id {
            c.groups.clone()
        } else {
            let r = self.roles(&d, c);
            let here = d.abilities_at(path, &c.id, &c.groups);
            let manages = r.contains(&GlobalRole::Admin)
                || r.contains(&GlobalRole::Auditor)
                || here.contains(&Ability::MembersManage)
                || here.contains(&Ability::ProjectsManage);
            if !manages {
                return Err(forbidden("seeing someone else's access here takes members.manage or projects.manage"));
            }
            if !d.users.contains_key(user) {
                return Err(missing("user", user));
            }
            d.groups_of(user)
        };
        serde_json::to_value(d.access(path, user, &groups, now())).map_err(|_| broken())
    }

    pub(super) fn members_effective(&self, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        let tid = need(args, "team")?;
        let project = arg(args, "project");
        let d = self.dir.lock().map_err(|_| broken())?;
        let team = self.visible(&d, c, tid)?;
        if d.is_guest(tid, &c.id, &c.groups) && !self.is_admin(&d, c) {
            return Err(forbidden("a project's guests don't see the team's members"));
        }
        let private = match project {
            Some(p) => team.projects.get(p).ok_or_else(|| missing("project", p))?.private,
            None => false,
        };
        let mut rows = Vec::new();
        for (u, sources) in d.sources(tid) {
            let mut from: Vec<(String, TeamRole, Option<String>)> = sources
                .into_iter()
                .filter(|(kind, _, at)| match (project, *kind) {
                    (Some(p), "project") => at.as_deref() == Some(p),
                    (Some(_), _) => !private,
                    (None, _) => true,
                })
                .map(|(k, r, at)| (k.to_string(), r, at))
                .collect();
            let user = d.users.get(&u);
            let globals = user.map(|x| x.roles.clone()).unwrap_or_default();
            if from.is_empty() && globals.is_empty() {
                continue;
            }
            let guest = !from.iter().any(|(k, _, _)| k != "project");
            let mut abilities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            let mut list = Vec::new();
            for (kind, role, at) in from.drain(..) {
                let given = team.abilities_of(role);
                for a in &given {
                    abilities.entry(enum_name(a)).or_default().insert(kind.clone());
                }
                let mut e = json!({"kind": kind, "role": enum_name(&role), "abilities": given.iter().map(enum_name).collect::<Vec<_>>()});
                if let Some(at) = at {
                    e[if kind == "group" { "group" } else { "project" }] = json!(at);
                }
                list.push((role, e));
            }
            let role = list.iter().map(|(r, _)| *r).min();
            let mut from: Vec<Value> = list.into_iter().map(|(_, e)| e).collect();
            for g in globals.iter().filter(|g| matches!(g, GlobalRole::Admin | GlobalRole::Auditor)) {
                from.push(json!({"kind": "global", "role": enum_name(g)}));
                if *g == GlobalRole::Admin {
                    for a in directory::ALL_ABILITIES {
                        abilities.entry(enum_name(a)).or_default().insert("global".into());
                    }
                }
            }
            rows.push(json!({
                "user": u, "name": user.and_then(|x| x.name.clone()), "state": user.map(|x| enum_name(&x.state)),
                "role": role.map(|r| enum_name(&r)), "guest": guest, "from": from, "abilities": abilities,
            }));
        }
        Ok(json!(rows))
    }

    /// `members.remove`'s answer: what the removed person made that stops working with it.
    pub(super) fn suspended_by(&self, d: &Directory, tid: &str, user: &str) -> Value {
        let t = now();
        let shares = d
            .teams
            .get(tid)
            .map_or(0, |team| team.shares.iter().filter(|s| s.by == user && s.live(t) && !d.may_share(tid, user, &s.path, s.can, false, t)).count());
        let links = self
            .links
            .all()
            .iter()
            .filter(|l| l.team == tid && l.by == user && l.state == links::State::Active && t < l.expires && !self.link_live(d, l, t))
            .count();
        json!({"shares_suspended": shares, "links_suspended": links})
    }

    /// The guest rule: someone without a team role is on at most one project of the team.
    pub(super) fn guest_limit(d: &Directory, tid: &str, pid: &str, members: &BTreeMap<String, TeamRole>) -> Result<(), HttpError> {
        let Some(team) = d.teams.get(tid) else { return Ok(()) };
        for u in members.keys() {
            let in_team = !d.team_roles(tid, u, &d.groups_of(u)).is_empty();
            let elsewhere = team.projects.iter().any(|(p, x)| p != pid && x.members.contains_key(u));
            if !in_team && elsewhere {
                return Err(HttpError::new(
                    409,
                    format!("{u} is a guest on another project of this team; a guest is on one project (make them a team member instead)"),
                )
                .with_code("guest_limit"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_reach_sees_nothing() {
        assert!(!sees(&Reach::default(), "teams/x/y.sc"));
        assert!(!sees(&Reach::default(), ""));
        assert_eq!(directory::level_at(&Reach::default(), "x"), Level::None);
        let home = Reach { home: "users/ann".into(), write: vec!["users/ann".into()], ..Reach::default() };
        assert!(sees(&home, "users/ann/a.sc") && !sees(&home, "users/bob/a.sc"));
    }
}
