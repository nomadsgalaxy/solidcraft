//! Browser transport for the host-neutral CAD Data panel.
use serde_json::Value;
use solidcraft_ui_egui::{
    SolveApp,
    data_panel::{Action, State},
};
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen_futures::spawn_local;

type Reply = (u64, &'static str, Result<Value, String>);
#[derive(Default)]
pub(crate) struct Bridge {
    pub state: State,
    replies: Rc<RefCell<Vec<Reply>>>,
    open_path: Option<String>,
    pictures: Rc<RefCell<Vec<(u64, String, Vec<u8>)>>>,
    initialized: bool,
    pending_open: Option<(String, bool)>,
}
impl Bridge {
    pub fn pin_ui(&mut self, app: &mut SolveApp, ui: &egui::Ui) {
        let current = self.state.open && self.state.selected.as_ref().is_some_and(|i| self.open_path.as_deref() == Some(i.path.as_str()));
        if let Some(point) = self.state.focus_pin.take()
            && current
        {
            app.focus_display_pin(point);
            self.state.pin = Some(point);
        }
        if current {
            if self.state.selected.as_ref().is_some_and(|i| i.can.comment)
                && ui.input(|i| i.modifiers.alt && i.pointer.primary_clicked())
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                && let Some(rect) = app.viewport.rect.filter(|r| r.contains(pos))
            {
                let projection = solidcraft_ui_egui::viewport::projection(app, rect);
                for hit in solidcraft_ui_egui::viewport::pick_3d(app, &projection, pos) {
                    use solidcraft_ui_egui::viewport::Hit;
                    let point = match hit {
                        Hit::Face { point, .. } | Hit::Vertex { point, .. } | Hit::Edge { point, .. } => point,
                        _ => continue,
                    };
                    self.state.pin = Some([point.x, point.y, point.z]);
                    break;
                }
            }
            if let Some(pin) = self.state.pin {
                app.display_pin_marker(ui, pin);
            }
        }
    }
    pub fn show(&mut self, app: &mut SolveApp, ui: &mut egui::Ui, files: &Rc<crate::files::Files>) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.state.open = true;
            let (inbox, ctx) = (self.replies.clone(), ui.ctx().clone());
            spawn_local(async move {
                let reply = super::browser::request("GET", "/me", None, None).await;
                inbox.borrow_mut().push((0, "me", reply));
                ctx.request_repaint();
            });
        }
        for (generation, slot, reply) in self.replies.borrow_mut().drain(..) {
            self.state.accept(generation, slot, reply);
        }
        if !self.state.connected {
            return false;
        }
        for (generation, path, bytes) in self.pictures.borrow_mut().drain(..) {
            self.state.thumbnail(generation, ui.ctx(), path, bytes);
        }
        // A normal server open completed; keep its current file in the Data panel as well.
        let current = app.session.path.as_deref().and_then(crate::server::parse).map(str::to_owned);
        if current != self.open_path {
            self.open_path = current.clone();
            self.state.current_path = current.clone();
            if let Some(path) = current {
                if self.pending_open.as_ref().is_some_and(|(p, _)| p == &path)
                    && let Some((_, read_only)) = self.pending_open.take()
                {
                    app.session.read_only = read_only;
                }
                let item = solidcraft_ui_egui::data_panel::Item { path: path.clone(), name: app.session.doc.name.clone(), ..Default::default() };
                if !self.state.recent.iter().any(|i| i.path == path) {
                    self.state.recent.insert(0, item.clone());
                    self.state.recent.truncate(30);
                }
                self.state.select(item);
            }
        }
        if self.state.connected && files.server.save_as.borrow().is_none() && files.server.panel.replace(false) {
            self.state.open = true;
        }
        let seconds = js_sys::Date::now() / 1000.0;
        self.state.now = (seconds.is_finite() && seconds >= 0.0).then_some(seconds as u64);
        if self.state.link_origin.is_empty() {
            self.state.link_origin = web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default();
        }
        let available = ui.available_width();
        self.state.show(ui);
        let covers = self.state.open && available < solidcraft_theme::Tokens::get().form_card_width * 2.0;
        for action in self.state.drain() {
            match action {
                Action::Request { generation, slot, method, endpoint, body } => {
                    let (inbox, ctx) = (self.replies.clone(), ui.ctx().clone());
                    spawn_local(async move {
                        let reply = super::browser::request(method, &endpoint, body.as_ref(), None).await;
                        inbox.borrow_mut().push((generation, slot, reply));
                        ctx.request_repaint();
                    });
                }
                Action::Thumbnail { generation, path } => {
                    let (pictures, ctx) = (self.pictures.clone(), ui.ctx().clone());
                    spawn_local(async move {
                        if let Ok(bytes) = thumbnail(&path).await {
                            pictures.borrow_mut().push((generation, path, bytes));
                            ctx.request_repaint();
                        }
                    });
                }
                Action::Open(item) => {
                    if item.can.download {
                        self.pending_open = Some((item.path.clone(), !item.can.edit));
                        crate::server::open(files, &item.path);
                    } else if item.can.view
                        && let Some(w) = web_sys::window()
                    {
                        let url = format!("/teams/view/{}", super::path_url(&item.path));
                        let _ = w.open_with_url_and_target_and_features(&url, "_blank", "noopener");
                    }
                }
                Action::Save => {
                    if app.session.path.is_none() && !self.state.folder.is_empty() {
                        crate::server::go(files, &self.state.folder);
                    }
                    self.state.open = false;
                    solidcraft_ui_egui::toolbar::save(app);
                }
                Action::SaveAs => {
                    if !self.state.folder.is_empty() {
                        crate::server::go(files, &self.state.folder);
                    }
                    self.state.open = false;
                    solidcraft_ui_egui::toolbar::save_as(app);
                }
                Action::CopyLink(url) => {
                    if let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok()) {
                        ui.ctx().copy_text(format!("{origin}{url}"));
                    }
                }
                Action::Portal(url) => {
                    if let Some(w) = web_sys::window() {
                        let _ = w.open_with_url_and_target_and_features(&url, "_blank", "noopener");
                    }
                }
            }
        }
        covers
    }
}

async fn thumbnail(path: &str) -> Result<Vec<u8>, String> {
    use wasm_bindgen::{JsCast as _, JsValue};
    use wasm_bindgen_futures::JsFuture;
    let w = web_sys::window().ok_or("No browser window")?;
    let init = web_sys::RequestInit::new();
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_cache(web_sys::RequestCache::NoStore);
    let response = JsFuture::from(w.fetch_with_str_and_init(&format!("/api/v1/thumbnail/{}", super::path_url(path)), &init))
        .await
        .map_err(|_| "Thumbnail request failed")?
        .dyn_into::<web_sys::Response>()
        .map_err(|_| "Invalid thumbnail")?;
    if !response.ok() {
        return Err("Thumbnail not available".into());
    }
    let reader = response
        .body()
        .ok_or("Empty thumbnail")?
        .get_reader()
        .dyn_into::<web_sys::ReadableStreamDefaultReader>()
        .map_err(|_| "Invalid thumbnail stream")?;
    let mut bytes = Vec::new();
    for _ in 0..4096 {
        let chunk = JsFuture::from(reader.read()).await.map_err(|_| "Thumbnail interrupted")?;
        if js_sys::Reflect::get(&chunk, &JsValue::from_str("done")).ok().and_then(|v| v.as_bool()) == Some(true) {
            return Ok(bytes);
        }
        let chunk = js_sys::Reflect::get(&chunk, &JsValue::from_str("value"))
            .map_err(|_| "Invalid thumbnail chunk")?
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| "Invalid thumbnail bytes")?;
        if bytes.len().saturating_add(chunk.length() as usize) > 512 * 1024 {
            let _ = reader.cancel();
            return Err("Thumbnail too large".into());
        }
        bytes.extend_from_slice(&chunk.to_vec());
    }
    let _ = reader.cancel();
    Err("Too many thumbnail chunks".into())
}
