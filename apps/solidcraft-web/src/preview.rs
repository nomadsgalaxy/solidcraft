//! A bounded JSON-only display route. It never downloads or opens a design file.
#[cfg(target_arch = "wasm32")]
mod browser {
    use serde_json::Value;
    use solidcraft_engine::doc::MeshData;
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
    use wasm_bindgen_futures::{JsFuture, spawn_local};

    #[derive(Default)]
    pub struct BrowserPreview {
        result: Rc<RefCell<Option<Result<Vec<MeshData>, String>>>>,
        marker: Rc<RefCell<Option<[f64; 3]>>>,
        focus: Rc<RefCell<Option<[f64; 3]>>>,
        ready: bool,
    }
    fn origin() -> Option<String> {
        web_sys::window()?.location().origin().ok()
    }
    fn parent_message(value: &Value) {
        if let Some(w) = web_sys::window()
            && let Ok(Some(parent)) = w.parent()
            && let Some(origin) = origin()
        {
            let _ = parent.post_message(&JsValue::from_str(&value.to_string()), &origin);
        }
    }
    impl BrowserPreview {
        pub fn start(endpoint: Option<&str>, ctx: &egui::Context) -> Self {
            let state = Self::default();
            let link_context = web_sys::window().and_then(|w| w.location().pathname().ok()).is_some_and(|p| p.starts_with("/s/"));
            let Some(endpoint) = endpoint.filter(|p| super::allowed_in_context(p, link_context)) else {
                if endpoint.is_some() {
                    *state.result.borrow_mut() = Some(Err(solidcraft_ui_egui::tr!("teams.invalid_preview").into()));
                }
                return state;
            };
            let endpoint = endpoint.to_owned();
            let public = endpoint.starts_with("/s/");
            let result = state.result.clone();
            let marker = state.marker.clone();
            let focus = state.focus.clone();
            let ctx = ctx.clone();
            let pending = Rc::new(std::cell::Cell::new(false));
            if !public {
                let (endpoint, result, ctx) = (endpoint.clone(), result.clone(), ctx.clone());
                spawn_local(async move {
                    *result.borrow_mut() = Some(fetch(&endpoint, "").await);
                    ctx.request_repaint();
                });
            }
            let listen = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
                if origin().as_deref() != Some(event.origin().as_str()) {
                    return;
                }
                let Some(window) = web_sys::window() else { return };
                let Ok(Some(parent)) = window.parent() else { return };
                if !event.source().is_some_and(|s| js_sys::Object::is(s.as_ref(), parent.as_ref())) {
                    return;
                }
                let Some(value) = event.data().as_string().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return };
                if value["type"] == "solidcraft.pin" {
                    let point = super::point(&value["point"]);
                    *marker.borrow_mut() = point;
                    *focus.borrow_mut() = point;
                    ctx.request_repaint();
                } else if value["type"] == "solidcraft.preview" && public && !pending.replace(true) {
                    let password = value["password"].as_str().unwrap_or("").to_owned();
                    let (endpoint, result, ctx) = (endpoint.clone(), result.clone(), ctx.clone());
                    spawn_local(async move {
                        *result.borrow_mut() = Some(fetch(&endpoint, &password).await);
                        ctx.request_repaint();
                    });
                }
            });
            if let Some(w) = web_sys::window() {
                let _ = w.add_event_listener_with_callback("message", listen.as_ref().unchecked_ref());
            }
            listen.forget();
            parent_message(&serde_json::json!({"type":"solidcraft.preview.ready"}));
            state
        }
        pub fn tick(&mut self, app: &mut solidcraft_ui_egui::SolveApp, ctx: &egui::Context) {
            let reply = self.result.borrow_mut().take();
            if let Some(reply) = reply {
                match reply {
                    Ok(meshes) => match app.show_display_meshes(meshes) {
                        Ok(()) => self.ready = true,
                        Err(e) => app.set_status(e, true),
                    },
                    Err(e) => app.set_status(e, true),
                }
                ctx.request_repaint();
            }
            if self.ready
                && let Some(point) = self.focus.borrow_mut().take()
            {
                app.focus_display_pin(point);
                ctx.request_repaint();
            }
        }
        pub fn pins(&self, app: &solidcraft_ui_egui::SolveApp, ui: &egui::Ui) {
            if let Some(point) = app.display_pin(ui) {
                *self.marker.borrow_mut() = Some(point);
                parent_message(&serde_json::json!({"type":"solidcraft.pin","point":point}));
            }
            if let Some(point) = *self.marker.borrow() {
                app.display_pin_marker(ui, point);
            }
        }
    }
    async fn fetch(endpoint: &str, password: &str) -> Result<Vec<MeshData>, String> {
        let init = web_sys::RequestInit::new();
        init.set_cache(web_sys::RequestCache::NoStore);
        init.set_redirect(web_sys::RequestRedirect::Error);
        init.set_credentials(if endpoint.starts_with("/s/") { web_sys::RequestCredentials::Omit } else { web_sys::RequestCredentials::SameOrigin });
        let headers = web_sys::Headers::new().map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        headers.set("Accept", "application/json").map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        if !password.is_empty() {
            crate::link_password::set(&headers, password).map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        }
        init.set_headers(headers.as_ref());
        let w = web_sys::window().ok_or(solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        let response = JsFuture::from(w.fetch_with_str_and_init(endpoint, &init))
            .await
            .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?
            .dyn_into::<web_sys::Response>()
            .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        if !response.ok() {
            return Err(solidcraft_ui_egui::tr!("teams.preview_http", status = &response.status().to_string()));
        }
        if !response.headers().get("Content-Type").ok().flatten().is_some_and(|v| v.starts_with("application/json")) {
            return Err(solidcraft_ui_egui::tr!("teams.invalid_preview").into());
        }
        // Reuse the streaming byte limit, so a server cannot allocate an unbounded response.
        let reader: web_sys::ReadableStreamDefaultReader = response
            .body()
            .ok_or(solidcraft_ui_egui::tr!("teams.invalid_preview"))?
            .get_reader()
            .dyn_into()
            .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
        let mut bytes = Vec::new();
        for _ in 0..100_000 {
            let chunk = JsFuture::from(reader.read()).await.map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
            if js_sys::Reflect::get(&chunk, &JsValue::from_str("done")).ok().and_then(|v| v.as_bool()) == Some(true) {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
                let mut meshes: Vec<MeshData> =
                    serde_json::from_value(value.get("meshes").cloned().ok_or(solidcraft_ui_egui::tr!("teams.invalid_preview"))?)
                        .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
                for mesh in &mut meshes {
                    mesh.corner_normals = Default::default();
                    mesh.fan_diagonals = Default::default();
                }
                solidcraft_ui_egui::read_only_meshes::validate(&meshes)?;
                return Ok(meshes);
            }
            let chunk = js_sys::Reflect::get(&chunk, &JsValue::from_str("value"))
                .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?
                .dyn_into::<js_sys::Uint8Array>()
                .map_err(|_| solidcraft_ui_egui::tr!("teams.invalid_preview"))?;
            if bytes.len().saturating_add(chunk.length() as usize) > 64 * 1024 * 1024 {
                let _ = reader.cancel();
                return Err(solidcraft_ui_egui::tr!("teams.invalid_preview").into());
            }
            bytes.extend_from_slice(&chunk.to_vec());
        }
        let _ = reader.cancel();
        Err(solidcraft_ui_egui::tr!("teams.invalid_preview").into())
    }
}
#[cfg(target_arch = "wasm32")]
pub use browser::BrowserPreview;

fn allowed_in_context(endpoint: &str, link_context: bool) -> bool {
    allowed(endpoint) && (!link_context || endpoint.starts_with("/s/"))
}
fn allowed(endpoint: &str) -> bool {
    if !endpoint.starts_with('/') || endpoint.starts_with("//") {
        return false;
    }
    let Ok(base) = url::Url::parse("https://example.org/") else {
        return false;
    };
    let Ok(url) = base.join(endpoint) else {
        return false;
    };
    if url.origin() != base.origin() {
        return false;
    }
    let path = url.path();
    if path.starts_with("/api/v1/preview/") {
        return true;
    }
    path.strip_prefix("/s/")
        .and_then(|p| p.split_once('/'))
        .is_some_and(|(token, tail)| token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) && tail == "preview")
}
fn point(value: &serde_json::Value) -> Option<[f64; 3]> {
    let p = value.as_array()?;
    if p.len() != 3 {
        return None;
    }
    let a = [p.first()?.as_f64()?, p.get(1)?.as_f64()?, p.get(2)?.as_f64()?];
    a.iter().all(|n| n.is_finite() && n.abs() <= 1e7).then_some(a)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_routes_never_accept_design_downloads_or_external_origins() {
        assert!(allowed("/api/v1/preview/part.sc"));
        assert!(!allowed_in_context("/api/v1/preview/part.sc", true));
        assert!(allowed_in_context(&format!("/s/{}/preview", "a".repeat(64)), true));
        assert!(!allowed("/api/v1/files/part.sc"));
        assert!(!allowed("/api/v1/preview/../files/part.sc"));
        assert!(!allowed("/api/v1/preview/%2e%2e/files/part.sc"));
        assert!(!allowed("/api/v1/preview/..\\files/part.sc"));
        assert!(!allowed("https://example.org/api/v1/preview/a"));
        assert!(!allowed("//example.org/preview/a"));
        assert!(allowed(&format!("/s/{}/preview", "a".repeat(64))));
        assert!(!allowed(&format!("/s/{}/download", "a".repeat(64))));
        assert!(point(&serde_json::json!([0, 1, 2])).is_some());
        assert!(point(&serde_json::json!([0, 1])).is_none());
    }
}
