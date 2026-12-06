//! The pen wheel: a pen's right-click in the view opens context tools as a ring of big wedges
//! round the pen tip instead of a list, when Preferences > Pen & Touch says so (the default).
//!
//! More opens the context's ribbon groups or selection-menu categories; each category opens another ring. The centre of an
//! inner ring goes back. A held pen can pass through categories before releasing on a command.
//! Mouse, touch and the pen's Menu preference retain the list menu.

use crate::input_sources::Source;
use crate::ui_kit::{Container, Item, Menu, Surface};
use crate::{SolveApp, tr};
use egui::{Pos2, Rect, Vec2, vec2};

/// The wheel's slots, clockwise from the top: the ring's eight.
const SLOTS: usize = 8;
/// Customized layouts reserve the eighth sector for the category ring.
pub(crate) const EDITABLE_SLOTS: usize = SLOTS - 1;
/// Travel shorter than this leaves the wheel open for a tap.
const DEAD_ZONE: f32 = 36.0;
/// The centre closes the root wheel on a tap and goes Back in inner rings.
const HOLE: f32 = 56.0;
/// The More wedge opens categories or the next page.
pub(crate) const MORE: &str = "ui.penWheelMore";

/// Wheel layouts follow existing editing and document state, independently of pointer input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Context {
    Sketch,
    SketchTool,
    PartSelection,
    #[default]
    PartEmpty,
    Assembly,
    Drawing,
}

pub type Slots = [Option<String>; EDITABLE_SLOTS];
const EMPTY_SLOTS: Slots = [const { None }; EDITABLE_SLOTS];

impl Context {
    pub(crate) const ALL: [Self; 6] = [Self::Sketch, Self::SketchTool, Self::PartSelection, Self::PartEmpty, Self::Assembly, Self::Drawing];

    pub(crate) fn label(self, app: &SolveApp) -> &str {
        app.tr_by_id(match self {
            Self::Sketch => "pen.wheel.sketch",
            Self::SketchTool => "pen.wheel.sketch_tool",
            Self::PartSelection => "pen.wheel.part_selection",
            Self::PartEmpty => "pen.wheel.part_empty",
            Self::Assembly => "pen.wheel.assembly",
            Self::Drawing => "pen.wheel.drawing",
        })
    }

    fn center_label(self, app: &SolveApp) -> &str {
        if matches!(self, Self::PartSelection | Self::PartEmpty) {
            tr!(app, "pen.wheel.part")
        } else if self == Self::SketchTool {
            Context::Sketch.label(app)
        } else {
            self.label(app)
        }
    }

    pub(crate) fn slots(self, prefs: &crate::prefs::Prefs) -> &Slots {
        prefs.pen_wheel_contexts.get(&self).unwrap_or(if self == Self::PartSelection { &prefs.pen_wheel_slots } else { &EMPTY_SLOTS })
    }

    pub(crate) fn slots_mut(self, prefs: &mut crate::prefs::Prefs) -> &mut Slots {
        let initial = self.slots(prefs).clone();
        prefs.pen_wheel_contexts.entry(self).or_insert(initial)
    }
}

pub(crate) fn context(app: &SolveApp) -> Context {
    if crate::workspace::focused_sketch(app).is_some() {
        if app.tool.is_some() || app.dialog.is_some() { Context::SketchTool } else { Context::Sketch }
    } else if crate::drawing_workspace::active(app) || crate::workspace::sheet_scope(app) {
        Context::Drawing
    } else if !app.session.doc.occurrences.is_empty() {
        Context::Assembly
    } else if !app.session.selection.is_empty() || app.session.all_bodies_selected() {
        Context::PartSelection
    } else {
        Context::PartEmpty
    }
}

/// Root shortcuts and nested categories share the ribbon's panel lists and menu builders.
/// Part roots retain their existing selection menu; Model groups extend its More ring.
pub(crate) fn context_items(app: &SolveApp, context: Context, selection: &[Item]) -> Vec<Item> {
    if context == Context::PartSelection {
        return selection.to_vec();
    }
    if context == Context::SketchTool {
        let mut rows = vec![
            Item::heading(tr!(app, "ui.ribbon_exit")),
            Item::action("ui.penWheelDone", tr!(app, "ui.dialog_done"), "finish"),
            Item::action("ui.penWheelCancel", tr!(app, "ui.cancel"), "close"),
        ];
        if let Some((family, _)) = crate::sketch_palette::active_feature(app) {
            let options =
                crate::toolbar::command_items(app, &family.commands.iter().filter_map(|id| solidcraft_engine::find_command(id)).collect::<Vec<_>>());
            rows.push(Item::heading(app.tr_label(family.label)));
            rows.extend(options);
        }
        return rows;
    }
    let mut tabs = match context {
        Context::Sketch => vec!["SKETCH"],
        Context::Assembly => vec!["ASSEMBLE"],
        Context::Drawing => crate::workspace::DRAWING_TABS.to_vec(),
        _ => vec!["MODEL"],
    };
    if context == Context::Drawing {
        tabs.sort_by_key(|tab| *tab != app.ui.tab.as_str());
    }
    let mut primary = Vec::new();
    let mut groups = Vec::new();
    for tab in tabs {
        let mut tab_groups = Vec::new();
        for (panel, commands, buttons) in crate::toolbar::panel_lists(app, tab) {
            if !crate::toolbar::panel_shown(app, tab, panel) || panel == "SELECT" {
                continue;
            }
            let buttons = buttons.into_iter().map(|command| crate::toolbar::promoted_command(app, tab, panel, command)).collect::<Vec<_>>();
            primary.extend(crate::toolbar::command_items(app, &buttons));
            let children = crate::toolbar::command_menu_items(app, tab, panel, &commands);
            if !children.is_empty() {
                let mut group = Item::submenu(&format!("pen_group:{tab}:{panel}"), &crate::workspace::tab_name(panel), "dots", children);
                group.enabled = group.children.iter().any(|item| item.enabled);
                tab_groups.push(group);
            }
        }
        if context == Context::Drawing {
            let mut group = Item::submenu(&format!("pen_tab:{tab}"), &crate::workspace::tab_name(tab), "dots", tab_groups);
            group.enabled = group.children.iter().any(|item| item.enabled);
            groups.push(group);
        } else {
            groups.extend(tab_groups);
        }
    }
    if context == Context::PartEmpty {
        let mut rows = selection.to_vec();
        rows.push(Item::sep());
        rows.extend(groups);
        rows
    } else {
        primary.push(Item::sep());
        primary.extend(groups);
        primary
    }
}

/// Keep More's category ring on the toolbar groups rather than duplicating root shortcuts.
pub(crate) fn context_categories(context: Context, list: &[Item]) -> Vec<Item> {
    if matches!(context, Context::Sketch | Context::Assembly | Context::Drawing) {
        list.iter().filter(|item| !item.children.is_empty()).cloned().collect()
    } else {
        categories(list)
    }
}

/// An open wheel.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Wheel {
    /// The opening button is still down: moving to a wedge and letting go picks it.
    pub flick: bool,
    levels: Vec<Vec<Item>>,
    /// Fresh travel starts at the last transition; choices use the displayed ring's centre.
    anchor: Option<Pos2>,
}

/// What a frame's input does to an open wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Stay,
    Pick(usize),
    Close,
}

/// A right-click now comes from a pen (its tip, a button or its eraser) and opens the wheel.
pub(crate) fn wants(app: &SolveApp) -> bool {
    app.preferences.pen_wheel && matches!(app.pointers.latest(), Some((Source::Pen | Source::Eraser, _)))
}

pub(crate) fn is_open(app: &SolveApp) -> bool {
    app.menu.wheel.is_some() && app.viewport.context_menu.is_some()
}

/// Open the view's menu at `at` as the wheel. `flick`: the button that opened it is still down.
pub(crate) fn open(app: &mut SolveApp, at: Pos2, held: crate::tool_modifiers::Held, flick: bool) {
    if context(app) == Context::SketchTool {
        crate::context_menu::open_without_pick(app, at, held);
    } else {
        crate::context_menu::open(app, at, held);
    }
    if app.viewport.context_menu == Some(at) && app.menu.target == crate::context_menu::Target::Viewport {
        app.menu.wheel = Some(Wheel { flick, ..Default::default() });
        app.menu.radial = false;
    }
}

/// Preserve submenus and each separator group. Unnamed groups take their first row's label;
/// their saved identity follows the group's first command, independently of selection parameters.
pub(crate) fn categories(list: &[Item]) -> Vec<Item> {
    let mut result = Vec::new();
    let mut group: Vec<Item> = Vec::new();
    let mut heading: Option<String> = None;
    let flush = |group: &mut Vec<Item>, result: &mut Vec<Item>, heading: &mut Option<String>| {
        if let Some(first) = group.first() {
            let id = format!("category:{}", first.id);
            let mut category = first.clone();
            category.id = id;
            category.shortcut.clear();
            category.params = None;
            category.submenu_action = false;
            if let Some(label) = heading.take() {
                category.label = label;
            }
            category.children = std::mem::take(group);
            category.enabled = category.children.iter().any(|item| item.enabled);
            result.push(category);
        }
    };
    for item in list {
        if item.is_sep() || item.is_heading() || !item.children.is_empty() {
            flush(&mut group, &mut result, &mut heading);
            if item.is_heading() {
                heading = Some(item.label.clone());
            }
            if !item.children.is_empty() {
                result.push(item.clone());
            }
        } else {
            group.push(item.clone());
        }
    }
    flush(&mut group, &mut result, &mut heading);
    result
}

/// Page every inner ring at seven entries, leaving the eighth direction for the next page.
fn page(list: &[Item], more: &str) -> Vec<Item> {
    let rows: Vec<_> = list.iter().filter(|item| !item.is_sep() && !item.is_heading()).cloned().collect();
    if rows.len() <= EDITABLE_SLOTS {
        return rows;
    }
    let mut result = rows.iter().take(EDITABLE_SLOTS).cloned().collect::<Vec<_>>();
    result.push(Item::submenu(MORE, more, "dots", rows.into_iter().skip(EDITABLE_SLOTS).collect()));
    result
}

impl Wheel {
    fn descend(&mut self, rows: Vec<Item>, pointer: Option<Pos2>) {
        self.levels.push(rows);
        self.anchor = pointer;
    }

    fn back(&mut self) {
        self.levels.pop();
        self.anchor = None;
    }
}

/// The wedges for a menu's rows: the rows that run something, in order, with a More wedge in the
/// last slot when anything is left over (a flyout, a disabled row, or too many rows).
pub(crate) fn wedges(list: &[Item], more: &str) -> Vec<Item> {
    let rows = || list.iter().filter(|i| !i.is_sep() && !i.is_heading());
    let mut runs: Vec<Item> = rows().filter(|i| i.enabled && i.children.is_empty()).cloned().collect();
    if runs.len() < rows().count() || runs.len() > SLOTS {
        runs.truncate(SLOTS - 1);
        runs.push(crate::context_menu::act(MORE, more, "dots"));
    }
    runs
}

/// Resolve saved slots against the current context. An untouched layout retains the original wheel,
/// including its variable number of wedges. Custom layouts always keep seven positions and More.
fn configured_wedges(app: &SolveApp, list: &[Item], more: &str) -> Vec<Item> {
    let slots = context(app).slots(&app.preferences);
    if slots.iter().all(Option::is_none) {
        return wedges(list, more);
    }
    let selection = wedges(list, more);
    let mut result: Vec<Item> = slots
        .iter()
        .enumerate()
        .map(|(position, command)| match command {
            Some(id) => {
                if let Some(category_id) = id.strip_prefix("category:") {
                    context_categories(context(app), list)
                        .into_iter()
                        .find(|item| item.id == category_id)
                        .unwrap_or_else(|| crate::context_menu::act(id, tr!(app, "pen.wheel.category_unavailable"), "dots").on(false))
                } else {
                    fixed_wedge(app, id)
                }
            }
            None => selection
                .get(position)
                .filter(|item| item.id != MORE)
                .cloned()
                .unwrap_or_else(|| crate::context_menu::act("ui.penWheelEmpty", tr!(app, "pen.wheel.from_context"), "").on(false)),
        })
        .collect();
    result.push(crate::context_menu::act(MORE, more, "dots"));
    result
}

/// Fixed commands use the same registry availability and labels as toolbar buttons.
fn fixed_wedge(app: &SolveApp, id: &str) -> Item {
    let Some(command) = solidcraft_engine::find_command(id) else {
        return crate::context_menu::act(id, id, "").on(false);
    };
    crate::toolbar::command_items(app, &[command]).into_iter().next().unwrap_or_else(|| crate::context_menu::cmd(app, id, command.label).on(false))
}

/// Move a saved slot one position without accepting out-of-range indices from callers.
pub(crate) fn reorder(slots: &mut [Option<String>; EDITABLE_SLOTS], from: usize, to: usize) {
    if from < slots.len() && to < slots.len() && from.abs_diff(to) == 1 {
        slots.swap(from, to);
    }
}

/// The slot under `offset` from the centre, on the ring or past it in its direction.
fn slot(offset: Vec2) -> Option<usize> {
    if offset.length() < HOLE { None } else { Menu::marking_sector(offset) }
}

/// A flick must move from the press, even when the displayed wheel was moved away from an edge.
fn flick_offset(pointer: Option<Pos2>, press: Pos2, center: Pos2) -> Option<Vec2> {
    pointer.filter(|p| p.distance(press) >= DEAD_ZONE).map(|p| p - center)
}

/// What this frame's input does. `offset`: the pointer from the centre. `released`: the opening
/// button was let go. `tapped`: a tap (a primary press) landed. `slots`: how many wedges there are.
pub(crate) fn step(wheel: &mut Wheel, offset: Option<Vec2>, released: bool, tapped: bool, slots: usize) -> Step {
    let filled = |k: usize| (k < slots).then_some(k);
    if wheel.flick {
        if !released {
            return Step::Stay;
        }
        wheel.flick = false;
        // Let go near the centre: the wheel stays for a tap.
        return match offset.and_then(slot) {
            Some(k) => filled(k).map_or(Step::Close, Step::Pick),
            None => Step::Stay,
        };
    }
    if !tapped {
        return Step::Stay;
    }
    match offset.filter(|o| o.length() <= crate::ui_kit::RADIAL_RADIUS).and_then(slot).and_then(filled) {
        Some(k) => Step::Pick(k),
        None => Step::Close,
    }
}

/// Draw the open wheel and act on this frame's input: `Some(item)` was picked.
pub(crate) fn show(app: &mut SolveApp, ctx: &egui::Context, at: Pos2, list: &[Item]) -> Option<Item> {
    let context = context(app);
    let list = context_items(app, context, list);
    let list = list.as_slice();
    let id = egui::Id::unique("sc_pen_wheel");
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        Menu::dismiss(ctx, id);
        crate::context_menu::close(app);
        return None;
    }
    let mut wheel = app.menu.wheel.take().unwrap_or_default();
    let wedges =
        wheel.levels.last().map_or_else(|| configured_wedges(app, list, tr!(app, "ui.app_bar_more")), |rows| page(rows, tr!(app, "ui.app_bar_more")));
    let center = Menu::marking_center(at, ctx.content_rect());
    let pointer = ctx.input(|i| i.pointer.latest_pos());
    let offset = pointer.map(|p| p - center);
    let choice_offset = if wheel.flick {
        wheel.anchor.map_or_else(
            || flick_offset(pointer, at, center),
            |anchor| {
                pointer
                    .filter(|p| {
                        // Turning into another visible wedge rearms sooner than continuing through
                        // the same wedge, so reaching More's centre does not skip a category page.
                        let same_sector = slot(*p - center) == slot(anchor - center);
                        (*p - anchor).length() >= if same_sector { HOLE } else { DEAD_ZONE }
                    })
                    .map(|p| p - center)
            },
        )
    } else {
        offset.filter(|o| o.length() <= crate::ui_kit::RADIAL_RADIUS)
    };
    let hot = choice_offset.and_then(slot).filter(|k| *k < wedges.len());
    let radius = crate::ui_kit::RADIAL_RADIUS + solidcraft_theme::Tokens::get().space_4;
    let ring = Rect::from_center_size(center, vec2(radius * 2.0, radius * 2.0));
    let area =
        Container::new(ctx, Surface::Popup).area(id).kind(egui::UiKind::Menu).fixed_pos(ring.min).order(egui::Order::Foreground).show(ctx, |ui| {
            let _ = ui.allocate_exact_size(ring.size(), egui::Sense::click());
            // Picks come from `step`, so a flick and a tap pick the same way.
            let back = (!wheel.levels.is_empty()).then(|| tr!(app, "ui.back"));
            let label = back.unwrap_or_else(|| context.center_label(app));
            let _ = crate::ui_kit::radial_menu_with_center(ui, center, &wedges, hot, Some(label));
            if back.is_some() {
                crate::scenario::publish_target("pen_wheel:back", Rect::from_center_size(center, Vec2::splat(HOLE)));
            }
        });
    let (released, tapped) =
        ctx.input(|i| (i.pointer.button_released(egui::PointerButton::Secondary), i.pointer.button_pressed(egui::PointerButton::Primary)));
    Menu::record_open(ctx, id, area.response.rect, area.response.layer_id);
    let inner = !wheel.levels.is_empty();
    let transition = hot.and_then(|k| wedges.get(k)).is_some_and(|item| item.enabled && (item.id == MORE || !item.children.is_empty()));
    let released_back = released && wheel.flick && wheel.anchor.is_some() && choice_offset.is_some();
    let step = if tapped && offset.is_none_or(|o| !o.is_finite() || o.length() > crate::ui_kit::RADIAL_RADIUS) {
        Step::Close
    } else if (tapped || released_back) && inner && offset.is_some_and(|o| o.length() < HOLE) {
        if released {
            wheel.flick = false;
        }
        wheel.back();
        Step::Stay
    } else if wheel.flick && !released && transition {
        hot.map_or(Step::Stay, Step::Pick)
    } else {
        step(&mut wheel, choice_offset, released, tapped, wedges.len())
    };
    app.menu.wheel = Some(wheel);
    match step {
        Step::Stay => None,
        Step::Close => {
            Menu::dismiss(ctx, id);
            crate::context_menu::close(app);
            None
        }
        Step::Pick(k) => {
            let item = wedges.get(k).filter(|item| item.enabled).cloned()?;
            if item.id == MORE || !item.children.is_empty() {
                let rows = if item.children.is_empty() { context_categories(context, list) } else { item.children };
                if let Some(wheel) = &mut app.menu.wheel {
                    wheel.descend(rows, pointer);
                }
                return None;
            }
            let fixed =
                !inner && context.slots(&app.preferences).get(k).is_some_and(|slot| slot.as_ref().is_some_and(|id| !id.starts_with("category:")));
            Menu::dismiss(ctx, id);
            crate::context_menu::close(app);
            if item.id == "ui.penWheelDone" {
                if app.tool.is_some() {
                    crate::toolbar::finish_tool(app);
                } else {
                    crate::dialogs::confirm(app);
                }
                return None;
            }
            if item.id == "ui.penWheelCancel" {
                if let Some(id) = app.tool.as_ref().map(|tool| tool.cmd) {
                    crate::toolbar::end_running_command(app, id);
                } else {
                    crate::dialogs::cancel(app);
                }
                return None;
            }
            if fixed || !matches!(context, Context::PartSelection | Context::PartEmpty) {
                app.start(&item.id);
                return None;
            }
            Some(item)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn contexts_follow_existing_sketch_tool_selection_assembly_and_drawing_state() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        assert_eq!(context(&app), Context::PartEmpty);
        app.session.selection.push(solidcraft_engine::Sel::Body { name: "Body".into() });
        assert_eq!(context(&app), Context::PartSelection);
        app.session.selection.clear();
        app.session.execute("component.create", &serde_json::json!({"name":"Sub", "activate":false})).unwrap();
        assert_eq!(context(&app), Context::Assembly);
        app.ui.tab = "DRAWING LAYOUT".into();
        assert_eq!(context(&app), Context::Drawing);
        app.session = Default::default();
        app.ui.tab = "MODEL".into();
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        assert_eq!(context(&app), Context::Sketch);
        app.tool = crate::tools::Tool::for_command("sketch.line");
        assert_eq!(context(&app), Context::SketchTool);
        app.session.sketching_view = Some(app.docs.views.active().id + 1);
        assert_eq!(context(&app), Context::PartEmpty, "an unfocused sketch does not own this view");
    }

    #[test]
    fn sketch_wheel_uses_ribbon_panels_and_keeps_all_sketch_tools_reachable() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        let list = context_items(&app, Context::Sketch, &[]);
        let groups = context_categories(Context::Sketch, &list);
        for (panel, commands, _) in crate::toolbar::panel_lists(&app, "SKETCH") {
            let group = groups.iter().find(|group| group.id == format!("pen_group:SKETCH:{panel}")).unwrap();
            assert_eq!(group.children, crate::toolbar::command_menu_items(&app, "SKETCH", panel, &commands));
        }
        fn contains(rows: &[Item], id: &str) -> bool {
            rows.iter().any(|item| item.id == id || contains(&item.children, id))
        }
        for id in [
            "sketch.line",
            "sketch.rectangle.two_point",
            "sketch.circle.center",
            "sketch.arc.three_point",
            "sketch.spline.fit_point",
            "sketch.dimension",
            "sketch.trim",
            "sketch.offset",
            "sketch.finish",
        ] {
            assert!(contains(&list, id), "{id}");
        }
        let root = configured_wedges(&app, &list, "More");
        assert_eq!(root[0].id, "sketch.line");
        assert_eq!(root.last().unwrap().id, MORE);
        assert!(groups.iter().all(|group| group.id.starts_with("pen_group:")));
    }

    #[test]
    fn sketch_root_follows_the_ribbons_remembered_creation_variant() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        app.preferences.sketch_variants.remember("sketch.circle.two_point");
        let list = context_items(&app, Context::Sketch, &[]);
        let root = list.iter().take_while(|item| item.children.is_empty()).map(|item| item.id.as_str()).collect::<Vec<_>>();
        assert!(root.contains(&"sketch.circle.two_point"));
        assert!(!root.contains(&"sketch.circle.center"));
    }

    #[test]
    fn drawing_uses_the_current_ribbon_tab_and_keeps_its_panel_groups_separate() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.ui.tab = "DRAWING ANNOTATE".into();
        let list = context_items(&app, context(&app), &[]);
        let groups = context_categories(Context::Drawing, &list);
        assert_eq!(groups.len(), crate::workspace::DRAWING_TABS.len());
        assert_eq!(groups[0].id, "pen_tab:DRAWING ANNOTATE");
        for tab in crate::workspace::DRAWING_TABS {
            let group = groups.iter().find(|group| group.id == format!("pen_tab:{tab}")).unwrap();
            for (panel, _, _) in crate::toolbar::panel_lists(&app, tab) {
                assert!(group.children.iter().any(|item| item.id == format!("pen_group:{tab}:{panel}")));
            }
        }
    }

    #[test]
    fn menu_description_reports_pen_context_tools_and_keeps_the_mouse_menu() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        crate::context_menu::open_for(&mut app, pos2(640.0, 360.0), crate::context_menu::Target::Viewport);
        let classic = crate::context_menu::describe(&app);
        assert!(!classic["items"].as_array().unwrap().iter().any(|item| item["id"] == "pen_group:SKETCH:CREATE"));
        app.menu.wheel = Some(Wheel::default());
        let wheel = crate::context_menu::describe(&app);
        assert!(wheel["items"].as_array().unwrap().iter().any(|item| item["id"] == "sketch.line"));
        assert!(wheel["items"].as_array().unwrap().iter().any(|item| item["id"] == "pen_group:SKETCH:CREATE"));
        app.menu.wheel = None;
        let mouse = crate::context_menu::describe(&app);
        assert_eq!(mouse["items"], classic["items"]);
    }

    #[test]
    fn running_tool_reuses_palette_options_and_done_cancel() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        app.tool = crate::tools::Tool::for_command("sketch.circle.center");
        let list = context_items(&app, context(&app), &[]);
        let root = wedges(&list, "More");
        assert_eq!(root[0].id, "ui.penWheelDone");
        assert_eq!(root[1].id, "ui.penWheelCancel");
        let (family, _) = crate::sketch_palette::active_feature(&app).unwrap();
        assert_eq!(root[2..2 + family.commands.len()].iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), family.commands);
        assert!(root.iter().all(|item| item.enabled));
        let groups = context_categories(Context::SketchTool, &list);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].children.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["ui.penWheelDone", "ui.penWheelCancel"]);
        assert_eq!(groups[1].label, app.tr_label(family.label));
        app.tool = crate::tools::Tool::for_command("sketch.ellipse");
        assert_eq!(wedges(&context_items(&app, context(&app), &[]), "More").len(), 2);
    }

    #[test]
    fn opening_tool_options_does_not_select_the_sketch_point_under_the_pen() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        let sketch = app.session.active_sketch.unwrap();
        app.tool = crate::tools::Tool::for_command("sketch.circle.center");
        app.viewport.hover = Some(crate::viewport::Hit::SketchPoint { sketch, id: "origin".into(), at: solidcore_record::Vec2::new(0.0, 0.0) });
        let selection = app.session.selection.clone();
        open(&mut app, pos2(640.0, 360.0), Default::default(), false);
        assert!(is_open(&app));
        assert_eq!(app.session.selection, selection);
        assert_eq!(app.tool.as_ref().unwrap().cmd, "sketch.circle.center");
    }

    #[test]
    fn done_and_cancel_leave_the_tool_and_keep_the_sketch_open() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        let sketch = app.session.active_sketch;
        for pointer in [pos2(640.0, 256.0), pos2(714.0, 286.0)] {
            let ctx = crate::fonts::test_context();
            app.tool = crate::tools::Tool::for_command("sketch.circle.center");
            app.viewport.context_menu = Some(pos2(640.0, 360.0));
            app.menu.wheel = Some(Wheel::default());
            frame(&mut app, &ctx, &[], pointer, false, false);
            assert!(frame(&mut app, &ctx, &[], pointer, false, true).is_none());
            assert!(app.tool.is_none());
            assert_eq!(app.session.active_sketch, sketch);
        }
    }

    #[test]
    fn legacy_slots_migrate_only_to_selection_and_context_layouts_roundtrip() {
        let old: crate::prefs::Prefs =
            serde_json::from_value(serde_json::json!({"pen_wheel_slots":["edit.undo",null,null,null,null,null,null]})).unwrap();
        let mut prefs = crate::prefs::migrate(old);
        assert_eq!(Context::PartSelection.slots(&prefs)[0].as_deref(), Some("edit.undo"));
        for context in Context::ALL {
            if context != Context::PartSelection {
                assert!(context.slots(&prefs).iter().all(Option::is_none));
            }
            context.slots_mut(&mut prefs)[1] = Some(format!("context:{context:?}"));
        }
        let saved = serde_json::to_value(&prefs).unwrap();
        let read: crate::prefs::Prefs = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(read, prefs);
        assert_eq!(serde_json::to_value(crate::prefs::migrate(read)).unwrap(), saved);
        *Context::Sketch.slots_mut(&mut prefs) = Default::default();
        assert_eq!(Context::PartSelection.slots(&prefs)[0].as_deref(), Some("edit.undo"));
        assert!(Context::Sketch.slots(&prefs).iter().all(Option::is_none));
    }

    #[test]
    fn wedge_overrides_follow_the_live_context_without_leaking_between_layouts() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        Context::PartEmpty.slots_mut(&mut app.preferences)[0] = Some("view.perspective".into());
        Context::Sketch.slots_mut(&mut app.preferences)[0] = Some("edit.undo".into());
        assert_eq!(configured_wedges(&app, &rows(2), "More")[0].id, "view.perspective");
        app.session.execute("sketch.create", &serde_json::json!({"plane":"XY", "view":app.docs.views.active().id})).unwrap();
        assert_eq!(configured_wedges(&app, &rows(2), "More")[0].id, "edit.undo");
        app.tool = crate::tools::Tool::for_command("sketch.line");
        assert_eq!(configured_wedges(&app, &rows(2), "More")[0].id, "ui.row0");
        Context::SketchTool.slots_mut(&mut app.preferences)[0] = Some("edit.redo".into());
        assert_eq!(configured_wedges(&app, &rows(2), "More")[0].id, "edit.redo");
    }

    #[test]
    fn custom_drawing_slots_keep_the_ribbons_interactive_option_availability() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.ui.tab = "DRAWING LAYOUT".into();
        Context::Drawing.slots_mut(&mut app.preferences)[0] = Some("drawing.view.base.planned".into());
        let wedge = configured_wedges(&app, &[], "More").remove(0);
        assert_eq!(wedge.id, "drawing.view.base.planned");
        assert!(wedge.enabled, "the ribbon can open this tool's reviewed options");
    }

    #[test]
    fn root_center_labels_name_the_context_and_part_roots_keep_their_wedges() {
        let app = SolveApp::new(Default::default(), Default::default());
        assert_eq!(Context::Sketch.center_label(&app), tr!(app, "pen.wheel.sketch"));
        assert_eq!(Context::PartSelection.center_label(&app), tr!(app, "pen.wheel.part"));
        for context in Context::ALL {
            assert!(!context.center_label(&app).is_empty());
        }
        let mut app = app;
        let ctx = crate::fonts::test_context();
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel::default());
        let raw = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))), ..Default::default() };
        // egui places a new Area on its first frame.
        let _ = ctx.run_ui(raw(), |ui| {
            show(&mut app, ui.ctx(), pos2(640.0, 360.0), &[]);
        });
        let output = ctx.run_ui(raw(), |ui| {
            show(&mut app, ui.ctx(), pos2(640.0, 360.0), &[]);
        });
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == Context::PartEmpty.center_label(&app)))
        );
        let menu = crate::context_menu::items(&app, &crate::context_menu::Target::Viewport);
        assert_eq!(wedges(&context_items(&app, Context::PartEmpty, &menu), "More"), wedges(&menu, "More"));
        assert_eq!(context_items(&app, Context::PartSelection, &menu), menu);
    }

    fn rows(n: usize) -> Vec<Item> {
        (0..n).map(|i| crate::context_menu::act(&format!("ui.row{i}"), &format!("Row {i}"), "")).collect()
    }

    #[test]
    fn categories_follow_separator_groups_and_keep_submenus_and_disabled_rows() {
        let mut list = rows(2);
        list[1].enabled = false;
        list.push(Item::sep());
        list.push(Item::submenu("ui.nested", "Nested", "", rows(3)));
        list.push(Item::sep());
        list.push(Item::action("ui.disabled", "Disabled", "").on(false));
        let groups = categories(&list);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].label, "Row 0");
        assert_eq!(groups[0].children, list[..2]);
        assert!(!groups[0].children[1].enabled);
        assert_eq!(groups[1], list[3]);
        assert!(!groups[2].enabled);
    }

    #[test]
    fn category_pages_preserve_every_command_and_back_restores_the_previous_page() {
        let commands = rows(19);
        let first = page(&commands, "More");
        assert_eq!(first.len(), 8);
        assert_eq!(first[7].id, MORE);
        let second = page(&first[7].children, "More");
        let third = page(&second[7].children, "More");
        assert_eq!(third.len(), 5);
        let all: Vec<_> = first[..7].iter().chain(&second[..7]).chain(&third).cloned().collect();
        assert_eq!(all, commands);
        let mut wheel = Wheel::default();
        wheel.descend(commands.clone(), None);
        wheel.descend(first[7].children.clone(), None);
        wheel.back();
        assert_eq!(wheel.levels.last(), Some(&commands));
        wheel.back();
        assert!(wheel.levels.is_empty());
    }

    #[test]
    fn custom_category_opens_the_current_menu_group_and_is_disabled_when_absent() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let list = rows(3);
        app.session.selection.push(solidcraft_engine::Sel::Body { name: "Body".into() });
        let category = categories(&list).remove(0);
        app.preferences.pen_wheel_slots[0] = Some(format!("category:{}", category.id));
        assert_eq!(configured_wedges(&app, &list, "More")[0], category);
        assert!(!configured_wedges(&app, &[], "More")[0].enabled);
        let saved: crate::prefs::Prefs = serde_json::from_value(serde_json::to_value(&app.preferences).unwrap()).unwrap();
        assert_eq!(saved.pen_wheel_slots, app.preferences.pen_wheel_slots);
    }

    fn frame(app: &mut SolveApp, ctx: &egui::Context, list: &[Item], pos: Pos2, released: bool, tapped: bool) -> Option<Item> {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        if released || tapped {
            events.push(egui::Event::PointerButton {
                pos,
                button: if released { egui::PointerButton::Secondary } else { egui::PointerButton::Primary },
                pressed: tapped,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut picked = None;
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))), events, ..Default::default() },
            |ui| {
                picked = show(app, ui.ctx(), pos2(640.0, 360.0), list);
            },
        );
        picked
    }

    #[test]
    fn held_pen_flicks_through_more_and_a_category_before_releasing_on_a_command() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let list = rows(9);
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel { flick: true, ..Default::default() });
        // More is northwest. Moving to the displayed top wedge enters the first group.
        let more = pos2(560.0, 280.0);
        assert!(frame(&mut app, &ctx, &list, more, false, false).is_none());
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 1);
        // Staying still must not accidentally open another level.
        frame(&mut app, &ctx, &list, more, false, false);
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 1);
        let category = pos2(640.0, 280.0);
        frame(&mut app, &ctx, &list, category, false, false);
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 2);
        let picked = frame(&mut app, &ctx, &list, category - vec2(0.0, 80.0), true, false).unwrap();
        assert_eq!(picked.id, "ui.row0");
        assert!(app.menu.wheel.is_none());
    }

    #[test]
    fn releasing_at_more_after_entering_it_keeps_the_first_category_page_for_a_tap() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let list: Vec<_> = rows(9).into_iter().flat_map(|row| [row, Item::sep()]).collect();
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel { flick: true, ..Default::default() });
        // Enter More at the hole boundary, then continue to the same visible wedge's centre.
        frame(&mut app, &ctx, &list, pos2(600.0, 320.0), false, false);
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 1);
        frame(&mut app, &ctx, &list, pos2(566.0, 286.0), false, false);
        frame(&mut app, &ctx, &list, pos2(566.0, 286.0), true, false);
        let wheel = app.menu.wheel.as_ref().unwrap();
        assert_eq!(wheel.levels.len(), 1);
        assert!(!wheel.flick);
    }

    #[test]
    fn a_held_stroke_picks_the_displayed_wedges_after_turning_between_levels() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let mut list = Vec::new();
        for group in rows(9).chunks(3) {
            list.extend_from_slice(group);
            list.push(Item::sep());
        }
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel { flick: true, ..Default::default() });
        frame(&mut app, &ctx, &list, pos2(560.0, 280.0), false, false);
        // The third category is displayed east of the centre, not east of the More wedge.
        frame(&mut app, &ctx, &list, pos2(740.0, 360.0), false, false);
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 2);
        // The second command is the displayed northeast wedge.
        let picked = frame(&mut app, &ctx, &list, pos2(720.0, 280.0), true, false).unwrap();
        assert_eq!(picked.id, "ui.row7");
        assert!(app.menu.wheel.is_none());
    }

    #[test]
    fn an_adjacent_command_can_be_picked_after_entering_a_category_near_its_inner_edge() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let mut list = Vec::new();
        for group in rows(9).chunks(3) {
            list.extend_from_slice(group);
            list.push(Item::sep());
        }
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel { flick: true, ..Default::default() });
        frame(&mut app, &ctx, &list, pos2(560.0, 280.0), false, false);
        // A sampled stroke enters the east category before reaching its label.
        frame(&mut app, &ctx, &list, pos2(696.0, 337.0), false, false);
        frame(&mut app, &ctx, &list, pos2(744.0, 360.0), false, false);
        // Turning northeast must follow that displayed command even near the entry point.
        let picked = frame(&mut app, &ctx, &list, pos2(714.0, 286.0), true, false).unwrap();
        assert_eq!(picked.id, "ui.row7");
    }

    #[test]
    fn a_custom_category_tap_opens_its_ring_and_inner_commands_keep_their_parameters() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        let list = vec![Item::submenu("ui.views", "Views", "", vec![Item::action("ui.nav", "Pan", "pan").with(serde_json::json!({"mode":"pan"}))])];
        app.session.selection.push(solidcraft_engine::Sel::Body { name: "Body".into() });
        app.preferences.pen_wheel_slots[0] = Some("category:ui.views".into());
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        app.menu.wheel = Some(Wheel::default());
        assert!(frame(&mut app, &ctx, &list, pos2(640.0, 260.0), false, true).is_none());
        assert_eq!(app.menu.wheel.as_ref().unwrap().levels.len(), 1);
        let picked = frame(&mut app, &ctx, &list, pos2(640.0, 260.0), false, true).unwrap();
        assert_eq!(picked.id, "ui.nav");
        assert_eq!(picked.params, Some(serde_json::json!({"mode":"pan"})));
    }

    #[test]
    fn inner_centre_goes_back_and_disabled_commands_never_run() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        let commands = vec![Item::action("ui.off", "Off", "").on(false)];
        let mut wheel = Wheel::default();
        wheel.descend(commands.clone(), None);
        app.menu.wheel = Some(wheel);
        assert!(frame(&mut app, &ctx, &commands, pos2(640.0, 260.0), false, true).is_none());
        assert!(app.menu.wheel.is_some());
        frame(&mut app, &ctx, &commands, pos2(640.0, 360.0), false, true);
        assert!(app.menu.wheel.as_ref().unwrap().levels.is_empty());
    }

    #[test]
    fn a_held_stroke_can_release_on_the_visible_back_centre() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        let parent = rows(3);
        let mut wheel = Wheel { flick: true, ..Default::default() };
        wheel.descend(parent.clone(), Some(pos2(560.0, 280.0)));
        wheel.descend(rows(2), Some(pos2(560.0, 200.0)));
        app.menu.wheel = Some(wheel);
        assert!(frame(&mut app, &ctx, &[], pos2(640.0, 360.0), true, false).is_none());
        let wheel = app.menu.wheel.as_ref().unwrap();
        assert_eq!(wheel.levels, vec![parent]);
        assert!(!wheel.flick);
    }

    #[test]
    fn tapping_outside_closes_every_inner_level() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        let ctx = crate::fonts::test_context();
        app.viewport.context_menu = Some(pos2(640.0, 360.0));
        let mut wheel = Wheel::default();
        wheel.descend(rows(3), None);
        wheel.descend(rows(2), None);
        app.menu.wheel = Some(wheel);
        frame(&mut app, &ctx, &[], pos2(1000.0, 600.0), false, true);
        assert!(app.menu.wheel.is_none());
        assert!(app.viewport.context_menu.is_none());
    }

    #[test]
    fn default_slots_preserve_every_original_wedge() {
        let app = SolveApp::new(Default::default(), Default::default());
        for n in [0, 1, 7, 8, 9, 20] {
            let mut list = rows(n);
            for extra in [None, Some(Item::action("ui.off", "Off", "").on(false)), Some(Item::submenu("ui.group", "Group", "", rows(2)))] {
                if let Some(extra) = extra {
                    list.push(extra);
                }
                let actual = configured_wedges(&app, &list, "More");
                let expected = wedges(&list, "More");
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn fixed_slot_uses_its_command_and_keeps_more_and_positions() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.selection.push(solidcraft_engine::Sel::Body { name: "Body".into() });
        app.preferences.pen_wheel_slots[0] = Some("view.perspective".into());
        let result = configured_wedges(&app, &rows(2), "More");
        assert_eq!(result.len(), 8);
        assert_eq!(result[0].id, "view.perspective");
        assert!(result[0].enabled);
        assert_eq!(result[1].id, "ui.row1");
        assert!(!result[2].enabled);
        assert_eq!(result[7].id, MORE);
        assert!(result[7].enabled);
    }

    #[test]
    fn fixed_command_unavailable_for_selection_stays_visible_and_disabled() {
        let mut app = SolveApp::new(Default::default(), Default::default());
        app.session.selection.push(solidcraft_engine::Sel::Body { name: "Body".into() });
        app.preferences.pen_wheel_slots[0] = Some("sketch.line".into());
        app.preferences.pen_wheel_slots[1] = Some("future.unknown".into());
        let result = configured_wedges(&app, &[], "More");
        assert_eq!(result[0].id, "sketch.line");
        assert!(!result[0].enabled);
        assert_eq!(result[1].id, "future.unknown");
        assert!(!result[1].enabled);
    }

    #[test]
    fn saved_slots_reorder_in_both_directions_and_ignore_invalid_moves() {
        let mut slots: [Option<String>; EDITABLE_SLOTS] = Default::default();
        let mut prefs = crate::prefs::Prefs::default();
        prefs.pen_wheel_slots[0] = Some("edit.undo".into());
        slots.clone_from(&prefs.pen_wheel_slots);
        reorder(&mut slots, 0, 1);
        assert_eq!(slots[1].as_deref(), Some("edit.undo"));
        assert_eq!(slots[0], None);
        reorder(&mut slots, 1, 0);
        assert_eq!(slots, prefs.pen_wheel_slots);
        reorder(&mut slots, 0, usize::MAX);
        reorder(&mut slots, usize::MAX, 0);
        reorder(&mut slots, 0, 6);
        assert_eq!(slots, prefs.pen_wheel_slots);
    }

    #[test]
    fn old_preferences_load_with_original_wheel_and_slots_roundtrip() {
        let prefs: crate::prefs::Prefs = serde_json::from_value(serde_json::json!({"pen_wheel":false,"touchscreen_navigation":true})).unwrap();
        assert!(!prefs.pen_wheel);
        assert!(prefs.touchscreen_navigation);
        assert!(prefs.pen_wheel_slots.iter().all(Option::is_none));
        let mut saved = prefs;
        saved.pen_wheel_slots[3] = Some("edit.undo".into());
        let loaded: crate::prefs::Prefs = serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
        assert_eq!(loaded, saved);
    }

    #[test]
    fn wedges_take_the_rows_that_run_and_put_the_rest_behind_more() {
        let ids = |w: Vec<Item>| w.into_iter().map(|i| i.id).collect::<Vec<_>>();
        // Eight rows fill the wheel; nothing is left for More.
        assert_eq!(ids(wedges(&rows(8), "More")), (0..8).map(|i| format!("ui.row{i}")).collect::<Vec<_>>());
        // Nine: seven and More.
        let nine = ids(wedges(&rows(9), "More"));
        assert_eq!(nine.len(), 8);
        assert_eq!(nine[6], "ui.row6");
        assert_eq!(nine[7], MORE);
        // Separators and headings take no wedge; a flyout or a disabled row goes behind More.
        let mut list = rows(3);
        list.insert(1, Item::sep());
        list.insert(0, Item::heading("Body"));
        list.push(crate::context_menu::act("ui.off", "Off", "").on(false));
        list.push(Item::submenu("ui.appearance", "Appearance", "", rows(2)));
        assert_eq!(ids(wedges(&list, "More")), ["ui.row0", "ui.row1", "ui.row2", MORE]);
    }

    #[test]
    fn a_flick_picks_where_the_pen_lets_go_and_a_short_one_leaves_the_wheel_for_a_tap() {
        let up = vec2(0.0, -100.0);
        let right = vec2(100.0, 0.0);
        // Held: nothing happens yet, wherever the pen is.
        let mut wheel = Wheel { flick: true, ..Default::default() };
        assert_eq!(step(&mut wheel, Some(right), false, false, 8), Step::Stay);
        // Let go to the right: the slot clockwise a quarter turn from the top.
        assert_eq!(step(&mut wheel, Some(right), true, false, 8), Step::Pick(2));
        // Let go past the ring still picks in that direction.
        let mut wheel = Wheel { flick: true, ..Default::default() };
        assert_eq!(step(&mut wheel, Some(up * 4.0), true, false, 8), Step::Pick(0));
        // Let go toward a slot with no wedge closes.
        let mut wheel = Wheel { flick: true, ..Default::default() };
        assert_eq!(step(&mut wheel, Some(-right), true, false, 3), Step::Close);
        // Let go near the centre: it stays, and the next tap on a wedge picks it.
        let mut wheel = Wheel { flick: true, ..Default::default() };
        assert_eq!(step(&mut wheel, Some(vec2(5.0, 5.0)), true, false, 8), Step::Stay);
        assert!(!wheel.flick);
        assert_eq!(step(&mut wheel, Some(up), false, false, 8), Step::Stay);
        assert_eq!(step(&mut wheel, Some(up), false, true, 8), Step::Pick(0));
    }

    #[test]
    fn flick_highlight_and_release_share_the_hole_boundary() {
        for distance in [35.0, 36.0, 45.0, 55.0, 56.0, 100.0] {
            let offset = vec2(distance, 0.0);
            let hot = slot(offset);
            let mut wheel = Wheel { flick: true, ..Default::default() };
            assert_eq!(step(&mut wheel, Some(offset), true, false, 8), hot.map_or(Step::Stay, Step::Pick));
        }
    }

    #[test]
    fn a_pen_wheel_clamped_at_an_edge_needs_movement_from_the_press() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        for press in [pos2(1.0, 1.0), pos2(1279.0, 719.0)] {
            let center = Menu::marking_center(press, screen);
            assert!(center.distance(press) > DEAD_ZONE);
            let mut wheel = Wheel { flick: true, ..Default::default() };
            assert_eq!(step(&mut wheel, flick_offset(Some(press), press, center), true, false, 8), Step::Stay);
            assert_eq!(step(&mut wheel, Some(vec2(100.0, 0.0)), false, true, 8), Step::Pick(2));
        }
    }

    #[test]
    fn a_tap_outside_the_ring_or_in_its_hole_closes_the_wheel() {
        for offset in [vec2(0.0, 0.0), vec2(0.0, -200.0), vec2(f32::NAN, 0.0)] {
            let mut wheel = Wheel { flick: false, ..Default::default() };
            assert_eq!(step(&mut wheel, Some(offset), false, true, 8), Step::Close, "{offset:?}");
        }
        let mut wheel = Wheel { flick: false, ..Default::default() };
        assert_eq!(step(&mut wheel, None, false, true, 8), Step::Close);
    }
}
