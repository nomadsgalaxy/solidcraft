//! The web app's side of the pen model (`solidcraft_ui_egui::pen`, #24289): the `?touch-log`
//! diagnostic, and the tests that replay recorded browser sessions through the app.
//!
//! The browser's pointer events reach the app through `pointer_stream` like every other pointer's;
//! `solidcraft_ui_egui::pen::PenMapper` reads the pen's among them. The recordings under
//! `crates/ui-egui/src/test_data/pen` are the browser's own numbers, one event a line, so the tests
//! here turn each line into the browser event it was and run it through `pointer_stream` as the app
//! does.

#[cfg(target_arch = "wasm32")]
/// `?touch-log` is on (`solidcraft_ui_egui::pen::TOUCH_LOG`).
pub fn touch_log() -> bool {
    solidcraft_ui_egui::pen::TOUCH_LOG.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(target_arch = "wasm32", test))]
/// For `?touch-log`: a frame's touches, presses and releases, in order, if it has any but moves
/// (a frame of moves alone says nothing new), or `finger_down` says a finger went down.
pub fn touch_frame_summary(events: &[egui::Event], finger_down: bool) -> Option<String> {
    let parts: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            egui::Event::Touch { id, phase, pos, .. } => Some(format!("touch {} {phase:?} at {pos:?}", id.0)),
            egui::Event::PointerButton { button, pressed, pos, .. } => {
                Some(format!("{button:?} {} at {pos:?}", if *pressed { "press" } else { "release" }))
            }
            egui::Event::PointerGone => Some("pointer gone".to_owned()),
            _ => None,
        })
        .collect();
    let telling = events.iter().any(|e| match e {
        egui::Event::Touch { phase, .. } => *phase != egui::TouchPhase::Move,
        egui::Event::PointerButton { .. } => true,
        _ => false,
    });
    (finger_down || telling).then(|| if parts.is_empty() { "nothing".to_owned() } else { parts.join(", ") })
}

#[cfg(target_arch = "wasm32")]
/// What an event was aimed at, for `?touch-log`: the canvas, or an element's tag and id.
pub(crate) fn target_name(e: &web_sys::Event) -> String {
    use wasm_bindgen::JsCast;
    match e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
        Some(el) if el.tag_name().eq_ignore_ascii_case("canvas") => format!("the canvas #{}", el.id()),
        Some(el) => format!("{} #{}", el.tag_name().to_lowercase(), el.id()),
        None => "no element".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer_stream::{Canvas, WebPointer};
    use egui::{Event, PointerButton, Pos2};
    use serde::Deserialize;
    use solidcraft_ui_egui::input_sources::{PointerFrame, Pointers, Source};
    use solidcraft_ui_egui::pen::{PenButtons, PenCaps, PenFrame, PenMapper, PenPhase, PenSample};

    const P: Pos2 = Pos2::new(10.0, 20.0);
    /// The recordings are in egui points already.
    const POINTS: Canvas = Canvas { origin: (0.0, 0.0), zoom: 1.0 };
    const TIP: u16 = 1;
    const BARREL: u16 = 2;
    const SIDE: u16 = 4;
    const ERASER: u16 = 32;

    /// One line of a pen recording: a pen's pointer event as the browser reported it.
    #[derive(Clone, Debug, Deserialize)]
    struct RawPointerEvent {
        /// `pointerdown`, `pointermove`, `pointerup`, `pointercancel`, `pointerleave`, or `lost`
        /// (the window lost the focus).
        kind: String,
        id: i32,
        x: f32,
        y: f32,
        /// `timeStamp`, in milliseconds.
        time: f64,
        buttons: u16,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
        twist: f32,
        on_canvas: bool,
    }

    /// The browser event a line of a recording was. `button` isn't recorded: a press or a lift
    /// of the tip is button 0.
    fn web(src: &str, e: &RawPointerEvent) -> WebPointer {
        let tip = match e.kind.as_str() {
            "pointerdown" => e.buttons & TIP != 0,
            "pointerup" => true,
            _ => false,
        };
        WebPointer {
            kind: e.kind.clone(),
            pointer_type: src.to_owned(),
            pointer_id: e.id,
            is_primary: true,
            client: (f64::from(e.x), f64::from(e.y)),
            buttons: e.buttons,
            button: if tip { 0 } else { -1 },
            pressure: f64::from(e.pressure),
            tilt_x: f64::from(e.tilt_x),
            tilt_y: f64::from(e.tilt_y),
            twist: f64::from(e.twist),
            width: 1.0,
            height: 1.0,
            time_stamp: e.time,
            ..Default::default()
        }
    }

    /// The recordings hold the browser's own numbers: a Linux browser's are turned as
    /// `pointer_stream` turns them.
    fn linux_numbering(p: &mut WebPointer) {
        crate::pointer_stream::normalize_pen_buttons(p, true);
    }

    /// What the app keeps between frames for the pen, fed the way the web app feeds it.
    #[derive(Default)]
    struct Feed {
        linux: bool,
        mapper: PenMapper,
        pointers: Pointers,
        input: PointerFrame,
    }

    impl Feed {
        fn linux() -> Self {
            Self { linux: true, ..Default::default() }
        }

        fn note(&mut self, e: &RawPointerEvent) {
            if e.kind == "lost" {
                self.input.lost = true;
                return;
            }
            let mut p = web("pen", e);
            if self.linux {
                linux_numbering(&mut p);
            }
            if let Some(event) = crate::pointer_stream::convert(&p, &[], &[], POINTS, e.on_canvas) {
                crate::pointer_stream::note(&mut self.input, event);
            }
        }

        fn take(&mut self, events: &[Event]) -> PenFrame {
            self.mapper.frame(&mut self.pointers, std::mem::take(&mut self.input), events).1
        }
    }

    fn raw(kind: &str, id: i32, pos: Pos2, buttons: u16, on_canvas: bool) -> RawPointerEvent {
        let pressure = if buttons == 0 { 0.0 } else { 0.5 };
        RawPointerEvent {
            kind: kind.to_owned(),
            id,
            x: pos.x,
            y: pos.y,
            time: 1000.0,
            buttons,
            pressure,
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            on_canvas,
        }
    }

    fn press(id: i32, on_canvas: bool, pos: Pos2) -> RawPointerEvent {
        raw("pointerdown", id, pos, TIP, on_canvas)
    }

    fn lift(id: i32, pos: Pos2) -> RawPointerEvent {
        raw("pointerup", id, pos, 0, true)
    }

    fn release(pos: Pos2) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }
    }

    /// One sample as a line of an expected file: what the model carries, rounded so the file
    /// reads the same on every machine.
    fn line(s: &PenSample) -> serde_json::Value {
        let round = |v: f32| (f64::from(v) * 1e4).round() / 1e4;
        serde_json::json!({
            "pen": s.pen.0,
            "phase": format!("{:?}", s.phase),
            "pos": [round(s.pos.x), round(s.pos.y)],
            "time": (s.time * 1e6).round() / 1e6,
            "contact": s.contact,
            "pressure": s.pressure.map(round),
            "tilt": s.tilt.map(|t| [round(t.x), round(t.y)]),
            "twist": s.twist.map(round),
            "tool": format!("{:?}", s.tool),
            "barrel": s.buttons.barrel,
            "side": s.buttons.side,
        })
    }

    /// Replay a recording, a frame per event as the browser runs them, and tell it the way an
    /// expected file does: every sample that changes what the pen is doing in full, and each run of
    /// hovers or moves between them as its phase and how many there were.
    fn replay(recording: &str, linux: bool) -> (Vec<serde_json::Value>, PenCaps) {
        let mut feed = Feed { linux, ..Default::default() };
        let (mut lines, mut caps): (Vec<serde_json::Value>, _) = (Vec::new(), PenCaps::default());
        for (n, text) in recording.lines().enumerate() {
            let e: RawPointerEvent = serde_json::from_str(text).unwrap_or_else(|why| panic!("line {}: {why}", n + 1));
            feed.note(&e);
            let frame = feed.take(&[]);
            for s in &frame.samples {
                caps = frame.caps;
                if !matches!(s.phase, PenPhase::Hover | PenPhase::Move) {
                    lines.push(line(s));
                    continue;
                }
                let phase = format!("{:?}", s.phase);
                match lines.last_mut().filter(|l| l["phase"] == phase.as_str() && l["count"].is_u64()) {
                    Some(run) => run["count"] = (run["count"].as_u64().unwrap_or(0) + 1).into(),
                    None => lines.push(serde_json::json!({ "pen": s.pen.0, "phase": phase, "count": 1 })),
                }
            }
        }
        (lines, caps)
    }

    /// Each recording's name, events, expected samples, and whether its browser ran on Linux.
    const RECORDINGS: [(&str, &str, &str, bool); 4] = [
        (
            "spec-hover-tap-barrel-eraser",
            include_str!("../../../crates/ui-egui/src/test_data/pen/spec-hover-tap-barrel-eraser.jsonl"),
            include_str!("../../../crates/ui-egui/src/test_data/pen/spec-hover-tap-barrel-eraser.expected.jsonl"),
            false,
        ),
        (
            "chrome155-linux-elan2513",
            include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513.jsonl"),
            include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513.expected.jsonl"),
            true,
        ),
        (
            "firefox158-linux-elan2513",
            include_str!("../../../crates/ui-egui/src/test_data/pen/firefox158-linux-elan2513.jsonl"),
            include_str!("../../../crates/ui-egui/src/test_data/pen/firefox158-linux-elan2513.expected.jsonl"),
            true,
        ),
        (
            "chrome55-android7-directstylus",
            include_str!("../../../crates/ui-egui/src/test_data/pen/chrome55-android7-directstylus.jsonl"),
            include_str!("../../../crates/ui-egui/src/test_data/pen/chrome55-android7-directstylus.expected.jsonl"),
            false,
        ),
    ];

    /// Each recording under `test_data/pen` maps to the samples in its `.expected.jsonl`. To
    /// write the expected file of a new recording, run this test with `SOLIDCRAFT_PEN_EXPECTED`
    /// set to the folder to write into, and read the result before committing it.
    #[test]
    fn recordings_map_to_their_expected_samples() {
        for (name, recording, expected, linux) in RECORDINGS {
            let (lines, _) = replay(recording, linux);
            if let Some(dir) = std::env::var_os("SOLIDCRAFT_PEN_EXPECTED") {
                let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.expected.jsonl")), text).unwrap();
                continue;
            }
            let expected: Vec<serde_json::Value> = expected.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            for (n, (got, want)) in lines.iter().zip(&expected).enumerate() {
                assert_eq!(got, want, "{name}: line {}", n + 1);
            }
            assert_eq!(lines.len(), expected.len(), "{name}: the number of lines");
        }
    }

    fn phases(lines: &[serde_json::Value]) -> Vec<&str> {
        lines.iter().filter_map(|l| l["phase"].as_str()).collect()
    }

    /// The hand-written session, told in phases: hover in, tap, drag with the barrel button
    /// held, flip to the eraser, hover out. The pen showed everything a browser reports.
    #[test]
    fn the_spec_session_reads_as_it_was_drawn() {
        let (lines, caps) = replay(RECORDINGS[0].1, false);
        let told = [
            "Enter", "Hover", "Down", "Up", "Hover", "Down", "Move", "Up", "Hover", "Leave", "Enter", "Hover", "Down", "Move", "Up", "Hover", "Leave",
        ];
        assert_eq!(phases(&lines), told);
        assert_eq!(caps, PenCaps { hover: true, pressure: true, tilt: true, twist: true, eraser: true, barrel: true, side: false });
        assert!(lines.iter().any(|l| l["tool"] == "Eraser" && l["phase"] == "Up"), "the eraser's lift is the eraser's");
    }

    /// The pen of an HP Envy x360 (ELAN2513) in Chrome 155 and Firefox 158 on Linux. It hovers
    /// and has pressure and tilt but no twist; its one plain button is the browser's middle
    /// button, which is its barrel button (`BTN_STYLUS` under Wayland), and its other button
    /// turns the tip into an eraser, as under Wayland. Every contact that began ended: a press
    /// is never left without its lift.
    #[test]
    fn a_real_pen_in_two_browsers_reads_the_same() {
        for (name, recording, _, linux) in &RECORDINGS[1..3] {
            let (lines, caps) = replay(recording, *linux);
            assert_eq!(caps, PenCaps { hover: true, pressure: true, tilt: true, twist: false, eraser: true, barrel: true, side: false }, "{name}");
            let count = |phase: &str| phases(&lines).iter().filter(|p| **p == phase).count();
            assert_eq!(count("Down"), count("Up"), "{name}");
            assert_eq!(count("Enter"), count("Leave"), "{name}");
            assert_eq!(count("Cancel"), 0, "{name}");
            assert!(lines.iter().any(|l| l["phase"] == "Down" && l["tool"] == "Eraser"), "{name}: the eraser button");
        }
    }

    /// The passive stylus of an NVIDIA Shield Tablet in Chrome 55 on Android 7: pressure and
    /// nothing else. It never hovers, so each tap is a pen that enters, presses and lifts.
    #[test]
    fn a_passive_stylus_reports_only_pressure() {
        let (lines, caps) = replay(RECORDINGS[3].1, false);
        assert_eq!(caps, PenCaps { pressure: true, ..Default::default() });
        let taps = ["Enter", "Down", "Move", "Up"];
        assert_eq!(phases(&lines).iter().filter(|p| **p != "Leave").copied().collect::<Vec<_>>(), [taps, taps, taps].concat());
        assert!(lines.iter().all(|l| l["tilt"].is_null() && l["twist"].is_null()));
    }

    /// A pen tap is the app's once, and only when the same contact began on the canvas.
    #[test]
    fn pen_release_matches_only_the_canvas_contact() {
        let mut b = Feed::default();
        b.note(&press(7, false, P));
        b.note(&lift(7, P));
        assert_eq!(b.take(&[release(P)]).pen_release, None, "pressed elsewhere on the page");

        b.note(&press(7, true, P));
        b.note(&lift(8, P));
        assert_eq!(b.take(&[release(P)]).pen_release, None, "another pen's lift");
        b.note(&lift(7, P));
        assert_eq!(b.take(&[release(P)]).pen_release, Some(P));
        assert_eq!(b.take(&[release(P)]).pen_release, None, "once");
    }

    /// Lost and cancelled contacts cannot mark a later mouse click as a pen tap.
    #[test]
    fn a_cancelled_or_lost_pen_is_not_a_tap() {
        let mut b = Feed::default();
        b.note(&press(7, true, P));
        b.note(&raw("pointercancel", 8, P, 0, true));
        b.note(&lift(7, P));
        assert_eq!(b.take(&[release(P)]).pen_release, Some(P), "another pointer's cancel changes nothing");

        b.note(&press(7, true, P));
        b.note(&raw("pointercancel", 7, P, 0, true));
        b.note(&lift(7, P));
        let frame = b.take(&[release(P)]);
        assert_eq!((frame.tip_press(), frame.pen_release), (None, None), "cancelled");

        b.note(&press(7, true, P));
        b.note(&lift(7, P));
        b.note(&raw("lost", 0, P, 0, false));
        let frame = b.take(&[release(P)]);
        assert_eq!(frame.pen_release, None, "the window lost the focus");
        assert_eq!(frame.samples.last().map(|s| s.phase), Some(PenPhase::Leave));
    }

    /// A finger down on the canvas is reported to the next frame once; one down elsewhere on the
    /// page is not reported at all. A pen's touches are reported once, each once: the ones the
    /// browser names a stylus's and the ones that start where the pen is in contact.
    #[test]
    fn fingers_and_stylus_touches_are_reported_once() {
        let finger = |on_canvas| {
            let p = web("touch", &raw("pointerdown", 9, P, TIP, on_canvas));
            crate::pointer_stream::convert(&p, &[], &[], POINTS, on_canvas).unwrap()
        };
        let start = |id: u64, pos| Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(id),
            phase: egui::TouchPhase::Start,
            pos,
            force: None,
        };
        let mut b = Feed::default();
        crate::pointer_stream::note(&mut b.input, finger(false));
        assert_eq!(b.take(&[]).finger_down, None);
        crate::pointer_stream::note(&mut b.input, finger(true));
        assert_eq!(b.take(&[]).finger_down, Some(P));
        assert_eq!(b.take(&[]).finger_down, None);
        b.input.note_touch_source(egui::TouchId(3), Source::Pen);
        b.input.note_touch_source(egui::TouchId(3), Source::Pen);
        assert_eq!(b.take(&[]).pen_touches, vec![egui::TouchId(3)]);
        assert!(b.take(&[]).pen_touches.is_empty());
        assert!(b.take(&[start(4, P)]).pen_touches.is_empty(), "no pen in contact: a finger");
        b.note(&press(1, true, P));
        let frame = b.take(&[start(5, P + egui::vec2(3.0, 0.0)), start(6, P + egui::vec2(80.0, 0.0))]);
        assert_eq!(frame.pen_touches, vec![egui::TouchId(5)], "the pen's touch, not the palm's");
        b.note(&lift(1, P));
        b.take(&[]);
        assert!(b.take(&[start(7, P)]).pen_touches.is_empty(), "the pen lifted");
    }

    /// A pen with no hover, pressure, tilt or twist (a passive stylus) still presses and lifts:
    /// what it can't report is `None`, and its caps say so.
    #[test]
    fn a_plain_stylus_still_works() {
        let mut b = Feed::default();
        b.note(&press(1, true, P));
        b.note(&raw("pointermove", 1, P + egui::vec2(3.0, 0.0), TIP, true));
        b.note(&lift(1, P));
        b.note(&raw("pointerleave", 1, P, 0, true));
        let frame = b.take(&[]);
        let phases: Vec<PenPhase> = frame.samples.iter().map(|s| s.phase).collect();
        assert_eq!(phases, [PenPhase::Enter, PenPhase::Down, PenPhase::Move, PenPhase::Up, PenPhase::Leave]);
        assert_eq!(frame.caps, PenCaps::default());
        assert_eq!((frame.tip_press(), frame.tip_lift()), (Some(P), Some(P)));
        assert!(frame.samples.iter().all(|s| s.pressure.is_none() && s.tilt.is_none() && s.twist.is_none()));
    }

    /// One line of a page's recording: a pointer event of a pen, a finger (`touch`) or a mouse,
    /// or a finger's touch event (`touchevent`), at the browser's time in milliseconds.
    #[derive(serde::Deserialize)]
    struct PageEvent {
        src: String,
        kind: String,
        id: i32,
        x: f32,
        y: f32,
        time: f64,
        #[serde(default)]
        buttons: u16,
        #[serde(default)]
        pressure: f32,
        #[serde(default)]
        tilt_x: f32,
        #[serde(default)]
        tilt_y: f32,
        #[serde(default)]
        twist: f32,
        #[serde(default)]
        on_canvas: bool,
        /// A touch event's `touchType` was `stylus` (an Apple Pencil in Safari).
        #[serde(default)]
        stylus: bool,
    }

    /// Replay a page as the browser ran it: `pointer_stream` and `mouse_buttons` note each event
    /// (and the web shell's hook runs on each frame as it does), and eframe's own listeners make
    /// egui's events from the same ones, running a frame at once on `pointerdown` and `pointerup`
    /// and otherwise once every 16 ms. Returns, for each finger that went down, whether the view
    /// moved while it was down.
    fn replay_page(h: &mut solidcraft_ui_egui::scenario::Harness, recording: &str) -> Vec<bool> {
        replay_page_with_pens(h, recording, None).0
    }

    /// [`replay_page`], and how many of the pen's own touches (a stylus's `touchstart` to its
    /// `touchend`) touchscreen navigation took while no finger was down. `force` is each touch's,
    /// as eframe hands it on: Chrome on Linux gives NaN for a touchscreen that measures none.
    fn replay_page_with_pens(h: &mut solidcraft_ui_egui::scenario::Harness, recording: &str, force: Option<f32>) -> (Vec<bool>, usize) {
        use crate::mouse_buttons::{Happened, Tracker, corrections};
        let primary = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let touch = |id: i32, phase, pos| Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId::from(id), phase, pos, force };
        let mut input = PointerFrame::default();
        // Where the pen is in contact, as the app's own mapper sees it, to tell which touches are its.
        let mut pen = PenMapper::default();
        let mut buttons = Tracker::default();
        let mut queued: Vec<Event> = Vec::new();
        let mut last_frame = f64::NEG_INFINITY;
        let mut moved = Vec::new();
        let mut finger_cam = None;
        let mut pen_cams = std::collections::HashMap::new();
        let mut pens_moved = 0;
        let run = |h: &mut solidcraft_ui_egui::scenario::Harness, input: &mut PointerFrame, buttons: &mut Tracker, queued: &mut Vec<Event>| {
            let mut events = std::mem::take(queued);
            if let Some(observed) = buttons.take() {
                let down = h.ctx.input(|i| PointerButton::ALL.map(|b| i.pointer.button_down(b)));
                let pos = h.ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos())).unwrap_or_default();
                let fixes = corrections(down, &events, observed, pos, egui::Modifiers::NONE);
                events.extend(fixes);
            }
            // The rest of `Shell::raw_input_hook` before the app's own hook.
            let mut raw = egui::RawInput { events, ..Default::default() };
            solidcraft_ui_egui::window_chrome::release_stale_input_with_tracked_buttons(&h.ctx, &mut raw);
            h.frame_with_input(raw.events, std::mem::take(input));
        };
        for (n, text) in recording.lines().enumerate() {
            let e: PageEvent = serde_json::from_str(text).unwrap_or_else(|why| panic!("line {}: {why}", n + 1));
            let pos = egui::pos2(e.x, e.y);
            if e.time - last_frame >= 16.0 {
                run(h, &mut input, &mut buttons, &mut queued);
                last_frame = e.time;
            }
            let mut now = false;
            match (e.src.as_str(), e.kind.as_str()) {
                ("touchevent", kind) => {
                    let phase = match kind {
                        "touchstart" => {
                            if e.stylus {
                                input.note_touch_source(egui::TouchId::from(e.id), Source::Pen);
                            }
                            queued.push(primary(pos, true));
                            let at_pen = pen.contact_at().is_some_and(|at| at.distance(pos) <= solidcraft_ui_egui::pencil::PEN_RELEASE_SLOP);
                            if e.stylus || at_pen {
                                pen_cams.insert(e.id, false);
                            } else {
                                finger_cam = Some(h.app.cam);
                            }
                            egui::TouchPhase::Start
                        }
                        "touchmove" => {
                            queued.push(Event::PointerMoved(pos));
                            egui::TouchPhase::Move
                        }
                        "touchend" => {
                            queued.extend([primary(pos, false), Event::PointerGone]);
                            egui::TouchPhase::End
                        }
                        _ => egui::TouchPhase::Cancel,
                    };
                    queued.push(touch(e.id, phase, pos));
                    if phase == egui::TouchPhase::End {
                        run(h, &mut input, &mut buttons, &mut queued);
                        last_frame = e.time;
                        match pen_cams.remove(&e.id) {
                            Some(taken) => pens_moved += usize::from(taken),
                            None => moved.push(finger_cam.take().is_some_and(|before| before != h.app.cam)),
                        }
                    }
                }
                (src, kind) => {
                    let line = RawPointerEvent {
                        kind: kind.to_owned(),
                        id: e.id,
                        x: e.x,
                        y: e.y,
                        time: e.time,
                        buttons: e.buttons,
                        pressure: e.pressure,
                        tilt_x: e.tilt_x,
                        tilt_y: e.tilt_y,
                        twist: e.twist,
                        on_canvas: e.on_canvas,
                    };
                    let mut p = web(src, &line);
                    if src == "pen" {
                        // Every page recording is of a browser on Linux.
                        linux_numbering(&mut p);
                    }
                    if let Some(event) = crate::pointer_stream::convert(&p, &[], &[], POINTS, e.on_canvas) {
                        if event.is_pen()
                            && (event.on_canvas
                                || matches!(
                                    event.phase,
                                    solidcraft_ui_egui::input_sources::Phase::Up | solidcraft_ui_egui::input_sources::Phase::Cancel
                                ))
                        {
                            pen.map(&event, &mut PenFrame::default());
                        }
                        crate::pointer_stream::note(&mut input, event);
                    }
                    let pointer = matches!(kind, "pointerdown" | "pointermove" | "pointerup");
                    if src != "touch" && pointer {
                        buttons.note(Happened::Pointer { buttons: e.buttons, down_on_canvas: kind == "pointerdown" && e.on_canvas });
                    }
                    if matches!(kind, "pointercancel" | "lostpointercapture") {
                        buttons.note(Happened::Lost);
                    }
                    match kind {
                        // A pen's and a mouse's moves come to eframe as `mousemove`; a finger's none.
                        "pointermove" if src != "touch" => queued.push(Event::PointerMoved(pos)),
                        "pointerdown" if e.on_canvas => {
                            queued.push(primary(pos, true));
                            now = true;
                        }
                        "pointerup" => {
                            queued.push(primary(pos, false));
                            now = true;
                        }
                        _ => {}
                    }
                }
            }
            if now {
                run(h, &mut input, &mut buttons, &mut queued);
            }
            if finger_cam.is_none() && h.app.touch_navigation_owns_touches() {
                pen_cams.values_mut().for_each(|taken| *taken = true);
            }
        }
        run(h, &mut input, &mut buttons, &mut queued);
        (moved, pens_moved)
    }

    /// One frame of a pen hovering over the canvas at `time` milliseconds.
    fn hover(h: &mut solidcraft_ui_egui::scenario::Harness, time: f64) {
        let at = egui::pos2(300.0, 300.0);
        let p = web("pen", &RawPointerEvent { time, ..raw("pointermove", 2, at, 0, true) });
        let mut input = PointerFrame::default();
        crate::pointer_stream::note(&mut input, crate::pointer_stream::convert(&p, &[], &[], POINTS, true).unwrap());
        h.frame_with_input(vec![Event::PointerMoved(at)], input);
    }
    /// A page of the HP Envy x360's pen and touchscreen in Chrome on Linux, from a beta session:
    /// pen taps and three finger drags over the view, a pen tap that opens Extrude, then finger
    /// drags with Extrude open. The pen turns touchscreen navigation on, and with a pen doing the
    /// tools' work a finger drag moves the view with the dialog open too.
    #[test]
    fn a_finger_after_the_pen_moves_the_view() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.call("ui.resize", serde_json::json!({"width": 1504, "height": 702}));
        h.app.session.run_script(&solidcraft_engine::sample::script()).unwrap();
        h.app.fit_view();
        h.frames(2);
        let moved = replay_page(&mut h, include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513-pen-then-finger.jsonl"));
        assert!(h.app.preferences.touchscreen_navigation, "the pen turned it on");
        assert!(h.app.dialog.is_some(), "the pen's tap opened Extrude");
        // Five drags, a tap, a finger that moved under six points, and one more drag.
        assert_eq!(moved, [true, true, true, true, true, false, false, true]);
    }

    /// The HP Envy x360 in Pen Preview 1.4 (Chrome on Linux, a fresh browser storage): the app
    /// starts on Home, the Sample Plate opens from there, then the pen, then fingers.
    #[test]
    fn the_beta_14_session_turns_touch_navigation_on_and_fingers_orbit() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.call("ui.resize", serde_json::json!({"width": 1495, "height": 718}));
        let rev = h.app.session.revision;
        h.app.home.show(rev);
        h.frames(2);
        solidcraft_ui_egui::home::open_sample(&mut h.app, 0);
        for _ in 0..3000 {
            if !h.app.home.open {
                break;
            }
            h.frame();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!h.app.home.open, "the Sample Plate opened from Home");
        let moved = replay_page(&mut h, include_str!("../../../crates/ui-egui/src/test_data/pen/chrome-linux-elan2513-beta14-session.jsonl"));
        assert!(h.app.preferences.touchscreen_navigation, "the pen turned it on");
        assert!(!h.app.preferences.touchscreen_navigation_set_by_user);
        // Four drags, a finger that moved under six points, a drag, a tap and a drag.
        assert_eq!(moved, [true, true, true, true, false, true, false, true]);
    }

    /// An iPad with an Apple Pencil in Safari 26 (Pen Preview 1.4, a new design): Safari also
    /// sends the Pencil's touches, typed `stylus`. The Pencil turns touchscreen navigation on, and
    /// its own touches must still never move the view; fingers do.
    #[test]
    fn an_apple_pencils_touches_never_move_the_view() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.screen_scale = Some(2.0);
        h.call("ui.resize", serde_json::json!({"width": 834, "height": 1078}));
        h.frames(2);
        let (fingers, pens_moved) = replay_page_with_pens(
            &mut h,
            include_str!("../../../crates/ui-egui/src/test_data/pen/safari26-ipados-applepencil-beta14-session.jsonl"),
            None,
        );
        assert!(h.app.preferences.touchscreen_navigation, "the Pencil turned it on");
        assert_eq!(pens_moved, 0, "touchscreen navigation took the Pencil's own touches");
        assert!(fingers.iter().any(|m| *m), "a finger moves the view: {fingers:?}");
    }

    /// Every recorded beta session, each at its own window size and pixels a point, from the start
    /// its design had: the pen's own touches never move the view, and the pen turns touchscreen
    /// navigation on unless the user set it.
    #[test]
    fn every_recorded_session_keeps_the_pen_off_touch_navigation() {
        // (fixture, width, height, pixels a point, opened the Sample Plate from Home)
        let sessions: [(&str, &str, f32, f32, f32, bool); 6] = [
            (
                "chrome155-linux-elan2513-beta15-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513-beta15-session.jsonl"),
                1504.0,
                702.0,
                1.25,
                true,
            ),
            (
                "vivaldi-chrome152-linux-elan2513-beta15-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/vivaldi-chrome152-linux-elan2513-beta15-session.jsonl"),
                1495.0,
                746.0,
                1.25,
                true,
            ),
            (
                "chrome152-linux-elan2513-beta13-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/chrome152-linux-elan2513-beta13-session.jsonl"),
                1495.0,
                718.0,
                1.25,
                true,
            ),
            (
                "safari27-ipados-applepencil-beta11-low-memory-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/safari27-ipados-applepencil-beta11-low-memory-session.jsonl"),
                820.0,
                1094.0,
                2.0,
                false,
            ),
            (
                "chrome158-android10-pen-beta12-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/chrome158-android10-pen-beta12-session.jsonl"),
                980.0,
                1788.0,
                3.5,
                false,
            ),
            (
                "chrome119-android-shield-beta13-session",
                include_str!("../../../crates/ui-egui/src/test_data/pen/chrome119-android-shield-beta13-session.jsonl"),
                960.0,
                432.0,
                2.0,
                true,
            ),
        ];
        for (name, recording, width, height, scale, sample) in sessions {
            let mut h = solidcraft_ui_egui::scenario::Harness::new();
            h.screen_scale = Some(scale);
            h.call("ui.resize", serde_json::json!({"width": width, "height": height}));
            h.frames(2);
            if sample {
                solidcraft_ui_egui::home::open_sample(&mut h.app, 0);
                for _ in 0..3000 {
                    if !h.app.home.open {
                        break;
                    }
                    h.frame();
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            // The HP laptop's touchscreen measures no force: Chrome gives NaN.
            let force = name.contains("linux-elan2513").then_some(f32::NAN);
            let (fingers, pens_taken) = replay_page_with_pens(&mut h, recording, force);
            eprintln!("{name}: finger drags moved the view {fingers:?}, pen touches taken {pens_taken}");
            assert_eq!(pens_taken, 0, "{name}: touchscreen navigation took the pen's own touches");
            let prefs = &h.app.preferences;
            assert!(prefs.touchscreen_navigation || prefs.touchscreen_navigation_set_by_user, "{name}: the pen turned touchscreen navigation on");
        }
    }

    /// The HP Envy x360 in Chrome 155 on Linux, Pen Preview 1.6's guided test, from when the Sample
    /// Plate opened: its touchscreen measures no force, and Chrome hands each touch on with NaN
    /// for it. The finger after the pen moves the view.
    #[test]
    fn a_touchscreen_without_force_moves_the_view() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.screen_scale = Some(1.25);
        h.call("ui.resize", serde_json::json!({"width": 1504.0, "height": 702.0}));
        h.frames(2);
        solidcraft_ui_egui::home::open_sample(&mut h.app, 0);
        for _ in 0..3000 {
            if !h.app.home.open {
                break;
            }
            h.frame();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (fingers, _) = replay_page_with_pens(
            &mut h,
            include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513-beta16-guided-session.jsonl"),
            Some(f32::NAN),
        );
        assert!(h.app.preferences.touchscreen_navigation, "the pen turned it on");
        // Three drags before the pen turned touchscreen navigation on (Orbit, then Pinch and pan
        // with two fingers), and the one after it.
        assert_eq!(fingers, [false, false, false, true]);
    }

    /// Two fingers on the HP Envy x360's touchscreen in Chrome 155 on Linux (Wayland), from a
    /// test page on that laptop: the first finger's `touchstart` comes with no `pointerdown` at
    /// all, the second's with one. After the pen, the two fingers pan the view and turn nothing.
    #[test]
    fn two_fingers_after_the_pen_pan_the_view() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.call("ui.resize", serde_json::json!({"width": 1504, "height": 702}));
        h.app.session.run_script(&solidcraft_engine::sample::script()).unwrap();
        h.app.fit_view();
        h.frames(2);
        hover(&mut h, 1000.0);
        h.app.session.selection.clear();
        let before = h.app.cam;
        replay_page(&mut h, include_str!("../../../crates/ui-egui/src/test_data/pen/chrome155-linux-elan2513-two-fingers.jsonl"));
        assert_ne!(h.app.cam.target, before.target, "the fingers panned the view");
        assert_eq!((h.app.cam.yaw, h.app.cam.pitch), (before.yaw, before.pitch), "and turned nothing");
        assert!(!h.app.session.has_selection(), "and selected nothing");
    }

    /// Every beta of the web app on one address shares one settings entry, and an open tab writes
    /// its whole copy there, which the other tabs load (`load_other_tabs_prefs`). A tab of an older
    /// build, or one that never saw the pen, writes touchscreen navigation off. That isn't the
    /// user's choice: the pen turns it back on, and a finger drag moves the view.
    #[test]
    fn another_tabs_settings_dont_turn_touch_navigation_off_for_good() {
        let mut h = solidcraft_ui_egui::scenario::Harness::new();
        h.call("ui.resize", serde_json::json!({"width": 1504, "height": 702}));
        h.app.session.run_script(&solidcraft_engine::sample::script()).unwrap();
        h.app.fit_view();
        h.frames(2);
        let other_tab = solidcraft_ui_egui::SolveApp::new(Default::default(), Default::default()).prefs();
        hover(&mut h, 1000.0);
        assert!(h.app.preferences.touchscreen_navigation, "the pen turned it on");
        h.app.load_prefs(&other_tab);
        assert!(!h.app.preferences.touchscreen_navigation, "the other tab's copy");
        h.frame();
        hover(&mut h, 2000.0);
        assert!(h.app.preferences.touchscreen_navigation, "the pen turns it on again");
        assert!(!h.app.preferences.touchscreen_navigation_set_by_user, "nobody chose");
        let at = h.app.viewport.rect.map(|r| r.center()).unwrap_or(egui::pos2(700.0, 350.0));
        let mut finger = vec![
            format!(
                r#"{{"src":"touch","kind":"pointerdown","id":9,"x":{},"y":{},"time":3000,"buttons":1,"pressure":0.5,"on_canvas":true}}"#,
                at.x, at.y
            ),
            format!(r#"{{"src":"touchevent","kind":"touchstart","id":0,"x":{},"y":{},"time":3000}}"#, at.x, at.y),
        ];
        for i in 1..=10 {
            let (x, y, t) = (at.x + 8.0 * i as f32, at.y + 3.0 * i as f32, 3000 + 20 * i);
            finger.push(format!(r#"{{"src":"touchevent","kind":"touchmove","id":0,"x":{x},"y":{y},"time":{t}}}"#));
        }
        let (x, y) = (at.x + 80.0, at.y + 30.0);
        finger.push(format!(r#"{{"src":"touch","kind":"pointerup","id":9,"x":{x},"y":{y},"time":3220,"buttons":0,"on_canvas":true}}"#));
        finger.push(format!(r#"{{"src":"touchevent","kind":"touchend","id":0,"x":{x},"y":{y},"time":3220}}"#));
        assert_eq!(replay_page(&mut h, &finger.join("\n")), [true], "a finger drag moves the view");
    }

    /// `?touch-log` tells the frames where a finger came, went or pressed, not each move.
    #[test]
    fn the_touch_log_tells_the_frames_that_matter() {
        let touch = |phase| Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos: P, force: None };
        assert_eq!(touch_frame_summary(&[Event::PointerMoved(P), touch(egui::TouchPhase::Move)], false), None);
        assert_eq!(touch_frame_summary(&[], true).as_deref(), Some("nothing"), "a finger down with nothing from eframe");
        let start = touch_frame_summary(
            &[
                Event::PointerButton { pos: P, button: PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                touch(egui::TouchPhase::Start),
            ],
            false,
        );
        assert_eq!(start.as_deref(), Some("Primary press at [10.0 20.0], touch 0 Start at [10.0 20.0]"));
    }

    /// A tip pressed with a barrel button held, then both let go together (the lift reports no
    /// buttons), is not a tap of the bare tip: the lift carries the contact's buttons.
    #[test]
    fn a_chord_let_go_together_is_not_a_tip_tap() {
        for feed in [Feed::default(), Feed::linux()] {
            let mut b = feed;
            let barrel = if b.linux { SIDE } else { BARREL };
            b.note(&raw("pointerdown", 1, P, TIP | barrel, true));
            b.note(&raw("pointermove", 1, P, TIP | barrel, true));
            b.note(&lift(1, P));
            let frame = b.take(&[release(P)]);
            assert_eq!(frame.samples.last().map(|s| (s.phase, s.buttons.barrel)), Some((PenPhase::Up, true)));
            assert_eq!((frame.tip_press(), frame.tip_lift()), (None, None), "linux: {}", b.linux);
            // Pressed mid-stroke counts too; the next plain tap is a tap again.
            b.note(&press(1, true, P));
            b.note(&raw("pointermove", 1, P, TIP | barrel, true));
            b.note(&raw("pointermove", 1, P, TIP, true));
            b.note(&lift(1, P));
            assert_eq!(b.take(&[release(P)]).tip_lift(), None);
            b.note(&press(1, true, P));
            b.note(&lift(1, P));
            assert_eq!(b.take(&[release(P)]).tip_lift(), Some(P));
        }
    }

    /// A contact dragged onto the canvas from elsewhere on the page is not a press in the app,
    /// and a barrel button pressed while hovering is not a contact.
    #[test]
    fn only_a_contact_on_the_canvas_is_a_press() {
        let mut b = Feed::default();
        b.note(&raw("pointermove", 1, P, TIP, true));
        b.note(&lift(1, P));
        let frame = b.take(&[]);
        assert!(frame.samples.iter().all(|s| !matches!(s.phase, PenPhase::Down | PenPhase::Up)), "{:?}", frame.samples);

        let mut b = Feed::default();
        b.note(&raw("pointermove", 2, P, 0, true));
        b.note(&RawPointerEvent { pressure: 0.0, ..raw("pointerdown", 2, P, BARREL, true) });
        let frame = b.take(&[]);
        let last = frame.samples.last().unwrap();
        assert_eq!((last.phase, last.contact, last.buttons.barrel), (PenPhase::Hover, false, true));
        let mut linux = Feed::linux();
        linux.note(&RawPointerEvent { pressure: 0.0, ..raw("pointermove", 2, P, SIDE, true) });
        assert_eq!(linux.take(&[]).samples.last().map(|s| s.buttons), Some(PenButtons { barrel: true, side: false }), "Linux's middle bit");
    }

    /// What a browser hands over is a device's numbers: nothing non-finite reaches a sample, a
    /// flood of events stays within the frame's cap, and nothing panics.
    #[test]
    fn hostile_events_never_panic() {
        let mut b = Feed::default();
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN] {
            for kind in ["pointerdown", "pointermove", "pointerup", "pointercancel", "pointerleave", "lost"] {
                for buttons in [0, TIP, BARREL, SIDE, ERASER, u16::MAX] {
                    let wild = RawPointerEvent {
                        kind: kind.to_owned(),
                        id: i32::MIN,
                        x: v,
                        y: v,
                        time: f64::from(v),
                        buttons,
                        pressure: v,
                        tilt_x: v,
                        tilt_y: v,
                        twist: v,
                        on_canvas: true,
                    };
                    b.note(&wild);
                    b.note(&RawPointerEvent { x: 1.0, y: 2.0, time: 5.0, ..wild });
                }
            }
        }
        for i in 0..10_000 {
            b.note(&raw("pointermove", i % 3, P, TIP, true));
            b.note(&press(i % 3, true, P));
        }
        let frame = b.take(&[]);
        assert!(frame.samples.len() <= solidcraft_ui_egui::pen::MAX_SAMPLES);
        for s in &frame.samples {
            assert!(s.pos.is_finite() && s.time.is_finite());
            assert!(s.pressure.is_none_or(|p| (0.0..=1.0).contains(&p)));
            let right = std::f32::consts::FRAC_PI_2 + 1e-6;
            assert!(s.tilt.is_none_or(|t| t.is_finite() && t.x.abs() <= right && t.y.abs() <= right));
            assert!(s.twist.is_none_or(|t| (0.0..=std::f32::consts::TAU).contains(&t)));
        }
    }
}
