//! Git behind the team server: the admin import, a team's organisation, a project's repository and
//! each person's own host token. The server decides who may do what.
//!
//! The decisions (what's ticked, what's linked, which actions show) are plain functions over the
//! server's replies, tested without a browser; the `*_html` functions only draw them.
use super::*;

/// A checkbox in the import preview.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pick {
    pub ticked: bool,
    pub enabled: bool,
}

/// An organisation is ticked when importing it creates or links its team; `skip` can't be ticked.
pub(super) fn org_pick(org: &Value) -> Pick {
    let action = text(org, "team_action");
    let enabled = action != "skip";
    // A team linked already is ticked when it has repositories to bring in.
    let ticked = enabled && (matches!(action, "create" | "link") || rows(&org["repos"]).iter().any(|r| repo_pick(r).ticked));
    Pick { ticked, enabled }
}

/// A repository is ticked when it becomes a new or newly linked project, unless it's archived.
/// Anything else (already linked, skipped) can't be ticked.
pub(super) fn repo_pick(repo: &Value) -> Pick {
    let open = matches!(text(repo, "action"), "create" | "link");
    Pick { ticked: open && repo["archived"].as_bool() != Some(true), enabled: open }
}

/// Adding people gives them access, so it's never ticked for the admin.
pub(super) fn people_pick(org: &Value) -> Pick {
    Pick { ticked: false, enabled: text(org, "team_action") != "skip" && !rows(&org["people"]).is_empty() }
}

/// Only a web address may become a link: a reply is data, never script.
pub(super) fn safe_url(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

/// The import's request from what was ticked. Repositories and people count only under a ticked
/// organisation, because the organisation's team is where they go.
pub(super) fn import_picks(host: &str, orgs: &[String], repos: &[(String, String)], people: &[String]) -> Result<Value, String> {
    if orgs.is_empty() {
        return Err(solidcraft_ui_egui::tr!("teams.git_nothing_ticked").into());
    }
    let picks = orgs
        .iter()
        .map(|org| {
            json!({
                "org": org,
                "repos": repos.iter().filter(|(o, _)| o == org).map(|(_, name)| name).collect::<Vec<_>>(),
                "people": people.contains(org),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"host": host, "picks": picks}))
}

/// What one row of the import's reply says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Created,
    Linked,
    Failed(String),
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Subject {
    Team { org: String, team: String },
    People { team: String, count: u64 },
    Project { repo: String, team: String, project: String },
}

pub(super) fn import_outcomes(reply: &Value) -> Vec<(Subject, Outcome)> {
    rows(&reply["results"])
        .iter()
        .map(|r| {
            let team = text(r, "team").to_string();
            let subject = if r["repo"].is_string() {
                Subject::Project { repo: text(r, "repo").into(), team, project: text(r, "project").into() }
            } else if let Some(count) = r["people"].as_u64() {
                Subject::People { team, count }
            } else {
                Subject::Team { org: text(r, "org").into(), team }
            };
            let outcome = if r["ok"].as_bool() != Some(true) {
                Outcome::Failed(text(r, "error").into())
            } else if r["created"].as_bool() == Some(true) && r["already"].as_bool() != Some(true) {
                Outcome::Created
            } else {
                Outcome::Linked
            };
            (subject, outcome)
        })
        .collect()
}

/// The organisation a team is linked to, as the settings page shows it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TeamLink {
    pub host: String,
    pub host_name: String,
    pub org: String,
    pub url: Option<String>,
}

pub(super) fn team_link_state(data: &Value) -> Option<TeamLink> {
    let git = &data["git"];
    let org = git.get("org").and_then(Value::as_str).filter(|o| !o.is_empty())?;
    let host = text(git, "host");
    let entry = rows(&data["git_hosts"]).iter().find(|h| text(h, "id") == host);
    Some(TeamLink {
        host: host.into(),
        host_name: entry.map(caption).unwrap_or(host).into(),
        org: org.into(),
        url: entry.and_then(|h| safe_url(text(h, "url"))).map(|u| format!("{}/{org}", u.trim_end_matches('/'))),
    })
}

/// A project's repository, with the address the status gave for it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RepoLink {
    pub repo: String,
    pub branch: String,
    pub host: String,
    pub host_name: String,
    pub url: Option<String>,
}

pub(super) fn repo_link_state(id: &str, project: &Value, data: &Value) -> Option<RepoLink> {
    let git = &project["git"];
    let repo = git.get("repo").and_then(Value::as_str).filter(|r| !r.is_empty())?;
    let host = text(git, "host");
    Some(RepoLink {
        repo: repo.into(),
        branch: text(git, "branch").into(),
        host: host.into(),
        host_name: rows(&data["git_hosts"]).iter().find(|h| text(h, "id") == host).map(caption).unwrap_or(host).into(),
        url: safe_url(text(&data["git_status"][id], "url")).map(str::to_string),
    })
}

/// Linking needs a Git host on this server; the page shows the form only to people who manage
/// the team's projects, and the server checks that again.
pub(super) fn can_link(data: &Value) -> bool {
    !rows(&data["git_hosts"]).is_empty()
}

/// The linked projects whose status the team page asks for, at most 50.
pub(super) fn linked_projects(team: &Value) -> Vec<String> {
    team["projects"]
        .as_object()
        .map(|p| p.iter().filter(|(_, pr)| pr["git"].is_object()).map(|(id, _)| id.clone()).take(50).collect())
        .unwrap_or_default()
}

/// A team's reservation settings: seven days and no reserving on open unless the team says so;
/// a STEP beside every design unless the team turned it off.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Reservations {
    pub days: u64,
    pub on_open: bool,
    pub step_beside: bool,
}

pub(super) fn reservations(team: &Value) -> Reservations {
    Reservations {
        days: team["reservation_days"].as_u64().unwrap_or(7),
        on_open: team["reserve_on_open"].as_bool() == Some(true),
        step_beside: team["step_beside"].as_bool() != Some(false),
    }
}

/// Where the STEP kept beside a design stands (the item's `step`). `None`: the server keeps none
/// for it (not a design, or an older server).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Made for the newest version: download it from `path`.
    Ready {
        path: String,
        note: Option<String>,
    },
    Pending,
    /// The export failed; it's tried again later.
    Missing {
        error: Option<String>,
    },
    Off,
}

pub(super) fn step_state(item: &Value) -> Option<Step> {
    let step = item.get("step").filter(|s| s.is_object())?;
    let error = step["error"].as_str().map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned);
    Some(match step["state"].as_str()? {
        "ready" => Step::Ready { path: step["path"].as_str().filter(|p| !p.is_empty())?.to_owned(), note: error },
        "pending" => Step::Pending,
        "missing" => Step::Missing { error },
        "off" => Step::Off,
        _ => return None,
    })
}

/// Who a sync pushes as on a host, from the caller's point of view.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TokenState {
    Kept { login: String },
    Service,
    Nobody,
}

pub(super) fn token_state(host: &Value) -> TokenState {
    if host["token"].as_bool() == Some(true) {
        TokenState::Kept { login: text(host, "login").into() }
    } else if host["service"].as_bool() == Some(true) {
        TokenState::Service
    } else {
        TokenState::Nobody
    }
}

// Drawing.

fn action_label(action: &str) -> &str {
    match action {
        "create" => solidcraft_ui_egui::tr!("teams.git_action_create"),
        "link" => solidcraft_ui_egui::tr!("teams.git_action_link"),
        "linked" => solidcraft_ui_egui::tr!("teams.git_action_linked"),
        "skip" => solidcraft_ui_egui::tr!("teams.git_action_skip"),
        _ => action,
    }
}

fn web_link(url: Option<&str>, label: &str) -> String {
    match url.and_then(safe_url) {
        Some(url) => format!("<a href=\"{}\" rel=\"noopener noreferrer\">{}</a>", escape(url), escape(label)),
        None => escape(label),
    }
}

fn host_select(hosts: &Value, current: &str) -> String {
    let options = rows(hosts)
        .iter()
        .map(|h| {
            let id = text(h, "id");
            format!("<option value=\"{}\" {}>{}</option>", escape(id), if id == current { "selected" } else { "" }, escape(caption(h)))
        })
        .collect::<String>();
    format!("<label>{}<select name=\"host\">{options}</select></label>", escape(solidcraft_ui_egui::tr!("teams.git_host")))
}

fn check(attributes: &str, pick: Pick, label: &str) -> String {
    format!(
        "<label class=\"option\"><input type=\"checkbox\" {attributes} {} {}><span>{}</span></label>",
        if pick.ticked { "checked" } else { "" },
        if pick.enabled { "" } else { "disabled" },
        escape(label)
    )
}

/// The reservation fields of the team defaults form.
pub(super) fn reservation_fields(team: &Value) -> String {
    let r = reservations(team);
    field("reservation_days", solidcraft_ui_egui::tr!("teams.reservation_days"), &r.days.to_string(), "number")
        + &*format!(
            "<label class=\"option\"><input type=\"checkbox\" name=\"reserve_on_open\" {}><span>{}</span></label>",
            if r.on_open { "checked" } else { "" },
            escape(solidcraft_ui_egui::tr!("teams.reserve_on_open"))
        )
        + &*format!(
            "<label class=\"option\"><input type=\"checkbox\" name=\"step_beside\" {}><span>{}</span></label>",
            if r.step_beside { "checked" } else { "" },
            escape(solidcraft_ui_egui::tr!("teams.step_beside"))
        )
}

/// The STEP beside a design, on its details: where it stands, and a download link when it's made.
pub(super) fn step_line(item: &Value) -> String {
    let Some(step) = step_state(item) else { return String::new() };
    let (said, link, note) = match step {
        Step::Ready { path, note } => (
            solidcraft_ui_egui::tr!("teams.step_ready").to_owned(),
            format!(
                " <a href=\"/api/v1/files/{}\" download>{}</a>",
                escape(&super::path_url(&path)),
                escape(solidcraft_ui_egui::tr!("teams.step_download"))
            ),
            note,
        ),
        Step::Pending => (solidcraft_ui_egui::tr!("teams.step_pending").to_owned(), String::new(), None),
        Step::Missing { error } => (solidcraft_ui_egui::tr!("teams.step_missing").to_owned(), String::new(), error),
        Step::Off => (solidcraft_ui_egui::tr!("teams.step_off").to_owned(), String::new(), None),
    };
    let note = note.map(|n| format!("<span class=\"hint\">{}</span>", escape(&n))).unwrap_or_default();
    format!("<p class=\"step-state\">{}{link}{note}</p>", escape(&said))
}

/// The admin's Import from Git page: the hosts, then the chosen host's preview.
pub(super) fn import_page(p: &Page, data: &Value) -> String {
    let mut out = heading(solidcraft_ui_egui::tr!("teams.git_import"), solidcraft_ui_egui::tr!("teams.git_import_help"));
    let hosts = &data["hosts"];
    if rows(hosts).is_empty() {
        return out + &*format!("<p class=\"empty\">{}</p>", escape(solidcraft_ui_egui::tr!("teams.git_no_hosts")));
    }
    out += &table(
        &[solidcraft_ui_egui::tr!("teams.git_host"), solidcraft_ui_egui::tr!("teams.actions")],
        rows(hosts)
            .iter()
            .map(|h| {
                let preview = link(solidcraft_ui_egui::tr!("teams.git_preview"), "admin/git", "", text(h, "id"));
                vec![
                    web_link(Some(text(h, "url")), caption(h)),
                    if text(h, "id") == p.path { preview.replacen("<a ", "<a aria-current=\"page\" ", 1) } else { preview },
                ]
            })
            .collect(),
    );
    out += "<div id=\"git-import-results\" aria-live=\"polite\"></div>";
    let preview = &data["preview"];
    if preview.is_object() {
        out += &preview_form(preview);
    }
    out
}

fn preview_form(preview: &Value) -> String {
    let mut fields = format!(
        "<p class=\"hint\">{}</p>",
        escape(if text(preview, "as") == "you" {
            solidcraft_ui_egui::tr!("teams.git_as_you")
        } else {
            solidcraft_ui_egui::tr!("teams.git_as_service")
        })
    );
    for org in rows(&preview["orgs"]) {
        let name = text(org, "org");
        fields += &format!(
            "<fieldset class=\"git-org\"><legend>{}</legend>{}<p>{} {}</p>",
            escape(caption(org)),
            check(
                &format!("data-pick-org=\"{}\"", escape(name)),
                org_pick(org),
                &solidcraft_ui_egui::tr!("teams.git_pick_org", org = name, team = text(org, "team")),
            ),
            badge(action_label(text(org, "team_action"))),
            escape(text(org, "description")),
        );
        let repos = rows(&org["repos"])
            .iter()
            .map(|r| {
                let mut notes = Vec::new();
                if r["empty"].as_bool() == Some(true) {
                    notes.push(solidcraft_ui_egui::tr!("teams.git_empty").to_string());
                }
                if r["archived"].as_bool() == Some(true) {
                    notes.push(solidcraft_ui_egui::tr!("teams.git_archived").to_string());
                }
                notes.push(solidcraft_ui_egui::tr!("teams.git_size", size = &r["size"].as_u64().unwrap_or(0).to_string()));
                vec![
                    check(&format!("data-pick-repo=\"{}\" data-org=\"{}\"", escape(text(r, "name")), escape(name)), repo_pick(r), text(r, "repo")),
                    escape(text(r, "project")),
                    format!("{}<p class=\"hint\">{}</p>", badge(action_label(text(r, "action"))), escape(text(r, "reason"))),
                    escape(&notes.join(", ")),
                ]
            })
            .collect();
        fields += &table(
            &[
                solidcraft_ui_egui::tr!("teams.git_repository"),
                solidcraft_ui_egui::tr!("teams.project"),
                solidcraft_ui_egui::tr!("teams.action"),
                solidcraft_ui_egui::tr!("teams.details"),
            ],
            repos,
        );
        let people = rows(&org["people"]);
        if !people.is_empty() {
            fields += &check(&format!("data-pick-people=\"{}\"", escape(name)), people_pick(org), solidcraft_ui_egui::tr!("teams.git_add_people"));
            fields += &table(
                &[solidcraft_ui_egui::tr!("teams.person"), solidcraft_ui_egui::tr!("teams.user"), solidcraft_ui_egui::tr!("teams.team_role")],
                people
                    .iter()
                    .map(|m| {
                        let role = role_label(text(m, "role"));
                        vec![
                            escape(&format!("{} ({})", caption(m), text(m, "login"))),
                            escape(if m["user"].is_string() { text(m, "user") } else { solidcraft_ui_egui::tr!("teams.git_no_user") }),
                            escape(&match m["current"].as_str() {
                                Some(current) if !current.is_empty() => {
                                    solidcraft_ui_egui::tr!("teams.git_role_kept", current = role_label(current), role = role)
                                }
                                _ => role.to_string(),
                            }),
                        ]
                    })
                    .collect(),
            );
        }
        fields += "</fieldset>";
    }
    let host_name = if text(preview, "host_name").is_empty() { text(preview, "host") } else { text(preview, "host_name") };
    let form = form(
        &solidcraft_ui_egui::tr!("teams.git_preview_of", host = host_name),
        "POST",
        "/admin/git/import",
        &fields,
        solidcraft_ui_egui::tr!("teams.git_apply"),
        &Value::Null,
    );
    form.replacen("<form ", &format!("<form data-git-import=\"{}\" ", escape(text(preview, "host"))), 1)
}

/// One row per thing the import did, in the order it did them.
pub(super) fn import_results(reply: &Value) -> String {
    let body = import_outcomes(reply)
        .into_iter()
        .map(|(subject, outcome)| {
            let people = matches!(subject, Subject::People { .. });
            let what = match subject {
                Subject::Project { repo, team, project } => {
                    solidcraft_ui_egui::tr!("teams.git_result_repo", repo = &repo, project = &format!("{team}/{project}"))
                }
                Subject::People { team, count } => solidcraft_ui_egui::tr!("teams.git_result_people", team = &team, count = &count.to_string()),
                Subject::Team { org, team } => solidcraft_ui_egui::tr!("teams.git_result_org", org = &org, team = &team),
            };
            let (state, detail) = match &outcome {
                Outcome::Created => (solidcraft_ui_egui::tr!("teams.git_ok"), solidcraft_ui_egui::tr!("teams.git_result_created")),
                Outcome::Linked => {
                    (solidcraft_ui_egui::tr!("teams.git_ok"), if people { "" } else { solidcraft_ui_egui::tr!("teams.git_action_linked") })
                }
                Outcome::Failed(error) => (solidcraft_ui_egui::tr!("teams.git_failed"), error.as_str()),
            };
            vec![escape(&what), badge(state), escape(detail)]
        })
        .collect();
    format!("<h2>{}</h2>", escape(solidcraft_ui_egui::tr!("teams.git_results")))
        + &*table(&[solidcraft_ui_egui::tr!("teams.item"), solidcraft_ui_egui::tr!("teams.state"), solidcraft_ui_egui::tr!("teams.details")], body)
}

/// A team's organisation on the team settings page.
pub(super) fn team_link(team_api: &str, data: &Value) -> String {
    let link = team_link_state(data);
    if !can_link(data) && link.is_none() {
        return String::new();
    }
    let current = match &link {
        Some(l) => format!(
            "<p class=\"git-state\">{} {}</p>",
            web_link(l.url.as_deref(), &solidcraft_ui_egui::tr!("teams.git_linked_to", org = &l.org, host = &l.host_name)),
            action_payload(
                solidcraft_ui_egui::tr!("teams.git_unlink"),
                "PUT",
                &format!("{team_api}/git"),
                solidcraft_ui_egui::tr!("teams.git_unlink_team_confirm"),
                Some(&json!({"host": l.host, "org": null})),
            )
        ),
        None => format!("<p class=\"git-state\">{}</p>", escape(solidcraft_ui_egui::tr!("teams.git_not_linked"))),
    };
    let fields = format!("<p class=\"note\">{}</p>{current}", escape(solidcraft_ui_egui::tr!("teams.git_team_link_help")))
        + &*host_select(&data["git_hosts"], link.as_ref().map_or("", |l| l.host.as_str()))
        + &*field("org", solidcraft_ui_egui::tr!("teams.git_organisation"), link.as_ref().map_or("", |l| l.org.as_str()), "text");
    form(
        solidcraft_ui_egui::tr!("teams.git_team_link"),
        "PUT",
        &format!("{team_api}/git"),
        &fields,
        solidcraft_ui_egui::tr!("teams.git_save_link"),
        &Value::Null,
    )
}

/// A linked project's repository, as a link anyone who sees the team can follow.
pub(super) fn project_repo_line(id: &str, project: &Value, data: &Value) -> String {
    let Some(l) = repo_link_state(id, project, data) else { return String::new() };
    let label = solidcraft_ui_egui::tr!("teams.git_repo_linked", repo = &l.repo, branch = &l.branch, host = &l.host_name);
    format!("<p class=\"hint\">{}</p>", web_link(l.url.as_deref(), &label))
}

/// Link or unlink a project's repository, for people who manage the team's projects.
pub(super) fn project_repo_form(team_api: &str, id: &str, project: &Value, data: &Value) -> String {
    if !can_link(data) {
        return String::new();
    }
    let link = repo_link_state(id, project, data);
    let endpoint = format!("{team_api}/projects/{}/git", segment(id));
    let host = link.as_ref().map_or_else(|| text(&data["git"], "host"), |l| l.host.as_str());
    let list = format!("git-repos-{}", segment(id));
    let options = rows(&data["git_repos"]["repos"])
        .iter()
        .map(|r| format!("<option value=\"{}\">{}</option>", escape(text(r, "name")), escape(text(r, "full_name"))))
        .collect::<String>();
    let fields = field("repo", solidcraft_ui_egui::tr!("teams.git_repo_field"), link.as_ref().map_or("", |l| l.repo.as_str()), "text").replacen(
        "<input ",
        &format!("<input list=\"{}\" ", escape(&list)),
        1,
    ) + &*format!("<datalist id=\"{}\">{options}</datalist>", escape(&list))
        + &*host_select(&data["git_hosts"], host)
        + &*field("branch", solidcraft_ui_egui::tr!("teams.git_branch"), link.as_ref().map_or("", |l| l.branch.as_str()), "text");
    let mut out = form(
        solidcraft_ui_egui::tr!("teams.git_repository"),
        "PUT",
        &endpoint,
        &fields,
        solidcraft_ui_egui::tr!("teams.git_link_repo"),
        &Value::Null,
    );
    if link.is_some() {
        out += &action(solidcraft_ui_egui::tr!("teams.git_unlink"), "DELETE", &endpoint, solidcraft_ui_egui::tr!("teams.git_unlink_project_confirm"));
    }
    out
}

/// The person's own token for each host, on the Tokens page. A token goes out in a request body
/// only, and the server never sends it back.
pub(super) fn host_tokens(hosts: &Value) -> String {
    if rows(hosts).is_empty() {
        return String::new();
    }
    let mut out = format!(
        "<h2>{}</h2><p class=\"note\">{}</p>",
        escape(solidcraft_ui_egui::tr!("teams.git_tokens")),
        escape(solidcraft_ui_egui::tr!("teams.git_tokens_help"))
    );
    for h in rows(hosts) {
        let endpoint = format!("/git/hosts/{}/token", segment(text(h, "id")));
        let state = token_state(h);
        let label = match &state {
            TokenState::Kept { login } => solidcraft_ui_egui::tr!("teams.git_token_kept", login = login),
            TokenState::Service => solidcraft_ui_egui::tr!("teams.git_token_service").to_string(),
            TokenState::Nobody => solidcraft_ui_egui::tr!("teams.git_token_none").to_string(),
        };
        let mut fields = format!("<p class=\"git-state\">{} · {}</p>", web_link(Some(text(h, "url")), caption(h)), escape(&label));
        fields += &field("token", solidcraft_ui_egui::tr!("teams.git_token"), "", "text").replacen(
            "type=\"text\"",
            "type=\"password\" autocomplete=\"off\" spellcheck=\"false\"",
            1,
        );
        if matches!(state, TokenState::Kept { .. }) {
            fields += &action(
                solidcraft_ui_egui::tr!("teams.git_forget_token"),
                "DELETE",
                &endpoint,
                solidcraft_ui_egui::tr!("teams.git_forget_token_confirm"),
            );
        }
        out += &form(caption(h), "PUT", &endpoint, &fields, solidcraft_ui_egui::tr!("teams.git_save_token"), &Value::Null);
    }
    out
}
