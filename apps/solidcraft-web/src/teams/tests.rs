use super::*;

fn me() -> Value {
    json!({"id":"alice","name":"Alice","home":"users/alice","roles":["admin"],"version":7,"reach":{"write":["teams/fixtures","users/alice"],"read":[],"view":[]}})
}
fn team() -> Value {
    json!({"id":"fixtures","name":"Workshop fixtures","role":"creator","version":7,"share_policy":"approval","default_role":"worker","members":{"alice":"creator","carol":"worker"},"projects":{"jigs":{"name":"Assembly jigs","private":false}},"abilities":{"creator":ABILITIES,"worker":["files.write","share.view"],"viewer":["files.view"],"manager":["members.manage","shares.approve"]}})
}

#[test]
fn markup_escapes_user_content_and_keeps_links_inside_the_app() {
    let p = Page::parse("/teams/admin/users", "");
    let html = render(
        &p,
        &me(),
        &json!([{"id":"a\"/><script>","name":"<img onerror=alert(1)>","emails":["a&b@example.org"],"state":"pending"}]),
        &Value::Null,
    );
    assert!(!html.contains("<img onerror"));
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;img onerror"));
    assert!(html.contains("a&amp;b@example.org"));
    assert!(html.contains("%3Cscript%3E"));
}
#[test]
fn directory_forms_keep_version_and_nested_field_types() {
    let html = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &team(), &team());
    assert!(html.contains("data-version=\"7\""));
    assert!(html.contains("Permissions by role"));
    let fields = vec![
        ("signup.auto_accept_domains".into(), "example.org\nexample.net".into(), "list".into()),
        ("signup.mode".into(), "approve".into(), "text".into()),
        ("abilities.worker.share.view".into(), "true".into(), "bool".into()),
        ("abilities.viewer.share.view".into(), "false".into(), "bool".into()),
    ];
    let value = form_value(&fields).unwrap();
    assert_eq!(value["signup"]["auto_accept_domains"], json!(["example.org", "example.net"]));
    assert_eq!(value["abilities"]["worker"], json!(["share.view"]));
    assert_eq!(value["abilities"]["viewer"], json!([]));
}
#[test]
fn custom_permissions_override_role_defaults_in_ui() {
    let me = json!({"id":"carol","roles":[],"reach":{"view":["teams/fixtures"]}});
    let mut team = team();
    team["role"] = json!("worker");
    team["abilities"]["worker"] = json!(["files.view"]);
    let html = render(&Page::parse("/teams/shares", "?team=fixtures"), &me, &json!([]), &team);
    assert!(!html.contains("Share item"));
    let html = render(&Page::parse("/teams/members", "?team=fixtures"), &me, &team, &team);
    assert!(!html.contains("Save member"));
    assert!(!html.contains("href=\"/teams/admin"));
    let html = render(&Page::parse("/teams/file", "?team=fixtures&path=teams/fixtures/plate.sc"), &me, &json!({"files":[]}), &team);
    assert!(!html.contains("Download original"));
    assert!(!html.contains("Move to trash"));
    assert!(!html.contains("View design"));
}
#[test]
fn routes_decode_once_and_never_send_query_values_as_html() {
    let page = Page::parse("/teams/file", "?team=fixtures&path=teams%2Ffixtures%2Fa%2520b.sc");
    assert_eq!(page.path, "teams/fixtures/a%20b.sc");
    assert_eq!(page.endpoint(), "/item/teams/fixtures/a%2520b%2Esc");
    assert_eq!(path_url(&page.path), "teams/fixtures/a%2520b%2Esc");
}
#[test]
fn invalid_structured_form_values_are_errors() {
    assert!(form_value(&[("teams".into(), "{invalid".into(), "json".into())]).is_err());
    assert!(form_value(&[("expires".into(), "-12".into(), "number".into())]).is_err());
}
#[test]
fn all_pages_render_and_can_write_public_safe_review_fixtures() {
    let team = team();
    let examples = [
        ("", json!([{"id":"fixtures","name":"Workshop fixtures","role":"creator","members":2}])),
        ("team", team.clone()),
        ("members", team.clone()),
        ("settings", team.clone()),
        (
            "folder",
            json!({"folders":[{"name":"Assembly jigs","path":"teams/fixtures/jigs"}],"files":[{"name":"Mounting plate.sc","path":"teams/fixtures/Mounting plate.sc","size":24080,"etag":"abc"}]}),
        ),
        ("file", json!({"files":[{"name":"Mounting plate.sc","path":"teams/fixtures/Mounting plate.sc","size":24080,"etag":"abc"}]})),
        (
            "shares",
            json!([{"id":"s1","path":"teams/fixtures/Mounting plate.sc","to":"user:bob","can":"view","by":"carol","state":"pending","time":1796688000,"expires":null}]),
        ),
        (
            "approvals",
            json!([{"id":"s1","team":"fixtures","path":"teams/fixtures/Mounting plate.sc","to":"user:bob","can":"view","by":"carol","state":"pending","time":1796688000}]),
        ),
        ("tokens", json!({"tokens":[{"id":"demo","name":"Workshop agent","created":1796688000,"expires":1804464000}]})),
        ("trash", json!([{"id":"d1","path":"teams/fixtures/Old bracket.sc","by":"carol","time":1796688000}])),
        (
            "admin/users",
            json!([{"id":"alice","name":"Alice","emails":["alice@example.org"],"state":"active","roles":["admin"]},{"id":"bob","name":"Bob","emails":["bob@example.org"],"state":"pending","roles":[]}]),
        ),
        ("admin/user", json!({"id":"bob","name":"Bob","emails":["bob@example.org"],"state":"pending","roles":[],"version":7})),
        (
            "admin/settings",
            json!({"signup":{"mode":"approve","auto_accept_domains":["example.org"]},"group_roles":{},"trash_days":30,"versions":{"keep":0,"days":0,"compare_seconds":60},"version":7}),
        ),
        ("admin/versions", json!({"versions":{"keep":50,"days":0,"compare_seconds":60},"version":7})),
        ("admin/grants", json!([{"path":"shared","who":"user:alice","can":"read"}])),
        ("admin/storage", json!({"teams":{"fixtures":24080},"users":{"alice":12300},"trash":4096})),
        ("admin/audit", json!([{"time":1796688000,"actor":"alice","action":"user.approve","target":"bob","after":{"state":"active"}}])),
        ("activity", json!([{"time":1796688000,"actor":"alice","kind":"comment","path":"teams/fixtures/Mounting plate.sc"}])),
        (
            "notifications",
            json!({"notifications":[{"seq":3,"time":1796688000,"actor":"alice","kind":"comment","path":"teams/fixtures/Mounting plate.sc","unread":true}],"unread":1}),
        ),
        ("admin/sessions", json!([{"id":"session-demo","user":"carol","idle":42}])),
        ("admin/teams", json!([{"id":"fixtures","name":"Workshop fixtures","role":"creator","members":2}])),
    ];
    for (area, mut data) in examples {
        if matches!(area, "file" | "folder") {
            data["item"] = json!({"path":"teams/fixtures/Mounting plate.sc","kind":if area=="file"{"file"}else{"folder"},"team":"fixtures","owner":"alice","can":{"view":true,"download":true,"edit":true,"move":true,"delete":true,"share_view":true,"share_read":true,"share_write":true,"share_needs_approval":false,"transfer_owner":true,"comment":true,"link_view":true,"link_download":true},"links":[{"id":"demo-link","mode":"view","path":"teams/fixtures/Mounting plate.sc","state":"active","expires":1800000000}],"etag":"file-v1"});
        }
        if area == "file" {
            data["comments"] = json!([{"id":"c1","author_name":"Alice","text":"Check the mounting holes before printing.","time":1796688000,"parent":null,"resolved":false,"pin":{"point":[12,4,3]}},{"id":"c2","author_name":"Bob","text":"The spacing matches the drawing.","time":1796689000,"parent":"c1"}]);
        }
        if area == "members" {
            data["effective_members"] = json!([{"user":"alice","role":"creator","from":[{"kind":"direct","role":"creator"}]},{"user":"bob","role":"viewer","from":[{"kind":"group","role":"viewer","group":"workshop"}]}]);
        }
        let page = Page {
            area: area.into(),
            team: if area.starts_with("admin") || matches!(area, "" | "approvals" | "tokens" | "trash") { String::new() } else { "fixtures".into() },
            path: if area == "file" { "teams/fixtures/Mounting plate.sc".into() } else { "teams/fixtures".into() },
            user: "bob".into(),
        };
        let html = render(&page, &me(), &data, &team);
        assert!(html.contains("id=\"page-title\""), "{area}");
        assert!(html.contains("Skip to content"), "{area}");
        if let Ok(dir) = std::env::var("SOLIDCRAFT_TEAMS_REVIEW_DIR") {
            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            let name = if area.is_empty() { "teams".to_string() } else { area.replace('/', "-") };
            std::fs::write(dir.join(format!("{name}.html")),format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>SolidCraft Teams</title><style>{}</style><body>{html}</body></html>",appearance::css())).unwrap();
        }
    }
}

#[test]
fn fusion_backup_files_are_hidden_even_for_an_admin() {
    let data = json!({"files":[{"name":"Hidden.f3d","path":"teams/fixtures/Hidden.f3d","size":10},{"name":"Hidden.F3Z","path":"teams/fixtures/Hidden.F3Z","size":10}]});
    let html = render(&Page::parse("/teams/folder", "?team=fixtures&path=teams/fixtures"), &me(), &data, &team());
    assert!(!html.contains("Hidden.f3d"));
    assert!(!html.contains("Hidden.F3Z"));
    let html = render(&Page::parse("/teams/file", "?team=fixtures&path=teams/fixtures/Hidden.f3d"), &me(), &data, &team());
    assert!(!html.contains("Download original"));
    assert!(!html.contains("/thumbnail/"));
    let mut caller = me();
    caller["shared"] = json!([{"path":"teams/fixtures/Hidden.f3d","can":"read","by":"carol"}]);
    let html = render(&Page::parse("/teams", ""), &caller, &json!([]), &Value::Null);
    assert!(!html.contains("Hidden.f3d"));
}

#[test]
fn item_controls_follow_server_capabilities_including_share_levels() {
    let p = Page::parse("/teams/file", "?team=fixtures&path=teams/fixtures/plate.sc");
    let data = json!({"item":{"team":"fixtures","owner":"carol","can":{"view":true,"download":false,"edit":false,"move":false,"delete":false,"share_view":true,"share_read":false,"share_write":false,"share_needs_approval":true,"transfer_owner":false}}});
    let html = render(&p, &me(), &data, &team());
    assert!(!html.contains("Download original"));
    assert!(!html.contains("Move to trash"));
    assert!(!html.contains("Move file"));
    assert!(!html.contains("Transfer ownership"));
    assert!(html.contains("Share item"));
    assert!(html.contains("value=\"view\""));
    assert!(!html.contains("value=\"read\""));
    assert!(!html.contains("value=\"write\""));
    assert!(html.contains("request needs approval"));
}

#[test]
fn effective_permissions_include_linked_roles_and_catalog_names_are_escaped() {
    let mut team = team();
    team["role"] = json!("worker");
    team["effective_abilities"] = json!(["members.manage"]);
    let me = json!({"id":"carol","roles":[]});
    let html = render(&Page::parse("/teams/members", "?team=fixtures"), &me, &team, &team);
    assert!(html.contains("Save member"));
    let mut data = team.clone();
    data["ability_catalog"] = json!([{"name":"x\" autofocus onfocus=alert(1)","meaning":"<b>Permission</b>"}]);
    let html = ability_matrix(&data, "/teams/fixtures", true);
    assert!(!html.contains("name=\"abilities.manager.x\" autofocus"));
    assert!(!html.contains("<b>Permission</b>"));
    assert!(html.contains("&lt;b&gt;Permission&lt;/b&gt;"));
}

#[test]
fn conflicting_form_paths_are_refused_without_panicking() {
    let fields = vec![("signup".into(), "text".into(), "text".into()), ("signup.mode".into(), "approve".into(), "text".into())];
    assert!(form_value(&fields).is_err());
    assert!(!ability_matrix(&json!([]), "/teams/fixtures", true).is_empty());
}

#[test]
fn versioned_users_and_grants_match_the_server_envelopes() {
    let users = json!({"users":[{"id":"imported","name":null,"emails":["person@example.org"],"roles":[],"state":"active"}],"version":19});
    let html = render(&Page::parse("/teams/admin/users", ""), &me(), &users, &Value::Null);
    assert!(html.contains(">imported</a>"));
    assert!(html.contains("data-version=\"19\""));
    let grants = json!({"grants":[{"path":"shared","who":["alice"],"can":"read"}],"version":20});
    let html = render(&Page::parse("/teams/admin/grants", ""), &me(), &grants, &Value::Null);
    assert!(html.contains("name=\"grants\""));
    assert!(html.contains("data-version=\"20\""));
    let body = form_value(&[("grants".into(), grants["grants"].to_string(), "json".into())]).unwrap();
    assert_eq!(body["grants"], grants["grants"]);
}
#[test]
fn empty_group_links_are_null_and_optional_names_are_omitted() {
    let body = form_value(&[
        ("link_group".into(), "".into(), "text".into()),
        ("link_role".into(), "".into(), "text".into()),
        ("name".into(), "  ".into(), "text".into()),
    ])
    .unwrap();
    assert_eq!(body["link_group"], Value::Null);
    assert_eq!(body["link_role"], Value::Null);
    assert!(body.get("name").is_none());
}

#[test]
fn approval_names_the_new_id_and_deleted_records_have_no_detail_link() {
    let p = Page::parse("/teams/admin/user", "?user=pending");
    let html = render(&p, &me(), &json!({"id":"pending","name":null,"roles":[],"state":"pending","version":8}), &Value::Null);
    assert!(html.contains("name=\"new_id\""));
    assert!(html.contains("Approved user ID"));
    let html =
        render(&Page::parse("/teams/admin/users", ""), &me(), &json!({"users":[{"id":"retired","state":"deleted"}],"version":8}), &Value::Null);
    assert!(!html.contains("/teams/admin/user?user=retired"));
}

#[test]
fn shared_items_open_without_requesting_hidden_team_metadata() {
    let me = json!({"id":"visitor","roles":[],"shared":[{"team":"hidden","path":"teams/hidden/Shared.sc","can":"read","by":"carol"}]});
    let html = render(&Page::parse("/teams", ""), &me, &json!([]), &Value::Null);
    assert!(html.contains("Shared with you"));
    assert!(html.contains("/teams/item?team=&amp;path=teams%2Fhidden%2FShared.sc"));
    assert!(!html.contains("/teams/team?team=hidden"));
    assert_eq!(Page::parse("/teams/item", "?path=teams%2Fhidden%2FShared.sc").endpoint(), "/item/teams/hidden/Shared%2Esc");
}

#[test]
fn user_manager_cannot_edit_sign_up_settings_from_a_direct_link() {
    let html = render(
        &Page::parse("/teams/admin/settings", ""),
        &json!({"id":"manager","roles":["user-manager"]}),
        &json!({"signup":{"mode":"approve"},"version":7}),
        &Value::Null,
    );
    assert!(html.contains("Only admins can change these settings."));
    assert!(!html.contains("Save sign-up settings"));
    assert!(!html.contains("data-method=\"PATCH\""));
}

#[test]
fn admins_set_version_retention_and_the_compare_limit_on_a_versions_page_of_its_own() {
    solidcraft_ui_egui::i18n::install();
    let settings = json!({"signup":{"mode":"approve"},"trash_days":30,"versions":{"keep":50,"days":0,"compare_seconds":60},"version":7});
    let boss = json!({"id":"boss","roles":["admin"]});
    // Its own place in the admin navigation, read from and saved to the server's settings.
    let page = Page::parse("/teams/admin/versions", "");
    assert_eq!(page.endpoint(), "/admin/settings");
    let html = render(&page, &boss, &settings, &Value::Null);
    assert!(html.contains("href=\"/teams/admin/versions?"), "{html}");
    assert!(!html.contains("Save sign-up settings"), "{html}");
    // The sign-up page no longer carries it.
    let sign_up = render(&Page::parse("/teams/admin/settings", ""), &boss, &settings, &Value::Null);
    assert!(sign_up.contains("Save sign-up settings") && !sign_up.contains("Save version settings"));
    for (name, value) in [("versions.keep", "50"), ("versions.days", "0"), ("versions.compare_seconds", "60")] {
        assert!(html.contains(&format!("name=\"{name}\"")) && html.contains(&format!("value=\"{value}\"")), "{name}: {html}");
    }
    assert!(html.contains("Save version settings"), "{html}");
    // What the form sends: numbers under `versions`, which the server merges with what it has.
    let fields: Vec<(String, String, String)> = [("versions.keep", "20"), ("versions.days", "365"), ("versions.compare_seconds", "120")]
        .map(|(n, v)| (n.into(), v.into(), "number".into()))
        .into();
    assert_eq!(form_value(&fields).unwrap(), json!({"versions":{"keep":20,"days":365,"compare_seconds":120}}));
    // Someone who isn't an admin doesn't get the form.
    let manager = render(&Page::parse("/teams/admin/versions", ""), &json!({"id":"manager","roles":["user-manager"]}), &settings, &Value::Null);
    assert!(!manager.contains("Save version settings") && !manager.contains("href=\"/teams/admin/versions?"));
}

#[test]
fn global_role_controls_offer_only_grantable_roles_and_keep_existing_roles() {
    solidcraft_ui_egui::i18n::install();
    let manager = json!({"id":"manager","roles":["user-manager"]});
    let user = json!({"id":"other","roles":["auditor"]});
    let html = global_role_fields(&manager, &user);
    assert!(html.contains("type=\"checkbox\" name=\"global_roles.user-manager\""));
    assert!(!html.contains("type=\"checkbox\" name=\"global_roles.admin\""));
    assert!(html.contains("type=\"hidden\" name=\"global_roles.auditor\" value=\"true\""));
    let fields =
        vec![("global_roles.user-manager".into(), "false".into(), "bool".into()), ("global_roles.auditor".into(), "true".into(), "text".into())];
    assert_eq!(form_value(&fields).unwrap()["roles"], json!(["auditor"]));
    assert_eq!(form_value(&fields[..1]).unwrap()["roles"], json!([]));
    let own = global_role_fields(&me(), &me());
    assert!(own.contains("name=\"global_roles.admin\" checked disabled"));
}

#[test]
fn assignment_choices_follow_actual_team_overrides_including_custom_strong_roles() {
    let team =
        json!({"abilities":{"manager":[],"creator":["files.write"],"worker":["members.manage"],"viewer":["files.view"]},"effective_abilities":[]});
    assert!(grantable_team_roles(false, true, &team, &Value::Null).is_empty());
    assert_eq!(grantable_team_roles(true, false, &team, &Value::Null), vec!["manager", "creator", "worker", "viewer"]);
    assert!(grantable_team_roles(false, false, &team, &Value::Null).is_empty());
    let fields = vec![("teams.design.team".into(), "worker".into(), "text".into()), ("_team".into(), "ignored".into(), "text".into())];
    assert_eq!(form_value(&fields).unwrap(), json!({"teams":{"design.team":"worker"}}));
}

#[test]
fn active_user_has_disable_explanation_and_an_explicit_confirmation_request() {
    let user = json!({"id":"carol","name":"Carol","state":"active","roles":[],"version":7});
    let html = render(&Page::parse("/teams/admin/user", "?user=carol"), &me(), &user, &Value::Null);
    assert!(html.contains(">Disable user</button>"));
    assert!(html.contains("Revokes every personal access token."));
    assert!(html.contains("Ends every agent session, including unsaved work."));
    assert!(html.contains("Revokes the shares they created."));
    assert!(html.contains("data-confirm=\"Disable this user?"));
    let manager = json!({"id":"manager","roles":["user-manager"]});
    let admin = render(&Page::parse("/teams/admin/user", "?user=alice"), &manager, &me(), &Value::Null);
    assert!(!admin.contains("data-method=\"PATCH\""));
    assert!(!admin.contains(">Disable user</button>"));
}

#[test]
fn group_inheritance_is_explained_without_guessing_another_members_effective_role() {
    let mut t = team();
    t["link_group"] = json!("workshop");
    t["link_role"] = json!("viewer");
    let html = render(&Page::parse("/teams/members", "?team=fixtures"), &me(), &t, &t);
    assert!(html.contains("Members of workshop get Viewer"));
    assert!(html.contains("Direct role"));
    assert!(html.contains("member-layout"));
    assert!(html.contains("data-edit-member=\"carol\""));
    assert!(!html.contains("Effective role for carol"));
}
#[test]
fn readonly_permissions_use_the_same_matrix_without_save_actions() {
    solidcraft_ui_egui::i18n::install();
    let html = ability_matrix(&team(), "/teams/fixtures", false);
    assert!(html.contains("disabled"));
    assert!(html.contains("Permissions by role"));
    assert!(!html.contains("data-method"));
    assert!(!html.contains("Save permissions"));
}
#[test]
fn role_descriptions_use_actual_overrides_instead_of_promising_default_permissions() {
    solidcraft_ui_egui::i18n::install();
    let t = json!({"abilities":{"viewer":["files.view"],"worker":["files.view","share.view"]}});
    let catalog = json!([{"name":"files.view","meaning":"View previews"},{"name":"share.view","meaning":"Share previews"}]);
    assert_eq!(role_choice("worker", &t, &catalog), "Worker — Viewer + Share previews");
    assert!(!role_choice("worker", &t, &catalog).contains("write"));
}
#[test]
fn project_members_keep_the_project_path_and_use_structured_fields() {
    let mut t = team();
    t["projects"]["jigs"]["members"] = json!({"carol":"worker"});
    let html = render(&Page::parse("/teams/members", "?team=fixtures&path=teams/fixtures/jigs"), &me(), &t, &t);
    assert!(html.contains("Project members"));
    assert!(html.contains("data-project-members"));
    assert!(html.contains("/teams/fixtures/projects/jigs"));
    assert!(!html.contains("Project roles (JSON object)"));
    assert!(html.contains("data-body="));
}

#[test]
fn role_descriptions_include_lower_file_levels_without_claiming_unrelated_permissions() {
    solidcraft_ui_egui::i18n::install();
    let t = json!({"abilities":{"viewer":["files.view"],"worker":["files.write","share.view"]}});
    let label = role_choice("worker", &t, &Value::Null);
    assert!(label.starts_with("Worker — Viewer + "));
    let restricted = json!({"abilities":{"viewer":["files.view"],"worker":["members.manage"]}});
    assert!(!role_choice("worker", &restricted, &Value::Null).contains("Viewer +"));
}

#[test]
fn sign_in_group_roles_use_structured_controls_and_keep_the_single_role_contract() {
    let data = json!({"group_roles":{"workshop-auditors":"auditor"},"version":7});
    let html = render(&Page::parse("/teams/admin/settings", ""), &me(), &data, &Value::Null);
    assert!(html.contains("data-group-roles="));
    assert!(html.contains("data-edit-group=\"workshop-auditors\""));
    assert!(html.contains("data-group-role=\"auditor\""));
    assert!(html.contains("name=\"role\""));
    assert!(!html.contains("name=\"group_roles\""));
    assert!(html.contains("&quot;group_roles&quot;:{}"));
}

#[test]
fn collaboration_comments_are_text_and_only_explicit_forms_create_links() {
    let p = Page::parse("/teams/file", "?team=fixtures&path=teams/fixtures/plate.sc");
    let data = json!({"item":{"team":"fixtures","can":{"view":true,"comment":true,"link_view":true,"link_download":false}},"comments":[{"id":"c1","author_name":"Alice","time":1,"text":"<img src=x onerror=alert(1)>\nSecond line","pin":{"point":[1,2,3]},"parent":null,"resolved":false},{"id":"c2","author_name":"Bob","text":"Reply","parent":"c1"}]});
    let html = render(&p, &me(), &data, &team());
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(!html.contains("<img src=x"));
    assert!(html.contains("comment-reply"));
    assert!(html.contains("data-focus-pin"));
    assert!(html.contains("Create link"));
    assert!(html.contains("/teams/fixtures/links"));
    assert!(!html.contains("name=\"_download\""));
    assert!(html.contains("name=\"password\" type=\"password\""));
    assert!(html.contains("preview%2Fteams%2Ffixtures%2Fplate%252Esc"));
    assert!(!html.contains("/api/v1/files/"));
    let locked = render(&p, &me(), &json!({"item":{"can":{"view":true}}}), &team());
    assert!(!locked.contains("Create link"));
    assert!(!locked.contains("Post comment"));
}
#[test]
fn public_view_uses_only_public_asset_and_data_routes() {
    let p = Page::parse(&format!("/s/{}", "a".repeat(64)), "");
    assert_eq!(p.endpoint(), format!("/s/{}/info", "a".repeat(64)));
    let html = render(&p, &Value::Null, &json!({"name":"Plate","kind":"file","mode":"view"}), &Value::Null);
    assert!(html.contains("/s/_app/index.html?preview="));
    assert!(!html.contains("/api/"));
    assert!(!html.contains("/teams"));
    assert!(!html.contains("download"));
    let password = render(&p, &Value::Null, &json!({"password_required":true}), &Value::Null);
    assert!(password.contains("type=\"password\""));
    assert!(!password.contains("iframe"));
    if let Ok(dir) = std::env::var("SOLIDCRAFT_TEAMS_REVIEW_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        for (name, html) in [("public-share", html), ("public-password", password)] {
            std::fs::write(std::path::Path::new(&dir).join(format!("{name}.html")),format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Shared design</title><style>{}</style><body>{html}</body></html>",appearance::css())).unwrap();
        }
    }
}
#[test]
fn guest_overview_only_links_the_one_project() {
    let guest = json!({"id":"fixtures","name":"Workshop","guest":true,"role":null,"project":{"id":"jigs","name":"Jigs","role":"viewer"}});
    let html = render(&Page::parse("/teams/team", "?team=fixtures"), &json!({"roles":[]}), &guest, &guest);
    assert!(html.contains("Guest access is limited"));
    assert!(html.contains("teams%2Ffixtures%2Fjigs"));
    assert!(!html.contains("/teams/settings"));
    assert!(!html.contains("/teams/members"));
    assert!(!html.contains("/teams/shares"));
}
#[test]
fn activity_ignores_private_audit_payload_and_escapes_paths() {
    let p = Page::parse("/teams/activity", "?team=fixtures");
    let html = render(
        &p,
        &me(),
        &json!([{"actor":"alice","kind":"comment","path":"teams/fixtures/<plate>.sc","detail":{"private":"never show this"},"before":{"path":"hidden/project"}}]),
        &team(),
    );
    assert!(!html.contains("hidden/project"));
    assert!(!html.contains("never show this"));
    assert!(html.contains("&lt;plate&gt;"));
}

#[test]
fn user_manager_may_remove_but_cannot_grant_team_access_without_members_manage() {
    let manager = json!({"id":"manager","roles":["user-manager"]});
    let mut t = team();
    t["role"] = Value::Null;
    t["effective_abilities"] = json!([]);
    let html = render(&Page::parse("/teams/members", "?team=fixtures"), &manager, &t, &t);
    assert!(!html.contains("Save member"));
    assert!(!html.contains("data-edit-member"));
    assert!(html.contains("Remove</button>"));
}

#[test]
fn listed_links_do_not_give_an_auditor_revoke_controls() {
    let links = json!([{"id":"l1","by":"alice","state":"active","path":"teams/fixtures/part.sc"}]);
    let item = json!({"team":"fixtures"});
    let team = json!({"effective_abilities":[]});
    assert!(!collaboration::links(&links, &item, &json!({"id":"bob","roles":["auditor"]}), &team).contains("data-method=\"DELETE\""));
    assert!(collaboration::links(&links, &item, &json!({"id":"alice","roles":[]}), &team).contains("data-method=\"DELETE\""));
    let html = collaboration::activity(
        &json!({"notifications":[{"actor":"alice","kind":"comment","path":"teams/fixtures/part.sc","unread":true,"seq":3}]}),
        true,
    );
    assert!(html.contains("part.sc"));
    assert!(html.contains("/notifications:read"));
}

#[test]
fn guest_project_root_has_no_parent_navigation_above_its_scope() {
    let guest = json!({"id":"fixtures","guest":true,"project":{"id":"jigs","role":"viewer"}});
    let html = render(
        &Page::parse("/teams/folder", "?team=fixtures&path=teams/fixtures/jigs"),
        &json!({"id":"bob","roles":[]}),
        &json!({"folders":[],"files":[],"item":{"can":{"view":true}}}),
        &guest,
    );
    assert!(!html.contains("Parent folder"));
}

#[test]
fn public_folder_navigation_returns_to_its_root_without_links_above_it() {
    let url = format!("/s/{}", "a".repeat(64));
    let info = json!({"name":"Shared jigs","kind":"folder","mode":"view","listing":{"folders":[],"files":[]}});
    let root = collaboration::public_page(&Page::parse(&url, ""), &info);
    assert!(!root.contains("Parent folder"));
    let file = collaboration::public_page(&Page::parse(&url, "?file=parts/plate.sc"), &info);
    assert!(file.contains("data-public-path=\"parts\""));
    assert!(file.contains("Parent folder"));
    assert!(!file.contains("/api/"));
    assert!(!file.contains("/teams"));
}

#[test]
fn pending_links_show_their_download_access_and_use_link_decision_routes() {
    let p = Page::parse("/teams/approvals", "");
    let html = render(
        &p,
        &me(),
        &json!([{"kind":"link","team":"fixtures","id":"l1","path":"teams/fixtures/part.sc","mode":"download","by":"alice","state":"pending","expires":1800000000}]),
        &Value::Null,
    );
    assert!(html.contains("Share link"));
    assert!(html.contains("Read and download"));
    assert!(html.contains("/teams/fixtures/links/l1:approve"));
    assert!(!html.contains("/teams/fixtures/shares/l1"));
}

#[test]
fn admin_links_sit_in_the_side_navigation_and_grants_show_on_the_teams_page() {
    let side = |html: &str| html.split("<div class=\"layout\">").nth(1).unwrap_or("").split("<main>").next().unwrap_or("").to_string();
    let mut admin = me();
    admin["reach"] = json!({"write":[""],"read":[],"view":[]});
    let html = render(&Page::parse("/teams/admin/users", ""), &admin, &json!([]), &Value::Null);
    let nav = side(&html);
    assert!(nav.contains("Administration") && nav.contains("/teams/admin/users?") && nav.contains("/teams/admin/audit?"), "{nav}");
    assert!(nav.contains("aria-current=\"page\" href=\"/teams/admin/users?"), "the open admin page is marked: {nav}");
    let home = render(&Page::parse("/teams", ""), &admin, &json!([]), &Value::Null);
    assert!(home.contains("Folder grants") && home.contains("/teams/folder?team=&amp;path=\""), "the whole tree for an admin: {home}");

    let mut member = me();
    member["roles"] = json!([]);
    member["reach"] = json!({"write":["reference-parts","solidcraft","users/alice","teams/fixtures"],"read":[],"view":[]});
    let html = render(&Page::parse("/teams", ""), &member, &json!([]), &Value::Null);
    assert!(!side(&html).contains("Administration"));
    assert!(html.contains("path=reference-parts") && html.contains("path=solidcraft\""), "{html}");
    let main = html.split("<main>").nth(1).unwrap_or("");
    assert!(!main.contains("path=users%2Falice\"") && !main.contains("path=teams%2Ffixtures\""), "home and team folders have their own links");
}

#[test]
fn device_management_distinguishes_device_sessions_and_escapes_their_names() {
    let html = render(
        &Page::parse("/teams/tokens", ""),
        &me(),
        &json!({"tokens":[
            {"id":"device-fixture","name":"<Fixture desktop>","kind":"device","created":1796688000,"expires":1804464000},
            {"id":"token-fixture","name":"Fixture client","created":1796688000,"expires":1804464000}
        ]}),
        &Value::Null,
    );
    assert!(html.contains("Tokens and devices"));
    assert!(html.contains("<td>Device session</td>"));
    assert!(html.contains("<td>Personal access token</td>"));
    assert!(html.contains("&lt;Fixture desktop&gt;"));
    assert!(!html.contains("<Fixture desktop>"));
    assert!(html.contains("/tokens/device%2Dfixture"));
    assert!(html.contains("Sign this device out."));
}

// Git behind the team server. Replies recorded from a real Forgejo run (tests/fixtures/teams/git/).
fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}
fn git_hosts() -> Value {
    fixture(include_str!("../../../../tests/fixtures/teams/git/git-hosts-reply.json"))
}
fn git_preview() -> Value {
    fixture(include_str!("../../../../tests/fixtures/teams/git/git-import-preview-reply.json"))
}
fn git_repos() -> Value {
    fixture(include_str!("../../../../tests/fixtures/teams/git/git-repos-reply.json"))
}
fn git_status() -> Value {
    fixture(include_str!("../../../../tests/fixtures/teams/git/git-status-clean-reply.json"))
}
/// The recorded preview's `research` organisation (a team linked already).
fn research(preview: &Value) -> &Value {
    rows(&preview["orgs"]).iter().find(|o| o["org"] == "research").unwrap()
}
/// The recorded preview, plus what that run didn't meet: a repository skipped because its project
/// has files, an archived one, and an organisation whose team is linked elsewhere.
fn git_preview_with_skips() -> Value {
    let mut preview = git_preview();
    let orgs = preview["orgs"].as_array_mut().unwrap();
    let research = orgs.iter_mut().find(|o| o["org"] == "research").unwrap();
    for repo in research["repos"].as_array_mut().unwrap() {
        if repo["name"] == "bracket" {
            repo["action"] = json!("skip");
            repo["reason"] = json!("the project already has files");
        }
        if repo["name"] == "empty-start" {
            repo["archived"] = json!(true);
        }
    }
    research["people"]
        .as_array_mut()
        .unwrap()
        .push(json!({"login":"eve","name":"Eve <b>","user":null,"role":"viewer","host_team":"Readers","current":"creator"}));
    let mut other = orgs[0].clone();
    other["org"] = json!("other");
    other["name"] = json!("Other");
    other["team"] = json!("other");
    other["team_action"] = json!("skip");
    other["repos"][0]["name"] = json!("x");
    other["repos"][0]["repo"] = json!("other/x");
    other["repos"][0]["action"] = json!("skip");
    other["repos"][0]["reason"] = json!("the team is linked to another organisation");
    orgs.push(other);
    preview
}
fn checkbox<'a>(html: &'a str, attribute: &str) -> &'a str {
    let at = html.find(attribute).unwrap_or_else(|| panic!("{attribute} missing"));
    let start = html[..at].rfind("<input").unwrap();
    &html[start..start + html[start..].find('>').unwrap()]
}
/// A team as the settings and team pages load it, linked to the recorded organisation and project.
fn git_team() -> Value {
    let mut team = team();
    team["git"] = fixture(include_str!("../../../../tests/fixtures/teams/git/team-git-reply.json"))["git"].clone();
    team["projects"]["gearbox"] =
        json!({"name":"Gearbox","private":false,"git":fixture(include_str!("../../../../tests/fixtures/teams/git/project-git-reply.json"))["git"]});
    team["git_hosts"] = git_hosts();
    team["git_repos"] = git_repos();
    team["git_status"] = json!({"gearbox": git_status()});
    team
}

#[test]
fn git_import_preview_ticks_only_what_can_be_made_or_linked() {
    solidcraft_ui_egui::i18n::install();
    let p = Page::parse("/teams/admin/git", "?path=cad");
    assert_eq!(p.endpoint(), "/git/hosts");
    // The recorded preview: two new teams and a linked one with two repositories to bring in.
    let html = render(&p, &me(), &json!({"hosts":git_hosts(),"preview":git_preview()}), &Value::Null);
    assert!(html.contains("Nothing is deleted on either side"), "{html}");
    assert!(html.contains("data-git-import=\"cad\"") && html.contains("data-endpoint=\"/admin/git/import\""));
    assert!(html.contains("Listed with your own token for this host."));
    for ticked in ["data-pick-org=\"facilities\"", "data-pick-org=\"research\"", "data-pick-repo=\"bracket\"", "data-pick-repo=\"floor-plan\""] {
        assert!(checkbox(&html, ticked).contains("checked"), "{ticked}");
    }
    let linked = checkbox(&html, "data-pick-repo=\"gearbox\"");
    assert!(!linked.contains("checked") && linked.contains("disabled"), "{linked}");
    assert!(html.contains("already linked to this repository") && html.contains("empty, 22 KiB"));
    assert!(html.contains("alice (alice)") && !checkbox(&html, "data-pick-people=\"research\"").contains("checked"));
    // What the run didn't meet: skipped rows are never ticked and say why; archived starts unticked.
    let html = render(&p, &me(), &json!({"hosts":git_hosts(),"preview":git_preview_with_skips()}), &Value::Null);
    for skipped in ["data-pick-repo=\"bracket\"", "data-pick-org=\"other\"", "data-pick-repo=\"x\""] {
        let input = checkbox(&html, skipped);
        assert!(!input.contains("checked") && input.contains("disabled"), "{skipped}: {input}");
    }
    assert!(!checkbox(&html, "data-pick-repo=\"empty-start\"").contains("checked"));
    assert!(html.contains("the project already has files") && html.contains("the team is linked to another organisation"));
    assert!(html.contains("Eve &lt;b&gt; (eve)") && html.contains("No Teams account yet") && html.contains("Creator now (would get Viewer)"));
    // Someone who isn't an admin doesn't get the page.
    let carol = render(&p, &json!({"id":"carol","roles":[]}), &json!({"hosts":git_hosts(),"preview":git_preview()}), &Value::Null);
    assert!(!carol.contains("data-git-import") && !carol.contains("href=\"/teams/admin/git"));
}

#[test]
fn git_import_sends_repositories_and_people_only_under_ticked_organisations() {
    solidcraft_ui_egui::i18n::install();
    let repos = vec![("research".to_string(), "bracket".to_string()), ("facilities".to_string(), "floor-plan".to_string())];
    let body = git::import_picks("cad", &["research".into()], &repos, &["research".into(), "facilities".into()]).unwrap();
    assert_eq!(body, json!({"host":"cad","picks":[{"org":"research","repos":["bracket"],"people":true}]}));
    assert!(git::import_picks("cad", &[], &repos, &[]).is_err());
}

#[test]
fn git_import_results_show_each_row_and_escape_errors() {
    solidcraft_ui_egui::i18n::install();
    let mut reply = fixture(include_str!("../../../../tests/fixtures/teams/git/git-import-apply-reply.json"));
    let html = git::import_results(&reply);
    assert!(html.contains("research → team research") && html.contains("research/bracket → project research/bracket"), "{html}");
    assert!(html.contains("facilities/floor-plan → project facilities/floor-plan"));
    assert_eq!(html.matches("Done").count(), 6, "{html}");
    assert!(!html.contains("Failed"));
    // A refused row keeps the server's words, escaped.
    reply["results"]
        .as_array_mut()
        .unwrap()
        .push(json!({"repo":"research/plates","team":"research","project":"plates","ok":false,"error":"<both_have_files>"}));
    let html = git::import_results(&reply);
    assert!(html.contains("Failed") && html.contains("&lt;both_have_files&gt;") && !html.contains("<both_have_files>"));
}

#[test]
fn team_settings_link_an_organisation_and_set_how_long_reservations_last() {
    solidcraft_ui_egui::i18n::install();
    let mut team = git_team();
    team["reservation_days"] = json!(0);
    let html = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &team, &team);
    assert!(html.contains("name=\"reservation_days\" value=\"0\""), "{html}");
    // Reserving on open is off unless the team turned it on; the checkbox sends a bool.
    assert!(html.contains("name=\"reserve_on_open\" >") && html.contains("Reserve files when they"), "{html}");
    team["reserve_on_open"] = json!(true);
    let on = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &team, &team);
    assert!(on.contains("name=\"reserve_on_open\" checked>"), "{on}");
    let fields: Vec<(String, String, String)> = vec![("reserve_on_open".into(), "false".into(), "bool".into())];
    assert_eq!(form_value(&fields).unwrap(), json!({"reserve_on_open":false}));
    assert!(html.contains("data-endpoint=\"/teams/fixtures/git\"") && html.contains("name=\"org\" value=\"research\""));
    assert!(html.contains("Linked to research on CAD Git") && html.contains("href=\"http://localhost:3300/research\""));
    assert!(html.contains(&escape(&json!({"host":"cad","org":null}).to_string())), "unlink sends org null");
    // An empty organisation unlinks; days are a whole number.
    let fields: Vec<(String, String, String)> = vec![
        ("host".into(), "cad".into(), "text".into()),
        ("org".into(), " ".into(), "text".into()),
        ("reservation_days".into(), "14".into(), "number".into()),
    ];
    assert_eq!(form_value(&fields).unwrap(), json!({"host":"cad","org":null,"reservation_days":14}));
    // Without Git hosts there's no link form, and the default is seven days.
    let plain = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &self::team(), &self::team());
    assert!(!plain.contains("/teams/fixtures/git") && plain.contains("name=\"reservation_days\" value=\"7\""));
}

#[test]
fn project_repository_links_to_the_host_and_offers_the_organisation_s_repositories() {
    solidcraft_ui_egui::i18n::install();
    let mut team = git_team();
    let html = render(&Page::parse("/teams/team", "?team=fixtures"), &me(), &team, &team);
    assert!(
        html.contains("href=\"http://localhost:3300/research/gearbox\"") && html.contains("Linked to research/gearbox (main) on CAD Git"),
        "{html}"
    );
    assert!(html.contains("data-endpoint=\"/teams/fixtures/projects/gearbox/git\"") && html.contains("data-method=\"DELETE\""));
    assert!(html.contains("<datalist id=\"git-repos-jigs\"><option value=\"bracket\">research/bracket</option>"));
    // A reply's address that isn't a web address is never a link.
    team["git_status"]["gearbox"]["url"] = json!("javascript:alert(1)");
    assert!(!render(&Page::parse("/teams/team", "?team=fixtures"), &me(), &team, &team).contains("javascript:"));
    let fields: Vec<(String, String, String)> = vec![("repo".into(), "".into(), "text".into())];
    assert_eq!(form_value(&fields).unwrap(), json!({"repo":null}));
}

#[test]
fn host_tokens_are_entered_as_passwords_and_never_shown_back() {
    solidcraft_ui_egui::i18n::install();
    let mut hosts = git_hosts();
    hosts
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"lab","name":"Lab Git","url":"https://lab.example.org","token":true,"login":"alice","service":false}));
    let html = render(&Page::parse("/teams/tokens", ""), &me(), &json!({"tokens":[],"git_hosts":hosts}), &Value::Null);
    assert_eq!(html.matches("type=\"password\" autocomplete=\"off\"").count(), 2, "{html}");
    assert!(html.contains("data-endpoint=\"/git/hosts/cad/token\"") && html.contains("data-endpoint=\"/git/hosts/lab/token\""));
    assert!(html.contains("Kept: you push as alice") && html.contains("None: syncs push as the server&#39;s service account"));
    assert_eq!(html.matches("Forget token").count(), 1);
}

#[test]
fn git_pages_render_for_review() {
    solidcraft_ui_egui::i18n::install();
    let team = git_team();
    let pages = [
        ("git-import", Page::parse("/teams/admin/git", "?path=cad"), json!({"hosts":git_hosts(),"preview":git_preview_with_skips()})),
        ("git-team-settings", Page::parse("/teams/settings", "?team=fixtures"), team.clone()),
        ("git-team-projects", Page::parse("/teams/team", "?team=fixtures"), team.clone()),
        ("git-tokens", Page::parse("/teams/tokens", ""), json!({"tokens":[],"git_hosts":git_hosts()})),
    ];
    for (name, page, data) in pages {
        let html = render(&page, &me(), &data, &team);
        assert!(html.contains("id=\"page-title\""), "{name}");
        if let Ok(dir) = std::env::var("SOLIDCRAFT_TEAMS_REVIEW_DIR") {
            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(format!("{name}.html")),format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>SolidCraft Teams</title><style>{}</style><body>{html}</body></html>",appearance::css())).unwrap();
        }
    }
}

#[test]
fn git_decisions_are_plain_functions_of_the_server_replies() {
    use git::*;
    solidcraft_ui_egui::i18n::install();
    let recorded = git_preview();
    let research = research(&recorded);
    // A new team is ticked; a linked one is ticked when it has repositories to bring in.
    assert_eq!(org_pick(&recorded["orgs"][0]), Pick { ticked: true, enabled: true });
    assert_eq!(org_pick(research), Pick { ticked: true, enabled: true });
    let mut nothing_new = research.clone();
    nothing_new["repos"] = json!([research["repos"][2]]);
    assert_eq!(org_pick(&nothing_new), Pick { ticked: false, enabled: true });
    assert_eq!(repo_pick(&research["repos"][0]), Pick { ticked: true, enabled: true });
    assert_eq!(repo_pick(&research["repos"][2]), Pick { ticked: false, enabled: false }, "already linked");
    assert_eq!(people_pick(research), Pick { ticked: false, enabled: true });
    assert_eq!(people_pick(&recorded["orgs"][0]), Pick { ticked: false, enabled: false }, "nobody to add");
    let skips = git_preview_with_skips();
    let research = self::research(&skips);
    assert_eq!(repo_pick(&research["repos"][0]), Pick { ticked: false, enabled: false }, "skip");
    assert_eq!(repo_pick(&research["repos"][1]), Pick { ticked: false, enabled: true }, "archived");
    assert_eq!(org_pick(skips["orgs"].as_array().unwrap().last().unwrap()), Pick { ticked: false, enabled: false });
    // Results, from the recorded apply.
    let outcomes = import_outcomes(&fixture(include_str!("../../../../tests/fixtures/teams/git/git-import-apply-reply.json")));
    assert_eq!(outcomes[0], (Subject::Team { org: "research".into(), team: "research".into() }, Outcome::Linked));
    assert_eq!(outcomes[1].1, Outcome::Created);
    assert_eq!(
        outcomes[3],
        (Subject::Project { repo: "research/gearbox".into(), team: "research".into(), project: "gearbox".into() }, Outcome::Linked)
    );
    assert_eq!(outcomes[4].1, Outcome::Created);
    let people = import_outcomes(&json!({"results":[{"org":"research","team":"research","people":2,"ok":false,"error":"no"}]}));
    assert_eq!(people[0], (Subject::People { team: "research".into(), count: 2 }, Outcome::Failed("no".into())));
    // Links.
    assert_eq!(team_link_state(&team()), None);
    assert!(!can_link(&team()));
    let mut team = git_team();
    assert_eq!(
        team_link_state(&team),
        Some(TeamLink {
            host: "cad".into(),
            host_name: "CAD Git".into(),
            org: "research".into(),
            url: Some("http://localhost:3300/research".into())
        })
    );
    assert!(can_link(&team));
    let project = team["projects"]["gearbox"].clone();
    assert_eq!(
        repo_link_state("gearbox", &project, &team).map(|l| (l.repo, l.branch, l.host_name, l.url)),
        Some(("research/gearbox".into(), "main".into(), "CAD Git".into(), Some("http://localhost:3300/research/gearbox".into())))
    );
    team["git_status"]["gearbox"]["url"] = json!("javascript:alert(1)");
    assert_eq!(repo_link_state("gearbox", &project, &team).and_then(|l| l.url), None);
    assert_eq!(repo_link_state("jigs", &team["projects"]["jigs"], &team), None);
    assert_eq!(linked_projects(&team), vec!["gearbox".to_string()]);
    // Reservations: seven days and off unless the team says otherwise.
    assert_eq!(reservations(&json!({})), Reservations { days: 7, on_open: false, step_beside: true });
    assert_eq!(reservations(&json!({"reservation_days":0,"reserve_on_open":true})), Reservations { days: 0, on_open: true, step_beside: true });
    // Tokens.
    assert_eq!(token_state(&git_hosts()[0]), TokenState::Service);
    assert_eq!(token_state(&json!({"token":true,"login":"alice"})), TokenState::Kept { login: "alice".into() });
    assert_eq!(token_state(&json!({"token":false,"service":false})), TokenState::Nobody);
    assert_eq!(input_kind("reservation_days"), "number");
    assert_eq!(input_kind("org"), "text");
}

#[test]
fn refused_requests_say_the_server_s_reason_as_a_sentence_without_the_status() {
    solidcraft_ui_egui::i18n::install();
    assert_eq!(refusal(200, &json!({"ok":true}), ""), None);
    assert_eq!(refusal(204, &Value::Null, ""), None);
    let said = |status, reply: Value| refusal(status, &reply, "30").unwrap();
    assert_eq!(said(400, json!({"error":"reservation_days must be between 1 and 365"})), "reservation_days must be between 1 and 365.");
    assert_eq!(said(400, json!({"error":"name is required"})), "Name is required.");
    assert_eq!(said(403, json!({"error":"Only admins may do that."})), "Only admins may do that.");
    // A path or a quoted name stays as the server wrote it.
    assert_eq!(said(403, json!({"error":"teams/alpha/a.sc: reserving needs write access"})), "teams/alpha/a.sc: reserving needs write access.");
    assert_eq!(said(400, json!({"error":"`version` is a version number"})), "`version` is a version number.");
    // 423: the server says who and since when (a readable UTC date); kept whole.
    let held = said(423, json!({"error":"Reserved by ANN since 2026-12-18 09:40 UTC", "code":"reserved"}));
    assert_eq!(held, "Reserved by ANN since 2026-12-18 09:40 UTC.");
    for reply in [json!({}), json!({"error":"  "}), json!({"error":7})] {
        assert_eq!(said(500, reply), solidcraft_ui_egui::tr!("teams.request_refused"));
    }
    assert!(!said(400, json!({"error":"bad"})).contains("HTTP"));
    // The markers callers act on, and the messages of their own.
    assert_eq!(said(409, json!({"code":"account_changed"})), "account_changed");
    assert_eq!(said(401, json!({"code":"password"})), "password");
    assert!(said(429, json!({})).contains("30"));
    assert!(said(403, json!({"code":"disabled","error":"disabled"})).contains("disabled"));
}

#[test]
fn the_open_team_file_follows_reservation_replies_so_the_file_menu_offers_release_on_save() {
    use solidcraft_ui_egui::teams::provider::{AccountId, DocumentBinding, Entry, SourceId};
    let reply: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/reserve-on-open-reply.json")).unwrap();
    // Opening to edit, refused because ANN holds it: the reply names the file and its holder.
    let (path, holder) = reservation_reply("/reservations/teams/alpha/bracket%2Esolidcraft?open=true", &reply).unwrap();
    assert_eq!(path, "teams/alpha/bracket.solidcraft");
    assert!(holder.as_ref().is_some_and(|h| !h.mine && h.name.as_deref() == Some("ANN")));
    assert!(reservation_reply("/item/teams/alpha/bracket%2Esolidcraft", &reply).is_none());
    assert!(reservation_reply("/reservations/x", &json!({"path":"x"})).is_none());
    let item: Entry = serde_json::from_value(json!({"id":path,"name":"bracket.solidcraft","path":path,"kind":"file"})).unwrap();
    let mut binding = DocumentBinding {
        origin: "https://cad.example.com".into(),
        account: AccountId("bob".into()),
        source: SourceId("https://cad.example.com|bob|recent".into()),
        item,
        engine_path: "server:@account:bob/teams/alpha/bracket.solidcraft".into(),
    };
    let here = ("https://cad.example.com", "bob");
    // Reserved now by this account (reserve on open, or Reserve in the Hub): it's mine.
    let mut mine = reply.clone();
    mine["reserved_by"] = json!({"id":"bob","name":"Bob","since":1797728414,"mine":true});
    let (_, holds) = reservation_reply("/reservations/teams/alpha/bracket%2Esolidcraft", &mine).unwrap();
    assert!(take_reservation(&mut binding, here, &path, &holds));
    assert!(binding.item.kept.reserved_by.as_ref().is_some_and(|h| h.mine));
    // Another server, account or file, or a saved version, isn't this file.
    assert!(!take_reservation(&mut binding, ("https://other.example.com", "bob"), &path, &None));
    assert!(!take_reservation(&mut binding, ("https://cad.example.com", "ann"), &path, &None));
    assert!(!take_reservation(&mut binding, here, "teams/alpha/other.solidcraft", &None));
    assert!(binding.item.kept.reserved_by.is_some());
    // Released (after a save, or in the Hub): nobody holds it, so the menu item goes.
    let released = json!({"path": path, "reserved_by": null});
    let (_, nobody) = reservation_reply("/reservations/teams/alpha/bracket%2Esolidcraft?mine=true", &released).unwrap();
    assert!(take_reservation(&mut binding, here, &path, &nobody));
    assert!(binding.item.kept.reserved_by.is_none());
    binding.item.version = Some(3);
    assert!(!take_reservation(&mut binding, here, &path, &holds));
}

#[test]
fn teams_keep_a_step_beside_every_design_unless_turned_off_and_files_show_where_it_stands() {
    use git::{Step, step_state};
    solidcraft_ui_egui::i18n::install();
    // The setting: on unless the team says false; the checkbox sends a bool.
    let mut team = git_team();
    team.as_object_mut().unwrap().remove("step_beside");
    assert!(git::reservations(&team).step_beside);
    let html = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &team, &team);
    assert!(html.contains("name=\"step_beside\" checked>") && html.contains("Keep a STEP beside every design"), "{html}");
    team["step_beside"] = json!(false);
    assert!(!git::reservations(&team).step_beside);
    let off = render(&Page::parse("/teams/settings", "?team=fixtures"), &me(), &team, &team);
    assert!(off.contains("name=\"step_beside\" >"), "{off}");
    let fields: Vec<(String, String, String)> = vec![("step_beside".into(), "false".into(), "bool".into())];
    assert_eq!(form_value(&fields).unwrap(), json!({"step_beside":false}));

    // The item's `step`, as the server answers it.
    let item = |step: Value| json!({"path":"teams/fixtures/Plate.solidcraft","step":step});
    let path = "teams/fixtures/Plate.step";
    assert_eq!(step_state(&item(json!({"path":path,"state":"ready","version":3,"error":null}))), Some(Step::Ready { path: path.into(), note: None }));
    assert_eq!(step_state(&item(json!({"path":path,"state":"pending","version":3,"error":null}))), Some(Step::Pending));
    assert_eq!(
        step_state(&item(json!({"path":path,"state":"missing","version":3,"error":"the export ran out of time"}))),
        Some(Step::Missing { error: Some("the export ran out of time".into()) })
    );
    assert_eq!(step_state(&item(json!({"path":path,"state":"off"}))), Some(Step::Off));
    // No STEP kept (not a design, an older server) or an answer it can't read: nothing shown.
    for step in [Value::Null, json!({"state":"ready"}), json!({"path":path,"state":"later"})] {
        assert_eq!(step_state(&item(step)), None);
    }
    assert_eq!(step_state(&json!({"path":"teams/fixtures/Plate.solidcraft"})), None);

    // On the file's page: a download link only when it's made, and the error as text.
    let page = |step: Value| {
        let data =
            json!({"files":[],"item":{"path":"teams/fixtures/Plate.solidcraft","kind":"file","can":{"view":true,"download":true},"step":step}});
        render(&Page::parse("/teams/file", "?team=fixtures&path=teams%2Ffixtures%2FPlate.solidcraft"), &me(), &data, &team)
    };
    let ready = page(json!({"path":path,"state":"ready","version":3}));
    assert!(
        ready.contains("STEP: made for the newest version.")
            && ready.contains("href=\"/api/v1/files/teams/fixtures/Plate%2Estep\" download>Download STEP</a>"),
        "{ready}"
    );
    let missing = page(json!({"path":path,"state":"missing","error":"<no solid>"}));
    assert!(missing.contains("STEP: not made yet.") && missing.contains("&lt;no solid&gt;") && !missing.contains("Download STEP"), "{missing}");
    assert!(
        page(json!({"path":path,"state":"pending"})).contains("STEP: being made.")
            && page(json!({"path":path,"state":"off"})).contains("STEP: off for this team.")
    );
    if let Ok(dir) = std::env::var("SOLIDCRAFT_TEAMS_REVIEW_DIR") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        for (name, html) in [("step-file-ready", ready), ("step-file-missing", missing), ("step-team-settings", off)] {
            std::fs::write(dir.join(format!("{name}.html")), format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>SolidCraft Teams</title><style>{}</style><body>{html}</body></html>", appearance::css())).unwrap();
        }
    }
}
