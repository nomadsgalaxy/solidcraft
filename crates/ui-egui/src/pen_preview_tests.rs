//! Pen and touch behaviours driven by simulated input: pen samples in a `PenFrame` and the egui
//! events a platform makes from the same pen or finger, a frame at a time. Two pens: one that
//! hovers before it touches (a laptop's active pen) and one heard of only while it touches (a
//! passive stylus). A recorded desktop session replays at the end.

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use serde_json::json;

use crate::pen::{PenFrame, PenId, PenPhase, PenSample};
use crate::scenario::Harness;

#[derive(Clone, Copy, Debug)]
enum Pen {
    /// Reports where it is before it touches.
    Hover,
    /// Comes in range as it touches and leaves as it lifts.
    NoHover,
}

const PENS: [Pen; 2] = [Pen::Hover, Pen::NoHover];

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn frame_of(samples: &[(PenPhase, Pos2)]) -> PenFrame {
    let mut frame = PenFrame::default();
    for &(phase, pos) in samples {
        frame.push(PenSample::new(PenId(1), phase, pos, 0.0));
    }
    frame
}

/// One frame of pen input: the egui events and the samples behind them, with the tip's release
/// claimed the way a backend does.
fn pen_frame(h: &mut Harness, events: Vec<Event>, samples: &[(PenPhase, Pos2)]) {
    let mut frame = frame_of(samples);
    frame.claim_release(&events);
    h.frame_with_pen(events, frame);
}

/// The pen touches at `path[0]`, moves through the rest and lifts at the last point.
fn stroke(h: &mut Harness, pen: Pen, path: &[Pos2]) {
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
    match pen {
        Pen::Hover => {
            pen_frame(h, vec![Event::PointerMoved(first)], &[(PenPhase::Enter, first), (PenPhase::Hover, first)]);
            pen_frame(h, vec![button(first, true)], &[(PenPhase::Down, first)]);
        }
        Pen::NoHover => pen_frame(h, vec![button(first, true)], &[(PenPhase::Enter, first), (PenPhase::Down, first)]),
    }
    for &p in &path[1..] {
        pen_frame(h, vec![Event::PointerMoved(p)], &[(PenPhase::Move, p)]);
    }
    match pen {
        Pen::Hover => {
            pen_frame(h, vec![button(last, false)], &[(PenPhase::Up, last)]);
            h.frame_with(vec![]);
        }
        Pen::NoHover => pen_frame(h, vec![button(last, false), Event::PointerGone], &[(PenPhase::Up, last), (PenPhase::Leave, last)]),
    }
    h.frames(2);
}

/// A straight stroke from `a` to `b` in eight moves.
fn line_stroke(h: &mut Harness, pen: Pen, a: Pos2, b: Pos2) {
    let path: Vec<Pos2> = (0..=8).map(|k| a.lerp(b, k as f32 / 8.0)).collect();
    stroke(h, pen, &path);
}

/// A pen tap at `p`, out of the double-tap window afterwards.
fn pen_tap(h: &mut Harness, pen: Pen, p: Pos2) {
    stroke(h, pen, &[p]);
    h.frames(30);
}

/// A finger drag along `path` as eframe's web runner reports it, the platform naming it a finger.
fn finger_drag(h: &mut Harness, id: u64, path: &[Pos2]) {
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
    let touch = |phase, pos| Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(id), phase, pos, force: None };
    h.frame_with_pen(vec![button(first, true)], PenFrame { finger_down: Some(first), ..Default::default() });
    h.frame_with(vec![button(first, true), touch(egui::TouchPhase::Start, first)]);
    for &p in &path[1..] {
        h.frame_with(vec![Event::PointerMoved(p), touch(egui::TouchPhase::Move, p)]);
    }
    h.frame_with(vec![button(last, false), Event::PointerGone, touch(egui::TouchPhase::End, last)]);
    h.frames(2);
}

fn finger_tap(h: &mut Harness, id: u64, p: Pos2) {
    finger_drag(h, id, &[p]);
    h.frames(30);
}

fn screen(h: &mut Harness, world: [f64; 3]) -> Pos2 {
    let [x, y] = h.at(&json!({ "world": world })).unwrap();
    pos2(x as f32, y as f32)
}

/// A new sketch on XY, seen from above, with Pencil mode as given and the Line tool running.
fn sketching_lines(pencil: bool) -> Harness {
    let mut h = Harness::new();
    h.app.home.open = false;
    h.app.run("sketch.create", json!({"plane": "XY"})).unwrap();
    h.app.cam.distance = 120.0;
    h.frames(4);
    h.app.preferences.pencil_mode = pencil;
    h.app.start("sketch.line");
    h.frames(4);
    h
}

fn curves(h: &Harness) -> usize {
    let state = crate::open_meshing::session_world(&h.app.session);
    h.app.session.active_sketch.and_then(|s| state.sketch(s)).map_or(0, |ss| ss.sketch.curves.len())
}

fn open_points(h: &Harness) -> usize {
    h.app.tool.as_ref().map_or(0, |t| t.pts.len())
}

/// Pencil mode: a pen stroke with the Line tool draws that one line and lifting the pen ends it;
/// the next stroke, started on the last end, draws on from it. With either pen.
#[test]
fn a_pen_stroke_draws_one_line_and_lifting_ends_it() {
    for pen in PENS {
        let mut h = sketching_lines(true);
        let (a, b, c) = (screen(&mut h, [0.0, 0.0, 0.0]), screen(&mut h, [30.0, 0.0, 0.0]), screen(&mut h, [30.0, 20.0, 0.0]));
        line_stroke(&mut h, pen, a, b);
        assert_eq!(curves(&h), 1, "{pen:?}: one stroke, one line");
        assert_eq!(open_points(&h), 0, "{pen:?}: lifting the pen ends the line");
        assert_eq!(h.app.tool.as_ref().map(|t| t.cmd), Some("sketch.line"), "{pen:?}: the tool stays");
        line_stroke(&mut h, pen, b, c);
        assert_eq!(curves(&h), 2, "{pen:?}");
        assert_eq!(open_points(&h), 0, "{pen:?}");
        h.step(&json!({"expect": {"errors": 0}})).unwrap();
    }
}

/// Pencil mode: pen taps still draw a line point by point, and a pen tap on empty space once the
/// chain has drawn a line ends the chain and keeps the line. Without Pencil mode the same tap
/// draws on, as a click does.
#[test]
fn a_pen_tap_on_empty_space_ends_the_chain() {
    for pen in PENS {
        let mut h = sketching_lines(true);
        let (a, b, c) = (screen(&mut h, [0.0, 0.0, 0.0]), screen(&mut h, [30.0, 0.0, 0.0]), screen(&mut h, [15.0, 25.0, 0.0]));
        pen_tap(&mut h, pen, a);
        assert_eq!(open_points(&h), 1, "{pen:?}: the first tap starts the line");
        pen_tap(&mut h, pen, b);
        assert_eq!(curves(&h), 1, "{pen:?}");
        pen_tap(&mut h, pen, c);
        assert_eq!(curves(&h), 1, "{pen:?}: the tap on empty space draws nothing");
        assert_eq!(open_points(&h), 0, "{pen:?}: and ends the chain");
        assert_eq!(h.app.tool.as_ref().map(|t| t.cmd), Some("sketch.line"), "{pen:?}: the tool stays");

        let mut h = sketching_lines(false);
        for p in [a, b, c] {
            pen_tap(&mut h, pen, p);
        }
        assert_eq!(curves(&h), 2, "{pen:?}: without Pencil mode taps chain on");
    }
}

/// Pencil mode: a pen tap on a sketch point (here the chain's start) draws to it rather than
/// ending the chain.
#[test]
fn a_pen_tap_on_a_sketch_point_still_draws_to_it() {
    let mut h = sketching_lines(true);
    let (a, b) = (screen(&mut h, [0.0, 0.0, 0.0]), screen(&mut h, [30.0, 0.0, 0.0]));
    for p in [a, b, a] {
        pen_tap(&mut h, Pen::Hover, p);
    }
    assert_eq!(curves(&h), 2, "back to the start");
}

/// The Finish button ends the Line tool in one press for a pen, keeping the line.
#[test]
fn finish_leaves_the_tool_in_one_press() {
    for pen in PENS {
        let mut h = sketching_lines(false);
        let (a, b) = (screen(&mut h, [0.0, 0.0, 0.0]), screen(&mut h, [30.0, 0.0, 0.0]));
        pen_tap(&mut h, pen, a);
        pen_tap(&mut h, pen, b);
        let [x, y] = h.at(&json!({"handle": "sketch_palette:finish_tool"})).unwrap();
        pen_tap(&mut h, pen, pos2(x as f32, y as f32));
        assert!(h.app.tool.is_none(), "{pen:?}: one press leaves the tool");
        assert_eq!(curves(&h), 1, "{pen:?}: the line stays");
        assert!(h.app.session.active_sketch.is_some(), "{pen:?}: the sketch stays open");
    }
}

/// Pencil mode: one finger moves the view while the Line tool runs, and draws nothing. Without
/// Pencil mode, touchscreen navigation leaves a running tool alone: the finger is what draws.
#[test]
fn fingers_move_the_view_while_a_tool_runs() {
    let moved = |pencil: bool| {
        let mut h = sketching_lines(pencil);
        h.app.preferences.touchscreen_navigation = true;
        let start = screen(&mut h, [10.0, 10.0, 0.0]);
        let before = (h.app.cam.yaw, h.app.cam.pitch, h.app.cam.target);
        let path: Vec<Pos2> = (0..12).map(|k| start + vec2(8.0, 3.0) * k as f32).collect();
        finger_drag(&mut h, 7, &path);
        h.frames(10);
        let after = (h.app.cam.yaw, h.app.cam.pitch, h.app.cam.target);
        (before != after, curves(&h), h.app.tool.is_some())
    };
    let (view_moved, drawn, tool) = moved(true);
    assert!(view_moved, "Pencil mode: the finger moves the view");
    assert_eq!(drawn, 0, "and draws nothing");
    assert!(tool, "the tool keeps running");
    let (view_moved, ..) = moved(false);
    assert!(!view_moved, "without Pencil mode a running tool keeps the finger");
}

/// Pencil mode: a finger tap on a face selects it as a pen tap does, a second tap on another
/// face adds it, and a tap on empty space clears. With a tool running a finger tap draws nothing.
#[test]
fn a_finger_tap_selects() {
    let mut h = Harness::new();
    h.app.home.open = false;
    h.app.run("solid.box", json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0]})).unwrap();
    h.app.animate_fit_all();
    h.frames(30);
    h.app.preferences.pencil_mode = true;
    let top = screen(&mut h, [5.0, 5.0, 10.0]);
    let side = screen(&mut h, [10.0, 5.0, 5.0]);
    finger_tap(&mut h, 1, top);
    assert!(matches!(h.app.session.selection.as_slice(), [solidcraft_engine::Sel::Face { .. }]), "{:?}", h.app.session.selection);
    finger_tap(&mut h, 2, side);
    assert_eq!(h.app.session.selection.len(), 2, "a second tap adds: {:?}", h.app.session.selection);
    let empty = h.app.viewport.rect.map(|r| r.left_top() + vec2(r.width() * 0.85, r.height() * 0.8)).unwrap();
    finger_tap(&mut h, 3, empty);
    assert!(!h.app.session.has_selection(), "a tap on empty space clears: {:?}", h.app.session.selection);

    let mut h = sketching_lines(true);
    let p = screen(&mut h, [5.0, 5.0, 0.0]);
    finger_tap(&mut h, 4, p);
    assert_eq!(open_points(&h), 0, "a finger tap places no point");
    assert_eq!(curves(&h), 0);
}

/// A pen or a finger never brings up the on-screen keyboard for a value box that takes the
/// keyboard by itself; tapping the box does. A mouse is unchanged.
#[test]
fn the_keyboard_waits_for_a_tap_on_the_field() {
    let focused_box = |h: &Harness| h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).map(|r| r.rect.center());
    for pen in PENS {
        // The first point's value boxes take the keyboard and ask for it, as before.
        let mut h = sketching_lines(false);
        let b = screen(&mut h, [30.0, 10.0, 0.0]);
        h.step(&json!({"click": {"sketch": [0, 0]}})).unwrap();
        h.app.synthetic.push(Event::PointerMoved(b));
        h.frames(4);
        let Some(field) = focused_box(&h) else { panic!("a value box has the keyboard after the first point") };
        assert!(h.output.ime.is_some(), "a mouse user's value box asks for text input");
        // Now the pen is what's used: the box keeps the keyboard but asks for no text input.
        let near = b + vec2(0.0, 30.0);
        pen_frame(&mut h, vec![Event::PointerMoved(near)], &[(PenPhase::Enter, near), (PenPhase::Hover, near)]);
        h.frames(2);
        assert!(focused_box(&h).is_some(), "{pen:?}: the box still has the keyboard");
        assert!(h.output.ime.is_none(), "{pen:?}: no text input asked for, so no on-screen keyboard");
        pen_tap(&mut h, pen, field);
        if h.ctx.memory(|m| m.focused()).is_some() {
            assert!(h.output.ime.is_some(), "{pen:?}: a tap on the box asks for the keyboard");
        }
    }
}

/// The preview build's switch: the first pen turns Pencil mode on and the first finger
/// touchscreen navigation, once each, so turning either off again sticks.
#[test]
fn the_preview_turns_pen_and_touch_on_once() {
    use crate::pen::InputKind;
    let mut prefs = crate::prefs::Prefs::default();
    let mut switched = (false, false);
    crate::pencil::preview_switch(&mut prefs, &mut switched, InputKind::Mouse);
    assert!(!prefs.pencil_mode && !prefs.touchscreen_navigation);
    crate::pencil::preview_switch(&mut prefs, &mut switched, InputKind::Pen);
    assert!(prefs.pencil_mode);
    prefs.pencil_mode = false;
    crate::pencil::preview_switch(&mut prefs, &mut switched, InputKind::Pen);
    assert!(!prefs.pencil_mode, "off again sticks");
    crate::pencil::preview_switch(&mut prefs, &mut switched, InputKind::Finger);
    assert!(prefs.touchscreen_navigation);
}

/// The HP laptop's pen under KWin's tablet protocol (`test_data/pen/wayland-kwin-elan2513.log`):
/// each contact, pressed and released where the log says, replayed into the Line tool in Pencil
/// mode as a hover pen's stroke. Each stroke long enough to be one draws one line, and none
/// leaves the chain open.
#[test]
fn a_recorded_wayland_session_draws_a_line_per_stroke() {
    let log = include_str!("test_data/pen/wayland-kwin-elan2513.log");
    let at = |line: &str| -> Option<Pos2> {
        let rest = line.split("PhysicalPosition { x: ").nth(1)?;
        let (x, rest) = rest.split_once(", y: ")?;
        let (y, _) = rest.split_once(' ')?;
        Some(pos2(x.parse().ok()?, y.parse().ok()?))
    };
    let mut contacts = Vec::new();
    let mut down = None;
    for line in log.lines() {
        if line.contains("button: Contact, state: Pressed") {
            down = at(line);
        } else if line.contains("button: Contact, state: Released")
            && let (Some(a), Some(b)) = (down.take(), at(line))
        {
            contacts.push((a, b));
        }
    }
    assert!(contacts.len() >= 20, "{} contacts", contacts.len());
    let mut h = sketching_lines(true);
    let view = h.app.viewport.rect.unwrap();
    // The log is in the laptop's physical pixels; its contacts span about 1430 × 870 of them
    // around (1054, 563). Fitted into the view.
    let scale = (0.85 * view.width() / 1430.0).min(0.85 * view.height() / 870.0);
    let fit = |p: Pos2| view.center() + (p - pos2(1054.0, 563.0)) * scale;
    let mut strokes = 0;
    for (a, b) in contacts {
        let (a, b) = (fit(a), fit(b));
        let before = curves(&h);
        let fresh = open_points(&h) == 0;
        line_stroke(&mut h, Pen::Hover, a, b);
        // Ended well clear of the start, and not on a point the stroke could have closed onto.
        if fresh && a.distance(b) > 30.0 {
            strokes += 1;
            assert_eq!(curves(&h), before + 1, "a stroke from {a:?} to {b:?} draws one line");
            assert_eq!(open_points(&h), 0, "and leaves no chain open");
        }
    }
    assert!(strokes >= 3, "{strokes} strokes checked");
    h.step(&json!({"expect": {"errors": 0}})).unwrap();
}

/// Several fingers at once, each along its own path (all the same length), as eframe's web runner
/// reports them: the first finger's press, then every finger's touch.
fn fingers(h: &mut Harness, paths: &[Vec<Pos2>]) {
    let Some(lead) = paths.first() else { return };
    let touch = |i: usize, phase, pos| Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(40 + i as u64), phase, pos, force: None };
    h.frame_with_pen(vec![button(lead[0], true)], PenFrame { finger_down: Some(lead[0]), ..Default::default() });
    let mut start = vec![button(lead[0], true)];
    start.extend(paths.iter().enumerate().map(|(i, p)| touch(i, egui::TouchPhase::Start, p[0])));
    h.frame_with(start);
    for k in 1..lead.len() {
        let mut step = vec![Event::PointerMoved(lead[k])];
        step.extend(paths.iter().enumerate().map(|(i, p)| touch(i, egui::TouchPhase::Move, p[k])));
        h.frame_with(step);
    }
    let end = lead[lead.len() - 1];
    let mut lift = vec![button(end, false), Event::PointerGone];
    lift.extend(paths.iter().enumerate().map(|(i, p)| touch(i, egui::TouchPhase::End, p[p.len() - 1])));
    h.frame_with(lift);
    h.frames(4);
}

fn box_in_view(pencil: bool) -> Harness {
    let mut h = Harness::new();
    h.app.home.open = false;
    h.app.run("solid.box", json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0]})).unwrap();
    h.app.animate_fit_all();
    h.frames(30);
    h.app.preferences.pencil_mode = pencil;
    h.app.preferences.touchscreen_navigation = true;
    h
}

/// Pencil mode: three fingers swiped left undo, swiped right redo, once a swipe each.
#[test]
fn three_fingers_swipe_to_undo_and_redo() {
    let mut h = box_in_view(true);
    let has_box = |h: &Harness| h.app.session.world_state().is_ok_and(|w| w.body("Body1").is_some());
    assert!(has_box(&h));
    let centre = h.app.viewport.rect.unwrap().center();
    let swipe = |dx: f32| -> Vec<Vec<Pos2>> {
        [vec2(-40.0, 0.0), vec2(0.0, -20.0), vec2(40.0, 0.0)]
            .iter()
            .map(|offset| (0..=10).map(|k| centre + *offset + vec2(dx * k as f32 / 10.0, 0.0)).collect())
            .collect()
    };
    // How far the view's target moved, against how far away the view is.
    let panned = |h: &Harness, from: &solidcraft_viewport::Camera| {
        let (a, b) = (h.app.cam.target, from.target);
        ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt() / from.distance
    };
    let view = h.app.cam;
    fingers(&mut h, &swipe(-200.0));
    assert!(!has_box(&h), "swiped left: undone");
    assert!(panned(&h, &view) < 0.01, "three fingers don't pan: {}", panned(&h, &view));
    fingers(&mut h, &swipe(200.0));
    assert!(has_box(&h), "swiped right: redone");

    // Without Pencil mode, three fingers pan as before.
    let mut h = box_in_view(false);
    let view = h.app.cam;
    fingers(&mut h, &swipe(-200.0));
    assert!(has_box(&h), "no undo");
    assert!(panned(&h, &view) > 0.05, "three fingers pan: {}", panned(&h, &view));
}

/// Pencil mode: two fingers twisting about their middle turn the view; without Pencil mode the
/// same twist leaves the view as it is (its middle doesn't move and the fingers stay as far apart).
#[test]
fn two_fingers_twist_to_turn_the_view() {
    let turned = |pencil: bool| {
        let mut h = box_in_view(pencil);
        let centre = h.app.viewport.rect.unwrap().center();
        let around = |start: f32| -> Vec<Pos2> {
            (0..=12).map(|k| centre + egui::emath::Rot2::from_angle(start - 0.06 * k as f32) * vec2(80.0, 0.0)).collect()
        };
        let before = (h.app.cam.yaw, h.app.cam.pitch);
        fingers(&mut h, &[around(0.0), around(std::f32::consts::PI)]);
        (h.app.cam.yaw - before.0).abs() > 0.1 || (h.app.cam.pitch - before.1).abs() > 0.1
    };
    assert!(turned(true), "Pencil mode: the twist turns the view");
    assert!(!turned(false), "without it the twist does nothing");
}

/// A finger that goes down at `path[0]`, stays still for `hold` frames, then moves along the rest
/// of `path` and lifts.
fn finger_hold(h: &mut Harness, id: u64, hold: usize, path: &[Pos2]) {
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
    let touch = |phase, pos| Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(id), phase, pos, force: None };
    h.frame_with_pen(vec![button(first, true)], PenFrame { finger_down: Some(first), ..Default::default() });
    h.frame_with(vec![button(first, true), touch(egui::TouchPhase::Start, first)]);
    h.frames(hold);
    for &p in &path[1..] {
        h.frame_with(vec![Event::PointerMoved(p), touch(egui::TouchPhase::Move, p)]);
    }
    h.frame_with(vec![button(last, false), Event::PointerGone, touch(egui::TouchPhase::End, last)]);
    h.frames(4);
}

/// Pencil mode: a finger held still and then moved draws a selection box instead of turning the
/// view; held and lifted without moving it opens Select Other there. A finger that moves at once
/// still turns the view.
#[test]
fn a_held_finger_selects_by_box_or_opens_select_other() {
    let mut h = box_in_view(true);
    // Right to left: a crossing box takes what it touches.
    let view = h.app.viewport.rect.unwrap();
    let (a, b) = (view.center() + vec2(0.3 * view.width(), -0.3 * view.height()), view.center() + vec2(-0.3 * view.width(), 0.3 * view.height()));
    let cam = h.app.cam;
    let path: Vec<Pos2> = (0..=10).map(|k| a.lerp(b, k as f32 / 10.0)).collect();
    finger_hold(&mut h, 1, 40, &path);
    assert!(h.app.session.has_selection(), "the box took what it went round");
    assert_eq!((h.app.cam.yaw, h.app.cam.pitch), (cam.yaw, cam.pitch), "and the view stayed");

    h.app.run("select.clear", json!({})).unwrap();
    let top = screen(&mut h, [5.0, 5.0, 10.0]);
    finger_hold(&mut h, 2, 40, &[top]);
    assert!(crate::select_other::is_open(&h.app), "held and lifted: Select Other");
    crate::select_other::close(&mut h.app);

    finger_hold(&mut h, 3, 0, &path);
    assert!(!h.app.session.has_selection(), "a finger that moves at once selects nothing");
    assert!((h.app.cam.yaw, h.app.cam.pitch) != (cam.yaw, cam.pitch), "it turns the view");
}

/// A hovering pen pressed its barrel button at `path[0]`, moved along `path` and let it go, as a
/// browser reports it: the barrel as the secondary button, and the samples with it held.
fn barrel_hover(h: &mut Harness, path: &[Pos2]) {
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
    let secondary = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    let with_barrel = |phase, pos, barrel| {
        let mut s = PenSample::new(PenId(1), phase, pos, 0.0);
        s.buttons.barrel = barrel;
        PenFrame { samples: vec![s], ..Default::default() }
    };
    h.frame_with_pen(vec![Event::PointerMoved(first)], with_barrel(PenPhase::Enter, first, false));
    h.frame_with_pen(vec![secondary(first, true)], with_barrel(PenPhase::Hover, first, true));
    for &p in &path[1..] {
        h.frame_with_pen(vec![Event::PointerMoved(p)], with_barrel(PenPhase::Hover, p, true));
    }
    h.frame_with_pen(vec![secondary(last, false)], with_barrel(PenPhase::Hover, last, false));
    h.frames(4);
}

/// Pencil mode: the pen moved with its barrel button held turns the view and opens no menu; a
/// barrel press that doesn't move is still a right-click (the menu).
#[test]
fn the_pen_barrel_held_turns_the_view() {
    let mut h = box_in_view(true);
    let top = screen(&mut h, [5.0, 5.0, 10.0]);
    let cam = h.app.cam;
    let path: Vec<Pos2> = (0..=10).map(|k| top + vec2(12.0 * k as f32, 0.0)).collect();
    barrel_hover(&mut h, &path);
    assert!((h.app.cam.yaw - cam.yaw).abs() > 1e-3, "the view turned");
    assert!(h.app.viewport.context_menu.is_none(), "no menu after a barrel drag");
    let top = screen(&mut h, [5.0, 5.0, 10.0]);
    barrel_hover(&mut h, &[top]);
    assert!(h.app.viewport.context_menu.is_some(), "a barrel click is a right-click");
}

/// Pencil mode: a pen or finger tap on what is already selected opens the menu for it and keeps
/// the selection, with either pen and with a finger.
#[test]
fn a_tap_on_the_selection_opens_the_menu() {
    for pen in [Some(Pen::Hover), Some(Pen::NoHover), None] {
        let mut h = box_in_view(true);
        let top = screen(&mut h, [5.0, 5.0, 10.0]);
        let tap = |h: &mut Harness, id| match pen {
            Some(pen) => pen_tap(h, pen, top),
            None => finger_tap(h, id, top),
        };
        tap(&mut h, 1);
        assert_eq!(h.app.session.selection.len(), 1, "{pen:?}");
        assert!(h.app.viewport.context_menu.is_none(), "{pen:?}");
        tap(&mut h, 2);
        assert_eq!(h.app.session.selection.len(), 1, "{pen:?}: still selected");
        assert!(h.app.viewport.context_menu.is_some(), "{pen:?}: the menu opened");
    }
}

/// With "switch to a tangent arc" on, a hovering pen that wiggles on the chain's last point
/// switches the Line tool to tangent arcs, as resting there does; a mouse's wiggle doesn't.
#[test]
fn a_pen_wiggle_switches_to_a_tangent_arc() {
    for pen in [true, false] {
        let mut h = sketching_lines(false);
        h.app.preferences.line_hover_tangent_arc = true;
        let (a, b) = (screen(&mut h, [0.0, 0.0, 0.0]), screen(&mut h, [30.0, 0.0, 0.0]));
        if pen {
            pen_tap(&mut h, Pen::Hover, a);
            pen_tap(&mut h, Pen::Hover, b);
        } else {
            h.step(&json!({"click": {"sketch": [0, 0]}})).unwrap();
            h.step(&json!({"click": {"sketch": [30, 0]}})).unwrap();
        }
        assert_eq!(curves(&h), 1);
        let mut path = vec![b + vec2(0.0, 40.0), b + vec2(0.0, 20.0)];
        path.extend((0..8).map(|k| b + vec2(if k % 2 == 0 { 6.0 } else { -6.0 }, 0.0)));
        for p in path {
            if pen {
                pen_frame(&mut h, vec![Event::PointerMoved(p)], &[(PenPhase::Hover, p)]);
            } else {
                h.frame_with(vec![Event::PointerMoved(p)]);
            }
        }
        let tool = h.app.tool.as_ref().map(|t| t.cmd);
        if pen {
            assert_eq!(tool, Some("sketch.arc.tangent"), "the pen's wiggle switched");
        } else {
            assert_eq!(tool, Some("sketch.line"), "a mouse's wiggle doesn't");
        }
    }
}
