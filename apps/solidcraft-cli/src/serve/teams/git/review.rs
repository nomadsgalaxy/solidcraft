//! Reviews (docs/design/hub-sources.md, "Reviews"): changes a sync sent to a review branch because
//! the person may not push to the project's branch (or the organisation reviews everything). The
//! Hub lists them for the people who may approve them; Approve merges the pull request as the
//! approver, Send back returns it with a note, Withdraw is the author's. Who may do what comes from
//! the resolver, never from the host.

use std::path::Path;

use serde_json::{Value, json};

use super::super::super::http::HttpError;
use super::super::directory::{Ability, Directory, GitRepo};
use super::super::{Caller, Env, Teams, bad, broken, forbidden, line, need, now};
use super::host::Host;
use super::{Review, State, Who, internal, upstream};

/// The longest note sending a change back carries.
const MAX_NOTE: usize = 2000;
/// Seconds an approval waits for the host to finish checking a pull request.
const MERGE_TRIES: u32 = 20;

impl Teams {
    /// A Teams user for a commit's address: by email, then by a host login in a
    /// `LOGIN@noreply.HOST` address (what Git tools write for people without a public email),
    /// matched to a kept token's login or a user id.
    pub(super) fn user_for(&self, d: &Directory, email: &str) -> Option<String> {
        if let Some(u) = d.by_email(email) {
            return Some(u.to_string());
        }
        let (login, rest) = email.split_once('@')?;
        if !rest.starts_with("noreply.") || login.is_empty() {
            return None;
        }
        self.git.tokens.user_with_login(login).or_else(|| d.users.contains_key(login).then(|| login.to_string()))
    }

    /// Whether `user`'s change to `rel` is waiting in a review (its reservation doesn't expire).
    pub(in super::super) fn git_in_review(&self, rel: &str, user: &str) -> bool {
        let Ok((tid, pid, _, inside)) = self.linked(rel) else { return false };
        self.load_state(&tid, &pid).reviews.iter().any(|r| r.by == user && r.files.contains(&inside))
    }

    /// Drops the LFS lock `user` holds on `rel` through the Hub (an expired reservation).
    pub(in super::super) fn git_unlock_for(&self, env: &Env, rel: &str, user: &str) {
        let Ok((tid, pid, link, inside)) = self.linked(rel) else { return };
        let Ok(_busy) = self.hold(&format!("{tid}/{pid}")) else { return };
        let mut st = self.load_state(&tid, &pid);
        if let Ok(h) = self.git_host(&link.host).cloned() {
            let _ = self.lock_op(&mut st, &h, &link, user, &inside, false, true);
            let _ = self.save_state(&tid, &pid, &st);
        }
        let _ = env;
    }

    /// Takes (`take`) or drops the LFS lock on `inside` for Teams user `user`, in `st`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lock_op(&self, st: &mut State, h: &Host, link: &GitRepo, user: &str, inside: &str, take: bool, force: bool) -> Option<String> {
        if !st.lockable {
            return None;
        }
        let who = self.who(user, h);
        let url = Self::lfs_url(h, &link.repo);
        let media = "application/vnd.git-lfs+json";
        if take {
            let body = json!({"path": inside, "ref": {"name": format!("refs/heads/{}", link.branch)}});
            return match h.call("POST", &url, who.header.as_deref(), media, Some(&body)) {
                Ok((_, v)) => {
                    let id = v["lock"]["id"].as_str().unwrap_or("").to_string();
                    st.locks.retain(|l| l.path != inside);
                    st.locks.push(super::Lock { id, path: inside.to_string(), owner: who.login.clone(), ours: Some(user.to_string()) });
                    st.lock_lost.remove(inside);
                    None
                }
                Err(e) => Some(format!("the Git lock wasn't taken: {e}")),
            };
        }
        let lock = st.locks.iter().find(|l| l.path == inside && (force || l.ours.as_deref() == Some(user))).cloned()?;
        let unlock = json!({"force": force || lock.ours.as_deref() != Some(user)});
        match h.call("POST", &format!("{url}/{}/unlock", lock.id), who.header.as_deref(), media, Some(&unlock)) {
            Ok(_) => {
                st.locks.retain(|l| l.id != lock.id);
                None
            }
            Err(e) => Some(format!("the Git lock wasn't released: {e}")),
        }
    }

    /// The bytes of `rel` from Git: `theirs` (its conflict's incoming side), `main` (on the
    /// project's branch as last fetched) or `review:BRANCH`.
    pub(in super::super) fn git_bytes(&self, env: &Env, rel: &str, side: &str) -> Result<Vec<u8>, HttpError> {
        if side == "theirs" {
            let blob = self.git_theirs_blob(rel).ok_or_else(|| HttpError::new(404, format!("{rel}: no incoming version")))?;
            return std::fs::read(blob).map_err(|e| internal(format!("{rel}: their version: {e}")));
        }
        let (tid, pid, link, inside) = self.linked(rel)?;
        let branch = match side.strip_prefix("review:") {
            Some(b) => b.to_string(),
            None => link.branch.clone(),
        };
        let st = self.load_state(&tid, &pid);
        if side != "main" && !st.reviews.iter().any(|r| r.branch == branch) {
            return Err(HttpError::new(404, format!("no review on {branch}")));
        }
        let r = self.repo(env.root, &tid, &pid, None);
        let rev = if side == "main" { st.synced.clone() } else { r.object(&format!("refs/remotes/origin/{branch}")) };
        let rev = rev.ok_or_else(|| HttpError::new(404, format!("{rel}: not on {branch}")))?;
        let tmp = r.git_dir.join("compare.tmp");
        r.to_file(&["cat-file", "--filters", &format!("{rev}:{inside}")], &tmp)
            .map_err(|_| HttpError::new(404, format!("{rel}: not on {branch}")))?;
        let bytes = std::fs::read(&tmp).map_err(internal);
        let _ = std::fs::remove_file(&tmp);
        bytes
    }

    /// Why `rv` can't be approved now: its branch changed one of its files since it started.
    /// Checked against `main` (the branch's commit as last fetched).
    fn blocked(&self, root: &Path, tid: &str, pid: &str, rv: &Review, main: Option<&str>) -> Option<String> {
        let (Some(base), Some(main)) = (rv.base.as_deref(), main) else { return None };
        if base == main {
            return None;
        }
        let r = self.repo(root, tid, pid, None);
        let moved: Vec<&str> =
            rv.files.iter().filter(|f| r.object(&format!("{base}:{f}")) != r.object(&format!("{main}:{f}"))).map(String::as_str).collect();
        (!moved.is_empty()).then(|| {
            format!("{} changed on {} since this change started; the author syncs again to bring it up to date", moved.join(", "), "the branch")
        })
    }

    /// `GET /api/v1/git/reviews`: the open reviews the caller may act on (approvers) or made.
    pub(in super::super) fn git_reviews(&self, env: &Env, c: &Caller) -> Result<Value, HttpError> {
        let d = self.dir.lock().map_err(|_| broken())?.clone();
        let t = now();
        let mut out = Vec::new();
        for (tid, team) in &d.teams {
            for (pid, p) in &team.projects {
                let Some(link) = &p.git else { continue };
                let path = format!("{}/{tid}/{pid}", super::super::directory::TEAMS);
                if !self.resolved_sees(&d, c, &path, t) {
                    continue;
                }
                let approver = self.is_admin(&d, c) || d.abilities_at(&path, &c.id, &c.groups).contains(&Ability::SharesApprove);
                let st = self.load_state(tid, pid);
                for rv in &st.reviews {
                    let mine = rv.by == c.id;
                    if !approver && !mine {
                        continue;
                    }
                    let blocked = self.blocked(env.root, tid, pid, rv, st.synced.as_deref());
                    out.push(json!({
                        "project": path, "project_name": p.name.clone().unwrap_or_else(|| pid.clone()), "repo": link.repo,
                        "branch": rv.branch, "number": rv.number, "url": rv.url,
                        "by": {"id": rv.by, "name": d.users.get(&rv.by).and_then(|u| u.name.clone())},
                        "files": rv.files, "since": rv.since, "state": rv.state, "note": rv.note, "base": rv.base, "head": rv.head,
                        "blocked": blocked,
                        "can": {"approve": approver && rv.state == "waiting", "send_back": approver && rv.state == "waiting", "withdraw": mine || self.is_admin(&d, c)},
                    }));
                }
            }
        }
        Ok(json!({"reviews": out}))
    }

    /// `POST /api/v1/git/review/{project} {branch, action, note?}`.
    pub(in super::super) fn git_review(&self, env: &Env, c: &Caller, path: &str, args: &Value) -> Result<Value, HttpError> {
        let (tid, pid, link, _) = self.linked(path)?;
        let prefix = format!("{}/{tid}/{pid}", super::super::directory::TEAMS);
        let branch = need(args, "branch")?.to_string();
        let action = need(args, "action")?;
        let (approver, admin) = {
            let d = self.dir.lock().map_err(|_| broken())?;
            if !self.resolved_sees(&d, c, &prefix, now()) {
                return Err(HttpError::new(404, format!("{prefix}: no such project")));
            }
            (self.is_admin(&d, c) || d.abilities_at(&prefix, &c.id, &c.groups).contains(&Ability::SharesApprove), self.is_admin(&d, c))
        };
        let h = self.git_host(&link.host)?.clone();
        let _busy = self.hold(&format!("{tid}/{pid}"))?;
        let mut st = self.load_state(&tid, &pid);
        let rv = st.reviews.iter().find(|r| r.branch == branch).cloned().ok_or_else(|| HttpError::new(404, format!("no review on {branch}")))?;
        let who = self.who(&c.id, &h);
        let token = who.token.clone();
        let name = self.dir.lock().map_err(|_| broken())?.users.get(&c.id).and_then(|u| u.name.clone()).unwrap_or_else(|| c.id.clone());
        let number = rv.number;
        match action {
            "approve" => {
                if !approver {
                    return Err(forbidden("approving needs shares.approve in the project (a manager)"));
                }
                if rv.state != "waiting" {
                    return Err(HttpError::new(409, "it was sent back; the author syncs again first").with_code("sent_back"));
                }
                let n = number.ok_or_else(|| HttpError::new(409, "this change has no pull request on the host"))?;
                // Judge against the branch as it is now.
                let r = self.repo(env.root, &tid, &pid, Some(&who));
                let main = self.fetch(&r, &link.branch)?;
                if let Some(why) = self.blocked(env.root, &tid, &pid, &rv, main.as_deref()) {
                    return Err(HttpError::new(409, why).with_code("blocked"));
                }
                let api = |m: &str, p: String, b: Value| h.send(m, &p, token.as_deref(), Some(&b));
                // An approval on the host records who approved; the author can't approve their own.
                let _ = api(
                    "POST",
                    format!("repos/{}/pulls/{n}/reviews", link.repo),
                    json!({"event": "APPROVED", "body": format!("Approved in SolidCraft by {name}")}),
                );
                let merge = json!({"Do": "merge", "merge_message_field": format!("Merge {} (approved by {name})", rv.branch)});
                // Right after a push the host is still working out whether the pull request
                // merges, and answers 405 until it knows: wait a little for it.
                let merge_now = |body: &Value| {
                    let mut tries = 0;
                    loop {
                        match api("POST", format!("repos/{}/pulls/{n}/merge", link.repo), body.clone()) {
                            Err(e) if e.contains("HTTP 405") && tries < MERGE_TRIES => {
                                tries += 1;
                                std::thread::sleep(std::time::Duration::from_secs(1));
                            }
                            other => return other,
                        }
                    }
                };
                if let Err(first) = merge_now(&merge) {
                    let mut forced = merge;
                    forced["force_merge"] = json!(true);
                    merge_now(&forced).map_err(|e| upstream(format!("the host didn't merge it: {first}; {e}")))?;
                }
                st.reviews.retain(|r| r.branch != branch);
                self.save_state(&tid, &pid, &st)?;
                let (st2, _) = self.pull_locked(env, &tid, &pid, &link, &c.id)?;
                st = st2;
                self.release_review(env, &mut st, &h, &link, &prefix, &rv);
            }
            "send_back" => {
                if !approver {
                    return Err(forbidden("sending a change back needs shares.approve in the project (a manager)"));
                }
                let note = args["note"].as_str().unwrap_or("").trim();
                if note.is_empty() || note.chars().count() > MAX_NOTE {
                    return Err(bad(format!("say why it goes back (a note of 1 to {MAX_NOTE} characters)")));
                }
                if let (Some(n), Some(_)) = (number, token.as_deref()) {
                    let _ = h.send(
                        "POST",
                        &format!("repos/{}/issues/{n}/comments", link.repo),
                        token.as_deref(),
                        Some(&json!({"body": format!("Sent back by {name}: {note}")})),
                    );
                }
                if let Some(x) = st.reviews.iter_mut().find(|r| r.branch == branch) {
                    x.state = "sent_back".into();
                    x.note = note.to_string();
                }
                self.act(&c.id, "review.send_back", &prefix, None, json!({"branch": branch, "note": note}), vec![rv.by.clone()]);
            }
            "withdraw" => {
                if rv.by != c.id && !admin {
                    return Err(forbidden("only its author (or an admin) withdraws a change"));
                }
                if let Some(n) = number {
                    h.send("PATCH", &format!("repos/{}/pulls/{n}", link.repo), token.as_deref(), Some(&json!({"state": "closed"})))
                        .map_err(upstream)?;
                }
                st.reviews.retain(|r| r.branch != branch);
                self.release_review(env, &mut st, &h, &link, &prefix, &rv);
            }
            _ => return Err(bad("`action` is approve, send_back or withdraw")),
        }
        self.save_state(&tid, &pid, &st)?;
        let mut l = line(&format!("git.review.{action}"), &prefix);
        l.insert("team".into(), json!(tid));
        l.insert("actor".into(), json!(c.id));
        l.insert("after".into(), json!({"branch": branch, "number": number, "by": rv.by, "files": rv.files}));
        self.audit.append(l, now()).map_err(internal)?;
        if action != "send_back" {
            self.act(&c.id, &format!("review.{action}"), &prefix, None, json!({"branch": branch}), vec![rv.by.clone()]);
        }
        self.git_reviews(env, c)
    }

    /// A review that's done (approved, withdrawn, merged or closed on the host): its author's
    /// reservations on its files go, with their LFS locks.
    pub(super) fn release_review(&self, env: &Env, st: &mut State, h: &Host, link: &GitRepo, prefix: &str, rv: &Review) {
        for f in &rv.files {
            let rel = format!("{prefix}/{f}");
            if self.versions.reservation(&rel).is_some_and(|r| r.by == rv.by) && self.versions.set_reservation(&rel, None).is_ok() {
                self.act(&rv.by, "release", &rel, None, json!({"review": rv.branch}), Vec::new());
            }
            let _ = self.lock_op(st, h, link, &rv.by, f, false, false);
        }
        let _ = env;
    }

    /// Reviews merged or closed on the host since the last look, with their clean-up.
    pub(super) fn reviews_done_on_host(&self, env: &Env, st: &mut State, h: &Host, link: &GitRepo, prefix: &str, who: &Who) {
        let mut done = Vec::new();
        for rv in &st.reviews {
            let Some(n) = rv.number else { continue };
            if let Ok(pr) = h.api(&format!("repos/{}/pulls/{n}", link.repo), who.token.as_deref())
                && pr["state"].as_str() == Some("closed")
            {
                done.push(rv.clone());
            }
        }
        for rv in done {
            st.reviews.retain(|r| r.branch != rv.branch);
            self.release_review(env, st, h, link, prefix, &rv);
        }
    }
}
