//! DOM listeners and bounded, same-origin REST calls. No access tokens are persisted here.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::Value;
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Element, HtmlFormElement, HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement};

use super::{Page, escape, form_value, path_url, render, segment};

thread_local! { static LINK_PASSWORD: RefCell<String> = const { RefCell::new(String::new()) }; }

const MAX_JSON: usize = 16 * 1024 * 1024;
/// A finished version compare carries both versions' meshes; the server sends at most 64 MiB.
const MAX_COMPARE_JSON: usize = 96 * 1024 * 1024;
const MAX_UPLOAD: u64 = 256 * 1024 * 1024;

#[derive(Clone)]
struct App {
    root: Element,
    /// The page shown; links inside Teams change it without reloading the app.
    page: Rc<RefCell<Page>>,
    version: Rc<Cell<Option<u64>>>,
    busy: Rc<Cell<bool>>,
    confirmation: Rc<RefCell<Option<Confirmation>>>,
}

#[derive(Clone)]
enum Confirmation {
    Action(Element),
    Form(HtmlFormElement),
}

fn js_error(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| solidcraft_ui_egui::tr!("teams.browser_error", error = &format!("{e:?}")))
}
fn document() -> Option<web_sys::Document> {
    web_sys::window().and_then(|w| w.document())
}

/// Return true when this launch belongs to Teams, so the CAD canvas never takes keyboard focus.
pub fn start() -> bool {
    let Some(window) = web_sys::window() else { return false };
    let path = window.location().pathname().unwrap_or_default();
    if path.starts_with("/s/_app/") {
        return false;
    }
    if path != "/teams" && !path.starts_with("/teams/") && !path.starts_with("/s/") {
        return false;
    }
    let Some(doc) = window.document() else { return true };
    solidcraft_ui_egui::i18n::install();
    doc.set_title(solidcraft_ui_egui::tr!("teams.solidcraft_teams"));
    if let Some(viewport) = doc.query_selector("meta[name=viewport]").ok().flatten() {
        let _ = viewport.set_attribute("content", "width=device-width,initial-scale=1");
    }
    for id in ["solidcraft_canvas", "solidcraft_loading"] {
        if let Some(el) = doc.get_element_by_id(id) {
            el.remove();
        }
    }
    let Ok(style) = doc.create_element("style") else { return true };
    style.set_text_content(Some(&(format!("{}{}", super::appearance::fonts(), super::appearance::css()))));
    if let Some(head) = doc.head() {
        let _ = head.append_child(&style);
    }
    let Ok(root) = doc.create_element("div") else { return true };
    root.set_inner_html(&format!(
        "<main><h1>{translated_0}</h1><p role=\"status\">{translated_1}</p></main>",
        translated_1 = escape(solidcraft_ui_egui::tr!("teams.loading_your_teams")),
        translated_0 = escape(solidcraft_ui_egui::tr!("teams.solidcraft_teams"))
    ));
    let Some(body) = doc.body() else { return true };
    let _ = body.append_child(&root);
    let app = App {
        root,
        page: Rc::new(RefCell::new(Page::parse(&path, &window.location().search().unwrap_or_default()))),
        version: Rc::new(Cell::new(None)),
        busy: Rc::new(Cell::new(false)),
        confirmation: Rc::new(RefCell::new(None)),
    };
    app.listen();
    app.viewer_messages();
    spawn_local(async move {
        if let Err(e) = app.load().await {
            app.failure(&e);
        }
    });
    true
}

impl App {
    fn page(&self) -> Page {
        self.page.borrow().clone()
    }
    /// Shows another Teams page without reloading: a reload compiles the whole CAD app again,
    /// which takes seconds. `push` adds it to the history; without, it follows the address bar.
    fn go(&self, href: &str, push: bool) {
        let Some(window) = web_sys::window() else { return };
        if push && window.history().and_then(|h| h.push_state_with_url(&JsValue::NULL, "", Some(href))).is_err() {
            let _ = window.location().assign(href);
            return;
        }
        let location = window.location();
        let page = Page::parse(&location.pathname().unwrap_or_default(), &location.search().unwrap_or_default());
        // Back or forward to a spot on the same page (the skip link's `#page-title`): nothing to load.
        if !push && page == self.page() {
            return;
        }
        *self.page.borrow_mut() = page;
        window.scroll_to_with_x_and_y(0.0, 0.0);
        let app = self.clone();
        spawn_local(async move {
            if let Err(e) = app.load().await {
                app.failure(&e);
            }
        });
    }
    fn navigate(&self, href: &str) -> Result<(), String> {
        self.go(href, true);
        Ok(())
    }
    fn message(&self, message: &str, error: bool) {
        if let Some(el) = document().and_then(|d| d.get_element_by_id("message")) {
            el.set_text_content(Some(message));
            el.set_class_name(if error { "error" } else { "" });
            let _ = el.set_attribute("role", if error { "alert" } else { "status" });
        }
    }
    fn failure(&self, error: &str) {
        if self.page().area.starts_with("public") && document().and_then(|d| d.get_element_by_id("message")).is_none() {
            self.root.set_inner_html(&format!(
                "<main><h1>{}</h1><div id=\"message\" role=\"alert\"></div><p><a href=\"/s/{}\">{}</a></p></main>",
                escape(solidcraft_ui_egui::tr!("teams.shared_design")),
                segment(&self.page().path),
                escape(solidcraft_ui_egui::tr!("teams.try_again"))
            ));
        }
        if document().and_then(|d| d.get_element_by_id("message")).is_none() {
            self.root.set_inner_html(&format!("<main><h1>{translated_0}</h1><div id=\"message\" role=\"alert\"></div><p><a href=\"/teams\">{translated_1}</a> · <a href=\"/oauth2/sign_in?rd=%2Fteams\">{translated_2}</a></p></main>", translated_2 = escape(solidcraft_ui_egui::tr!("teams.sign_in")), translated_1 = escape(solidcraft_ui_egui::tr!("teams.try_again")), translated_0 = escape(solidcraft_ui_egui::tr!("teams.solidcraft_teams"))));
        }
        self.message(error, true);
    }
    async fn load(&self) -> Result<(), String> {
        let shown = self.page();
        if shown.area.starts_with("public") {
            let data = match request("GET", &shown.endpoint(), None, None).await {
                Ok(value) => value,
                Err(error) if error == "password" => {
                    serde_json::json!({"password_required":true,"invalid_password":LINK_PASSWORD.with(|p|!p.borrow().is_empty())})
                }
                Err(error) => return Err(error),
            };
            let mut data = data;
            if super::text(&data, "kind") == "folder" && shown.area != "public-file" {
                let listing = request("GET", &format!("/s/{}/folder?path={}", segment(&shown.path), segment(&shown.user)), None, None).await?;
                set_field(&mut data, "listing", listing)?;
            }
            if self.page() != shown {
                return Ok(());
            }
            self.root.set_inner_html(&render(&shown, &Value::Null, &data, &Value::Null));
            return Ok(());
        }
        let mut me = request("GET", "/me", None, None).await?;
        if let Ok(notifications) = request("GET", "/notifications", None, None).await {
            set_field(&mut me, "notifications", notifications)?;
        }
        let me_version = me["version"].as_u64();
        let endpoint = shown.endpoint();
        let mut data = request("GET", &endpoint, None, None).await?;
        if shown.area == "item" {
            let area = match data.get("kind").and_then(Value::as_str) {
                Some("file") => "file",
                Some("folder") => "folder",
                _ => return Err(solidcraft_ui_egui::tr!("teams.the_server_returned_an_invalid_item_kind").into()),
            };
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("path", &shown.path);
            return self.navigate(&format!("/teams/{area}?{}", query.finish()));
        }
        if shown.area == "file" {
            let mut item = data;
            if !item.is_object() {
                return Err(solidcraft_ui_egui::tr!("teams.the_server_returned_invalid_item_metadata").into());
            }
            if item["can"]["delete"].as_bool() == Some(true) {
                set_field(&mut item, "etag", serde_json::json!(file_etag(&shown.path).await?))?;
            }
            let comments = request("GET", &format!("/comments/{}", path_url(&shown.path)), None, None).await?;
            data = serde_json::json!({"item":item,"comments":comments});
        } else if shown.area == "folder" && !shown.path.is_empty() {
            let item = request("GET", &format!("/item/{}", path_url(&shown.path)), None, None).await?;
            if !item.is_object() {
                return Err(solidcraft_ui_egui::tr!("teams.the_server_returned_invalid_item_metadata").into());
            }
            set_field(&mut data, "item", item)?;
            if !super::text(&data["item"], "team").is_empty() {
                let owners = request("GET", &format!("/owners/{}", path_url(&shown.path)), None, None).await?;
                set_field(&mut data, "owners", owners)?;
            }
        } else if matches!(shown.area.as_str(), "settings" | "permissions" | "members") {
            let catalog = request("GET", "/abilities", None, None).await?;
            set_field(&mut data, "ability_catalog", catalog)?;
            if shown.area == "members" && data["guest"].as_bool() != Some(true) {
                let project = shown
                    .path
                    .strip_prefix(&format!("teams/{}/", shown.team))
                    .and_then(|p| p.split('/').next())
                    .filter(|id| data["projects"].get(*id).is_some())
                    .unwrap_or("");
                let endpoint = format!(
                    "/teams/{}/members/effective{}",
                    segment(&shown.team),
                    if project.is_empty() { String::new() } else { format!("?project={}", segment(project)) }
                );
                let members = request("GET", &endpoint, None, None).await?;
                set_field(&mut data, "effective_members", members)?;
            }
        }
        if shown.area == "admin/git" {
            let preview = if shown.path.is_empty() {
                Value::Null
            } else {
                request("GET", &format!("/admin/git/import?host={}", segment(&shown.path)), None, None).await?
            };
            data = serde_json::json!({"hosts": data, "preview": preview});
        }
        if matches!(shown.area.as_str(), "team" | "settings" | "tokens") {
            self.git_details(&shown, &mut data).await?;
        }
        if shown.area == "admin/user" || shown.area == "admin/users" {
            let teams = request("GET", "/teams", None, None).await?;
            let catalog = request("GET", "/abilities", None, None).await?;
            set_field(&mut data, "assignment_teams", teams)?;
            set_field(&mut data, "ability_catalog", catalog)?;
        }
        let team = if shown.team.is_empty() {
            Value::Null
        } else if matches!(shown.area.as_str(), "team" | "settings" | "members" | "permissions") {
            data.clone()
        } else {
            request("GET", &format!("/teams/{}", segment(&shown.team)), None, None).await?
        };
        // Another page was opened while this one loaded: that one shows instead.
        if self.page() != shown {
            return Ok(());
        }
        self.version.set(data["version"].as_u64().or(team["version"].as_u64()).or(me_version));
        self.root.set_inner_html(&render(&shown, &me, &data, &team));
        if let Some(heading) = document().and_then(|d| d.get_element_by_id("page-title")).and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = heading.focus();
        }
        if web_sys::window().and_then(|w| w.location().hash().ok()).as_deref() == Some("#share-item")
            && let Some(share) = document().and_then(|d| d.get_element_by_id("share-item")).and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            share.scroll_into_view();
            let _ = share.focus();
        }
        Ok(())
    }
    /// The Git hosts, and on a team's page its repositories and each linked project's status.
    /// A server without Git hosts, or one that refuses, leaves the page as it was.
    async fn git_details(&self, shown: &Page, data: &mut Value) -> Result<(), String> {
        let Ok(hosts) = request("GET", "/git/hosts", None, None).await else { return Ok(()) };
        if !data.is_object() || super::rows(&hosts).is_empty() {
            return Ok(());
        }
        set_field(data, "git_hosts", hosts)?;
        if shown.area != "team" {
            return Ok(());
        }
        let team = segment(&shown.team);
        let host = super::text(&data["git"], "host").to_string();
        if !host.is_empty()
            && let Ok(repos) = request("GET", &format!("/git/hosts/{}/repos?team={team}", segment(&host)), None, None).await
        {
            set_field(data, "git_repos", repos)?;
        }
        let linked = super::git::linked_projects(data);
        let mut status = serde_json::Map::new();
        for id in linked {
            if let Ok(s) = request("GET", &format!("/git/status/{}", path_url(&format!("teams/{}/{id}", shown.team))), None, None).await {
                status.insert(id, s);
            }
        }
        set_field(data, "git_status", Value::Object(status))
    }
    fn send_pin(&self, point: Value) {
        if let Some(frame) = self
            .root
            .query_selector("iframe.mesh-viewer")
            .ok()
            .flatten()
            .and_then(|e| e.dyn_into::<web_sys::HtmlIFrameElement>().ok())
            .and_then(|f| f.content_window())
            && let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok())
        {
            let _ = frame.post_message(&JsValue::from_str(&serde_json::json!({"type":"solidcraft.pin","point":point}).to_string()), &origin);
        }
    }
    fn viewer_messages(&self) {
        let app = self.clone();
        let handler = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let Some(w) = web_sys::window() else { return };
            let Ok(origin) = w.location().origin() else { return };
            if event.origin() != origin {
                return;
            }
            let Some(frame) = app
                .root
                .query_selector("iframe.mesh-viewer")
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<web_sys::HtmlIFrameElement>().ok())
                .and_then(|f| f.content_window())
            else {
                return;
            };
            if !event.source().is_some_and(|s| js_sys::Object::is(s.as_ref(), frame.as_ref())) {
                return;
            }
            let Some(value) = event.data().as_string().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return };
            if value["type"] == "solidcraft.preview.ready" && app.page().area.starts_with("public") {
                let password = LINK_PASSWORD.with(|p| p.borrow().clone());
                let _ = frame
                    .post_message(&JsValue::from_str(&serde_json::json!({"type":"solidcraft.preview","password":password}).to_string()), &origin);
            }
            if value["type"] == "solidcraft.pin"
                && let Some(point) = super::collaboration::pin(&value["point"])
            {
                if let Some(input) = app.root.query_selector("input[name=_pin]").ok().flatten().and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                    input.set_value(&serde_json::json!(point).to_string());
                }
                if let Some(label) = document().and_then(|d| d.get_element_by_id("comment-pin")) {
                    label.set_text_content(Some(&format!("{:.2}, {:.2}, {:.2} mm", point[0], point[1], point[2])));
                }
            }
        });
        if let Some(w) = web_sys::window() {
            let _ = w.add_event_listener_with_callback("message", handler.as_ref().unchecked_ref());
        }
        handler.forget();
    }
    fn listen(&self) {
        let app = self.clone();
        let submit = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            let Some(form) = event.target().and_then(|t| t.dyn_into::<HtmlFormElement>().ok()) else { return };
            if !form.has_attribute("data-method") {
                return;
            }
            event.prevent_default();
            let app = app.clone();
            spawn_local(async move {
                app.submit(form).await;
            });
        });
        let _ = self.root.add_event_listener_with_callback("submit", submit.as_ref().unchecked_ref());
        submit.forget();
        let app = self.clone();
        let click = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            let Some(target) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else { return };
            if target.closest("[data-copy-link]").ok().flatten().is_some() {
                if let Some(input) =
                    document().and_then(|d| d.get_element_by_id("created-link-url")).and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                {
                    input.select();
                    let app = app.clone();
                    let url = input.value();
                    spawn_local(async move {
                        if let Some(w) = web_sys::window()
                            && JsFuture::from(w.navigator().clipboard().write_text(&url)).await.is_err()
                        {
                            app.failure(solidcraft_ui_egui::tr!("teams.share_link"));
                        }
                    });
                }
                return;
            }
            if let Some(pin) = target.closest("[data-focus-pin]").ok().flatten() {
                let point = pin.get_attribute("data-focus-pin").and_then(|s| serde_json::from_str::<Value>(&s).ok());
                if let Some(point) = point {
                    app.send_pin(point);
                }
                return;
            }
            if target.closest("[data-clear-pin]").ok().flatten().is_some() {
                if let Some(input) = app.root.query_selector("input[name=_pin]").ok().flatten().and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                    input.set_value("");
                }
                if let Some(label) = document().and_then(|d| d.get_element_by_id("comment-pin")) {
                    label.set_text_content(None);
                }
                app.send_pin(Value::Null);
                return;
            }
            if let Some(link) = target.closest("[data-public-path]").ok().flatten() {
                event.prevent_default();
                let app = app.clone();
                let path = link.get_attribute("data-public-path").unwrap_or_default();
                let kind = link.get_attribute("data-public-kind").unwrap_or_default();
                spawn_local(async move {
                    let result = async {
                        let mut page = app.page();
                        page.user = path;
                        page.area = if kind == "file" { "public-file".into() } else { "public".into() };
                        let mut data = request("GET", &app.page().endpoint(), None, None).await?;
                        if kind != "file" {
                            let listing =
                                request("GET", &format!("/s/{}/folder?path={}", segment(&page.path), segment(&page.user)), None, None).await?;
                            set_field(&mut data, "listing", listing)?;
                        }
                        app.root.set_inner_html(&render(&page, &Value::Null, &data, &Value::Null));
                        Ok::<(), String>(())
                    }
                    .await;
                    if let Err(e) = result {
                        app.failure(&e);
                    }
                });
                return;
            }
            if let Some(button) = target.closest("[data-link-download]").ok().flatten() {
                let app = app.clone();
                let endpoint = button.get_attribute("data-link-download").unwrap_or_default();
                let name = button.get_attribute("data-link-name").unwrap_or_else(|| "design.sc".into());
                spawn_local(async move {
                    if let Err(e) = public_download(&endpoint, &name).await {
                        app.failure(&e);
                    }
                });
                return;
            }
            if let Some(link) = target.closest("a[href^='/teams']").ok().flatten() {
                // A new tab, a window or a download stays the browser's.
                let plain = event
                    .dyn_ref::<web_sys::MouseEvent>()
                    .is_none_or(|m| web_sys::MouseEvent::button(m) == 0 && !(m.ctrl_key() || m.meta_key() || m.shift_key() || m.alt_key()));
                if plain && !link.has_attribute("target") && !link.has_attribute("download") {
                    event.prevent_default();
                    app.go(&link.get_attribute("href").unwrap_or_default(), true);
                }
                return;
            }
            if target.closest("[data-cancel-confirm]").ok().flatten().is_some() {
                app.cancel_confirmation();
                return;
            }
            if target.closest("[data-accept-confirm]").ok().flatten().is_some() {
                let pending = app.confirmation.try_borrow_mut().ok().and_then(|mut p| p.take());
                if let Some(panel) = document().and_then(|d| d.get_element_by_id("confirmation")) {
                    panel.remove();
                }
                let app = app.clone();
                spawn_local(async move {
                    match pending {
                        Some(Confirmation::Action(button)) => app.button_now(button).await,
                        Some(Confirmation::Form(form)) => app.submit_now(form).await,
                        None => {}
                    }
                });
                return;
            }
            if let Some(edit) = target.closest("[data-edit-group]").ok().flatten() {
                if let Some(form) = app.root.query_selector("form[data-group-roles]").ok().flatten() {
                    if let Some(group) = form.query_selector("input[name=_group]").ok().flatten().and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                    {
                        group.set_value(&edit.get_attribute("data-edit-group").unwrap_or_default());
                        let _ = group.focus();
                    }
                    if let Some(role) = form.query_selector("select[name=role]").ok().flatten().and_then(|e| e.dyn_into::<HtmlSelectElement>().ok()) {
                        role.set_value(&edit.get_attribute("data-group-role").unwrap_or_default());
                    }
                }
                return;
            }
            if let Some(edit) = target.closest("[data-edit-member]").ok().flatten() {
                if let Some(panel) = app.root.query_selector(".member-editor").ok().flatten() {
                    if let Some(user) = panel.query_selector("input[name=_user]").ok().flatten().and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                        user.set_value(&edit.get_attribute("data-edit-member").unwrap_or_default());
                        let _ = user.focus();
                    }
                    if let Some(role) = panel.query_selector("select[name=role]").ok().flatten().and_then(|e| e.dyn_into::<HtmlSelectElement>().ok())
                    {
                        role.set_value(&edit.get_attribute("data-member-role").unwrap_or_default());
                    }
                    if let Some(summary) = panel.query_selector("[data-member-role-summary]").ok().flatten() {
                        summary.set_text_content(Some(&solidcraft_ui_egui::tr!(
                            "teams.role_member",
                            user = &edit.get_attribute("data-edit-member").unwrap_or_default(),
                            role = super::role_label(&edit.get_attribute("data-member-role").unwrap_or_default())
                        )));
                    }
                }
                return;
            }
            if let Some(remove) = target.closest("[data-remove-team]").ok().flatten() {
                if let Some(row) = remove.closest("[data-team-assignment]").ok().flatten() {
                    row.remove();
                }
                return;
            }
            if let Some(add) = target.closest("[data-add-team]").ok().flatten() {
                if let Some(picker) = add.closest("[data-team-picker]").ok().flatten() {
                    let team = picker.query_selector("[data-team-choice]").ok().flatten().and_then(|e| e.dyn_into::<HtmlSelectElement>().ok());
                    let role = picker.query_selector("[data-role-choice]").ok().flatten().and_then(|e| e.dyn_into::<HtmlSelectElement>().ok());
                    if let (Some(team), Some(role)) = (team, role) {
                        if team.value().is_empty() || role.value().is_empty() {
                            return;
                        }
                        let name = team.selected_options().item(0).and_then(|n| n.text_content()).unwrap_or_default();
                        if let Some(rows) = picker.query_selector("[data-team-assignments]").ok().flatten() {
                            if let Ok(existing) = rows.query_selector_all("[data-team-assignment]") {
                                for i in 0..existing.length() {
                                    if let Some(row) = existing.item(i).and_then(|n| n.dyn_into::<Element>().ok())
                                        && row.get_attribute("data-team-assignment").as_deref() == Some(team.value().as_str())
                                    {
                                        row.remove();
                                    }
                                }
                            }
                            let _ = rows.insert_adjacent_html("beforeend", &super::assignment_row(&team.value(), &name, &role.value()));
                        }
                    }
                }
                return;
            }
            if target.closest("#upload-button").ok().flatten().is_some() {
                let files = document()
                    .and_then(|d| d.get_element_by_id("upload"))
                    .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                    .and_then(|e| e.files());
                if let Some(files) = files {
                    let app = app.clone();
                    spawn_local(async move {
                        app.upload(files).await;
                    });
                }
                return;
            }
            let Some(button) = target.closest("button[data-method]").ok().flatten() else { return };
            event.prevent_default();
            let app = app.clone();
            spawn_local(async move {
                app.run_action(button).await;
            });
        });
        let _ = self.root.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
        click.forget();
        let app = self.clone();
        let history = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| app.go("", false));
        if let Some(window) = web_sys::window() {
            let _ = window.add_event_listener_with_callback("popstate", history.as_ref().unchecked_ref());
        }
        history.forget();
        let app = self.clone();
        let change = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            let Some(select) = event.target().and_then(|t| t.dyn_into::<HtmlSelectElement>().ok()) else { return };
            if !select.has_attribute("data-team-choice") {
                return;
            }
            let Some(picker) = select.closest("[data-team-picker]").ok().flatten() else { return };
            let app = app.clone();
            spawn_local(async move {
                if let Err(e) = app.team_roles(picker, select).await {
                    app.failure(&e);
                }
            });
        });
        let _ = self.root.add_event_listener_with_callback("change", change.as_ref().unchecked_ref());
        change.forget();
        let app = self.clone();
        let keys = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
            if event.key() == "Enter"
                && let Some(input) = event.target().and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                && input.type_() == "checkbox"
                && !input.disabled()
            {
                event.prevent_default();
                input.set_checked(!input.checked());
            }
            if event.key() == "Escape" && document().and_then(|d| d.get_element_by_id("confirmation")).is_some() {
                event.prevent_default();
                app.cancel_confirmation();
            } else if event.key() == "Escape"
                && let Some(menu) = event.target().and_then(|t| t.dyn_into::<Element>().ok()).and_then(|e| e.closest("details[open]").ok().flatten())
            {
                event.prevent_default();
                let _ = menu.remove_attribute("open");
                if let Some(summary) = menu.query_selector("summary").ok().flatten().and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
                    let _ = summary.focus();
                }
            }
        });
        let _ = self.root.add_event_listener_with_callback("keydown", keys.as_ref().unchecked_ref());
        keys.forget();
        let toggle = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            let Some(menu) =
                event.target().and_then(|t| t.dyn_into::<Element>().ok()).filter(|e| e.has_attribute("data-item-menu") && e.has_attribute("open"))
            else {
                return;
            };
            let Some(path) = menu.get_attribute("data-item-menu") else { return };
            spawn_local(async move {
                let item = request("GET", &format!("/item/{}", path_url(&path)), None, None).await;
                let allowed =
                    item.ok().is_some_and(|item| ["share_view", "share_read", "share_write"].iter().any(|a| item["can"][a].as_bool() == Some(true)));
                if let Some(share) = menu.query_selector("[data-row-share]").ok().flatten() {
                    if allowed {
                        let _ = share.remove_attribute("hidden");
                    } else {
                        let _ = share.set_attribute("hidden", "");
                    }
                }
            });
        });
        let _ = self.root.add_event_listener_with_callback_and_bool("toggle", toggle.as_ref().unchecked_ref(), true);
        toggle.forget();
        let on_image_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            let Some(img) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else { return };
            if img.tag_name() != "IMG" {
                return;
            }
            if let Some(preview) = img.closest(".file-preview").ok().flatten() {
                let _ = img.set_attribute("hidden", "");
                if let Some(note) = preview.query_selector("p").ok().flatten() {
                    note.set_text_content(Some(solidcraft_ui_egui::tr!("teams.no_thumbnail_is_available")));
                }
            }
        });
        let _ = self.root.add_event_listener_with_callback_and_bool("error", on_image_error.as_ref().unchecked_ref(), true);
        on_image_error.forget();
        for event_name in ["dragover", "dragleave", "drop"] {
            let app = self.clone();
            let listener = Closure::<dyn FnMut(web_sys::DragEvent)>::new(move |event: web_sys::DragEvent| {
                let Some(zone) = event.target().and_then(|t| t.dyn_into::<Element>().ok()).and_then(|e| e.closest("[data-upload]").ok().flatten())
                else {
                    return;
                };
                event.prevent_default();
                zone.set_class_name(if event.type_() == "dragover" { "dropzone dragover" } else { "dropzone" });
                if event.type_() == "drop"
                    && let Some(files) = event.data_transfer().and_then(|t| t.files())
                {
                    let app = app.clone();
                    spawn_local(async move {
                        app.upload(files).await;
                    });
                }
            });
            let _ = self.root.add_event_listener_with_callback(event_name, listener.as_ref().unchecked_ref());
            listener.forget();
        }
    }
    fn confirm(&self, action: Confirmation, message: &str, label: &str) {
        if self.busy.get() {
            return;
        }
        if let Ok(mut pending) = self.confirmation.try_borrow_mut() {
            *pending = Some(action);
        } else {
            return;
        }
        if let Some(old) = document().and_then(|d| d.get_element_by_id("confirmation")) {
            old.remove();
        }
        if let Some(main) = self.root.query_selector("main").ok().flatten() {
            let _=main.insert_adjacent_html("afterbegin", &format!("<section id=\"confirmation\" class=\"confirmation\" role=\"alertdialog\" aria-labelledby=\"confirm-title\" aria-describedby=\"confirm-description\"><h2 id=\"confirm-title\">{}</h2><p id=\"confirm-description\">{}</p><div class=\"form-footer\"><button type=\"button\" data-cancel-confirm>{translated_0}</button><button type=\"button\" class=\"danger\" data-accept-confirm>{}</button></div></section>",escape(label),escape(message),escape(label), translated_0 = escape(solidcraft_ui_egui::tr!("teams.cancel"))));
            if let Some(cancel) = main.query_selector("[data-cancel-confirm]").ok().flatten().and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = cancel.focus();
            }
        }
    }
    fn cancel_confirmation(&self) {
        let pending = self.confirmation.try_borrow_mut().ok().and_then(|mut p| p.take());
        if let Some(panel) = document().and_then(|d| d.get_element_by_id("confirmation")) {
            panel.remove();
        }
        let origin = match pending {
            Some(Confirmation::Action(b)) => Some(b),
            Some(Confirmation::Form(f)) => f.query_selector("button[type=submit]").ok().flatten(),
            None => None,
        };
        if let Some(origin) = origin.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = origin.focus();
        }
    }
    async fn team_roles(&self, picker: Element, team: HtmlSelectElement) -> Result<(), String> {
        let role = picker
            .query_selector("[data-role-choice]")
            .map_err(js_error)?
            .ok_or(solidcraft_ui_egui::tr!("teams.missing_role_picker"))?
            .dyn_into::<HtmlSelectElement>()
            .map_err(|e| js_error(e.into()))?;
        let add = picker.query_selector("[data-add-team]").map_err(js_error)?.ok_or(solidcraft_ui_egui::tr!("teams.missing_add_button"))?;
        let status = picker.query_selector("[data-picker-status]").map_err(js_error)?;
        role.set_disabled(true);
        let _ = add.set_attribute("disabled", "");
        role.set_inner_html(&format!(
            "<option value=\"\">{translated_0}</option>",
            translated_0 = escape(solidcraft_ui_egui::tr!("teams.choose_a_team_first"))
        ));
        let id = team.value();
        if id.is_empty() {
            return Ok(());
        }
        if let Some(status) = &status {
            status.set_text_content(Some(solidcraft_ui_egui::tr!("teams.loading_team_permissions")));
        }
        let detail = request("GET", &format!("/teams/{}", segment(&id)), None, None).await?;
        if team.value() != id {
            return Ok(());
        }
        let catalog: Value = serde_json::from_str(&picker.get_attribute("data-catalog").unwrap_or_default())
            .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_ability_catalog"))?;
        let roles = super::grantable_team_roles(
            picker.get_attribute("data-admin").as_deref() == Some("true"),
            picker.get_attribute("data-user-manager").as_deref() == Some("true"),
            &detail,
            &catalog,
        );
        let html = roles
            .iter()
            .map(|r| format!("<option value=\"{}\">{}</option>", escape(r), escape(&super::role_choice(r, &detail, &catalog))))
            .collect::<String>();
        role.set_inner_html(&html);
        role.set_disabled(roles.is_empty());
        if !roles.is_empty() {
            let _ = add.remove_attribute("disabled");
        }
        if let Some(status) = status {
            status.set_text_content(Some(if roles.is_empty() {
                solidcraft_ui_egui::tr!("teams.you_cannot_assign_a_role_in_this_team")
            } else {
                solidcraft_ui_egui::tr!("teams.roles_follow_this_team_s_configured_permissions")
            }));
        }
        Ok(())
    }
    fn begin(&self) -> bool {
        if self.busy.replace(true) {
            return false;
        }
        let _ = self.root.set_attribute("aria-busy", "true");
        if let Ok(buttons) = self.root.query_selector_all("button") {
            for i in 0..buttons.length() {
                if let Some(button) = buttons.item(i).and_then(|e| e.dyn_into::<Element>().ok())
                    && !button.has_attribute("disabled")
                {
                    let _ = button.set_attribute("data-busy-disabled", "");
                    let _ = button.set_attribute("disabled", "");
                }
            }
        }
        true
    }
    fn end(&self) {
        self.busy.set(false);
        let _ = self.root.remove_attribute("aria-busy");
        if let Ok(buttons) = self.root.query_selector_all("button[data-busy-disabled]") {
            for i in 0..buttons.length() {
                if let Some(button) = buttons.item(i).and_then(|e| e.dyn_into::<Element>().ok()) {
                    let _ = button.remove_attribute("data-busy-disabled");
                    let _ = button.remove_attribute("disabled");
                }
            }
        }
    }
    async fn submit(&self, form: HtmlFormElement) {
        if form.get_attribute("data-method").as_deref() == Some("DELETE")
            && form.get_attribute("data-endpoint").is_some_and(|p| p.starts_with("/admin/users/"))
        {
            self.confirm(
                Confirmation::Form(form),
                solidcraft_ui_egui::tr!("teams.delete_this_disabled_user_and_move_their_home_using_the_selected_option_this_action_cannot_be"),
                solidcraft_ui_egui::tr!("teams.delete_user"),
            );
            return;
        }
        self.submit_now(form).await;
    }
    async fn submit_now(&self, form: HtmlFormElement) {
        if !self.begin() {
            return;
        }
        let result = self.submit_inner(&form).await;
        self.end();
        if let Err(error) = result {
            self.failure(&error);
        }
    }
    async fn submit_inner(&self, form: &HtmlFormElement) -> Result<(), String> {
        let elements = form.query_selector_all("input[name],select[name],textarea[name]").map_err(js_error)?;
        let mut fields = Vec::new();
        for i in 0..elements.length() {
            let Some(el) = elements.item(i).and_then(|n| n.dyn_into::<Element>().ok()) else { continue };
            let name = el.get_attribute("name").unwrap_or_default();
            let (value, kind) = if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
                if input.type_() == "checkbox" {
                    (input.checked().to_string(), "bool".into())
                } else {
                    (input.value(), super::input_kind(&name).into())
                }
            } else if let Some(select) = el.dyn_ref::<HtmlSelectElement>() {
                (select.value(), "text".into())
            } else if let Some(area) = el.dyn_ref::<HtmlTextAreaElement>() {
                (area.value(), el.get_attribute("data-kind").unwrap_or_default())
            } else {
                continue;
            };
            fields.push((name, value, kind));
        }
        let value = |key: &str| fields.iter().find(|(n, _, _)| n == key).map(|(_, v, _)| v.clone()).unwrap_or_default();
        if let Some(host) = form.get_attribute("data-git-import") {
            return self.git_import(form, &host).await;
        }
        let method = form.get_attribute("data-method").unwrap_or_default();
        let mut endpoint = form.get_attribute("data-endpoint").unwrap_or_default();
        if (self.page().area.starts_with("public") || (method == "POST" && endpoint.ends_with("/links")))
            && !value("password").is_empty()
            && !solidcraft_ui_egui::team_protocol::link_password_valid(&value("password"))
        {
            return Err(solidcraft_ui_egui::tr!("teams.link_password_length").into());
        }
        endpoint = endpoint.replace("{user}", &segment(&value("_user")));
        if endpoint.contains("{folder}") {
            let folder = value("_folder");
            if folder.is_empty() || folder.contains(['/', '\\']) || folder == "." || folder == ".." {
                return Err(solidcraft_ui_egui::tr!("teams.enter_one_folder_name").into());
            }
            endpoint = endpoint.replace("{folder}", &path_url(&crate::server::join(&self.page().path, &folder)));
        }
        if method == "DELETE" && !value("_home").is_empty() {
            let home = if value("_home") == "transfer" { format!("transfer:{}", value("_transfer")) } else { value("_home") };
            endpoint += &format!("?home={}", segment(&home));
        }
        if self.page().area.starts_with("public") {
            LINK_PASSWORD.with(|p| *p.borrow_mut() = value("password"));
            self.load().await?;
            return Ok(());
        }
        let mut body = form_value(&fields)?;
        if endpoint.ends_with("/links") && method == "POST" {
            set_field(&mut body, "mode", serde_json::json!(if value("_download") == "true" { "download" } else { "view" }))?;
            if value("password").is_empty()
                && let Some(b) = body.as_object_mut()
            {
                b.remove("password");
            }
            if !value("_expires").is_empty() {
                let seconds = js_sys::Date::new(&JsValue::from_str(&value("_expires"))).get_time() / 1000.0;
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(solidcraft_ui_egui::tr!("teams.link_expiry").into());
                }
                set_field(&mut body, "expires", serde_json::json!(seconds as u64))?;
            }
        }
        if endpoint.starts_with("/comments/") && ["_pin_x", "_pin_y", "_pin_z"].iter().any(|k| !value(k).is_empty()) {
            let p = [value("_pin_x"), value("_pin_y"), value("_pin_z")].map(|v| v.parse::<f64>());
            let [Ok(x), Ok(y), Ok(z)] = p else {
                return Err(solidcraft_ui_egui::tr!("teams.pin_coordinates").into());
            };
            let point = serde_json::json!([x, y, z]);
            if super::collaboration::pin(&point).is_none() {
                return Err(solidcraft_ui_egui::tr!("teams.pin_coordinates").into());
            }
            set_field(&mut body, "pin", serde_json::json!({"point":point}))?;
        } else if endpoint.starts_with("/comments/") && !value("_pin").is_empty() {
            let point: Value = serde_json::from_str(&value("_pin")).map_err(|_| solidcraft_ui_egui::tr!("teams.pin_help"))?;
            if super::collaboration::pin(&point).is_none() {
                return Err(solidcraft_ui_egui::tr!("teams.pin_help").into());
            }
            set_field(&mut body, "pin", serde_json::json!({"point":point}))?;
        }
        if let Some(groups) = form.get_attribute("data-group-roles") {
            let mut groups: Value = serde_json::from_str(&groups).map_err(|_| solidcraft_ui_egui::tr!("teams.expected_an_object_for_form_values"))?;
            let group = value("_group");
            let group = group.trim();
            if group.is_empty() {
                return Err(solidcraft_ui_egui::tr!("teams.enter_group_name").into());
            }
            set_field(&mut groups, group, serde_json::json!(value("role")))?;
            body = serde_json::json!({"group_roles":groups});
        }
        if let Some(members) = form.get_attribute("data-project-members") {
            let mut members: Value = serde_json::from_str(&members).map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_ability_catalog"))?;
            let user = value("_user");
            if user.is_empty() {
                return Err(solidcraft_ui_egui::tr!("teams.user_id").into());
            }
            set_field(&mut members, &user, serde_json::json!(value("role")))?;
            body = serde_json::json!({"members":members});
        }
        if method == "GET" {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for (key, value, _) in &fields {
                if !value.is_empty() {
                    query.append_pair(key, value);
                }
            }
            let data = request("GET", &format!("{endpoint}?{}", query.finish()), None, None).await?;
            if let Some(main) = self.root.query_selector("main").ok().flatten() {
                // Only the result table changes: keep filter fields and keyboard focus in place.
                if let Some(table) = main.query_selector(".table-wrap").ok().flatten() {
                    table.remove();
                }
                let result = super::audit_table(&data);
                main.insert_adjacent_html("beforeend", &result).map_err(js_error)?;
            }
            self.message(solidcraft_ui_egui::tr!("teams.filters_applied"), false);
            return Ok(());
        }
        let version = form.get_attribute("data-version").and_then(|v| v.parse::<u64>().ok()).or(self.version.get());
        let response = request(&method, &endpoint, Some(&body), version).await?;
        if endpoint.ends_with("/links") && method == "POST" {
            if let Some(el) = document().and_then(|d| d.get_element_by_id("created-link")) {
                let url = super::text(&response, "url");
                if !url.starts_with("/s/") {
                    return Err(solidcraft_ui_egui::tr!("teams.request_refused").into());
                }
                let origin = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?.location().origin().map_err(js_error)?;
                let absolute = format!("{origin}{url}");
                self.message("", false);
                el.set_inner_html(&format!(
                    "<p>{}</p><label>{}<input readonly value=\"{}\" id=\"created-link-url\"></label><button type=\"button\" data-copy-link>{}</button><a href=\"{}\">{}</a>",
                    escape(solidcraft_ui_egui::tr!("teams.copy_link_now")),
                    escape(solidcraft_ui_egui::tr!("teams.share_link")),escape(&absolute),escape(solidcraft_ui_egui::tr!("ui.copy")),escape(url),escape(solidcraft_ui_egui::tr!("ui.open"))
                ));
            }
            return Ok(());
        }
        if endpoint == "/tokens" && method == "POST" {
            self.show_result(&response, solidcraft_ui_egui::tr!("teams.created_copy_the_token_before_leaving_this_page"));
            return Ok(());
        }
        if method == "DELETE" && endpoint.starts_with("/admin/users/") {
            return self.navigate("/teams/admin/users");
        }
        if endpoint.ends_with(":approve")
            && let Some(id) = response.get("id").and_then(Value::as_str)
            && id != self.page().user.as_str()
        {
            return self.navigate(&format!("/teams/admin/user?user={}", segment(id)));
        }
        if method == "POST" && endpoint.starts_with("/files/") && endpoint.ends_with(":move") {
            let path = response
                .get("path")
                .and_then(Value::as_str)
                .ok_or(solidcraft_ui_egui::tr!("teams.the_server_did_not_return_the_moved_item_s_path"))?;
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("path", path);
            if !self.page().team.is_empty() && path.starts_with(&format!("teams/{}/", self.page().team)) {
                query.append_pair("team", &self.page().team);
            }
            return self.navigate(&format!("/teams/{}?{}", if self.page().area == "file" { "file" } else { "folder" }, query.finish()));
        }
        self.reload_after(&endpoint).await?;
        self.show_result(&response, solidcraft_ui_egui::tr!("teams.saved"));
        Ok(())
    }
    /// Sends what was ticked in the import preview, then shows each result above the new preview.
    async fn git_import(&self, form: &HtmlFormElement, host: &str) -> Result<(), String> {
        let ticked = |selector: &str, attribute: &str| -> Result<Vec<(String, String)>, String> {
            let list = form.query_selector_all(selector).map_err(js_error)?;
            Ok((0..list.length())
                .filter_map(|i| list.item(i).and_then(|n| n.dyn_into::<HtmlInputElement>().ok()))
                .filter(|input| input.checked() && !input.disabled())
                .map(|input| (input.get_attribute("data-org").unwrap_or_default(), input.get_attribute(attribute).unwrap_or_default()))
                .collect())
        };
        let orgs = ticked("input[data-pick-org]", "data-pick-org")?.into_iter().map(|(_, org)| org).collect::<Vec<_>>();
        let repos = ticked("input[data-pick-repo]", "data-pick-repo")?;
        let people = ticked("input[data-pick-people]", "data-pick-people")?.into_iter().map(|(_, org)| org).collect::<Vec<_>>();
        let body = super::git::import_picks(host, &orgs, &repos, &people)?;
        let reply = request("POST", "/admin/git/import", Some(&body), None).await?;
        self.load().await?;
        if let Some(el) = document().and_then(|d| d.get_element_by_id("git-import-results")) {
            el.set_inner_html(&super::git::import_results(&reply));
        }
        self.message(solidcraft_ui_egui::tr!("teams.done"), false);
        Ok(())
    }
    async fn reload_after(&self, endpoint: &str) -> Result<(), String> {
        let shown = self.page();
        if shown.area == "file"
            && endpoint.starts_with("/comments/")
            && let Some(panel) = self.root.query_selector("section.comments").map_err(js_error)?
        {
            // Keep the live viewer and camera while refreshing the thread and its permissions.
            let me = request("GET", "/me", None, None).await?;
            let item = request("GET", &format!("/item/{}", path_url(&shown.path)), None, None).await?;
            let comments = request("GET", &format!("/comments/{}", path_url(&shown.path)), None, None).await?;
            if self.page() != shown {
                return Ok(());
            }
            panel.set_outer_html(&super::collaboration::comments(&shown, &serde_json::json!({"item":item,"comments":comments}), &me));
            return Ok(());
        }
        self.load().await
    }
    fn show_result(&self, result: &Value, success: &str) {
        if let Some(secret) = result.get("token").and_then(Value::as_str).or_else(|| result.get("secret").and_then(Value::as_str)) {
            self.message(&solidcraft_ui_egui::tr!("teams.copy_token", token = secret), false);
        } else if result.get("pats_revoked").is_some() {
            self.message(
                &solidcraft_ui_egui::tr!(
                    "teams.disabled_effects",
                    tokens = &result["pats_revoked"].to_string(),
                    sessions = &result["sessions_ended"].to_string(),
                    shares = &result["shares_revoked"].to_string()
                ),
                false,
            );
        } else if success == solidcraft_ui_egui::tr!("teams.results") {
            self.message(&format!("{success}\n{}", serde_json::to_string_pretty(result).unwrap_or_default()), false);
        } else {
            self.message(success, false);
        }
    }
    async fn run_action(&self, button: Element) {
        let confirm = button.get_attribute("data-confirm").unwrap_or_default();
        if !confirm.is_empty() {
            let label = button.text_content().unwrap_or_else(|| solidcraft_ui_egui::tr!("teams.continue").into());
            self.confirm(Confirmation::Action(button), &confirm, &label);
            return;
        }
        self.button_now(button).await;
    }
    async fn button_now(&self, button: Element) {
        if !self.begin() {
            return;
        }
        let method = button.get_attribute("data-method").unwrap_or_default();
        let endpoint = button.get_attribute("data-endpoint").unwrap_or_default();
        let body = if let Some(body) = button.get_attribute("data-body") {
            match serde_json::from_str(&body) {
                Ok(body) => Some(body),
                Err(_) => {
                    self.end();
                    self.failure(solidcraft_ui_egui::tr!("teams.expected_an_object_for_form_values"));
                    return;
                }
            }
        } else if method == "POST" {
            Some(serde_json::json!({}))
        } else {
            None
        };
        let etag = button.closest("[data-etag]").ok().flatten().and_then(|el| el.get_attribute("data-etag")).filter(|s| !s.is_empty());
        let result = if etag.is_some() {
            request_with_match(&method, &endpoint, body.as_ref(), etag.as_deref(), None).await
        } else {
            request(&method, &endpoint, body.as_ref(), self.version.get()).await
        };
        match result {
            Ok(value) if method == "GET" => {
                self.show_result(&value, solidcraft_ui_egui::tr!("teams.results"));
                if endpoint.ends_with("/tokens")
                    && let Some(el) = document().and_then(|d| d.get_element_by_id("message"))
                {
                    let mut html = String::new();
                    for t in super::rows(&value["tokens"]) {
                        html += &format!(
                            "<p>{}: {}</p>",
                            escape(super::text(t, "name")),
                            super::action(
                                solidcraft_ui_egui::tr!("teams.revoke_token"),
                                "DELETE",
                                &format!("/admin/tokens/{}", segment(super::text(t, "id"))),
                                solidcraft_ui_egui::tr!("teams.revoke_this_token")
                            )
                        );
                    }
                    let _ = el.insert_adjacent_html("beforeend", &html);
                }
            }
            Ok(_) if endpoint.starts_with("/admin/users/") && endpoint.ends_with(":reject") => {
                if let Err(error) = self.navigate("/teams/admin/users") {
                    self.failure(&error);
                }
            }
            Ok(_) if method == "DELETE" && (endpoint.starts_with("/files/") || endpoint.starts_with("/folder/")) => {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                query.append_pair("path", &crate::server::parent(&self.page().path));
                if !self.page().team.is_empty() {
                    query.append_pair("team", &self.page().team);
                }
                if let Err(error) = self.navigate(&format!("/teams/folder?{}", query.finish())) {
                    self.failure(&error);
                }
            }
            Ok(_) if method == "DELETE" && endpoint == format!("/teams/{}", segment(&self.page().team)) => {
                if let Err(error) = self.navigate("/teams") {
                    self.failure(&error);
                }
            }
            Ok(value) => match self.reload_after(&endpoint).await {
                Ok(()) => self.show_result(&value, solidcraft_ui_egui::tr!("teams.done")),
                Err(e) => self.failure(&e),
            },
            Err(error) => self.failure(&error),
        }
        self.end();
    }
    async fn upload(&self, files: web_sys::FileList) {
        if !self.begin() {
            return;
        }
        let result = self.upload_inner(files).await;
        self.end();
        if let Err(e) = result {
            self.failure(&e);
        }
    }
    async fn upload_inner(&self, files: web_sys::FileList) -> Result<(), String> {
        if files.length() == 0 {
            return Err(solidcraft_ui_egui::tr!("teams.choose_files_to_upload").into());
        }
        if files.length() > 100 {
            return Err(solidcraft_ui_egui::tr!("teams.upload_at_most_100_files_at_a_time").into());
        }
        let max = request("GET", "/info", None, None).await.ok().and_then(|v| v["max_upload"].as_u64()).unwrap_or(MAX_UPLOAD).min(MAX_UPLOAD);
        let mut done = 0;
        for i in 0..files.length() {
            let Some(file) = files.get(i) else { continue };
            if !super::visible_file(&file.name()) {
                return Err(solidcraft_ui_egui::tr!("teams.this_file_type_is_not_available_in_teams").into());
            }
            let size = file.size();
            if !size.is_finite() || size < 0.0 || size > max as f64 {
                return Err(solidcraft_ui_egui::tr!("teams.upload_too_large", file = &file.name(), limit = &max.to_string()));
            }
            if file.name().contains(['/', '\\']) || file.name().starts_with('.') {
                return Err(solidcraft_ui_egui::tr!("teams.file_names_must_not_start_with_a_dot_or_contain_path_separators").into());
            }
            let rel = crate::server::join(&self.page().path, &file.name());
            let endpoint = format!("/api/v1/files/{}", path_url(&rel));
            // Creation requires absence: another person's concurrent upload is preserved too.
            let init = web_sys::RequestInit::new();
            init.set_method("PUT");
            init.set_credentials(web_sys::RequestCredentials::SameOrigin);
            init.set_redirect(web_sys::RequestRedirect::Error);
            init.set_body(file.as_ref());
            let headers = web_sys::Headers::new().map_err(js_error)?;
            headers.set("If-None-Match", "*").map_err(js_error)?;
            headers.set("Content-Type", "application/octet-stream").map_err(js_error)?;
            init.set_headers(headers.as_ref());
            self.message(
                &solidcraft_ui_egui::tr!(
                    "teams.upload_progress",
                    file = &file.name(),
                    current = &(i + 1).to_string(),
                    total = &files.length().to_string()
                ),
                false,
            );
            let window = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?;
            let response = JsFuture::from(window.fetch_with_str_and_init(&endpoint, &init))
                .await
                .map_err(js_error)?
                .dyn_into::<web_sys::Response>()
                .map_err(js_error)?;
            decode_response(response, MAX_JSON).await?;
            done += 1;
            if let Some(progress) = document().and_then(|d| d.get_element_by_id("upload-progress")) {
                let _ = progress.remove_attribute("hidden");
                let _ = progress.set_attribute("max", &files.length().to_string());
                let _ = progress.set_attribute("value", &done.to_string());
            }
        }
        self.load().await?;
        self.message(&solidcraft_ui_egui::tr!("teams.uploaded_files", count = &done.to_string()), false);
        Ok(())
    }
}

fn set_field(value: &mut Value, key: &str, field: Value) -> Result<(), String> {
    value.as_object_mut().ok_or(solidcraft_ui_egui::tr!("teams.the_server_returned_an_invalid_response_object"))?.insert(key.to_owned(), field);
    Ok(())
}

async fn file_etag(path: &str) -> Result<String, String> {
    let init = web_sys::RequestInit::new();
    init.set_method("HEAD");
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_cache(web_sys::RequestCache::NoStore);
    let window = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?;
    let response = JsFuture::from(window.fetch_with_str_and_init(&format!("/api/v1/files/{}", path_url(path)), &init))
        .await
        .map_err(js_error)?
        .dyn_into::<web_sys::Response>()
        .map_err(js_error)?;
    if !response.ok() {
        return Err(solidcraft_ui_egui::tr!("teams.file_version_error", status = &response.status().to_string()));
    }
    response
        .headers()
        .get("ETag")
        .map_err(js_error)?
        .ok_or_else(|| solidcraft_ui_egui::tr!("teams.the_server_did_not_send_the_file_version_reload_before_deleting").into())
}

pub(crate) async fn request(method: &str, endpoint: &str, body: Option<&Value>, version: Option<u64>) -> Result<Value, String> {
    if !endpoint.starts_with('/') || endpoint.starts_with("//") {
        return Err(solidcraft_ui_egui::tr!("teams.request_refused").into());
    }
    let directory = endpoint.starts_with("/teams") || endpoint.starts_with("/admin/users") || matches!(endpoint, "/admin/settings" | "/admin/grants");
    let etag = version.filter(|_| directory).map(|v| format!("\"{v}\""));
    request_with_match(method, endpoint, body, etag.as_deref(), None).await
}

pub(crate) const ACCOUNT_CHANGED: &str = "account_changed";

pub(crate) async fn bound_request(method: &str, endpoint: &str, body: Option<&Value>, subject: &str) -> Result<Value, String> {
    if !endpoint.starts_with('/') || endpoint.starts_with("//") {
        return Err(solidcraft_ui_egui::tr!("teams.request_refused").into());
    }
    request_with_match(method, endpoint, body, None, Some(subject)).await
}

async fn request_with_match(method: &str, endpoint: &str, body: Option<&Value>, etag: Option<&str>, subject: Option<&str>) -> Result<Value, String> {
    let init = web_sys::RequestInit::new();
    init.set_method(method);
    init.set_credentials(if endpoint.starts_with("/s/") { web_sys::RequestCredentials::Omit } else { web_sys::RequestCredentials::SameOrigin });
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_cache(web_sys::RequestCache::NoStore);
    let headers = web_sys::Headers::new().map_err(js_error)?;
    headers.set("Accept", "application/json").map_err(js_error)?;
    if let Some(subject) = subject {
        headers.set("X-SolidCraft-Subject", subject).map_err(js_error)?;
    }
    if endpoint.starts_with("/s/") {
        LINK_PASSWORD.with(|p| crate::link_password::set(&headers, &p.borrow()).map_err(js_error))?;
    }
    if let Some(body) = body {
        init.set_body(&JsValue::from_str(&body.to_string()));
        headers.set("Content-Type", "application/json").map_err(js_error)?;
    }
    if method != "GET"
        && let Some(etag) = etag
    {
        headers.set("If-Match", etag).map_err(js_error)?;
    }
    init.set_headers(headers.as_ref());
    let window = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?;
    let response = JsFuture::from(
        window.fetch_with_str_and_init(&if endpoint.starts_with("/s/") { endpoint.into() } else { format!("/api/v1{endpoint}") }, &init),
    )
    .await
    .map_err(js_error)?
    .dyn_into::<web_sys::Response>()
    .map_err(js_error)?;
    if subject.is_some() && response.status() == 401 {
        return Err("session_expired".into());
    }
    decode_response(response, if method == "GET" && endpoint.starts_with("/compare/") { MAX_COMPARE_JSON } else { MAX_JSON }).await
}
async fn decode_response(response: web_sys::Response, limit: usize) -> Result<Value, String> {
    if response.status() == 204 {
        return Ok(Value::Null);
    }
    // Check before reading when possible; the API owns the JSON size as well.
    if response.headers().get("Content-Length").ok().flatten().and_then(|v| v.parse::<u64>().ok()).is_some_and(|n| n > limit as u64) {
        return Err(solidcraft_ui_egui::tr!("teams.the_server_reply_exceeds_16_mib").into());
    }
    let body = crate::http_body::read(&response, limit).await?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_reply", status = &response.status().to_string()))?;
    if response.status() == 409 && value["code"] == ACCOUNT_CHANGED {
        return Err(ACCOUNT_CHANGED.into());
    }
    if !response.ok() {
        return Err(match response.status() {
            401 if value["code"] == "password" => "password".into(),
            429 => solidcraft_ui_egui::tr!("teams.rate_limited", seconds = &response.headers().get("Retry-After").ok().flatten().unwrap_or_default()),
            412 => {
                solidcraft_ui_egui::tr!("teams.this_page_is_out_of_date_because_someone_else_made_a_change_reload_the_page_review_the_changes").into()
            }
            403 if value["code"] == "pending" => {
                solidcraft_ui_egui::tr!("teams.your_sign_in_is_waiting_for_approval_an_administrator_or_user_manager_needs_to_approve_your_ac").into()
            }
            403 if value["code"] == "disabled" => solidcraft_ui_egui::tr!("teams.your_account_is_disabled_contact_your_administrator").into(),
            _ => solidcraft_ui_egui::tr!(
                "teams.request_error",
                status = &response.status().to_string(),
                error = value["error"].as_str().unwrap_or(solidcraft_ui_egui::tr!("teams.request_refused"))
            ),
        });
    }
    Ok(value)
}

async fn public_download(endpoint: &str, name: &str) -> Result<(), String> {
    if !endpoint.starts_with("/s/") || !endpoint.contains("/download") {
        return Err(solidcraft_ui_egui::tr!("teams.request_refused").into());
    }
    let init = web_sys::RequestInit::new();
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_cache(web_sys::RequestCache::NoStore);
    let headers = web_sys::Headers::new().map_err(js_error)?;
    LINK_PASSWORD.with(|p| crate::link_password::set(&headers, &p.borrow()).map_err(js_error))?;
    init.set_headers(headers.as_ref());
    let window = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?;
    let response =
        JsFuture::from(window.fetch_with_str_and_init(endpoint, &init)).await.map_err(js_error)?.dyn_into::<web_sys::Response>().map_err(js_error)?;
    if !response.ok() {
        return Err(solidcraft_ui_egui::tr!(
            "teams.request_error",
            status = &response.status().to_string(),
            error = solidcraft_ui_egui::tr!("teams.request_refused")
        ));
    }
    let reader = response
        .body()
        .ok_or(solidcraft_ui_egui::tr!("teams.request_refused"))?
        .get_reader()
        .dyn_into::<web_sys::ReadableStreamDefaultReader>()
        .map_err(|e| js_error(e.into()))?;
    let mut bytes = Vec::new();
    for _ in 0..100_000 {
        let chunk = JsFuture::from(reader.read()).await.map_err(js_error)?;
        if js_sys::Reflect::get(&chunk, &JsValue::from_str("done")).map_err(js_error)?.as_bool() == Some(true) {
            let parts = js_sys::Array::new();
            parts.push(&js_sys::Uint8Array::from(bytes.as_slice()));
            let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(js_error)?;
            let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_error)?;
            let doc = document().ok_or(solidcraft_ui_egui::tr!("teams.no_browser_window"))?;
            let anchor = doc.create_element("a").map_err(js_error)?.dyn_into::<web_sys::HtmlAnchorElement>().map_err(|e| js_error(e.into()))?;
            anchor.set_href(&url);
            anchor.set_download(name);
            anchor.click();
            let revoke = Closure::once(move || {
                let _ = web_sys::Url::revoke_object_url(&url);
            });
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.as_ref().unchecked_ref(), 30_000);
            revoke.forget();
            return Ok(());
        }
        let chunk =
            js_sys::Reflect::get(&chunk, &JsValue::from_str("value")).map_err(js_error)?.dyn_into::<js_sys::Uint8Array>().map_err(js_error)?;
        if bytes.len().saturating_add(chunk.length() as usize) > MAX_UPLOAD as usize {
            let _ = reader.cancel();
            return Err(solidcraft_ui_egui::tr!("teams.download_too_large").into());
        }
        bytes.extend_from_slice(&chunk.to_vec());
    }
    let _ = reader.cancel();
    Err(solidcraft_ui_egui::tr!("teams.request_refused").into())
}
