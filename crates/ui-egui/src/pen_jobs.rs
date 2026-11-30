//! What the pen's buttons, its eraser and its actions do (#24021): a job each, set in
//! Preferences › Navigation the way a 3D mouse's buttons get theirs.
//!
//! An input with no job is left as the platform reports it, so nothing changes until someone
//! sets one: a browser makes the barrel a right-click (a middle click on Linux), and the eraser
//! and the actions do nothing. An input with a job loses the mouse buttons the platform makes of
//! it, and does the job instead:
//!
//! - the context menu, the tool ring and the radial menu press the right button where the pen is
//!   and let it go where the pen lets go, so they open and pick the way they do with a mouse; the
//!   ring and the radial menu open whether or not their own preferences are on
//!   ([`State::secondary`]);
//! - navigate turns the view by the pen's motion while the input is held ([`State::orbit`]);
//! - Undo, Esc and "last tool or Select" run once when the input is pressed.
//!
//! The eraser counts as pressed while it touches the surface. An action ([`PenAction`]) has no
//! press and no position: it runs at once, where the pen was last, and only jobs that need no
//! holding can be set for one ([`PenJob::MOMENTARY`]).

use std::collections::BTreeMap;

use egui::{Event, PointerButton, Pos2, RawInput, Vec2};
use serde::{Deserialize, Serialize};

use crate::SolveApp;
use crate::pen::{PenAction, PenFrame, PenPhase, PenSample, PenTool};

/// How far the pen moves with a navigate input held before the view turns, in points: a press
/// that wobbles less is no drag.
const DRAG_SLOP: f32 = 4.0;

/// A pen input a job can be set for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PenInput {
    /// The barrel button: the lower one, or the only one.
    Barrel,
    /// A second button on the barrel.
    Side,
    /// The eraser end, or the button that turns the tip into one, touching the surface.
    Eraser,
    /// The first action with no position (a squeeze, where a platform has one).
    Aux1,
    /// The second action with no position (a double-tap on the barrel).
    Aux2,
}

impl PenInput {
    pub const ALL: [PenInput; 5] = [PenInput::Barrel, PenInput::Side, PenInput::Eraser, PenInput::Aux1, PenInput::Aux2];

    /// An action, not a button: it has no press to hold.
    pub fn is_action(self) -> bool {
        matches!(self, PenInput::Aux1 | PenInput::Aux2)
    }

    /// Where it is kept while held.
    fn slot(self) -> Option<usize> {
        match self {
            PenInput::Barrel => Some(0),
            PenInput::Side => Some(1),
            PenInput::Eraser => Some(2),
            PenInput::Aux1 | PenInput::Aux2 => None,
        }
    }

    /// Whether this button is held after `s`.
    fn held(self, s: &PenSample) -> bool {
        let in_range = !matches!(s.phase, PenPhase::Leave | PenPhase::Cancel);
        in_range
            && match self {
                PenInput::Barrel => s.buttons.barrel,
                PenInput::Side => s.buttons.side,
                PenInput::Eraser => s.tool == PenTool::Eraser && s.contact,
                PenInput::Aux1 | PenInput::Aux2 => false,
            }
    }
}

/// What a pen input does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PenJob {
    /// A right-click: the context menu, or what the right button does in a tool.
    ContextMenu,
    /// The ring of the studio's tools (`mouse_gesture`): hold and move to open it, move into a
    /// zone to pick.
    ToolRing,
    /// The context menu as a ring (`menu_popup::marking_popup`).
    RadialMenu,
    /// Turn the view while held.
    Navigate,
    Undo,
    /// Esc: end what is being drawn, or the tool.
    Escape,
    /// Leave the running tool for Select, or start the last tool again.
    LastTool,
    /// Nothing, not even what the platform makes of it.
    Nothing,
}

impl PenJob {
    pub const ALL: [PenJob; 8] = [
        PenJob::ContextMenu,
        PenJob::ToolRing,
        PenJob::RadialMenu,
        PenJob::Navigate,
        PenJob::Undo,
        PenJob::Escape,
        PenJob::LastTool,
        PenJob::Nothing,
    ];
    /// The jobs an action can do: those that need no holding.
    pub const MOMENTARY: [PenJob; 6] = [PenJob::ContextMenu, PenJob::RadialMenu, PenJob::Undo, PenJob::Escape, PenJob::LastTool, PenJob::Nothing];

    /// Whether this job presses the right button.
    fn is_secondary(self) -> bool {
        matches!(self, PenJob::ContextMenu | PenJob::ToolRing | PenJob::RadialMenu)
    }

    /// The jobs `input` can be set to.
    pub fn for_input(input: PenInput) -> &'static [PenJob] {
        if input.is_action() { &Self::MOMENTARY } else { &Self::ALL }
    }
}

/// A button with a job, held.
#[derive(Clone, Copy, Debug)]
struct Held {
    job: PenJob,
    from: Pos2,
    at: Pos2,
    moved: bool,
}

/// What the pen's jobs keep between frames, and what they say about this one.
#[derive(Debug, Default)]
pub struct State {
    held: [Option<Held>; 3],
    /// Where the pen was last, for an action.
    last_pos: Option<Pos2>,
    /// The job whose right button the pen holds, or let go of in this frame.
    pub(crate) secondary: Option<PenJob>,
    /// How far the pen moved with a navigate input held in this frame: the view turns by it.
    pub(crate) orbit: Vec2,
    /// The pen has sent an action since the app started: Preferences lists the actions.
    pub(crate) actions_seen: bool,
}

impl State {
    /// The pen holds the right button for the tool ring.
    pub(crate) fn ring(&self) -> bool {
        self.secondary == Some(PenJob::ToolRing)
    }

    /// The pen holds, or let go of, the right button for the radial menu.
    pub(crate) fn radial(&self) -> bool {
        self.secondary == Some(PenJob::RadialMenu)
    }
}

/// The job set for `input`, if any.
pub fn job(app: &SolveApp, input: PenInput) -> Option<PenJob> {
    app.preferences.pen_buttons.get(&input).copied().filter(|job| PenJob::for_input(input).contains(job))
}

/// Before the frame: do the jobs of this frame's pen inputs, and take out the mouse buttons the
/// platform made of an input with a job. Nothing at all without a job.
pub(crate) fn apply(app: &mut SolveApp, ctx: &egui::Context, raw: &mut RawInput, pen: &PenFrame) {
    app.pen_jobs.orbit = Vec2::ZERO;
    app.pen_jobs.secondary = None;
    app.pen_jobs.actions_seen |= !pen.actions.is_empty();
    if app.preferences.pen_buttons.is_empty() {
        app.pen_jobs = State { actions_seen: app.pen_jobs.actions_seen, ..State::default() };
        return;
    }
    let buttons = [PenInput::Barrel, PenInput::Side, PenInput::Eraser];
    let jobs: Vec<(PenInput, Option<PenJob>)> = buttons.iter().map(|&input| (input, job(app, input))).collect();
    // A button held since an earlier frame is the pen's whatever this frame says.
    let mut heard = app.pen_jobs.held.iter().any(Option::is_some);
    let mut eraser = app.pen_jobs.held.get(2).is_some_and(Option::is_some);
    let mut out = Vec::new();
    let mut run = Vec::new();
    for s in &pen.samples {
        if !matches!(s.phase, PenPhase::Leave | PenPhase::Cancel) {
            app.pen_jobs.last_pos = Some(s.pos);
        }
        for &(input, job) in &jobs {
            let (Some(job), Some(slot)) = (job, input.slot()) else { continue };
            let state = &mut app.pen_jobs;
            let Some(entry) = state.held.get_mut(slot) else { continue };
            match (entry.as_mut(), input.held(s)) {
                (None, true) => {
                    *entry = Some(Held { job, from: s.pos, at: s.pos, moved: false });
                    heard = true;
                    eraser |= input == PenInput::Eraser;
                    if job.is_secondary() {
                        out.extend([Event::PointerMoved(s.pos), secondary(s.pos, true)]);
                    } else {
                        run.push(job);
                    }
                }
                (Some(h), true) => {
                    h.moved |= beyond_slop(h.from, s.pos);
                    if h.job == PenJob::Navigate && h.moved {
                        state.orbit += s.pos - h.at;
                    }
                    h.at = s.pos;
                }
                (Some(h), false) => {
                    if h.job.is_secondary() {
                        let at = if s.pos.is_finite() { s.pos } else { h.at };
                        out.extend([Event::PointerMoved(at), secondary(at, false)]);
                        state.secondary = Some(h.job);
                    }
                    *entry = None;
                }
                (None, false) => {}
            }
        }
    }
    if let Some(h) = app.pen_jobs.held.iter().flatten().find(|h| h.job.is_secondary()) {
        app.pen_jobs.secondary = Some(h.job);
    }
    if !app.pen_jobs.orbit.is_finite() {
        app.pen_jobs.orbit = Vec2::ZERO;
    }
    // shortcut: the platform's right and middle presses can't be told apart by pen button, so
    // while one button with a job is held, the other button's presses are dropped too; tell them
    // apart if anyone binds only one of two buttons and misses the other.
    if heard {
        raw.events.retain(|e| match e {
            Event::PointerButton { button: PointerButton::Secondary | PointerButton::Middle, .. } => false,
            // A browser that makes the eraser's contact a click.
            Event::PointerButton { button: PointerButton::Primary, .. } => !eraser,
            _ => true,
        });
    }
    raw.events.extend(out);
    // Actions have no position: where the pen was last, else where the pointer is.
    let at = app.pen_jobs.last_pos.or_else(|| ctx.input(|i| i.pointer.latest_pos()));
    for action in &pen.actions {
        let input = match action {
            PenAction::Aux1 => PenInput::Aux1,
            PenAction::Aux2 => PenInput::Aux2,
        };
        match job(app, input) {
            Some(job) if job.is_secondary() => {
                if let Some(at) = at {
                    raw.events.extend([Event::PointerMoved(at), secondary(at, true), secondary(at, false)]);
                    app.pen_jobs.secondary = Some(job);
                }
            }
            Some(job) => run.push(job),
            None => {}
        }
    }
    for job in run {
        run_job(app, raw, job);
    }
}

/// Whether `to` is farther than [`DRAG_SLOP`] from `from`; the kernel measures it.
fn beyond_slop(from: Pos2, to: Pos2) -> bool {
    let point = |p: Pos2| [f64::from(p.x), f64::from(p.y), 0.0];
    solidcraft_kernel::points::point_distance(point(from), point(to)).map_or(true, |d| d.value > f64::from(DRAG_SLOP))
}

fn secondary(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE }
}

/// The jobs that run once, on the press.
fn run_job(app: &mut SolveApp, raw: &mut RawInput, job: PenJob) {
    match job {
        PenJob::Undo => {
            if solidcraft_engine::find_command("edit.undo").is_some_and(|c| c.info(&app.session).enabled) {
                app.start("edit.undo");
            }
        }
        PenJob::Escape => {
            for pressed in [true, false] {
                raw.events.push(Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
            }
        }
        PenJob::LastTool => {
            if app.tool.is_some() {
                // Esc until the tool is down, so what is drawn stays as Esc keeps it; capped in
                // case a tool's Esc never puts it down.
                for _ in 0..4 {
                    if app.tool.is_none() || !crate::toolbar::cancel_unfinished(app) {
                        break;
                    }
                }
            } else {
                app.repeat_last();
            }
        }
        PenJob::ContextMenu | PenJob::ToolRing | PenJob::RadialMenu | PenJob::Navigate | PenJob::Nothing => {}
    }
}

/// Saved jobs, each kept only if this version can read it.
pub(crate) fn jobs_that_read<'de, D: serde::Deserializer<'de>>(saved: D) -> Result<BTreeMap<PenInput, PenJob>, D::Error> {
    let saved = BTreeMap::<String, serde_json::Value>::deserialize(saved)?;
    Ok(saved
        .into_iter()
        .filter_map(|(input, job)| {
            let read = serde_json::from_value(serde_json::Value::String(input.clone())).ok().zip(serde_json::from_value(job).ok());
            if read.is_none() {
                log::warn!("preferences: the pen's `{input}` job can't be read; leaving it as the system reports it");
            }
            read
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pen::{PenButtons, PenId};
    use crate::scenario::Harness;
    use egui::{Modifiers, pos2, vec2};
    use serde_json::json;

    /// A pen sample with the barrel as given and the tip as given.
    fn sample(phase: PenPhase, pos: Pos2, barrel: bool) -> PenSample {
        PenSample { buttons: PenButtons { barrel, side: false }, ..PenSample::new(PenId(1), phase, pos, 0.0) }
    }

    fn frame(samples: Vec<PenSample>) -> PenFrame {
        PenFrame { samples, ..Default::default() }
    }

    fn mouse(button: PointerButton, pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
    }

    /// A box in the middle of the view, nothing selected, and the pen's spot over it.
    fn box_in_view() -> (Harness, Pos2) {
        let mut h = Harness::new();
        h.app.home.open = false;
        h.app.run("solid.box", json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0]})).unwrap();
        h.app.animate_fit_all();
        h.frames(30);
        let at = h.app.viewport.rect.unwrap().center();
        (h, at)
    }

    /// A hovering pen comes in at `path[0]`, presses its barrel button there, moves along `path`
    /// and lets go, as a browser on Linux reports it: the button as the middle one.
    fn barrel(h: &mut Harness, path: &[Pos2]) {
        let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
        h.frame_with_pen(vec![Event::PointerMoved(first)], frame(vec![sample(PenPhase::Enter, first, false)]));
        h.frame_with_pen(vec![mouse(PointerButton::Middle, first, true)], frame(vec![sample(PenPhase::Hover, first, true)]));
        for &p in &path[1..] {
            h.frame_with_pen(vec![Event::PointerMoved(p)], frame(vec![sample(PenPhase::Hover, p, true)]));
        }
        h.frame_with_pen(vec![mouse(PointerButton::Middle, last, false)], frame(vec![sample(PenPhase::Hover, last, false)]));
        h.frames(4);
    }

    fn line(from: Pos2, step: egui::Vec2, n: usize) -> Vec<Pos2> {
        (0..=n).map(|k| from + step * k as f32).collect()
    }

    fn features(h: &Harness) -> usize {
        h.app.session.doc.features.len()
    }

    /// No job set: the frame is left exactly as the platform made it, whatever the pen did.
    #[test]
    fn without_a_job_nothing_changes() {
        let mut h = Harness::new();
        let p = pos2(200.0, 200.0);
        let events = vec![mouse(PointerButton::Secondary, p, true), mouse(PointerButton::Middle, p, false)];
        let mut raw = egui::RawInput { events: events.clone(), ..Default::default() };
        let mut pen = frame(vec![sample(PenPhase::Hover, p, true), sample(PenPhase::Hover, p + vec2(50.0, 0.0), true)]);
        pen.actions = vec![PenAction::Aux1, PenAction::Aux2];
        apply(&mut h.app, &h.ctx, &mut raw, &pen);
        assert_eq!(raw.events, events);
        assert_eq!((h.app.pen_jobs.orbit, h.app.pen_jobs.secondary), (Vec2::ZERO, None));
        assert!(h.app.pen_jobs.actions_seen, "Preferences learns the pen has actions");
    }

    /// The barrel set to the context menu: the middle button a browser on Linux makes of it
    /// becomes the right button, pressed and let go where the pen was.
    #[test]
    fn the_context_menu_job_makes_the_barrel_a_right_click() {
        let mut h = Harness::new();
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::ContextMenu);
        let p = pos2(200.0, 200.0);
        let mut raw = egui::RawInput { events: vec![mouse(PointerButton::Middle, p, true)], ..Default::default() };
        apply(&mut h.app, &h.ctx, &mut raw, &frame(vec![sample(PenPhase::Hover, p, true)]));
        assert_eq!(raw.events, vec![Event::PointerMoved(p), mouse(PointerButton::Secondary, p, true)]);
        let q = p + vec2(3.0, 0.0);
        let mut raw = egui::RawInput { events: vec![mouse(PointerButton::Middle, q, false)], ..Default::default() };
        apply(&mut h.app, &h.ctx, &mut raw, &frame(vec![sample(PenPhase::Hover, q, false)]));
        assert_eq!(raw.events, vec![Event::PointerMoved(q), mouse(PointerButton::Secondary, q, false)]);
        assert_eq!(h.app.pen_jobs.secondary, Some(PenJob::ContextMenu), "the release frame still says whose it is");
    }

    /// In the app: a barrel click set to the context menu opens the menu.
    #[test]
    fn a_barrel_click_opens_the_context_menu() {
        let (mut h, at) = box_in_view();
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::ContextMenu);
        barrel(&mut h, &[at]);
        assert!(h.app.viewport.context_menu.is_some());
        assert!(!h.app.menu.radial, "a list, the radial preference being off");
    }

    /// The barrel set to the radial menu opens the menu as a ring, with the radial preference off,
    /// and the ring stays a ring while it is open.
    #[test]
    fn a_barrel_click_opens_the_radial_menu() {
        let (mut h, at) = box_in_view();
        assert!(!h.app.preferences.radial_context_menu);
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::RadialMenu);
        barrel(&mut h, &[at]);
        assert!(h.app.viewport.context_menu.is_some());
        assert!(h.app.menu.radial, "the pen's menu is a ring");
        h.frames(10);
        assert!(h.app.menu.radial, "and stays one");
        crate::context_menu::close(&mut h.app);
        h.frames(2);
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::ContextMenu);
        barrel(&mut h, &[at]);
        assert!(h.app.viewport.context_menu.is_some() && !h.app.menu.radial, "a plain right-click still opens the list");
    }

    /// The barrel set to nothing: its click opens no menu and does nothing else.
    #[test]
    fn a_barrel_set_to_nothing_does_nothing() {
        let (mut h, at) = box_in_view();
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::Nothing);
        // The fit's last steps still move the target: let the view settle first.
        h.frames(120);
        let (cam, before) = (h.app.cam, features(&h));
        barrel(&mut h, &line(at, vec2(12.0, 0.0), 4));
        barrel(&mut h, &[at]);
        assert!(h.app.viewport.context_menu.is_none());
        assert_eq!((h.app.cam.yaw, h.app.cam.pitch, h.app.cam.target), (cam.yaw, cam.pitch, cam.target), "no orbit, no pan");
        assert_eq!(features(&h), before);
    }

    /// The barrel set to the tool ring: held and moved, it opens the studio's ring with mouse
    /// gestures off, and opens no menu.
    #[test]
    fn a_barrel_drag_opens_the_tool_ring() {
        let (mut h, at) = box_in_view();
        assert!(!crate::mouse_gesture::active(&h.app), "gestures are off");
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::ToolRing);
        let path = line(at, vec2(2.0, 0.0), 6);
        let last = path[path.len() - 1];
        h.frame_with_pen(vec![Event::PointerMoved(at)], frame(vec![sample(PenPhase::Enter, at, false)]));
        h.frame_with_pen(vec![mouse(PointerButton::Middle, at, true)], frame(vec![sample(PenPhase::Hover, at, true)]));
        for &p in &path[1..] {
            h.frame_with_pen(vec![Event::PointerMoved(p)], frame(vec![sample(PenPhase::Hover, p, true)]));
        }
        assert!(crate::mouse_gesture::is_open(&h.app), "the ring is open while the barrel is held");
        h.frame_with_pen(vec![mouse(PointerButton::Middle, last, false)], frame(vec![sample(PenPhase::Hover, last, false)]));
        h.frames(4);
        assert!(!crate::mouse_gesture::is_open(&h.app), "letting go closes it");
        assert!(h.app.viewport.context_menu.is_none(), "the ring's press is no right-click");
        assert!(!crate::mouse_gesture::active(&h.app), "and gestures are off again");
    }

    /// The barrel set to navigate: moving with it held turns the view, and opens no menu.
    #[test]
    fn a_barrel_drag_set_to_navigate_turns_the_view() {
        let (mut h, at) = box_in_view();
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::Navigate);
        let cam = h.app.cam;
        barrel(&mut h, &line(at, vec2(12.0, 0.0), 10));
        assert!((h.app.cam.yaw - cam.yaw).abs() > 1e-3, "the view turned");
        assert!(h.app.viewport.context_menu.is_none());
        let cam = h.app.cam;
        barrel(&mut h, &[at]);
        assert_eq!((h.app.cam.yaw, h.app.cam.pitch), (cam.yaw, cam.pitch), "a click doesn't turn it");
        assert!(h.app.viewport.context_menu.is_none(), "and is no right-click");
    }

    /// The eraser set to Undo: each time it touches, one step is undone, and its contact clicks
    /// nothing.
    #[test]
    fn the_eraser_set_to_undo_undoes_once_a_touch() {
        let (mut h, at) = box_in_view();
        h.app.run("solid.box", json!({"length": 5, "width": 5, "height": 5, "corner": [20, 0, 0]})).unwrap();
        h.frames(4);
        h.app.preferences.pen_buttons.insert(PenInput::Eraser, PenJob::Undo);
        let before = features(&h);
        let eraser = |phase, pos| PenSample { tool: PenTool::Eraser, ..PenSample::new(PenId(1), phase, pos, 0.0) };
        h.frame_with_pen(vec![Event::PointerMoved(at)], frame(vec![eraser(PenPhase::Enter, at), eraser(PenPhase::Hover, at)]));
        h.frame_with_pen(vec![mouse(PointerButton::Primary, at, true)], frame(vec![eraser(PenPhase::Down, at)]));
        for k in 1..4 {
            let p = at + vec2(3.0 * k as f32, 0.0);
            h.frame_with_pen(vec![Event::PointerMoved(p)], frame(vec![eraser(PenPhase::Move, p)]));
        }
        h.frame_with_pen(vec![mouse(PointerButton::Primary, at, false)], frame(vec![eraser(PenPhase::Up, at)]));
        h.frames(4);
        assert_eq!(features(&h), before - 1, "one touch, one undo");
        assert!(h.app.session.selection.is_empty(), "the eraser clicked nothing");
    }

    /// The side button set to Esc presses Esc once: the running tool goes down.
    #[test]
    fn the_side_button_set_to_esc_ends_the_tool() {
        let mut h = Harness::new();
        h.app.home.open = false;
        h.app.run("sketch.create", json!({"plane": "XY"})).unwrap();
        h.frames(4);
        h.app.start("sketch.line");
        h.frames(4);
        assert!(h.app.tool.is_some());
        h.app.preferences.pen_buttons.insert(PenInput::Side, PenJob::Escape);
        let at = h.app.viewport.rect.unwrap().center();
        let side = |phase, pressed| PenSample { buttons: PenButtons { barrel: false, side: pressed }, ..PenSample::new(PenId(1), phase, at, 0.0) };
        h.frame_with_pen(vec![Event::PointerMoved(at)], frame(vec![side(PenPhase::Enter, false)]));
        h.frame_with_pen(vec![mouse(PointerButton::Secondary, at, true)], frame(vec![side(PenPhase::Hover, true)]));
        h.frame_with_pen(vec![mouse(PointerButton::Secondary, at, false)], frame(vec![side(PenPhase::Hover, false)]));
        h.frames(4);
        assert!(h.app.tool.is_none(), "Esc put the tool down");
        assert!(h.app.viewport.context_menu.is_none(), "the side button's right-click is gone");
    }

    /// The barrel set to "last tool or Select": a press puts the running tool down, the next one
    /// starts it again.
    #[test]
    fn the_last_tool_job_switches_between_the_tool_and_select() {
        let mut h = Harness::new();
        h.app.home.open = false;
        h.app.run("sketch.create", json!({"plane": "XY"})).unwrap();
        h.frames(4);
        h.app.start("sketch.circle.center");
        h.frames(4);
        let tool = h.app.tool.as_ref().map(|t| t.cmd);
        assert!(tool.is_some());
        h.app.preferences.pen_buttons.insert(PenInput::Barrel, PenJob::LastTool);
        let at = h.app.viewport.rect.unwrap().center();
        barrel(&mut h, &[at]);
        assert!(h.app.tool.is_none(), "Select");
        barrel(&mut h, &[at]);
        assert_eq!(h.app.tool.as_ref().map(|t| t.cmd), tool, "the tool again");
    }

    /// An action runs its job at once; a job that needs holding does nothing for one.
    #[test]
    fn an_action_runs_its_job() {
        let (mut h, _) = box_in_view();
        let before = features(&h);
        h.app.preferences.pen_buttons.insert(PenInput::Aux1, PenJob::ToolRing);
        h.frame_with_pen(vec![], PenFrame { actions: vec![PenAction::Aux1], ..Default::default() });
        h.frames(2);
        assert_eq!(features(&h), before, "the ring needs holding");
        assert!(!crate::mouse_gesture::is_open(&h.app));
        h.app.preferences.pen_buttons.insert(PenInput::Aux2, PenJob::Undo);
        h.frame_with_pen(vec![], PenFrame { actions: vec![PenAction::Aux2], ..Default::default() });
        h.frames(2);
        assert_eq!(features(&h), before - 1, "Aux2 undid");
    }

    /// Hostile input: nothing finite reaches the view from a wild pen with every job set.
    #[test]
    fn hostile_pen_frames_never_turn_the_view_wildly() {
        let (mut h, at) = box_in_view();
        for input in [PenInput::Barrel, PenInput::Side, PenInput::Eraser] {
            h.app.preferences.pen_buttons.insert(input, PenJob::Navigate);
        }
        let wild = Pos2::new(f32::MAX, -f32::MAX);
        h.frame_with_pen(
            vec![],
            frame(vec![sample(PenPhase::Hover, at, true), sample(PenPhase::Hover, wild, true), sample(PenPhase::Leave, wild, false)]),
        );
        h.frames(2);
        assert!(h.app.cam.yaw.is_finite() && h.app.cam.pitch.is_finite());
    }

    /// Saved jobs read leniently: an input or a job this version doesn't know is dropped, the
    /// rest kept, and nothing saved reads as nothing set.
    #[test]
    fn saved_jobs_read_leniently() {
        let read = |saved: serde_json::Value| -> crate::prefs::Prefs { serde_json::from_value(json!({ "pen_buttons": saved })).unwrap() };
        let prefs = read(json!({"barrel": "tool_ring", "side": "teleport", "wand": "undo", "aux2": "undo"}));
        assert_eq!(prefs.pen_buttons, [(PenInput::Barrel, PenJob::ToolRing), (PenInput::Aux2, PenJob::Undo)].into());
        let text = serde_json::to_value(&prefs).unwrap();
        assert_eq!(text["pen_buttons"], json!({"barrel": "tool_ring", "aux2": "undo"}));
        assert!(crate::prefs::Prefs::default().pen_buttons.is_empty());
    }
}
