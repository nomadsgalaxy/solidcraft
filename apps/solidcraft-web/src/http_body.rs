//! Read browser responses with byte and chunk limits before copying them into Rust memory.
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

pub(crate) async fn read(response: &web_sys::Response, limit: usize) -> Result<Vec<u8>, String> {
    if response.status() == 204 {
        return Ok(Vec::new());
    }
    let too_large = || solidcraft_ui_egui::tr!("library.reply_too_large").to_owned();
    let disconnected = || solidcraft_ui_egui::tr!("library.disconnected").to_owned();
    if response
        .headers()
        .get("Content-Length")
        .ok()
        .flatten()
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > limit as u64)
    {
        return Err(too_large());
    }
    let reader =
        response.body().ok_or_else(disconnected)?.get_reader().dyn_into::<web_sys::ReadableStreamDefaultReader>().map_err(|_| disconnected())?;
    let mut bytes = Vec::new();
    for _ in 0..16_384 {
        let chunk = JsFuture::from(reader.read()).await.map_err(|_| disconnected())?;
        if js_sys::Reflect::get(&chunk, &JsValue::from_str("done")).ok().and_then(|done| done.as_bool()) == Some(true) {
            return Ok(bytes);
        }
        let chunk = js_sys::Reflect::get(&chunk, &JsValue::from_str("value"))
            .map_err(|_| disconnected())?
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| disconnected())?;
        if bytes.len().saturating_add(chunk.length() as usize) > limit {
            let _ = reader.cancel();
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk.to_vec());
    }
    let _ = reader.cancel();
    Err(too_large())
}
