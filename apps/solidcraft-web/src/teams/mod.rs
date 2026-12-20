//! Teams uses the server's REST API. HTML is escaped here; permissions remain server-enforced.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use serde_json::{Value, json};

mod appearance;
mod collaboration;
mod git;

#[cfg(target_arch = "wasm32")]
pub(crate) mod browser;
#[cfg(target_arch = "wasm32")]
pub(crate) mod data;
#[cfg(target_arch = "wasm32")]
pub use browser::start;

pub const CSS: &str = include_str!("teams.css");
const ROLES: &[&str] = &["manager", "creator", "worker", "viewer"];
const ABILITIES: &[&str] = &[
    "files.view",
    "files.read",
    "files.write",
    "trash.purge",
    "members.manage",
    "projects.manage",
    "settings.manage",
    "owner.transfer",
    "share.view",
    "share.read",
    "share.write",
    "shares.approve",
    "comments.write",
    "comments.manage",
    "links.create",
    "reservations.break",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub area: String,
    pub team: String,
    pub path: String,
    pub user: String,
}

impl Page {
    pub fn parse(pathname: &str, query: &str) -> Self {
        if let Some(token) = pathname.strip_prefix("/s/") {
            let mut page = Self { area: "public".into(), path: token.trim_end_matches('/').into(), team: String::new(), user: String::new() };
            for (key, value) in url::form_urlencoded::parse(query.trim_start_matches('?').as_bytes()) {
                if key == "folder" {
                    page.user = value.into_owned();
                } else if key == "file" {
                    page.user = value.into_owned();
                    page.area = "public-file".into();
                }
            }
            return page;
        }
        if let Some(path) = pathname.strip_prefix("/teams/view/") {
            return Self {
                area: "file".into(),
                path: percent_encoding::percent_decode_str(path).decode_utf8_lossy().into_owned(),
                team: String::new(),
                user: String::new(),
            };
        }
        let area = pathname.trim_end_matches('/').strip_prefix("/teams").unwrap_or("").trim_matches('/').to_string();
        let mut page = Self { area, team: String::new(), path: String::new(), user: String::new() };
        for (key, value) in url::form_urlencoded::parse(query.trim_start_matches('?').as_bytes()) {
            match key.as_ref() {
                "team" => page.team = value.into_owned(),
                "path" => page.path = value.into_owned(),
                "user" => page.user = value.into_owned(),
                _ => {}
            }
        }
        page
    }

    pub fn endpoint(&self) -> String {
        let team = segment(&self.team);
        match self.area.as_str() {
            "" | "admin/teams" => "/teams".into(),
            "team" | "members" | "settings" | "permissions" => format!("/teams/{team}"),
            "folder" => format!("/folder/{}", path_url(&self.path)),
            "file" | "item" => format!("/item/{}", path_url(&self.path)),
            "shares" => format!("/teams/{team}/shares"),
            "activity" => format!("/activity?team={team}"),
            "notifications" => "/notifications".into(),
            "public" | "public-file" => format!("/s/{}/info", segment(&self.path)),
            "approvals" => "/shares/pending".into(),
            "tokens" => "/tokens".into(),
            "trash" => "/trash".into(),
            "admin/user" => format!("/admin/users/{}", segment(&self.user)),
            "admin/users" => "/admin/users".into(),
            // Versions are settings of their own, kept with sign-up's on the server.
            "admin/settings" | "admin/versions" => "/admin/settings".into(),
            "admin/grants" => "/admin/grants".into(),
            "admin/storage" => "/admin/storage".into(),
            "admin/audit" => "/admin/audit".into(),
            "admin/sessions" => "/admin/sessions".into(),
            // `path` names the host whose preview is shown.
            "admin/git" => "/git/hosts".into(),
            _ => "/me".into(),
        }
    }
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
fn caption(value: &Value) -> &str {
    let name = text(value, "name");
    if name.is_empty() { text(value, "id") } else { name }
}

fn segment(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}
fn path_url(value: &str) -> String {
    value.split('/').map(segment).collect::<Vec<_>>().join("/")
}
fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn when(value: &Value) -> String {
    if value.is_null() {
        return solidcraft_ui_egui::tr!("teams.none").into();
    }
    if let Some(text) = value.as_str() {
        return text.into();
    }
    #[cfg(target_arch = "wasm32")]
    if let Some(seconds) = value.as_f64() {
        let millis = seconds * 1000.0;
        if millis.is_finite() && (-8_640_000_000_000_000.0..=8_640_000_000_000_000.0).contains(&millis) {
            return js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(millis)).to_iso_string().as_string().unwrap_or_default();
        }
    }
    value.to_string()
}

fn list_text(value: &Value) -> String {
    rows(value).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}
fn has_role(me: &Value, role: &str) -> bool {
    rows(&me["roles"]).iter().any(|r| r.as_str() == Some(role))
}
fn ability(me: &Value, team: &Value, name: &str) -> bool {
    if has_role(me, "admin") {
        return true;
    }
    if let Some(abilities) = team.get("effective_abilities").and_then(Value::as_array) {
        return abilities.iter().any(|a| a.as_str() == Some(name));
    }
    let role = text(team, "role");
    if let Some(abilities) = team.get("abilities").and_then(|v| v.get(role)).and_then(Value::as_array) {
        return abilities.iter().any(|a| a.as_str() == Some(name));
    }
    rows(&team["abilities"][role]).iter().any(|a| a.as_str() == Some(name))
}
fn team_role(me: &Value, team: &Value) -> String {
    if team["guest"].as_bool() == Some(true) && !text(&team["project"], "role").is_empty() {
        return role_label(text(&team["project"], "role")).into();
    }
    let role = text(team, "role");
    if !role.is_empty() {
        role_label(role).into()
    } else if has_role(me, "admin") {
        solidcraft_ui_egui::tr!("teams.admin_access").into()
    } else if has_role(me, "auditor") {
        solidcraft_ui_egui::tr!("teams.audit_access").into()
    } else {
        solidcraft_ui_egui::tr!("teams.shared_access").into()
    }
}

fn link(label: &str, area: &str, team: &str, path: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("team", team).append_pair("path", path).finish();
    format!("<a href=\"/teams/{area}?{}\">{}</a>", escape(&query), escape(label))
}
fn heading(title: &str, note: &str) -> String {
    format!("<h1 tabindex=\"-1\" id=\"page-title\">{}</h1><p class=\"note\">{}</p>", escape(title), escape(note))
}
fn field(name: &str, label: &str, value: &str, kind: &str) -> String {
    let val = escape(value);
    let name = escape(name);
    let control = if matches!(kind, "json" | "list") {
        format!("<textarea name=\"{name}\" data-kind=\"{kind}\" rows=\"3\">{val}</textarea>")
    } else {
        format!(
            "<input name=\"{name}\" value=\"{val}\" type=\"{}\" {}>",
            if kind == "bool" { "checkbox" } else { "text" },
            if kind == "bool" && value == "true" { "checked" } else { "" }
        )
    };
    format!("<label>{}<span>{control}</span></label>", escape(label))
}
fn select(name: &str, label: &str, value: &str, choices: &[&str]) -> String {
    let options = choices
        .iter()
        .map(|c| {
            format!(
                "<option value=\"{}\" {}>{}</option>",
                escape(c),
                if *c == value { "selected" } else { "" },
                escape(if c.is_empty() {
                    solidcraft_ui_egui::tr!("teams.none")
                } else if name == "share_policy" {
                    policy_label(c)
                } else if name == "can" {
                    permission_label(c)
                } else {
                    role_label(c)
                })
            )
        })
        .collect::<String>();
    format!("<label>{}<select name=\"{}\">{options}</select></label>", escape(label), escape(name))
}
fn form(title: &str, method: &str, endpoint: &str, fields: &str, submit: &str, version: &Value) -> String {
    format!(
        "<section class=\"form-section\"><h2>{}</h2><form data-method=\"{method}\" data-endpoint=\"{}\" data-version=\"{}\"><div class=\"fields\">{fields}</div><div class=\"form-footer\"><button type=\"submit\">{}</button></div></form></section>",
        escape(title),
        escape(endpoint),
        version.as_u64().map(|v| v.to_string()).unwrap_or_default(),
        escape(submit)
    )
}
fn action(label: &str, method: &str, endpoint: &str, confirm: &str) -> String {
    action_payload(label, method, endpoint, confirm, None)
}
fn action_payload(label: &str, method: &str, endpoint: &str, confirm: &str, body: Option<&Value>) -> String {
    let class = if method == "DELETE" || endpoint.ends_with(":disable") || endpoint.ends_with(":reject") { "danger" } else { "" };
    let body = body.map(|b| format!("data-body=\"{}\"", escape(&b.to_string()))).unwrap_or_default();
    format!(
        "<button type=\"button\" class=\"{class}\" data-method=\"{}\" data-endpoint=\"{}\" data-confirm=\"{}\" {body}>{}</button>",
        escape(method),
        escape(endpoint),
        escape(confirm),
        escape(label)
    )
}
fn member_remove(team_api: &str, project: Option<&str>, members: &Value, id: &str) -> String {
    if let Some(project) = project {
        let mut remaining = members.as_object().cloned().unwrap_or_default();
        remaining.remove(id);
        action_payload(
            solidcraft_ui_egui::tr!("teams.remove"),
            "PATCH",
            &format!("{team_api}/projects/{}", segment(project)),
            solidcraft_ui_egui::tr!("teams.remove_this_person_s_access_to_this_team"),
            Some(&json!({"members":remaining})),
        )
    } else {
        action(
            solidcraft_ui_egui::tr!("teams.remove"),
            "DELETE",
            &format!("{team_api}/members/{}", segment(id)),
            solidcraft_ui_egui::tr!("teams.remove_this_person_s_access_to_this_team"),
        )
    }
}
fn table(headers: &[&str], body: Vec<Vec<String>>) -> String {
    if body.is_empty() {
        return format!("<p class=\"empty\">{}</p>", escape(solidcraft_ui_egui::tr!("teams.no_items")));
    }
    let head = headers.iter().map(|h| format!("<th scope=\"col\">{}</th>", escape(h))).collect::<String>();
    let body =
        body.into_iter().map(|r| format!("<tr>{}</tr>", r.into_iter().map(|s| format!("<td>{s}</td>")).collect::<String>())).collect::<String>();
    format!(
        "<div class=\"table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"{translated_0}\"><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>",
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.scrollable_results"))
    )
}
fn badge(value: &str) -> String {
    let label = match value {
        "active" => solidcraft_ui_egui::tr!("teams.state_active"),
        "pending" => solidcraft_ui_egui::tr!("teams.state_pending"),
        "disabled" => solidcraft_ui_egui::tr!("teams.state_disabled"),
        "deleted" => solidcraft_ui_egui::tr!("teams.state_deleted"),
        "denied" => solidcraft_ui_egui::tr!("teams.state_denied"),
        "revoked" => solidcraft_ui_egui::tr!("teams.state_revoked"),
        "expired" => solidcraft_ui_egui::tr!("teams.state_expired"),
        _ => permission_label(value),
    };
    format!("<span class=\"badge\">{}</span>", escape(label))
}
fn details(value: &Value) -> String {
    format!("<pre>{}</pre>", escape(&serde_json::to_string_pretty(value).unwrap_or_default()))
}

pub fn render(page: &Page, me: &Value, data: &Value, team: &Value) -> String {
    solidcraft_ui_egui::i18n::install();
    if page.area.starts_with("public") {
        return collaboration::public_page(page, data);
    }
    let admin = has_role(me, "admin");
    let users = admin || has_role(me, "user-manager");
    let audit = admin || has_role(me, "auditor");
    let mut nav = link(solidcraft_ui_egui::tr!("teams.teams"), "", "", "")
        + link(solidcraft_ui_egui::tr!("teams.my_files"), "folder", "", text(me, "home")).as_str()
        + link(solidcraft_ui_egui::tr!("teams.tokens"), "tokens", "", "").as_str()
        + link(solidcraft_ui_egui::tr!("teams.trash"), "trash", "", "").as_str()
        + link(solidcraft_ui_egui::tr!("teams.share_approvals"), "approvals", "", "").as_str();
    nav += &link(solidcraft_ui_egui::tr!("teams.notifications"), "notifications", "", "");
    let mut admin_nav = String::new();
    if users {
        admin_nav += &link(solidcraft_ui_egui::tr!("teams.users"), "admin/users", "", "");
    }
    if admin {
        for (label, area) in [
            (solidcraft_ui_egui::tr!("teams.all_teams"), "admin/teams"),
            (solidcraft_ui_egui::tr!("teams.sign_up"), "admin/settings"),
            (solidcraft_ui_egui::tr!("teams.versions_settings"), "admin/versions"),
            (solidcraft_ui_egui::tr!("teams.grants"), "admin/grants"),
            (solidcraft_ui_egui::tr!("teams.storage"), "admin/storage"),
            (solidcraft_ui_egui::tr!("teams.git_import"), "admin/git"),
        ] {
            admin_nav += &link(label, area, "", "");
        }
    }
    if users {
        admin_nav += &link(solidcraft_ui_egui::tr!("teams.sessions"), "admin/sessions", "", "");
    }
    if audit {
        admin_nav += &link(solidcraft_ui_egui::tr!("teams.audit"), "admin/audit", "", "");
    }
    // In the side navigation, under its own heading: a menu in the top bar hid them.
    if !admin_nav.is_empty() {
        nav += &format!("<h2 class=\"nav-heading\">{}</h2>{admin_nav}", escape(solidcraft_ui_egui::tr!("teams.administration")));
    }
    nav = nav.replace(&format!("href=\"/teams/{}?", page.area), &format!("aria-current=\"page\" href=\"/teams/{}?", page.area));
    let body = content(page, me, data, team);
    let notification_icon =
        include_str!("../../../../crates/look/icons/design/svg/flat/teams_notifications.svg").replacen("<svg ", "<svg aria-hidden=\"true\" ", 1);
    let unread = me["notifications"]["unread"].as_u64().unwrap_or(0);
    let notification_label = escape(solidcraft_ui_egui::tr!("teams.notifications"));
    format!(
        "<a class=\"skip\" href=\"#page-title\">{translated_0}</a><header class=\"topbar\"><a class=\"brand\" href=\"/teams\">{translated_1}<span>{translated_2}</span></a><a class=\"notification-bell\" href=\"/teams/notifications\" aria-label=\"{notification_label} ({unread})\">{notification_icon}<span>{unread}</span></a><span class=\"account\">{}</span><a href=\"/\">{translated_3}</a></header><div class=\"layout\"><nav aria-label=\"{translated_4}\">{nav}</nav><main><div id=\"message\" role=\"status\" aria-live=\"polite\"></div>{body}</main></div>",
        escape(caption(me)),
        translated_4 = escape(solidcraft_ui_egui::tr!("teams.main_navigation")),
        translated_3 = escape(solidcraft_ui_egui::tr!("teams.open_cad")),
        translated_2 = escape(solidcraft_ui_egui::tr!("teams.teams")),
        translated_1 = escape(solidcraft_ui_egui::tr!("teams.solidcraft")),
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.skip_to_content"))
    )
}

/// Folders reached outside teams and the person's own folder (an admin's whole tree, a group's
/// grants), so they can be opened from the Teams page.
fn granted_folders(me: &Value) -> String {
    let home = text(me, "home");
    let rows: Vec<Vec<String>> = ["write", "read", "view"]
        .into_iter()
        .flat_map(|can| rows(&me["reach"][can]).iter().filter_map(Value::as_str).map(move |path| (path, can)))
        .filter(|(path, _)| *path != home && *path != "teams" && !path.starts_with("teams/"))
        .map(|(path, can)| {
            let label = if path.is_empty() { solidcraft_ui_egui::tr!("teams.files") } else { path };
            vec![link(label, "folder", "", path), badge(can)]
        })
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    format!("<h2>{}</h2>", escape(solidcraft_ui_egui::tr!("teams.folder_grants")))
        + table(&[solidcraft_ui_egui::tr!("teams.folder"), solidcraft_ui_egui::tr!("teams.permission")], rows).as_str()
}

fn team_nav(page: &Page) -> String {
    let mut nav =
        format!("<nav class=\"tabs\" aria-label=\"{translated_0}\">", translated_0 = escape(solidcraft_ui_egui::tr!("teams.team_navigation")));
    for (title, area) in [
        (solidcraft_ui_egui::tr!("teams.overview"), "team"),
        (solidcraft_ui_egui::tr!("teams.content"), "folder"),
        (solidcraft_ui_egui::tr!("teams.members"), "members"),
        (solidcraft_ui_egui::tr!("teams.permissions"), "permissions"),
        (solidcraft_ui_egui::tr!("teams.shares"), "shares"),
        (solidcraft_ui_egui::tr!("teams.activity"), "activity"),
        (solidcraft_ui_egui::tr!("teams.settings"), "settings"),
    ] {
        let item = link(title, area, &page.team, &if page.path.is_empty() { format!("teams/{}", page.team) } else { page.path.clone() });
        nav += &if area == page.area { item.replacen("<a ", "<a aria-current=\"page\" ", 1) } else { item };
    }
    nav + "</nav>"
}

fn content(p: &Page, me: &Value, data: &Value, team: &Value) -> String {
    let admin = has_role(me, "admin");
    let team_api = format!("/teams/{}", segment(&p.team));
    let mut out = if p.team.is_empty() || team["guest"].as_bool() == Some(true) { String::new() } else { team_nav(p) };
    if team["guest"].as_bool() == Some(true) {
        out += &format!("<p class=\"hint\">{}</p>", escape(solidcraft_ui_egui::tr!("teams.guest_project")));
        if p.area == "team" {
            out.push_str(&heading(caption(team), solidcraft_ui_egui::tr!("teams.guest_project")));
            out.push_str(&link(caption(&team["project"]), "folder", &p.team, &format!("teams/{}/{}", p.team, text(&team["project"], "id"))));
            return out;
        }
        if matches!(p.area.as_str(), "members" | "permissions" | "shares" | "settings") {
            return out;
        }
    }
    match p.area.as_str() {
        "" | "admin/teams" => {
            out += &heading(solidcraft_ui_egui::tr!("teams.teams"), solidcraft_ui_egui::tr!("teams.your_teams_and_the_work_shared_with_you"));
            out += &table(
                &[solidcraft_ui_egui::tr!("teams.team"), solidcraft_ui_egui::tr!("teams.your_role"), solidcraft_ui_egui::tr!("teams.members")],
                rows(data)
                    .iter()
                    .map(|t| {
                        vec![
                            link(caption(t), "team", text(t, "id"), ""),
                            badge(&team_role(me, t)),
                            if t["guest"].as_bool() == Some(true) {
                                escape(solidcraft_ui_egui::tr!("teams.guest_project"))
                            } else {
                                escape(&t["members"].to_string())
                            },
                        ]
                    })
                    .collect(),
            );
            if p.area.is_empty() {
                out += &granted_folders(me);
            }
            if p.area.is_empty() && !rows(&me["shared"]).is_empty() {
                out += &format!("<h2>{translated_0}</h2>", translated_0 = escape(solidcraft_ui_egui::tr!("teams.shared_with_you")));
                out += &table(
                    &[solidcraft_ui_egui::tr!("teams.item"), solidcraft_ui_egui::tr!("teams.permission"), solidcraft_ui_egui::tr!("teams.shared_by")],
                    rows(&me["shared"])
                        .iter()
                        .filter(|item| visible_file(text(item, "path")))
                        .map(|item| {
                            vec![link(text(item, "path"), "item", "", text(item, "path")), badge(text(item, "can")), escape(text(item, "by"))]
                        })
                        .collect(),
                );
            }
            if admin {
                out += &form(
                    solidcraft_ui_egui::tr!("teams.create_a_team"),
                    "POST",
                    "/teams",
                    &(field("id", solidcraft_ui_egui::tr!("teams.team_id"), "", "text")
                        + field("name", solidcraft_ui_egui::tr!("teams.name"), "", "text").as_str()),
                    solidcraft_ui_egui::tr!("teams.create_team"),
                    &me["version"],
                );
            }
        }
        "team" => {
            out += &heading(caption(data), solidcraft_ui_egui::tr!("teams.projects_and_shared_folders_for_this_team"));
            out += &format!(
                "<p>{}</p>",
                escape(&solidcraft_ui_egui::tr!("teams.role_policy", role = &team_role(me, data), policy = policy_label(text(data, "share_policy"))))
            );
            let projects = data["projects"]
                .as_object()
                .map(|items| {
                    items
                        .iter()
                        .map(|(id, pr)| {
                            vec![
                                format!(
                                    "{}<p>{}</p>{}",
                                    link(text(pr, "name"), "folder", &p.team, &format!("teams/{}/{id}", p.team)),
                                    link(solidcraft_ui_egui::tr!("teams.members"), "members", &p.team, &format!("teams/{}/{id}", p.team)),
                                    git::project_repo_line(id, pr, data)
                                ),
                                badge(if pr["private"].as_bool() == Some(true) {
                                    solidcraft_ui_egui::tr!("teams.private")
                                } else {
                                    solidcraft_ui_egui::tr!("teams.team")
                                }),
                                if ability(me, team, "projects.manage") {
                                    format!(
                                        "<details><summary>{translated_0}</summary>{}{}</details>",
                                        form(
                                            solidcraft_ui_egui::tr!("teams.project_settings"),
                                            "PATCH",
                                            &format!("{team_api}/projects/{}", segment(id)),
                                            &(field("name", solidcraft_ui_egui::tr!("teams.project_name"), text(pr, "name"), "text")
                                                + field(
                                                    "private",
                                                    solidcraft_ui_egui::tr!("teams.private_project"),
                                                    if pr["private"].as_bool() == Some(true) { "true" } else { "false" },
                                                    "bool"
                                                )
                                                .as_str()),
                                            solidcraft_ui_egui::tr!("teams.save_project"),
                                            &data["version"]
                                        ),
                                        git::project_repo_form(&team_api, id, pr, data),
                                        translated_0 = escape(solidcraft_ui_egui::tr!("teams.edit_project"))
                                    )
                                } else {
                                    String::new()
                                },
                            ]
                        })
                        .collect()
                })
                .unwrap_or_default();
            out += &table(
                &[solidcraft_ui_egui::tr!("teams.project"), solidcraft_ui_egui::tr!("teams.access"), solidcraft_ui_egui::tr!("teams.settings")],
                projects,
            );
            if ability(me, team, "projects.manage") {
                out += &form(
                    solidcraft_ui_egui::tr!("teams.new_project"),
                    "POST",
                    &format!("{team_api}/projects"),
                    &(field("id", solidcraft_ui_egui::tr!("teams.project_id"), "", "text")
                        + field("name", solidcraft_ui_egui::tr!("teams.name"), "", "text").as_str()
                        + field("private", solidcraft_ui_egui::tr!("teams.private_project"), "false", "bool").as_str()),
                    solidcraft_ui_egui::tr!("teams.create_project"),
                    &data["version"],
                );
            }
        }
        "folder" | "file" => out += &files(p, me, data, team),
        "members" => {
            let project_id =
                p.path.strip_prefix(&format!("teams/{}/", p.team)).and_then(|p| p.split('/').next()).filter(|id| team["projects"].get(*id).is_some());
            let project = project_id.and_then(|id| team["projects"].get(id));
            out += &heading(
                if project.is_some() { solidcraft_ui_egui::tr!("teams.project_members") } else { solidcraft_ui_egui::tr!("teams.members") },
                solidcraft_ui_egui::tr!("teams.roles_apply_to_this_team_managers_can_oversee_a_team_without_being_a_working_member"),
            );
            out += &role_provenance(me, team);
            out += "<div class=\"member-layout\"><div>";
            if let Some(project) = project {
                out += &format!(
                    "<p>{}</p><p>{}</p>",
                    escape(solidcraft_ui_egui::tr!("teams.project_roles_note")),
                    escape(&solidcraft_ui_egui::tr!(
                        "teams.project_direct",
                        role = project["members"]
                            .get(text(me, "id"))
                            .and_then(Value::as_str)
                            .map(role_label)
                            .unwrap_or(solidcraft_ui_egui::tr!("teams.not_assigned"))
                    ))
                );
            }
            let can = if project.is_some() { ability(me, team, "projects.manage") } else { ability(me, team, "members.manage") };
            let can_remove = can || (project.is_none() && has_role(me, "user-manager"));
            let memberships = project.map(|p| &p["members"]).unwrap_or(&data["members"]);
            let members = memberships
                .as_object()
                .map(|members| {
                    members
                        .iter()
                        .map(|(id, role)| {
                            vec![
                                escape(id),
                                badge(role_label(role.as_str().unwrap_or(""))),
                                if can {
                                    format!(
                                        "<button type=\"button\" data-edit-member=\"{}\" data-member-role=\"{}\">{}</button>{remove}",
                                        escape(id),
                                        escape(role.as_str().unwrap_or("")),
                                        escape(solidcraft_ui_egui::tr!("teams.edit_role")),
                                        remove = member_remove(&team_api, project_id, memberships, id)
                                    )
                                } else if can_remove {
                                    member_remove(&team_api, project_id, memberships, id)
                                } else {
                                    String::new()
                                },
                            ]
                        })
                        .collect()
                })
                .unwrap_or_default();
            if data["effective_members"].is_array() {
                out += &collaboration::effective_members(&data["effective_members"]);
            }
            out += &table(
                &[solidcraft_ui_egui::tr!("teams.person"), solidcraft_ui_egui::tr!("teams.direct_role"), solidcraft_ui_egui::tr!("teams.actions")],
                members,
            );
            out += &format!(
                "</div><aside class=\"member-editor\" aria-label=\"{}\"><p data-member-role-summary></p>",
                escape(solidcraft_ui_egui::tr!("teams.member_editor"))
            );
            if can {
                let allowed = grantable_team_roles(admin, has_role(me, "user-manager"), team, &Value::Null);
                let choices = allowed.iter().map(String::as_str).collect::<Vec<_>>();
                let editor = if choices.is_empty() {
                    format!("<p>{}</p>", escape(solidcraft_ui_egui::tr!("teams.you_cannot_assign_a_role_in_this_team")))
                } else {
                    form(
                        solidcraft_ui_egui::tr!("teams.add_or_change_a_member"),
                        if project.is_some() { "PATCH" } else { "PUT" },
                        &project_id
                            .map(|pid| format!("{team_api}/projects/{}", segment(pid)))
                            .unwrap_or_else(|| format!("{team_api}/members/{{user}}")),
                        &(field("_user", solidcraft_ui_egui::tr!("teams.user_id"), "", "text")
                            + member_role_select(text(team, "default_role"), &choices, team).as_str()
                            + format!("<p class=\"hint\">{}</p>", escape(solidcraft_ui_egui::tr!("teams.select_member"))).as_str()),
                        solidcraft_ui_egui::tr!("teams.save_member"),
                        &data["version"],
                    )
                };
                out += &if project.is_some() {
                    editor.replacen(
                        "<form ",
                        &format!(
                            "<form data-project-members=\"{}\" ",
                            escape(&Value::Object(memberships.as_object().cloned().unwrap_or_default()).to_string())
                        ),
                        1,
                    )
                } else {
                    editor
                };
            }
            out += "</aside></div>";
        }
        "permissions" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.permissions"),
                solidcraft_ui_egui::tr!("teams.new_members_use_the_default_role_each_role_s_permissions_apply_only_within_this_team"),
            );
            out += &ability_matrix(data, &team_api, ability(me, team, "settings.manage"));
        }
        "settings" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.team_settings"),
                solidcraft_ui_egui::tr!("teams.new_members_use_the_default_role_each_role_s_permissions_apply_only_within_this_team"),
            );
            if ability(me, team, "settings.manage") {
                let fields = field("name", solidcraft_ui_egui::tr!("teams.team_name"), text(data, "name"), "text")
                    + select(
                        "share_policy",
                        solidcraft_ui_egui::tr!("teams.member_sharing"),
                        text(data, "share_policy"),
                        &["open", "approval", "off"],
                    )
                    .as_str()
                    + select("default_role", solidcraft_ui_egui::tr!("teams.default_member_role"), text(data, "default_role"), ROLES).as_str()
                    + field("link_group", solidcraft_ui_egui::tr!("teams.sign_in_group"), text(data, "link_group"), "text").as_str()
                    + select(
                        "link_role",
                        solidcraft_ui_egui::tr!("teams.linked_group_role"),
                        text(data, "link_role"),
                        &["", "manager", "creator", "worker", "viewer"],
                    )
                    .as_str()
                    + git::reservation_fields(data).as_str();
                out += &form(
                    solidcraft_ui_egui::tr!("teams.team_defaults"),
                    "PATCH",
                    &team_api,
                    &fields,
                    solidcraft_ui_egui::tr!("teams.save_settings"),
                    &data["version"],
                );
                out += &git::team_link(&team_api, data);
                out += &ability_matrix(data, &team_api, true);
            } else {
                out += &format!(
                    "<p>{translated_0}</p>",
                    translated_0 = escape(solidcraft_ui_egui::tr!("teams.you_can_read_these_settings_a_team_manager_can_change_them"))
                );
                out += &details(data);
            }
            if admin {
                out += &action(
                    solidcraft_ui_egui::tr!("teams.delete_empty_team"),
                    "DELETE",
                    &team_api,
                    solidcraft_ui_egui::tr!("teams.delete_this_team_its_folder_must_be_empty"),
                );
            }
        }
        "shares" | "approvals" => out += &shares(p, me, data, team),
        "notifications" => {
            out += &heading(solidcraft_ui_egui::tr!("teams.notifications"), solidcraft_ui_egui::tr!("teams.notifications_help"));
            out += &collaboration::activity(data, true);
        }
        "activity" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.team_activity"),
                solidcraft_ui_egui::tr!("teams.changes_to_this_team_s_files_members_projects_and_shares"),
            );
            out += &collaboration::activity(data, false);
        }
        "tokens" => {
            out += &heading(solidcraft_ui_egui::tr!("teams.tokens_and_devices"), solidcraft_ui_egui::tr!("teams.tokens_and_devices_help"));
            out += &table(
                &[
                    solidcraft_ui_egui::tr!("teams.name"),
                    solidcraft_ui_egui::tr!("teams.kind"),
                    solidcraft_ui_egui::tr!("teams.created"),
                    solidcraft_ui_egui::tr!("teams.expires"),
                    solidcraft_ui_egui::tr!("teams.actions"),
                ],
                rows(&data["tokens"])
                    .iter()
                    .map(|t| {
                        let device = text(t, "kind") == "device";
                        vec![
                            escape(text(t, "name")),
                            escape(if device {
                                solidcraft_ui_egui::tr!("teams.token_kind_device")
                            } else {
                                solidcraft_ui_egui::tr!("teams.token_kind_pat")
                            }),
                            escape(&when(&t["created"])),
                            escape(&when(&t["expires"])),
                            action(
                                solidcraft_ui_egui::tr!("teams.revoke"),
                                "DELETE",
                                &format!("/tokens/{}", segment(text(t, "id"))),
                                if device {
                                    solidcraft_ui_egui::tr!("teams.revoke_device_hint")
                                } else {
                                    solidcraft_ui_egui::tr!("teams.revoke_this_token_connected_agents_will_lose_access")
                                },
                            ),
                        ]
                    })
                    .collect(),
            );
            out += &form(
                solidcraft_ui_egui::tr!("teams.create_a_token"),
                "POST",
                "/tokens",
                &(field("name", solidcraft_ui_egui::tr!("teams.token_name"), "", "text")
                    + field("admin_tools", solidcraft_ui_egui::tr!("teams.allow_access_management_tools"), "false", "bool").as_str()),
                solidcraft_ui_egui::tr!("teams.create_token"),
                &Value::Null,
            );
            out += &git::host_tokens(&data["git_hosts"]);
        }
        "trash" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.trash"),
                solidcraft_ui_egui::tr!("teams.restore_deleted_work_restoring_to_an_occupied_path_keeps_both_copies"),
            );
            out += &table(
                &[
                    solidcraft_ui_egui::tr!("teams.path"),
                    solidcraft_ui_egui::tr!("teams.deleted_by"),
                    solidcraft_ui_egui::tr!("teams.time"),
                    solidcraft_ui_egui::tr!("teams.actions"),
                ],
                rows(data)
                    .iter()
                    .map(|v| {
                        let endpoint = format!("/trash/{}", segment(text(v, "id")));
                        let mut actions = action(solidcraft_ui_egui::tr!("teams.restore"), "POST", &format!("{endpoint}:restore"), "");
                        if admin || v["can_purge"].as_bool() == Some(true) {
                            actions.push_str(&action(
                                solidcraft_ui_egui::tr!("teams.permanently_delete"),
                                "DELETE",
                                &endpoint,
                                solidcraft_ui_egui::tr!("teams.permanently_delete_this_item_it_cannot_be_restored_after_this"),
                            ));
                        }
                        vec![escape(text(v, "path")), escape(text(v, "by")), escape(&when(&v["time"])), actions]
                    })
                    .collect(),
            );
        }
        "admin/users" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.users"),
                solidcraft_ui_egui::tr!("teams.approve_sign_ins_manage_aliases_and_roles_or_disable_access"),
            );
            out += &table(
                &[
                    solidcraft_ui_egui::tr!("teams.person"),
                    solidcraft_ui_egui::tr!("teams.emails"),
                    solidcraft_ui_egui::tr!("teams.state"),
                    solidcraft_ui_egui::tr!("teams.roles"),
                ],
                rows(data.get("users").unwrap_or(data))
                    .iter()
                    .map(|u| {
                        vec![
                            if text(u, "state") == "deleted" {
                                escape(caption(u))
                            } else {
                                format!("<a href=\"/teams/admin/user?user={}\">{}</a>", segment(text(u, "id")), escape(caption(u)))
                            },
                            escape(&list_text(&u["emails"])),
                            badge(text(u, "state")),
                            escape(&list_text(&u["roles"])),
                        ]
                    })
                    .collect(),
            );
            let mut fields = field("id", solidcraft_ui_egui::tr!("teams.user_id"), "", "text")
                + field("name", solidcraft_ui_egui::tr!("teams.display_name_optional"), "", "text").as_str()
                + field("emails", solidcraft_ui_egui::tr!("teams.email_aliases_one_per_line"), "", "list").as_str();
            fields += &global_role_fields(me, &Value::Null);
            fields += &team_assignment_picker(me, data);
            out += &form(
                solidcraft_ui_egui::tr!("teams.create_a_user"),
                "POST",
                "/admin/users",
                &fields,
                solidcraft_ui_egui::tr!("teams.create_user"),
                data.get("version").unwrap_or(&me["version"]),
            );
        }
        "admin/user" => out += &user(p, me, data),
        "admin/git" if admin => out += &git::import_page(p, data),
        "admin/settings" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.sign_up_settings"),
                solidcraft_ui_egui::tr!("teams.the_domains_below_are_accepted_automatically_other_sign_ins_wait_for_approval_or_are_refused"),
            );
            let fields =
                field(
                    "signup.auto_accept_domains",
                    solidcraft_ui_egui::tr!("teams.auto_accept_domains_one_per_line"),
                    &list_text(&data["signup"]["auto_accept_domains"]),
                    "list",
                ) + select("signup.mode", solidcraft_ui_egui::tr!("teams.other_sign_ins"), text(&data["signup"], "mode"), &["approve", "closed"])
                    .as_str()
                    + field("trash_days", solidcraft_ui_egui::tr!("teams.trash_retention_in_days"), &data["trash_days"].to_string(), "number")
                        .as_str();
            if admin {
                out += &form(
                    solidcraft_ui_egui::tr!("teams.registration"),
                    "PATCH",
                    "/admin/settings",
                    &fields,
                    solidcraft_ui_egui::tr!("teams.save_sign_up_settings"),
                    &data["version"],
                );
                out += &group_role_editor(data);
            } else {
                out +=
                    &format!("<p>{translated_0}</p>", translated_0 = escape(solidcraft_ui_egui::tr!("teams.only_admins_can_change_these_settings")));
                out += &details(data);
            }
        }
        "admin/versions" if admin => out += &version_settings(data),
        "admin/grants" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.folder_grants"),
                solidcraft_ui_egui::tr!("teams.explicit_grants_add_access_to_home_and_team_permissions_review_the_full_list_before_saving"),
            );
            let grants = data.get("grants").unwrap_or(data);
            out += &table(
                &[
                    solidcraft_ui_egui::tr!("teams.folder"),
                    solidcraft_ui_egui::tr!("teams.people_or_groups"),
                    solidcraft_ui_egui::tr!("teams.access"),
                ],
                rows(grants).iter().map(|g| vec![escape(text(g, "path")), escape(&list_text(&g["who"])), badge(text(g, "can"))]).collect(),
            );
            out += &form(
                solidcraft_ui_egui::tr!("teams.edit_grants"),
                "PUT",
                "/admin/grants",
                &field(
                    "grants",
                    solidcraft_ui_egui::tr!("teams.grants_json_array"),
                    &serde_json::to_string_pretty(grants).unwrap_or_default(),
                    "json",
                ),
                solidcraft_ui_egui::tr!("teams.replace_grants"),
                data.get("version").unwrap_or(&me["version"]),
            );
        }
        "admin/storage" => {
            out += &heading(solidcraft_ui_egui::tr!("teams.storage"), solidcraft_ui_egui::tr!("teams.current_file_and_trash_usage_in_bytes"));
            for (key, title) in [("teams", solidcraft_ui_egui::tr!("teams.teams")), ("users", solidcraft_ui_egui::tr!("teams.user_homes"))] {
                out += &format!("<h2>{title}</h2>");
                out += &table(
                    &[solidcraft_ui_egui::tr!("teams.location"), solidcraft_ui_egui::tr!("teams.bytes")],
                    data[key].as_object().map(|o| o.iter().map(|(k, v)| vec![escape(k), escape(&v.to_string())]).collect()).unwrap_or_default(),
                );
            }
            out += &format!("<p>{}</p>", escape(&solidcraft_ui_egui::tr!("teams.trash_bytes", bytes = &data["trash"].to_string())));
        }
        "admin/audit" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.audit_log"),
                solidcraft_ui_egui::tr!("teams.access_and_administrative_changes_filter_by_actor_target_action_or_time"),
            );
            out += &form(
                solidcraft_ui_egui::tr!("teams.filter_audit"),
                "GET",
                "/admin/audit",
                &(field("actor", solidcraft_ui_egui::tr!("teams.actor"), "", "text")
                    + field("target", solidcraft_ui_egui::tr!("teams.target"), "", "text").as_str()
                    + field("action", solidcraft_ui_egui::tr!("teams.action"), "", "text").as_str()
                    + field("since", solidcraft_ui_egui::tr!("teams.since"), "", "text").as_str()),
                solidcraft_ui_egui::tr!("teams.apply_filters"),
                &Value::Null,
            );
            out += &action(solidcraft_ui_egui::tr!("teams.verify_audit_chain"), "GET", "/admin/audit/verify", "");
            out += &audit_table(data);
        }
        "admin/sessions" => {
            out += &heading(
                solidcraft_ui_egui::tr!("teams.agent_sessions"),
                solidcraft_ui_egui::tr!("teams.ending_a_session_discards_its_unsaved_work"),
            );
            out += &table(
                &[
                    solidcraft_ui_egui::tr!("teams.session"),
                    solidcraft_ui_egui::tr!("teams.user"),
                    solidcraft_ui_egui::tr!("teams.idle"),
                    solidcraft_ui_egui::tr!("teams.actions"),
                ],
                rows(data)
                    .iter()
                    .map(|s| {
                        vec![
                            escape(text(s, "id")),
                            escape(text(s, "user")),
                            escape(&s["idle"].to_string()),
                            action(
                                solidcraft_ui_egui::tr!("teams.end_session"),
                                "DELETE",
                                &format!("/admin/sessions/{}", segment(text(s, "id"))),
                                solidcraft_ui_egui::tr!("teams.end_this_session_and_discard_its_unsaved_work"),
                            ),
                        ]
                    })
                    .collect(),
            );
        }
        _ => out += &heading(solidcraft_ui_egui::tr!("teams.page_not_found"), solidcraft_ui_egui::tr!("teams.choose_a_page_from_the_navigation")),
    }
    out
}

fn ability_matrix(data: &Value, endpoint: &str, editable: bool) -> String {
    let mut body = Vec::new();
    let catalog = rows(&data["ability_catalog"]);
    let names: Vec<&str> =
        if catalog.is_empty() { ABILITIES.to_vec() } else { catalog.iter().filter_map(|a| a.get("name").and_then(Value::as_str)).collect() };
    for ability in &names {
        let label = match *ability {
            "files.view" => solidcraft_ui_egui::tr!("teams.view_previews"),
            "files.read" => solidcraft_ui_egui::tr!("teams.read_and_download_files"),
            "files.write" => solidcraft_ui_egui::tr!("teams.edit_files"),
            "members.manage" => solidcraft_ui_egui::tr!("teams.manage_members"),
            "projects.manage" => solidcraft_ui_egui::tr!("teams.manage_projects"),
            "settings.manage" => solidcraft_ui_egui::tr!("teams.manage_team_settings_and_permissions"),
            "owner.transfer" => solidcraft_ui_egui::tr!("teams.transfer_item_ownership"),
            "share.view" => solidcraft_ui_egui::tr!("teams.share_preview_access"),
            "share.read" => solidcraft_ui_egui::tr!("teams.share_download_access"),
            "share.write" => solidcraft_ui_egui::tr!("teams.share_editing_access"),
            "shares.approve" => solidcraft_ui_egui::tr!("teams.approve_and_revoke_shares"),
            "trash.purge" => solidcraft_ui_egui::tr!("teams.permanently_delete_trash"),
            "comments.write" => solidcraft_ui_egui::tr!("teams.comment_permission"),
            "comments.manage" => solidcraft_ui_egui::tr!("teams.manage_comments"),
            "links.create" => solidcraft_ui_egui::tr!("teams.create_link"),
            _ => ability,
        };
        let label = if matches!(*ability, "comments.write" | "comments.manage" | "links.create") {
            label
        } else {
            catalog.iter().find(|a| text(a, "name") == *ability).map(|a| text(a, "meaning")).filter(|s| !s.is_empty()).unwrap_or(label)
        };
        let mut row = vec![escape(label)];
        for role in ROLES {
            let role_team = json!({"role":role,"abilities":data["abilities"]});
            let checked = self::ability(&json!({"roles": []}), &role_team, ability);
            let name = escape(&format!("abilities.{role}.{ability}"));
            row.push(format!(
                "<label class=\"check\"><span class=\"sr-only\">{}: {}</span><input type=\"checkbox\" name=\"{name}\" {} {}></label>",
                escape(role_label(role)),
                escape(label),
                if checked { "checked" } else { "" },
                if editable { "" } else { "disabled" }
            ));
        }
        body.push(row);
    }
    let table = table(
        &[
            solidcraft_ui_egui::tr!("teams.permission"),
            solidcraft_ui_egui::tr!("teams.manager"),
            solidcraft_ui_egui::tr!("teams.creator"),
            solidcraft_ui_egui::tr!("teams.worker"),
            solidcraft_ui_egui::tr!("teams.viewer"),
        ],
        body,
    );
    if editable {
        form(
            solidcraft_ui_egui::tr!("teams.permissions_by_role"),
            "PATCH",
            endpoint,
            &table,
            solidcraft_ui_egui::tr!("teams.save_permissions"),
            &data["version"],
        )
    } else {
        format!(
            "<section><h2>{}</h2><p>{}</p>{table}</section>",
            escape(solidcraft_ui_egui::tr!("teams.permissions_by_role")),
            escape(solidcraft_ui_egui::tr!("teams.read_permissions"))
        )
    }
}

fn reaches(me: &Value, kind: &str, path: &str) -> bool {
    rows(&me["reach"][kind])
        .iter()
        .filter_map(Value::as_str)
        .any(|root| root.is_empty() || root == "." || path == root || path.starts_with(&format!("{root}/")))
}

fn visible_file(path: &str) -> bool {
    !std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("f3d") || ext.eq_ignore_ascii_case("f3z"))
}

fn files(p: &Page, me: &Value, data: &Value, team: &Value) -> String {
    let path = &p.path;
    if p.area == "file" && !visible_file(path) {
        return heading(
            solidcraft_ui_egui::tr!("teams.file_not_available"),
            solidcraft_ui_egui::tr!("teams.this_file_type_is_not_available_in_teams"),
        );
    }
    let item = &data["item"];
    let can = |name: &str, fallback: bool| if item.is_object() { item["can"][name].as_bool().unwrap_or(false) } else { fallback };
    let writable = can("edit", has_role(me, "admin") || reaches(me, "write", path));
    let mut out = heading(if p.area == "file" { path.rsplit('/').next().unwrap_or(path) } else { solidcraft_ui_egui::tr!("teams.files") }, path);
    let guest_root = team["guest"].as_bool() == Some(true) && *path == format!("teams/{}/{}", p.team, text(&team["project"], "id"));
    if !guest_root {
        out += &format!("<p>{}</p>", link(solidcraft_ui_egui::tr!("teams.parent_folder"), "folder", &p.team, &crate::server::parent(path)));
    }
    if p.area == "folder" {
        out += &format!("<p>{}</p>", link(solidcraft_ui_egui::tr!("teams.trash"), "trash", "", ""));
    }
    if p.area == "file" {
        if ["share_view", "share_read", "share_write"].iter().any(|a| can(a, false)) {
            out += &format!("<p><a class=\"button\" href=\"#share-item\">{}</a></p>", escape(solidcraft_ui_egui::tr!("teams.share")));
        }
        let entry = rows(&data["files"]).iter().find(|f| text(f, "path") == path);
        let etag = item.get("etag").and_then(Value::as_str).or_else(|| entry.map(|e| text(e, "etag"))).unwrap_or("");
        if can("view", true) && !solidcraft_engine::io::is_design_path(path) {
            out += &format!(
                "<div class=\"file-preview\"><img src=\"/api/v1/thumbnail/{}\" alt=\"{thumbnail_alt}\"><p>{}</p></div>",
                path_url(path),
                escape(&solidcraft_ui_egui::tr!("teams.preview_name", name = path.rsplit('/').next().unwrap_or(path))),
                thumbnail_alt = escape(solidcraft_ui_egui::tr!("teams.thumbnail_alt"))
            );
        }
        if can("download", has_role(me, "admin") || reaches(me, "read", path) || reaches(me, "write", path)) {
            out += &format!(
                "<p><a class=\"button\" href=\"/api/v1/files/{}\" download>{translated_0}</a></p>",
                path_url(path),
                translated_0 = escape(solidcraft_ui_egui::tr!("teams.download_original"))
            );
        }
        out += &git::step_line(item);
        if can("view", false) && solidcraft_engine::io::is_design_path(path) {
            out += &format!(
                "<div class=\"file-collaboration\"><div class=\"viewer-main\">{}</div>{}</div>",
                collaboration::viewer_frame(&format!("/api/v1/preview/{}", path_url(path))),
                collaboration::comments(p, data, me)
            );
        } else {
            out += &collaboration::comments(p, data, me);
        }
        if can("move", writable) {
            out += &form(
                solidcraft_ui_egui::tr!("teams.rename_or_move"),
                "POST",
                &format!("/files/{}:move", path_url(path)),
                &field("to", solidcraft_ui_egui::tr!("teams.destination_path"), path, "text"),
                solidcraft_ui_egui::tr!("teams.move_file"),
                &Value::Null,
            );
        }
        if can("delete", writable) {
            out += &format!(
                "<p data-etag=\"{}\">{}</p>",
                escape(etag),
                action(
                    solidcraft_ui_egui::tr!("teams.move_to_trash"),
                    "DELETE",
                    &format!("/files/{}", path_url(path)),
                    solidcraft_ui_egui::tr!("teams.move_this_file_to_the_trash")
                )
            );
        }
    } else {
        let mut items = rows(&data["folders"])
            .iter()
            .map(|f| {
                vec![
                    link(text(f, "name"), "folder", &p.team, text(f, "path")),
                    solidcraft_ui_egui::tr!("teams.folder").into(),
                    String::new(),
                    escape(text(&data["owners"], text(f, "path"))),
                ]
            })
            .collect::<Vec<_>>();
        items.extend(rows(&data["files"]).iter().filter(|f| visible_file(text(f, "path"))).map(|f| {
            vec![
                format!("{}<details class=\"row-menu\" data-item-menu=\"{}\"><summary>{}</summary><p>{}</p><a data-row-share hidden href=\"{}#share-item\">{}</a></details>",link(text(f,"name"),"file",&p.team,text(f,"path")),escape(text(f,"path")),escape(solidcraft_ui_egui::tr!("teams.row_actions")),link(solidcraft_ui_egui::tr!("teams.file"),"file",&p.team,text(f,"path")),escape(&format!("/teams/file?team={}&path={}",segment(&p.team),segment(text(f,"path")))),escape(solidcraft_ui_egui::tr!("teams.share"))),
                solidcraft_ui_egui::tr!("teams.file").into(),
                escape(&f["size"].to_string()),
                escape(text(&data["owners"], text(f, "path"))),
            ]
        }));
        out += &table(
            &[
                solidcraft_ui_egui::tr!("teams.name"),
                solidcraft_ui_egui::tr!("teams.kind"),
                solidcraft_ui_egui::tr!("teams.bytes"),
                solidcraft_ui_egui::tr!("teams.owner"),
            ],
            items,
        );
        if writable {
            out += &format!(
                "<section class=\"dropzone\" data-upload=\"{}\"><h2>{translated_0}</h2><p>{translated_1}</p><label>{translated_2}<input id=\"upload\" type=\"file\" multiple></label><button type=\"button\" id=\"upload-button\">{translated_3}</button><progress id=\"upload-progress\" value=\"0\" max=\"1\" hidden></progress></section>",
                escape(path),
                translated_3 = escape(solidcraft_ui_egui::tr!("teams.upload_selected_files")),
                translated_2 = escape(solidcraft_ui_egui::tr!("teams.files")),
                translated_1 = escape(solidcraft_ui_egui::tr!("teams.drop_files_here_or_choose_them_below_existing_files_are_never_overwritten")),
                translated_0 = escape(solidcraft_ui_egui::tr!("teams.upload_files"))
            );
            out += &form(
                solidcraft_ui_egui::tr!("teams.new_folder"),
                "PUT",
                "/folder/{folder}",
                &field("_folder", solidcraft_ui_egui::tr!("teams.folder_name"), "", "text"),
                solidcraft_ui_egui::tr!("teams.create_folder"),
                &Value::Null,
            );
        }
        if !path.is_empty() && can("move", writable) {
            out += &form(
                solidcraft_ui_egui::tr!("teams.rename_or_move_this_folder"),
                "POST",
                &format!("/files/{}:move", path_url(path)),
                &field("to", solidcraft_ui_egui::tr!("teams.destination_path"), path, "text"),
                solidcraft_ui_egui::tr!("teams.move_folder"),
                &Value::Null,
            );
        }
        if !path.is_empty() && can("delete", writable) {
            out += &action(
                solidcraft_ui_egui::tr!("teams.move_folder_to_trash"),
                "DELETE",
                &format!("/folder/{}", path_url(path)),
                solidcraft_ui_egui::tr!("teams.move_this_folder_and_all_its_contents_to_the_trash"),
            );
        }
    }
    if item.is_object() && !text(item, "team").is_empty() {
        out += &format!(
            "<p>{translated_0}<strong>{}</strong></p>",
            escape(text(item, "owner")),
            translated_0 = escape(solidcraft_ui_egui::tr!("teams.owner_prefix"))
        );
        if can("transfer_owner", false) {
            out += &form(
                solidcraft_ui_egui::tr!("teams.transfer_ownership"),
                "PUT",
                &format!("/owners/{}", path_url(path)),
                &field("user", solidcraft_ui_egui::tr!("teams.new_owner_s_user_id"), "", "text"),
                solidcraft_ui_egui::tr!("teams.transfer_ownership"),
                &Value::Null,
            );
        }
        out += &item_share(p, item);
        out += &collaboration::link_form(p, item);
        out += &collaboration::links(&item["links"], item, me, team);
    }
    out
}

fn item_share(p: &Page, item: &Value) -> String {
    let mut levels = Vec::new();
    for (level, key) in [("view", "share_view"), ("read", "share_read"), ("write", "share_write")] {
        if item["can"][key].as_bool() == Some(true) {
            levels.push(level);
        }
    }
    let Some(default_level) = levels.first().copied() else {
        return String::new();
    };
    let path_field = field("path", solidcraft_ui_egui::tr!("teams.item_path"), &p.path, "text").replacen("<input ", "<input readonly ", 1);
    let fields = path_field
        + field("to", solidcraft_ui_egui::tr!("teams.recipient_user_id_or_team_id"), "", "text").as_str()
        + select("can", solidcraft_ui_egui::tr!("teams.permission"), default_level, &levels).as_str()
        + field("expires", solidcraft_ui_egui::tr!("teams.expiry_seconds_since_1970_optional"), "", "number").as_str();
    let note = if item["can"]["share_needs_approval"].as_bool() == Some(true) {
        format!("<p>{translated_0}</p>", translated_0 = escape(solidcraft_ui_egui::tr!("teams.this_request_needs_approval_before_it_grants_access")))
    } else {
        format!("<p>{translated_0}</p>", translated_0 = escape(solidcraft_ui_egui::tr!("teams.this_share_grants_access_immediately")))
    };
    format!(
        "<div id=\"share-item\" tabindex=\"-1\">{}</div>",
        form(
            solidcraft_ui_egui::tr!("teams.share_this_item"),
            "POST",
            &format!("/teams/{}/shares", segment(text(item, "team"))),
            &(note + fields.as_str()),
            solidcraft_ui_egui::tr!("teams.share_item"),
            &Value::Null
        )
    )
}

fn shares(p: &Page, me: &Value, data: &Value, team: &Value) -> String {
    let queue = p.area == "approvals";
    let mut out = heading(
        if queue { solidcraft_ui_egui::tr!("teams.share_approvals") } else { solidcraft_ui_egui::tr!("teams.shares") },
        solidcraft_ui_egui::tr!("teams.pending_shares_grant_no_access_revoking_a_share_takes_effect_on_the_next_request"),
    );
    out += &table(
        &[
            solidcraft_ui_egui::tr!("teams.item"),
            solidcraft_ui_egui::tr!("teams.recipient"),
            solidcraft_ui_egui::tr!("teams.permission"),
            solidcraft_ui_egui::tr!("teams.shared_by"),
            solidcraft_ui_egui::tr!("teams.time_expiry"),
            solidcraft_ui_egui::tr!("teams.state"),
            solidcraft_ui_egui::tr!("teams.actions"),
        ],
        rows(data)
            .iter()
            .map(|s| {
                let team_id = if queue { text(s, "team") } else { &p.team };
                let is_link = text(s, "kind") == "link";
                let api = format!("/teams/{}/{}/{}", segment(team_id), if is_link { "links" } else { "shares" }, segment(text(s, "id")));
                let approve = queue || ability(me, team, "shares.approve");
                let mut actions = String::new();
                if approve && text(s, "state") == "pending" {
                    actions += &action(
                        solidcraft_ui_egui::tr!("teams.approve"),
                        "POST",
                        &format!("{api}:approve"),
                        solidcraft_ui_egui::tr!("teams.grant_this_recipient_access"),
                    );
                    actions += &action(
                        solidcraft_ui_egui::tr!("teams.deny"),
                        "POST",
                        &format!("{api}:deny"),
                        solidcraft_ui_egui::tr!("teams.deny_this_share_request"),
                    );
                }
                if (approve || text(s, "by") == text(me, "id")) && matches!(text(s, "state"), "active" | "pending") {
                    actions +=
                        &action(solidcraft_ui_egui::tr!("teams.revoke"), "DELETE", &api, solidcraft_ui_egui::tr!("teams.revoke_this_share_now"));
                }
                vec![
                    escape(text(s, "path")),
                    escape(if is_link { solidcraft_ui_egui::tr!("teams.share_link") } else { text(s, "to") }),
                    badge(if is_link { if text(s, "mode") == "download" { "read" } else { "view" } } else { text(s, "can") }),
                    escape(text(s, "by")),
                    escape(&format!("{} / {}", when(&s["time"]), when(&s["expires"]))),
                    badge(text(s, "state")),
                    actions,
                ]
            })
            .collect(),
    );
    if !queue {
        out += &format!(
            "<p>{translated_0}</p>",
            translated_0 = escape(solidcraft_ui_egui::tr!(
                "teams.open_a_file_or_folder_to_share_it_its_available_permissions_determine_which_access_you_can_share"
            ))
        );
    }

    out
}

fn role_choice(role: &str, team: &Value, catalog: &Value) -> String {
    let abilities = rows(&team["abilities"][role]).iter().filter_map(Value::as_str).collect::<Vec<_>>();
    let lower = match role {
        "manager" => Some("creator"),
        "creator" => Some("worker"),
        "worker" => Some("viewer"),
        _ => None,
    };
    // File levels include the lower levels, as documented by the REST contract.
    let includes = |name: &str| {
        abilities.contains(&name)
            || (name == "files.view" && (abilities.contains(&"files.read") || abilities.contains(&"files.write")))
            || (name == "files.read" && abilities.contains(&"files.write"))
    };
    let inherited = lower.filter(|lower| team["abilities"][*lower].as_array().is_some_and(|a| a.iter().all(|a| a.as_str().is_some_and(includes))));
    let added = abilities
        .iter()
        .filter(|a| !inherited.is_some_and(|r| rows(&team["abilities"][r]).iter().any(|v| v == **a)))
        .map(|a| rows(catalog).iter().find(|v| text(v, "name") == *a).map(|v| text(v, "meaning")).filter(|s| !s.is_empty()).unwrap_or(a))
        .collect::<Vec<_>>()
        .join(", ");
    let added = if added.is_empty() { solidcraft_ui_egui::tr!("teams.no_abilities") } else { &added };
    if let Some(lower) = inherited {
        solidcraft_ui_egui::tr!("teams.role_adds", role = role_label(role), lower = role_label(lower), abilities = added)
    } else {
        solidcraft_ui_egui::tr!("teams.role_choice", role = role_label(role), abilities = added)
    }
}

fn member_role_select(value: &str, choices: &[&str], team: &Value) -> String {
    let options = choices
        .iter()
        .map(|r| {
            format!(
                "<option value=\"{}\" {}>{}</option>",
                escape(r),
                if *r == value { "selected" } else { "" },
                escape(&role_choice(r, team, &team["ability_catalog"]))
            )
        })
        .collect::<String>();
    format!("<label>{}<select name=\"role\">{options}</select></label>", escape(solidcraft_ui_egui::tr!("teams.team_role")))
}

fn role_provenance(me: &Value, team: &Value) -> String {
    let mut out = format!(
        "<p>{}</p><p>{}</p>",
        escape(&solidcraft_ui_egui::tr!("teams.caller_role", role = &team_role(me, team))),
        escape(&solidcraft_ui_egui::tr!(
            "teams.caller_direct",
            role =
                team["members"].get(text(me, "id")).and_then(Value::as_str).map(role_label).unwrap_or(solidcraft_ui_egui::tr!("teams.not_assigned"))
        ))
    );
    if !text(team, "link_group").is_empty() && !text(team, "link_role").is_empty() {
        out += &format!(
            "<p class=\"hint\">{}</p>",
            escape(&solidcraft_ui_egui::tr!("teams.group_inheritance", group = text(team, "link_group"), role = role_label(text(team, "link_role"))))
        );
    }
    out
}

fn group_role_editor(data: &Value) -> String {
    let groups = data["group_roles"].as_object().cloned().unwrap_or_default();
    let mut out = format!(
        "<h2>{}</h2><p>{}</p>",
        escape(solidcraft_ui_egui::tr!("teams.group_roles")),
        escape(solidcraft_ui_egui::tr!("teams.group_role_help"))
    );
    out += &table(
        &[solidcraft_ui_egui::tr!("teams.sign_in_group"), solidcraft_ui_egui::tr!("teams.global_role"), solidcraft_ui_egui::tr!("teams.actions")],
        groups
            .iter()
            .map(|(group, role)| {
                let mut remaining = groups.clone();
                remaining.remove(group);
                let edit = format!(
                    "<button type=\"button\" data-edit-group=\"{}\" data-group-role=\"{}\">{}</button>",
                    escape(group),
                    escape(role.as_str().unwrap_or("")),
                    escape(solidcraft_ui_egui::tr!("teams.edit_role"))
                );
                vec![
                    escape(group),
                    escape(role_label(role.as_str().unwrap_or(""))),
                    format!(
                        "{}{}",
                        edit,
                        action_payload(
                            solidcraft_ui_egui::tr!("teams.remove"),
                            "PATCH",
                            "/admin/settings",
                            &solidcraft_ui_egui::tr!("teams.remove_group_role", group = group),
                            Some(&json!({"group_roles":remaining}))
                        )
                    ),
                ]
            })
            .collect(),
    );
    let fields = field("_group", solidcraft_ui_egui::tr!("teams.sign_in_group"), "", "text")
        + select("role", solidcraft_ui_egui::tr!("teams.global_role"), "user-manager", &["admin", "user-manager", "auditor"]).as_str();
    let editor = form(
        solidcraft_ui_egui::tr!("teams.group_roles"),
        "PATCH",
        "/admin/settings",
        &fields,
        solidcraft_ui_egui::tr!("teams.save_group_role"),
        &data["version"],
    );
    out += &editor.replacen("<form ", &format!("<form data-group-roles=\"{}\" ", escape(&Value::Object(groups).to_string())), 1);
    out
}

fn global_role_fields(me: &Value, user: &Value) -> String {
    let admin = has_role(me, "admin");
    let same = !text(user, "id").is_empty() && text(user, "id") == text(me, "id");
    let mut out = format!(
        "<fieldset class=\"role-options\"><legend>{translated_0}</legend><p class=\"hint\">{translated_1}</p>",
        translated_1 = escape(solidcraft_ui_egui::tr!("teams.global_roles_apply_across_solidcraft_team_roles_are_assigned_separately")),
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.global_roles"))
    );
    for (role, label) in [
        ("admin", solidcraft_ui_egui::tr!("teams.admin")),
        ("user-manager", solidcraft_ui_egui::tr!("teams.user_manager")),
        ("auditor", solidcraft_ui_egui::tr!("teams.auditor")),
    ] {
        let checked = has_role(user, role);
        let mutable = if admin {
            !(same && role == "admin" && checked)
        } else {
            !same && has_role(me, "user-manager") && role == "user-manager" && !has_role(user, "admin")
        };
        if admin || mutable {
            out += &format!(
                "<label class=\"option\"><input type=\"checkbox\" name=\"global_roles.{}\" {} {}><span>{}</span></label>",
                role,
                if checked { "checked" } else { "" },
                if mutable { "" } else { "disabled" },
                escape(label)
            );
        } else if checked {
            out += &format!("<input type=\"hidden\" name=\"global_roles.{}\" value=\"true\"><p class=\"hint\">{}</p>", role, escape(label));
        }
    }
    if same && !admin {
        out += &format!(
            "<p class=\"hint\">{translated_0}</p>",
            translated_0 = escape(solidcraft_ui_egui::tr!("teams.ask_another_admin_or_user_manager_to_change_your_global_roles"))
        );
    } else if same {
        out += &format!(
            "<p class=\"hint\">{translated_0}</p>",
            translated_0 = escape(solidcraft_ui_egui::tr!("teams.another_admin_must_remove_your_admin_role"))
        );
    } else if !admin {
        out += &format!(
            "<p class=\"hint\">{translated_0}</p>",
            translated_0 = escape(solidcraft_ui_egui::tr!("teams.only_admins_can_give_or_remove_the_admin_and_auditor_roles"))
        );
    }
    out + "</fieldset>"
}

fn policy_label(policy: &str) -> &str {
    match policy {
        "open" => solidcraft_ui_egui::tr!("teams.policy_open"),
        "approval" => solidcraft_ui_egui::tr!("teams.policy_approval"),
        "off" => solidcraft_ui_egui::tr!("teams.policy_off"),
        _ => policy,
    }
}

fn permission_label(permission: &str) -> &str {
    match permission {
        "view" => solidcraft_ui_egui::tr!("teams.view"),
        "read" => solidcraft_ui_egui::tr!("teams.read"),
        "write" => solidcraft_ui_egui::tr!("teams.write"),
        _ => role_label(permission),
    }
}

fn role_label(role: &str) -> &str {
    match role {
        "admin" => solidcraft_ui_egui::tr!("teams.admin"),
        "user-manager" => solidcraft_ui_egui::tr!("teams.user_manager"),
        "auditor" => solidcraft_ui_egui::tr!("teams.auditor"),
        "manager" => solidcraft_ui_egui::tr!("teams.manager"),
        "creator" => solidcraft_ui_egui::tr!("teams.creator"),
        "worker" => solidcraft_ui_egui::tr!("teams.worker"),
        "viewer" => solidcraft_ui_egui::tr!("teams.viewer"),
        _ => role,
    }
}

fn grantable_team_roles(admin: bool, _user_manager: bool, team: &Value, catalog: &Value) -> Vec<String> {
    let manages = rows(&team["effective_abilities"]).iter().any(|a| a == "members.manage");
    if !admin && !manages {
        return Vec::new();
    }
    ROLES
        .iter()
        .filter(|role| {
            let configured = team["abilities"][**role].as_array();
            if configured.is_none() && !rows(catalog).iter().any(|a| a["defaults"].get(**role).is_some()) {
                return false;
            }
            let strong = ["members.manage", "shares.approve", "settings.manage"].iter().any(|name| {
                if let Some(configured) = configured {
                    configured.iter().any(|a| a == name)
                } else {
                    rows(catalog).iter().any(|a| text(a, "name") == *name && a["defaults"][**role].as_bool() == Some(true))
                }
            });
            admin || manages || !strong
        })
        .map(|r| (*r).to_string())
        .collect()
}

fn team_assignment_picker(me: &Value, data: &Value) -> String {
    let teams = rows(&data["assignment_teams"]);
    let mut choices = format!("<option value=\"\">{translated_0}</option>", translated_0 = escape(solidcraft_ui_egui::tr!("teams.choose_a_team")));
    for team in teams {
        choices += &format!("<option value=\"{}\">{}</option>", escape(text(team, "id")), escape(caption(team)));
    }
    format!(
        "<fieldset class=\"team-picker\" data-team-picker data-admin=\"{}\" data-user-manager=\"{}\" data-catalog=\"{}\"><legend>{translated_0}</legend><p class=\"hint\">{translated_1}</p><div class=\"picker-row\"><label>{translated_2}<select name=\"_team\" data-team-choice>{choices}</select></label><label>{translated_3}<select name=\"_role\" data-role-choice disabled><option value=\"\">{translated_4}</option></select></label><button type=\"button\" data-add-team disabled>{translated_5}</button></div><p class=\"hint\" data-picker-status aria-live=\"polite\"></p><div data-team-assignments></div></fieldset>",
        has_role(me, "admin"),
        has_role(me, "user-manager"),
        escape(&data["ability_catalog"].to_string()),
        translated_5 = escape(solidcraft_ui_egui::tr!("teams.add_team")),
        translated_4 = escape(solidcraft_ui_egui::tr!("teams.choose_a_team_first")),
        translated_3 = escape(solidcraft_ui_egui::tr!("teams.team_role")),
        translated_2 = escape(solidcraft_ui_egui::tr!("teams.team")),
        translated_1 =
            escape(solidcraft_ui_egui::tr!("teams.choose_a_team_and_a_role_then_add_it_to_this_user_only_roles_you_can_assign_are_offered")),
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.team_access"))
    )
}

fn assignment_row(id: &str, name: &str, role: &str) -> String {
    format!(
        "<div class=\"assignment-row\" data-team-assignment=\"{}\"><input type=\"hidden\" name=\"teams.{}\" value=\"{}\"><span>{} · {}</span><button type=\"button\" data-remove-team aria-label=\"{}\">{translated_0}</button></div>",
        escape(id),
        escape(id),
        escape(role),
        escape(name),
        escape(role_label(role)),
        escape(&solidcraft_ui_egui::tr!("teams.remove_team", team = name)),
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.remove"))
    )
}

fn user(p: &Page, me: &Value, data: &Value) -> String {
    let api = format!("/admin/users/{}", segment(&p.user));
    let mut out = heading(
        caption(data),
        solidcraft_ui_egui::tr!("teams.aliases_identify_the_same_person_disabling_access_revokes_their_tokens_and_ends_their_agent_se"),
    );
    out += &format!(
        "<p>{translated_0}</p>",
        translated_0 = escape(solidcraft_ui_egui::tr!(
            "teams.disable_the_person_s_identity_provider_account_separately_this_server_can_only_revoke_solidcraft_acc"
        ))
    );
    out += &format!("<p>{} {} <code>{}</code></p>", badge(text(data, "state")), escape(&list_text(&data["roles"])), escape(text(data, "home")));
    if has_role(data, "admin") && !has_role(me, "admin") {
        return out;
    }
    let mut fields = field("name", solidcraft_ui_egui::tr!("teams.display_name_blank_keeps_current"), text(data, "name"), "text")
        + field("emails", solidcraft_ui_egui::tr!("teams.email_aliases_one_per_line"), &list_text(&data["emails"]), "list").as_str();
    fields += &global_role_fields(me, data);
    out += &form(
        solidcraft_ui_egui::tr!("teams.profile_and_aliases"),
        "PATCH",
        &api,
        &fields,
        solidcraft_ui_egui::tr!("teams.save_user"),
        &data["version"],
    );
    match text(data, "state") {
        "pending" => {
            if !rows(&data["last_groups"]).is_empty() {
                out += &format!("<p>{}</p>", escape(&solidcraft_ui_egui::tr!("teams.last_groups", groups = &list_text(&data["last_groups"]))));
            }
            let mut approval_fields =
                field("new_id", solidcraft_ui_egui::tr!("teams.approved_user_id"), text(data, "id"), "text") + global_role_fields(me, data).as_str();
            approval_fields.push_str(&team_assignment_picker(me, data));
            out += &form(
                solidcraft_ui_egui::tr!("teams.approve_sign_in"),
                "POST",
                &format!("{api}:approve"),
                &approval_fields,
                solidcraft_ui_egui::tr!("teams.approve_user"),
                &data["version"],
            );
            out += &action(
                solidcraft_ui_egui::tr!("teams.reject_sign_in"),
                "POST",
                &format!("{api}:reject"),
                solidcraft_ui_egui::tr!("teams.reject_this_sign_in_request"),
            );
        }
        "active" => {
            out += &format!(
                "<section class=\"form-section access-control\"><h2>{translated_0}</h2><p>{translated_1}</p><ul><li>{translated_2}</li><li>{translated_3}</li><li>{translated_4}</li></ul><p>{translated_5}</p>",
                translated_5 = escape(solidcraft_ui_egui::tr!("teams.disable_their_identity_provider_account_separately")),
                translated_4 = escape(solidcraft_ui_egui::tr!("teams.revokes_the_shares_they_created")),
                translated_3 = escape(solidcraft_ui_egui::tr!("teams.ends_every_agent_session_including_unsaved_work")),
                translated_2 = escape(solidcraft_ui_egui::tr!("teams.revokes_every_personal_access_token")),
                translated_1 = escape(solidcraft_ui_egui::tr!("teams.disabling_this_user_immediately")),
                translated_0 = escape(solidcraft_ui_egui::tr!("teams.access"))
            );
            out += &action(
                solidcraft_ui_egui::tr!("teams.disable_user"),
                "POST",
                &format!("{api}:disable"),
                solidcraft_ui_egui::tr!("teams.disable_this_user_every_personal_access_token_and_share_they_created_will_be_revoked_all_agent"),
            );
            out += "</section>"
        }
        "disabled" => {
            out += &action(
                solidcraft_ui_egui::tr!("teams.enable_login"),
                "POST",
                &format!("{api}:enable"),
                solidcraft_ui_egui::tr!("teams.enable_login_revoked_tokens_and_shares_stay_revoked"),
            );
            out += &form(
                solidcraft_ui_egui::tr!("teams.delete_disabled_user"),
                "DELETE",
                &api,
                &(select("_home", solidcraft_ui_egui::tr!("teams.home_folder_handling"), "archive", &["archive", "trash", "transfer"])
                    + field("_transfer", solidcraft_ui_egui::tr!("teams.transfer_to_user_id_when_selected"), "", "text").as_str()),
                solidcraft_ui_egui::tr!("teams.delete_user"),
                &data["version"],
            );
        }
        _ => {}
    }
    out += &format!("<p>{}</p>", action(solidcraft_ui_egui::tr!("teams.show_this_user_s_tokens"), "GET", &format!("{api}/tokens"), ""));
    out
}
fn audit_table(data: &Value) -> String {
    table(
        &[
            solidcraft_ui_egui::tr!("teams.time"),
            solidcraft_ui_egui::tr!("teams.actor"),
            solidcraft_ui_egui::tr!("teams.action"),
            solidcraft_ui_egui::tr!("teams.target"),
            solidcraft_ui_egui::tr!("teams.details"),
        ],
        rows(data)
            .iter()
            .rev()
            .map(|e| {
                vec![
                    escape(&when(&e["time"])),
                    escape(text(e, "actor")),
                    escape(text(e, "action")),
                    escape(text(e, "target")),
                    format!(
                        "<details><summary>{translated_0}</summary>{}</details>",
                        details(e),
                        translated_0 = escape(solidcraft_ui_egui::tr!("teams.change_details"))
                    ),
                ]
            })
            .collect(),
    )
}

/// Field kinds come from our forms, not from names supplied by the server.
/// The admins' Versions page: retention and the compare time limit (`[settings.versions]` in
/// the server's `directory.toml`).
fn version_settings(data: &Value) -> String {
    let v = &data["versions"];
    let number = |k: &str| v[k].as_u64().map(|n| n.to_string()).unwrap_or_default();
    let fields = field("versions.keep", solidcraft_ui_egui::tr!("teams.versions_keep"), &number("keep"), "number")
        + field("versions.days", solidcraft_ui_egui::tr!("teams.versions_days"), &number("days"), "number").as_str()
        + field("versions.compare_seconds", solidcraft_ui_egui::tr!("teams.compare_seconds"), &number("compare_seconds"), "number").as_str();
    let form = form(
        solidcraft_ui_egui::tr!("teams.versions_settings"),
        "PATCH",
        "/admin/settings",
        &fields,
        solidcraft_ui_egui::tr!("teams.save_versions_settings"),
        &data["version"],
    );
    heading(solidcraft_ui_egui::tr!("teams.versions_settings"), solidcraft_ui_egui::tr!("teams.versions_settings_help")) + form.as_str()
}

/// How a text input's value is sent: these are whole numbers, everything else is text.
pub fn input_kind(name: &str) -> &'static str {
    if matches!(name, "expires" | "trash_days" | "reservation_days" | "versions.keep" | "versions.days" | "versions.compare_seconds") {
        "number"
    } else {
        "text"
    }
}

/// What to say about a refused request: `status` and the server's JSON reply (`{"error", "code"}`),
/// and its `Retry-After`. The server's own `error` text, as a sentence; `password` and
/// `account_changed` are markers the callers act on. `None`: not refused.
pub(crate) fn refusal(status: u16, reply: &Value, retry_after: &str) -> Option<String> {
    use solidcraft_ui_egui::tr;
    if (200..300).contains(&status) {
        return None;
    }
    let code = reply["code"].as_str().unwrap_or_default();
    Some(match (status, code) {
        (409, "account_changed") => "account_changed".into(),
        (401, "password") => "password".into(),
        (429, _) => tr!("teams.rate_limited", seconds = retry_after),
        (412, _) => tr!("teams.this_page_is_out_of_date_because_someone_else_made_a_change_reload_the_page_review_the_changes").into(),
        (403, "pending") => tr!("teams.your_sign_in_is_waiting_for_approval_an_administrator_or_user_manager_needs_to_approve_your_ac").into(),
        (403, "disabled") => tr!("teams.your_account_is_disabled_contact_your_administrator").into(),
        _ => reply["error"].as_str().map(str::trim).filter(|e| !e.is_empty()).map_or_else(|| tr!("teams.request_refused").into(), sentence),
    })
}

/// `text` as a sentence: a capital first letter when it starts with a plain word (never a path,
/// a name in backticks or a number), and a full stop unless it already ends a sentence.
fn sentence(text: &str) -> String {
    let first = text.split(' ').next().unwrap_or_default();
    let mut out = if first.chars().all(char::is_alphabetic) {
        let mut chars = text.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    } else {
        text.to_owned()
    };
    if !out.ends_with(['.', '!', '?', ')']) {
        out.push('.');
    }
    out
}

/// A reservation reply (`POST`/`DELETE /reservations/{path}`, opening to edit too): the file it's
/// about and who holds it now. `None` for any other reply.
pub(crate) fn reservation_reply(endpoint: &str, reply: &Value) -> Option<(String, Option<solidcraft_ui_egui::teams::provider::Holder>)> {
    if !endpoint.starts_with("/reservations/") {
        return None;
    }
    let path = reply.get("path")?.as_str()?.to_owned();
    let holder = serde_json::from_value(reply.get("reserved_by")?.clone()).ok()?;
    Some((path, holder))
}

/// Keeps what the open team file says about its reservation as the server last said it, so the
/// File menu offers "Release reservation when saving" while it's yours (the binding is opened
/// with the reservation as it stood then). Only the current file on the same server and account.
pub(crate) fn take_reservation(
    binding: &mut solidcraft_ui_egui::teams::provider::DocumentBinding,
    (origin, account): (&str, &str),
    path: &str,
    holder: &Option<solidcraft_ui_egui::teams::provider::Holder>,
) -> bool {
    let same = binding.origin == origin && binding.account.0 == account && binding.item.locator == path && binding.item.version.is_none();
    if same {
        binding.item.kept.reserved_by.clone_from(holder);
    }
    same
}

pub fn form_value(fields: &[(String, String, String)]) -> Result<Value, String> {
    let mut out = json!({});
    let mut abilities = serde_json::Map::new();
    let mut global_roles: Option<Vec<Value>> = None;
    for (name, value, kind) in fields {
        if let Some(role) = name.strip_prefix("global_roles.") {
            if !["admin", "user-manager", "auditor"].contains(&role) {
                return Err(solidcraft_ui_egui::tr!("teams.unknown_global_role").into());
            }
            let roles = global_roles.get_or_insert_with(Vec::new);
            if value == "true" {
                roles.push(json!(role));
            }
            continue;
        }
        if name.starts_with("teams.") && value.is_empty() {
            continue;
        }
        if name.starts_with("abilities.") {
            let Some(rest) = name.strip_prefix("abilities.") else { continue };
            let Some((role, ability)) = rest.split_once('.') else { continue };
            let entry = abilities.entry(role.to_owned()).or_insert_with(|| json!([]));
            if value == "true"
                && let Some(array) = entry.as_array_mut()
            {
                array.push(json!(ability));
            }
            continue;
        }
        if name.starts_with('_') {
            continue;
        }
        if name == "name" && value.trim().is_empty() {
            continue;
        }
        // An empty organisation or repository unlinks.
        let val = if matches!(name.as_str(), "link_group" | "link_role" | "org" | "repo") && value.trim().is_empty() {
            Value::Null
        } else {
            match kind.as_str() {
                "json" => {
                    serde_json::from_str(value).map_err(|e| solidcraft_ui_egui::tr!("teams.invalid_json", field = name, error = &e.to_string()))?
                }
                "list" => json!(value.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>()),
                "bool" => json!(value == "true"),
                "number" if value.is_empty() => continue,
                "number" => json!(value.parse::<u64>().map_err(|_| solidcraft_ui_egui::tr!("teams.whole_number", field = name))?),
                _ => json!(value),
            }
        };
        let object = out.as_object_mut().ok_or(solidcraft_ui_egui::tr!("teams.expected_an_object_for_form_values"))?;
        if let Some((parent, key)) = name.split_once('.') {
            let nested = object.entry(parent.to_owned()).or_insert_with(|| json!({}));
            let nested = nested.as_object_mut().ok_or_else(|| solidcraft_ui_egui::tr!("teams.conflicting_fields", field = parent))?;
            nested.insert(key.to_owned(), val);
        } else {
            object.insert(name.clone(), val);
        }
    }
    if let Some(roles) = global_roles {
        out["roles"] = json!(roles);
    }
    if !abilities.is_empty() {
        out["abilities"] = Value::Object(abilities);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
