//! Collaboration pages consume only server-filtered records and explicit item capabilities.
use super::*;

fn label(id: &str) -> String {
    escape(solidcraft_ui_text::tr_by_id(id))
}

pub(super) fn comments(p: &Page, data: &Value, me: &Value) -> String {
    let api = format!("/comments/{}", path_url(&p.path));
    let mut out = format!(
        "<section class=\"comments\" tabindex=\"0\" aria-labelledby=\"comments-title\"><h2 id=\"comments-title\">{}</h2>",
        label("teams.comments")
    );
    let list = rows(&data["comments"]);
    if list.is_empty() {
        out += &format!("<p class=\"empty\">{}</p>", label("teams.no_comments"));
    }
    // Threads retain server order. Comment text is never interpreted as markup.
    for comment in list.iter().filter(|c| c["parent"].is_null()) {
        out += &comment_card(comment, &api, &data["item"], me);
        for reply in list.iter().filter(|c| c["parent"].as_str() == comment["id"].as_str() && !c["parent"].is_null()) {
            out += &format!("<div class=\"comment-reply\">{}</div>", comment_card(reply, &api, &data["item"], me));
        }
        if data["item"]["can"]["comment"].as_bool() == Some(true) {
            let fields = format!("<input type=\"hidden\" name=\"parent\" value=\"{}\">{}", escape(text(comment, "id")), message_field());
            out += &format!(
                "<details class=\"comment-reply\"><summary>{}</summary>{}</details>",
                label("teams.reply"),
                form(solidcraft_ui_egui::tr!("teams.reply"), "POST", &api, &fields, solidcraft_ui_egui::tr!("teams.post_reply"), &Value::Null)
            );
        }
    }
    if data["item"]["can"]["comment"].as_bool() == Some(true) {
        let mut fields = message_field();
        fields.push_str(&format!(
                "<p class=\"hint\">{}</p><input type=\"hidden\" name=\"_pin\" value=\"\"><p id=\"comment-pin\" role=\"status\"></p><button type=\"button\" data-clear-pin>{}</button>",
                label("teams.pin_help"),
                label("teams.clear_pin")
            ));
        fields.push_str(&format!(
                "<fieldset><legend>{}</legend><label>X <input name=\"_pin_x\" type=\"number\" step=\"any\"></label><label>Y <input name=\"_pin_y\" type=\"number\" step=\"any\"></label><label>Z <input name=\"_pin_z\" type=\"number\" step=\"any\"></label></fieldset>",
                label("teams.pin_coordinates")
            ));
        out +=
            &form(solidcraft_ui_egui::tr!("teams.add_comment"), "POST", &api, &fields, solidcraft_ui_egui::tr!("teams.post_comment"), &Value::Null);
    }
    out + "</section>"
}
fn message_field() -> String {
    format!("<label>{}<textarea name=\"text\" required maxlength=\"4000\" rows=\"3\"></textarea></label>", label("teams.comment_text"))
}
fn comment_card(c: &Value, api: &str, item: &Value, me: &Value) -> String {
    let id = text(c, "id");
    let mut out = format!(
        "<article class=\"comment\" id=\"comment-{}\"><header><strong>{}</strong> <time>{}</time></header><p class=\"comment-text\">{}</p>",
        segment(id),
        escape(text(c, "author_name")),
        escape(&when(&c["time"])),
        escape(text(c, "text"))
    );
    if let Some(pin) = pin(&c["pin"]["point"]) {
        out += &format!(
            "<button type=\"button\" data-focus-pin=\"{}\">{} ({:.2}, {:.2}, {:.2})</button>",
            escape(&json!(pin).to_string()),
            label("teams.show_pin"),
            pin[0],
            pin[1],
            pin[2]
        );
    }
    if c["resolved"].as_bool() == Some(true) {
        out += &badge(solidcraft_ui_egui::tr!("teams.resolved"));
    }
    if item["can"]["comment"].as_bool() == Some(true) && c["parent"].is_null() {
        let resolved = c["resolved"].as_bool() != Some(true);
        out += &action_payload(
            if resolved { solidcraft_ui_egui::tr!("teams.resolve_thread") } else { solidcraft_ui_egui::tr!("teams.reopen_thread") },
            "POST",
            &format!("{api}/{}:{}", segment(id), if resolved { "resolve" } else { "reopen" }),
            "",
            None,
        );
    }
    if item["can"]["manage_comments"].as_bool() == Some(true)
        || (item["can"]["comment"].as_bool() == Some(true) && text(c, "author") == text(me, "id") && !text(me, "id").is_empty())
    {
        let endpoint = format!("{api}/{}", segment(id));
        let fields = format!(
            "<label>{}<textarea name=\"text\" required maxlength=\"4000\" rows=\"3\">{}</textarea></label>",
            label("teams.comment_text"),
            escape(text(c, "text"))
        );
        out += &format!(
            "<details><summary>{}</summary>{}</details>",
            label("ui.edit"),
            form(solidcraft_ui_egui::tr!("ui.edit"), "PATCH", &endpoint, &fields, solidcraft_ui_egui::tr!("ui.save"), &Value::Null)
        );
        out += &action(solidcraft_ui_egui::tr!("ui.delete"), "DELETE", &endpoint, solidcraft_ui_egui::tr!("teams.delete_comment_confirm"));
    }
    out + "</article>"
}
pub(super) fn pin(value: &Value) -> Option<[f64; 3]> {
    let a = value.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let p = [a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?];
    p.iter().all(|n| n.is_finite() && n.abs() <= 1e7).then_some(p)
}

pub(super) fn link_form(p: &Page, item: &Value) -> String {
    if item["can"]["link_view"].as_bool() != Some(true) && item["can"]["link_download"].as_bool() != Some(true) {
        return String::new();
    }
    let path = format!("<input type=\"hidden\" name=\"path\" value=\"{}\">", escape(&p.path));
    let download = if item["can"]["link_download"].as_bool() == Some(true) && item["can"]["link_view"].as_bool() != Some(true) {
        format!("<input type=\"hidden\" name=\"_download\" value=\"true\"><p>{}</p>", label("teams.allow_download"))
    } else if item["can"]["link_download"].as_bool() == Some(true) {
        field(
            "_download",
            solidcraft_ui_egui::tr!("teams.allow_download"),
            if item["can"]["link_view"].as_bool() == Some(true) { "false" } else { "true" },
            "bool",
        )
    } else {
        String::new()
    };
    let fields = format!(
        "<p>{}</p>{path}{download}<label>{}<input name=\"_expires\" type=\"datetime-local\"></label><label>{}<input name=\"password\" type=\"password\" autocomplete=\"new-password\" minlength=\"8\" maxlength=\"512\"></label>",
        label("teams.create_link_help"),
        label("teams.link_expiry"),
        label("teams.link_password")
    );
    let note = if item["can"]["share_needs_approval"].as_bool() == Some(true) {
        format!("<p>{}</p>", label("teams.this_request_needs_approval_before_it_grants_access"))
    } else {
        String::new()
    };
    format!(
        "<details id=\"share-link\"><summary>{}</summary>{note}{}<div id=\"created-link\" role=\"status\"></div></details>",
        label("teams.share_link"),
        form(
            solidcraft_ui_egui::tr!("teams.share_link"),
            "POST",
            &format!("/teams/{}/links", segment(text(item, "team"))),
            &fields,
            solidcraft_ui_egui::tr!("teams.create_link"),
            &Value::Null
        )
    )
}

pub(super) fn links(data: &Value, item: &Value, me: &Value, team: &Value) -> String {
    table(
        &[
            solidcraft_ui_egui::tr!("teams.item"),
            solidcraft_ui_egui::tr!("teams.expires"),
            solidcraft_ui_egui::tr!("teams.state"),
            solidcraft_ui_egui::tr!("teams.actions"),
        ],
        rows(data)
            .iter()
            .map(|l| {
                vec![
                    escape(text(l, "path")),
                    escape(&when(&l["expires"])),
                    badge(text(l, "state")),
                    if (has_role(me, "admin")
                        || ability(me, team, "shares.approve")
                        || (!text(me, "id").is_empty() && text(l, "by") == text(me, "id")))
                        && matches!(text(l, "state"), "active" | "pending")
                    {
                        action(
                            solidcraft_ui_egui::tr!("teams.revoke"),
                            "DELETE",
                            &format!("/teams/{}/links/{}", segment(text(item, "team")), segment(text(l, "id"))),
                            solidcraft_ui_egui::tr!("teams.revoke_this_share_now"),
                        )
                    } else {
                        String::new()
                    },
                ]
            })
            .collect(),
    )
}

pub(super) fn activity(data: &Value, notifications: bool) -> String {
    let entries = data.as_array().map(Vec::as_slice).unwrap_or_else(|| rows(&data[if notifications { "notifications" } else { "items" }]));
    let mut out = String::from("<ol class=\"activity-feed\">");
    for item in entries {
        out += &format!(
            "<li><article><header><strong>{}</strong> <time>{}</time></header><p>{}</p>",
            escape(text(item, "actor")),
            escape(&when(&item["time"])),
            escape(solidcraft_ui_egui::team_protocol::activity_label(text(item, "kind")))
        );
        // The API supplies only targets this reader can reach. Never expand audit 'before/after'.
        if !text(item, "path").is_empty() {
            out += &link(text(item, "path"), "item", "", text(item, "path"));
        }
        if notifications && item["unread"].as_bool() == Some(true) {
            out += &action_payload(solidcraft_ui_egui::tr!("teams.mark_read"), "POST", "/notifications:read", "", Some(&json!({"seq":item["seq"]})));
        }
        out += "</article></li>";
    }
    if entries.is_empty() {
        out += &format!("<li>{}</li>", label("teams.no_activity"));
    }
    out + "</ol>"
}

pub(super) fn effective_members(data: &Value) -> String {
    table(
        &[solidcraft_ui_egui::tr!("teams.person"), solidcraft_ui_egui::tr!("teams.effective_role"), solidcraft_ui_egui::tr!("teams.role_origin")],
        rows(data)
            .iter()
            .map(|m| {
                vec![
                    escape(text(m, "user")),
                    badge(role_label(text(m, "role"))),
                    rows(&m["from"])
                        .iter()
                        .map(|s| {
                            format!(
                                "<p>{}: {}</p>",
                                escape(match text(s, "kind") {
                                    "direct" => solidcraft_ui_egui::tr!("teams.direct_role"),
                                    "group" => solidcraft_ui_egui::tr!("teams.group_link"),
                                    "project" => solidcraft_ui_egui::tr!("teams.project_override"),
                                    "global" => solidcraft_ui_egui::tr!("teams.global_role"),
                                    _ => solidcraft_ui_egui::tr!("teams.not_assigned"),
                                }),
                                escape(&format!(
                                    "{} {}",
                                    role_label(text(s, "role")),
                                    text(s, if text(s, "kind") == "group" { "group" } else { "project" })
                                ))
                            )
                        })
                        .collect::<String>(),
                ]
            })
            .collect(),
    )
}

pub(super) fn public_page(p: &Page, data: &Value) -> String {
    let token = segment(&p.path);
    let name = if p.area == "public-file" && !p.user.is_empty() { p.user.rsplit('/').next().unwrap_or("") } else { text(data, "name") };
    let mut out = heading(solidcraft_ui_egui::tr!("teams.shared_design"), name);
    out += "<div id=\"message\" role=\"status\" aria-live=\"polite\"></div>";
    if data["password_required"].as_bool() != Some(true) && text(data, "kind") == "folder" && !p.user.is_empty() {
        let parent = crate::server::parent(&p.user);
        out += &format!(
            "<nav><a class=\"button\" data-public-kind=\"folder\" data-public-path=\"{}\" href=\"/s/{token}?folder={}\">{}</a></nav>",
            escape(&parent),
            segment(&parent),
            label("teams.parent_folder")
        );
    }
    if data["password_required"].as_bool() == Some(true) {
        if data["invalid_password"].as_bool() == Some(true) {
            out += &format!("<p role=\"alert\">{}</p>", label("teams.request_refused"));
        }
        let fields = format!(
            "<label>{}<input name=\"password\" type=\"password\" autocomplete=\"current-password\" required maxlength=\"512\"></label>",
            label("teams.link_password")
        );
        out += &form(
            solidcraft_ui_egui::tr!("teams.unlock_link"),
            "POST",
            &format!("/s/{token}/info"),
            &fields,
            solidcraft_ui_egui::tr!("teams.unlock_link"),
            &Value::Null,
        );
    } else if text(data, "kind") == "folder" && p.area != "public-file" {
        let mut entries = Vec::new();
        for (key, query) in [("folders", "folder"), ("files", "file")] {
            for item in rows(&data["listing"][key]) {
                let url = format!("/s/{token}?{query}={}", segment(text(item, "path")));
                entries.push(vec![format!(
                    "<a data-public-kind=\"{query}\" data-public-path=\"{}\" href=\"{}\">{}</a>",
                    escape(text(item, "path")),
                    escape(&url),
                    escape(text(item, "name"))
                )]);
            }
        }
        out += &table(&[solidcraft_ui_egui::tr!("teams.name")], entries);
    } else {
        let query = if p.user.is_empty() { String::new() } else { format!("?path={}", segment(&p.user)) };
        out += &viewer_frame(&format!("/s/{token}/preview{query}"));
        if text(data, "mode") == "download" {
            out += &format!(
                "<p><button type=\"button\" data-link-name=\"{}\" data-link-download=\"/s/{token}/download{}\">{}</button></p>",
                escape(if p.user.is_empty() { text(data, "name") } else { p.user.rsplit('/').next().unwrap_or("design.sc") }),
                escape(&query),
                label("teams.download_original")
            );
        }
    }
    format!("<main class=\"public-share\">{out}</main>")
}
pub(super) fn viewer_frame(endpoint: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("preview", endpoint).finish();
    format!(
        "<iframe class=\"mesh-viewer\" title=\"{}\" src=\"{}?{}\" referrerpolicy=\"no-referrer\"></iframe>",
        label("teams.mesh_viewer"),
        if endpoint.starts_with("/s/") { "/s/_app/index.html" } else { "/" },
        escape(&query)
    )
}
