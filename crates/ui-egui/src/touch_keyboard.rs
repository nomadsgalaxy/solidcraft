//! No on-screen keyboard until it is asked for. A field that takes the keyboard by itself (a
//! sketch's value boxes, a dimension being placed) asks the platform for text input, and on a
//! tablet or a phone that brings up the on-screen keyboard over half the screen. While the app is
//! used with a pen or a finger, a field only gets it once the user taps that field; until then it
//! is focused without asking. A mouse keeps today's behaviour, and so does a hardware keyboard
//! (its keys still reach the focused field).

use crate::SolveApp;
use crate::pen::InputKind;

/// After the frame: hold back the platform's text input for a focused field the user hasn't
/// tapped, while the app is used with a pen or a finger.
pub(crate) fn hold(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(focused) = ctx.memory(|m| m.focused()) else {
        app.keyboard_for = None;
        return;
    };
    if app.last_input() == InputKind::Mouse {
        return;
    }
    if app.keyboard_for.is_some_and(|id| id != focused) {
        app.keyboard_for = None;
    }
    let tap = ctx.input(|i| (i.pointer.any_pressed() || i.pointer.any_released()).then(|| i.pointer.interact_pos()).flatten());
    if tap.is_some_and(|p| ctx.read_response(focused).is_some_and(|r| r.rect.contains(p))) {
        app.keyboard_for = Some(focused);
    }
    if app.keyboard_for != Some(focused) {
        ctx.output_mut(|o| o.ime = None);
    }
}
