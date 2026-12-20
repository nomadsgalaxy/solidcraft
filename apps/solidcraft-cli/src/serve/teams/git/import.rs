//! Import from Git (docs/design/hub-sources.md, "Importing a host"): an admin lists a host's
//! organisations and repositories as the teams and projects they'd become, then creates only what
//! they tick. Nothing is deleted on either side: an existing team is linked, not replaced, and a
//! project that already has files is left alone.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::super::super::http::HttpError;
use super::super::directory::{self, Directory, TeamRole};
use super::super::{Caller, Env, Teams, bad, broken, line, need, now};
use super::host::{self, Host};
use super::upstream;

/// The most organisations and repositories one preview lists.
const MAX_ORGS: usize = 200;
const MAX_REPOS: usize = 2000;

/// A team or project id made from a host name: lower case, the characters ids allow.
pub fn id_for(name: &str) -> Option<String> {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    directory::short_id(s.trim_matches('-'))
}

fn role_of(name: &str) -> Option<TeamRole> {
    serde_json::from_value(json!(name)).ok()
}

impl Teams {
    /// What importing `org`'s people would add: members of the host teams the config maps to a
    /// role, matched to Teams users by email (or by an id equal to their login).
    fn import_people(&self, d: &Directory, h: &Host, org: &str, token: Option<&str>, tid: &str) -> Vec<Value> {
        if h.roles.is_empty() {
            return Vec::new();
        }
        let Ok(teams) = h.api(&format!("orgs/{org}/teams?limit=50"), token) else { return Vec::new() };
        let mut out: BTreeMap<String, Value> = BTreeMap::new();
        for t in teams.as_array().into_iter().flatten() {
            let (Some(name), Some(id)) = (t["name"].as_str(), t["id"].as_u64()) else { continue };
            let Some(role) = h.roles.get(name).and_then(|r| role_of(r)) else { continue };
            let Ok(members) = h.api(&format!("teams/{id}/members?limit=50"), token) else { continue };
            for m in members.as_array().into_iter().flatten() {
                let Some(login) = m["login"].as_str().filter(|l| host::valid_name(l)) else { continue };
                let email = m["email"].as_str().unwrap_or("").to_lowercase();
                let user = (!email.is_empty())
                    .then(|| d.by_email(&email))
                    .flatten()
                    .map(str::to_string)
                    .or_else(|| d.users.contains_key(login).then(|| login.to_string()));
                let current = user.as_ref().and_then(|u| d.teams.get(tid).and_then(|t| t.members.get(u)).copied());
                let entry = out.entry(login.to_string()).or_insert_with(|| {
                    json!({"login": login, "name": m["full_name"].as_str().filter(|n| !n.is_empty()).unwrap_or(login), "user": user, "role": super::super::enum_name(&role), "host_team": name, "current": current.map(|r| super::super::enum_name(&r))})
                });
                // The highest role wins when someone is in two mapped teams (Manager is the least).
                if role_of(entry["role"].as_str().unwrap_or("viewer")).is_some_and(|r| role < r) {
                    entry["role"] = json!(super::super::enum_name(&role));
                    entry["host_team"] = json!(name);
                }
            }
        }
        out.into_values().collect()
    }

    /// `GET /api/v1/admin/git/import?host=`: the preview.
    pub(in super::super) fn git_import_preview(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        self.need_admin(c)?;
        let h = self.git_host(need(args, "host")?)?.clone();
        let who = self.who(&c.id, &h);
        let token = who.token.as_deref();
        let mut orgs = h.orgs(token).map_err(upstream)?;
        orgs.truncate(MAX_ORGS);
        let d = self.dir.lock().map_err(|_| broken())?.clone();
        let mut groups: Vec<(String, String, String, Vec<host::RepoInfo>, bool)> = Vec::new();
        let mut listed = 0usize;
        for o in orgs {
            let repos = h.repos(&o.name, token).map_err(upstream)?;
            listed += repos.len();
            groups.push((o.name.clone(), o.full_name.clone(), o.description.clone(), repos, true));
            if listed > MAX_REPOS {
                break;
            }
        }
        // The person's own repositories, the way the dock tools list them.
        if who.own
            && let Ok(mine) = h.api("user/repos?limit=50", token)
        {
            let own: Vec<host::RepoInfo> = mine
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["owner"]["login"].as_str() == Some(who.login.as_str()))
                .filter_map(host::RepoInfo::from_api)
                .collect();
            if !own.is_empty() {
                groups.push((who.login.clone(), who.login.clone(), String::new(), own, false));
            }
        }
        let out: Vec<Value> = groups
            .into_iter()
            .map(|(org, full, description, repos, is_org)| {
                let tid = id_for(&org).unwrap_or_default();
                let team = d.teams.get(&tid);
                let team_link = team.and_then(|t| t.git.clone());
                let team_action = match (&team, &team_link) {
                    (None, _) => "create",
                    (Some(_), Some(l)) if l.host == h.id && l.org == org => "linked",
                    (Some(_), Some(_)) => "skip",
                    (Some(_), None) => "link",
                };
                let rows: Vec<Value> = repos
                    .iter()
                    .map(|r| {
                        let pid = id_for(&r.name).unwrap_or_default();
                        let project = team.and_then(|t| t.projects.get(&pid));
                        let folder = env.root.join(directory::TEAMS).join(&tid).join(&pid);
                        let has_files = std::fs::read_dir(&folder).map(|mut x| x.next().is_some()).unwrap_or(false);
                        let (action, reason) = match project.and_then(|p| p.git.as_ref()) {
                            Some(g) if g.host == h.id && g.repo == r.full_name => ("linked", "already linked to this repository"),
                            Some(_) => ("skip", "the project is linked to another repository"),
                            None if team_action == "skip" => ("skip", "the team is linked to another organisation"),
                            None if has_files && !r.empty => ("skip", "the project already has files"),
                            None if project.is_some() => ("link", ""),
                            None => ("create", ""),
                        };
                        json!({
                            "repo": r.full_name, "name": r.name, "description": r.description, "empty": r.empty, "archived": r.archived,
                            "size": r.size, "branch": r.default_branch, "push": r.push,
                            "project": pid, "project_exists": project.is_some(), "action": action, "reason": reason,
                        })
                    })
                    .collect();
                let people = if is_org { self.import_people(&d, &h, &org, token, &tid) } else { Vec::new() };
                json!({
                    "org": org, "name": full, "description": description, "kind": if is_org { "org" } else { "user" },
                    "team": tid, "team_exists": team.is_some(), "team_action": team_action, "repos": rows, "people": people,
                })
            })
            .collect();
        Ok(
            json!({"host": h.id, "host_name": h.name.clone().unwrap_or_else(|| h.hostname().to_string()), "orgs": out, "as": if who.own { "you" } else { "service" }}),
        )
    }

    /// `POST /api/v1/admin/git/import {host, picks: [{org, repos: [name…], people: bool}]}`: makes
    /// and links what was ticked, one by one; a failure on one doesn't stop the rest.
    pub(in super::super) fn git_import_apply(&self, env: &Env, c: &Caller, args: &Value) -> Result<Value, HttpError> {
        self.need_admin(c)?;
        let h = self.git_host(need(args, "host")?)?.clone();
        let picks = args["picks"].as_array().ok_or_else(|| bad("`picks` is a list of {org, repos, people}"))?;
        if picks.len() > MAX_ORGS {
            return Err(bad("too many organisations at once"));
        }
        let who = self.who(&c.id, &h);
        let mut results = Vec::new();
        for pick in picks {
            let org = pick["org"].as_str().filter(|o| host::valid_name(o)).ok_or_else(|| bad("each pick names an `org`"))?;
            let tid = id_for(org).ok_or_else(|| bad(format!("`{org}` makes no team id")))?;
            let full = h
                .orgs(who.token.as_deref())
                .ok()
                .and_then(|os| os.into_iter().find(|o| o.name == org))
                .map_or_else(|| org.to_string(), |o| o.full_name);
            let exists = self.dir.lock().map_err(|_| broken())?.teams.contains_key(&tid);
            if !exists && let Err(e) = self.team_create(env, c, &json!({"id": tid, "name": full}), None) {
                results.push(json!({"org": org, "team": tid, "ok": false, "error": e.message}));
                continue;
            }
            let linked = self.dir.lock().map_err(|_| broken())?.teams.get(&tid).and_then(|t| t.git.clone());
            match linked {
                None => {
                    if let Err(e) = self.team_git_link(c, &json!({"team": tid, "host": h.id, "org": org})) {
                        results.push(json!({"org": org, "team": tid, "ok": false, "error": e.message}));
                        continue;
                    }
                }
                Some(l) if l.host != h.id || l.org != org => {
                    results.push(json!({"org": org, "team": tid, "ok": false, "error": "the team is linked to another organisation"}));
                    continue;
                }
                Some(_) => {}
            }
            results.push(json!({"org": org, "team": tid, "ok": true, "created": !exists}));
            if pick["people"].as_bool() == Some(true) {
                let d = self.dir.lock().map_err(|_| broken())?.clone();
                let people = self.import_people(&d, &h, org, who.token.as_deref(), &tid);
                let add: Vec<(String, TeamRole)> = people
                    .iter()
                    .filter(|p| p["current"].is_null())
                    .filter_map(|p| Some((p["user"].as_str()?.to_string(), role_of(p["role"].as_str()?)?)))
                    .collect();
                if !add.is_empty() {
                    let r = self.write(c, None, |d| {
                        let t = d.teams.get_mut(&tid).ok_or_else(|| super::super::missing("team", &tid))?;
                        for (u, role) in &add {
                            t.members.entry(u.clone()).or_insert(*role);
                        }
                        let mut l = line("team.import_members", &tid);
                        l.insert("team".into(), json!(tid));
                        l.insert("after".into(), json!(add.iter().map(|(u, r)| (u.clone(), super::super::enum_name(r))).collect::<BTreeMap<_, _>>()));
                        Ok(((), l))
                    });
                    results.push(json!({"org": org, "team": tid, "people": add.len(), "ok": r.is_ok(), "error": r.err().map(|e| e.message)}));
                }
            }
            for name in pick["repos"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !host::valid_name(name) {
                    results.push(json!({"org": org, "repo": name, "ok": false, "error": "not a repository name"}));
                    continue;
                }
                let repo = format!("{org}/{name}");
                let Some(pid) = id_for(name) else { continue };
                let project = self.dir.lock().map_err(|_| broken())?.teams.get(&tid).and_then(|t| t.projects.get(&pid).cloned());
                if project.as_ref().is_some_and(|p| p.git.is_some()) {
                    results.push(json!({"repo": repo, "team": tid, "project": pid, "ok": true, "already": true}));
                    continue;
                }
                if project.is_none()
                    && let Err(e) = self.project_create(env, c, &json!({"team": tid, "id": pid, "name": name}), None)
                {
                    results.push(json!({"repo": repo, "team": tid, "project": pid, "ok": false, "error": e.message}));
                    continue;
                }
                let linked = self.project_git_link(env, c, &json!({"team": tid, "project": pid, "host": h.id, "repo": repo}));
                results.push(json!({"repo": repo, "team": tid, "project": pid, "ok": linked.is_ok(), "created": project.is_none(), "error": linked.err().map(|e| e.message)}));
            }
        }
        let mut l = line("git.import", &h.id);
        l.insert("actor".into(), json!(c.id));
        l.insert("after".into(), json!(results));
        self.audit.append(l, now()).map_err(super::internal)?;
        Ok(json!({"host": h.id, "results": results}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_make_ids() {
        assert_eq!(id_for("R&D").as_deref(), Some("r-d"));
        assert_eq!(id_for("Polymers").as_deref(), Some("polymers"));
        assert_eq!(id_for("resin-tests").as_deref(), Some("resin-tests"));
        assert_eq!(id_for("&&"), None);
    }

    #[test]
    fn roles_parse_from_the_config() {
        assert_eq!(role_of("manager"), Some(TeamRole::Manager));
        assert_eq!(role_of("worker"), Some(TeamRole::Worker));
        assert_eq!(role_of("boss"), None);
    }
}
