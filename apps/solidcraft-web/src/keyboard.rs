//! Keep malformed keyboard events out of eframe's web runner (#24020).
//!
//! Safari can omit `key` or `code` during Scribble. The generated string binding throws
//! while eframe holds its runner, leaving the app unable to process later input.
//! Capture on the window runs before both the canvas and the hidden text agent.
//! Handwriting itself still arrives through `input`, which this guard leaves alone.

use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};

fn key_field(event: &web_sys::KeyboardEvent, name: &str) -> Option<String> {
    js_sys::Reflect::get(event.as_ref(), &JsValue::from_str(name)).ok().and_then(|value| value.as_string())
}

pub fn install(window: &web_sys::Window) -> Result<(), JsValue> {
    for name in ["keydown", "keyup"] {
        let on = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|event: web_sys::KeyboardEvent| {
            if key_field(&event, "key").is_none() || key_field(&event, "code").is_none() {
                event.stop_immediate_propagation();
            }
        });
        window.add_event_listener_with_callback_and_bool(name, on.as_ref().unchecked_ref(), true)?;
        on.forget();
    }
    Ok(())
}
