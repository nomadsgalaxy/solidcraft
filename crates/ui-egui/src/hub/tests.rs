use serde_json::json;

use super::*;
use crate::scenario::{Harness, rect_of};

fn click(h: &mut Harness, handle: &str) {
    h.step(&json!({"click": {"handle": handle}})).unwrap_or_else(|e| panic!("{handle}: {e}"));
    h.frames(3);
}

fn press(h: &mut Harness, key: &str) {
    h.step(&json!({ "key": key })).unwrap();
    h.frames(3);
}

/// A harness with the panel open and its slide over, on the Start page or beside a design.
fn opened_panel(home: bool) -> Harness {
    let mut h = Harness::new();
    h.app.preferences.language = "en".into();
    h.app.home.open = home;
    h.frames(3);
    click(&mut h, "appbar:hub");
    h.frames(40);
    h
}

fn shown(h: &Harness) -> Vec<String> {
    let hub = h.app.hub.hub().unwrap();
    h.app.hub.layout(300.0).0.iter().map(|p| hub.node(p.id).unwrap().name.clone()).collect()
}

/// The bar's button opens and closes the panel, and what is beside it makes room, on the Start page
/// and in a design.
#[test]
fn the_bars_button_opens_the_hub_and_the_window_makes_room() {
    for home in [true, false] {
        let mut h = opened_panel(home);
        let beside = |h: &Harness| if home { rect_of("home:page").unwrap() } else { h.app.shell.content.unwrap() };
        let panel = rect_of("hub:panel").unwrap();
        assert!(h.app.hub.open && (panel.width() - WIDTH).abs() < 1.5, "{panel:?}");
        assert!((beside(&h).left() - panel.right()).abs() < 1.5, "home {home}: {:?} beside {panel:?}", beside(&h));
        click(&mut h, "hub:close");
        h.frames(40);
        assert!(!h.app.hub.open && beside(&h).left() < 1.0, "home {home}: {:?}", beside(&h));
    }
}

#[test]
fn folders_open_and_the_path_leads_back() {
    let mut h = opened_panel(true);
    click(&mut h, "hub:item:Rover");
    h.frames(40);
    click(&mut h, "hub:item:Chassis");
    h.frames(40);
    assert_eq!(shown(&h), ["Air grille", "Base plate", "Side bracket", "Side bracket drawing"]);
    click(&mut h, "hub:path:Rover");
    h.frames(40);
    assert_eq!(shown(&h), ["Arm", "Chassis", "Electronics", "Rover hinge", "Rover hinge drawing", "Wheel hub"]);
    click(&mut h, "hub:path:top");
    assert_eq!(h.app.hub.folder, None);
}

#[test]
fn a_new_folder_is_named_in_place_and_a_taken_name_is_refused() {
    let mut h = opened_panel(true);
    click(&mut h, "hub:new_folder");
    h.frames(20);
    h.frame_with(vec![egui::Event::Text("rover".into())]);
    press(&mut h, "Enter");
    assert_eq!(h.app.hub.edit.as_ref().unwrap().error, Some(NameError::Taken));
    h.frame_with(vec![egui::Event::Text(" 2".into())]);
    press(&mut h, "Enter");
    assert!(h.app.hub.edit.is_none() && shown(&h).contains(&"rover 2".to_string()), "{:?}", shown(&h));
    click(&mut h, "hub:new_folder");
    h.frames(20);
    press(&mut h, "Escape");
    assert!(h.app.hub.edit.is_none() && h.app.hub.open && h.app.home.open, "Esc gives up only the name");
}

#[test]
fn every_view_lists_the_folder_and_the_tree_unfolds_in_place() {
    let mut h = opened_panel(false);
    let folder = shown(&h);
    for (handle, view) in [("hub:view_compact", View::Compact), ("hub:view_grid", View::Grid), ("hub:view_large", View::Large)] {
        click(&mut h, handle);
        assert_eq!((h.app.hub.view, shown(&h)), (view, folder.clone()));
    }
    click(&mut h, "hub:view_tree");
    h.frames(40);
    click(&mut h, "hub:item:Rover");
    h.frames(40);
    assert!(shown(&h).contains(&"Chassis".to_string()) && shown(&h).contains(&"Archive".to_string()));
    click(&mut h, "hub:item:Rover");
    assert_eq!(shown(&h), folder);
}

#[test]
fn the_search_finds_designs_in_other_folders_and_esc_clears_then_closes_it() {
    let mut h = opened_panel(true);
    click(&mut h, "hub:search_toggle");
    h.frames(20);
    h.frame_with(vec![egui::Event::Text("grille".into())]);
    h.frames(3);
    assert_eq!(shown(&h), ["Air grille", "Fan grille"]);
    press(&mut h, "Escape");
    assert!(h.app.hub.searching && h.app.hub.query.is_empty());
    press(&mut h, "Escape");
    assert!(!h.app.hub.searching && h.app.hub.open && h.app.home.open);
}

#[test]
fn another_hub_shows_its_own_top_folder() {
    let mut h = opened_panel(true);
    click(&mut h, "hub:item:Rover");
    click(&mut h, "hub:switch");
    h.frames(5);
    click(&mut h, "hub:to:2");
    assert_eq!((h.app.hub.active, h.app.hub.folder), (2, None));
    assert_eq!(shown(&h), ["House", "Desk vent"]);
}

#[test]
fn a_synchronisation_settles_every_design() {
    let mut h = opened_panel(true);
    click(&mut h, "hub:sync");
    assert!(h.app.hub.sync.is_some() && !h.app.hub.hub().unwrap().unsynced().is_empty());
    let start = h.app.hub.sync.as_ref().unwrap().start;
    advance(&mut h.app.hub, start + SETTLE_S * 1.5);
    assert_eq!(h.app.hub.sync.as_ref().unwrap().done, 1, "designs arrive one after another");
    advance(&mut h.app.hub, start + 60.0);
    assert!(h.app.hub.sync.is_none() && h.app.hub.hub().unwrap().unsynced().is_empty());
}

fn named(h: &Harness, name: &str) -> NodeId {
    h.app.hub.hub().unwrap().nodes.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}")).id
}

/// Pick `entry` in the menu on `name`'s right button.
fn menu(h: &mut Harness, name: &str, entry: &str) {
    h.step(&json!({"click": {"handle": format!("hub:item:{name}")}, "button": "right"})).unwrap();
    h.frames(5);
    click(h, entry);
}

/// Wait for the design being built to be shown or inserted.
fn built(h: &mut Harness) {
    assert!(h.app.hub.opening.is_some(), "a design is being built");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while h.app.hub.opening.is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frame();
    }
    h.frames(5);
}

#[test]
fn a_design_opens_under_its_hub_name() {
    let mut h = opened_panel(true);
    let id = named(&h, "Mounting plate");
    let mut hub = std::mem::take(&mut h.app.hub);
    open(&mut h.app, &mut hub, id);
    h.app.hub = hub;
    built(&mut h);
    assert_eq!(h.app.session.doc.name, "Mounting plate");
    assert!(!h.app.home.open && h.app.hub.open, "the hub stays beside the design");
}

/// Only designs have the arrow; it opens and closes their card, whose tabs list the versions, the
/// designs used and the drawings.
#[test]
fn the_arrow_opens_a_designs_card_and_folders_have_none() {
    let mut h = opened_panel(false);
    assert!(rect_of("hub:more:Rover").is_none() && rect_of("hub:more:Motor flange").is_some());
    click(&mut h, "hub:item:Rover");
    h.frames(40);
    click(&mut h, "hub:more:Rover hinge");
    h.frames(30);
    let card = rect_of("hub:details").unwrap();
    assert!(card.height() > 280.0, "unfolded: {card:?}");
    let tab = |h: &Harness| h.app.hub.details.as_ref().map(|d| d.tab);
    assert_eq!(tab(&h), Some(details::Tab::Versions));
    click(&mut h, "hub:tab_drawings");
    assert_eq!(tab(&h), Some(details::Tab::Drawings));
    assert!(rect_of("hub:link:Rover hinge drawing").is_some());
    click(&mut h, "hub:tab_uses");
    assert!(rect_of("hub:link:Side bracket").is_some());
    click(&mut h, "hub:more:Rover hinge");
    assert_eq!(tab(&h), None, "the arrow closes the card it opened");
    click(&mut h, "hub:more:Rover hinge");
    h.frames(30);
    press(&mut h, "Escape");
    assert!(tab(&h).is_none() && h.app.hub.open, "Esc closes only the card");
}

#[test]
fn every_view_shows_the_card_from_the_right_button() {
    let mut h = opened_panel(false);
    for view in ["hub:view_compact", "hub:view_grid", "hub:view_tree", "hub:view_large"] {
        click(&mut h, view);
        h.frames(40);
        menu(&mut h, "Cable cover", "hub:menu_details");
        h.frames(30);
        assert!(h.app.hub.details.is_some() && rect_of("hub:details").is_some_and(|r| r.height() > 280.0), "{view}");
        press(&mut h, "Escape");
        assert!(h.app.hub.details.is_none(), "{view}");
    }
}

#[test]
fn a_copy_and_a_move_are_put_in_the_folder_shown() {
    let mut h = opened_panel(false);
    menu(&mut h, "Motor flange", "hub:menu_copy");
    h.frames(40);
    click(&mut h, "hub:put");
    h.frames(40);
    assert!(shown(&h).contains(&"Motor flange 2".to_string()) && h.app.hub.carried.is_none());
    menu(&mut h, "Motor flange 2", "hub:menu_move");
    h.frames(40);
    click(&mut h, "hub:put");
    assert!(h.app.hub.carried.is_some(), "it is in this folder already");
    click(&mut h, "hub:item:Archive");
    h.frames(40);
    click(&mut h, "hub:put");
    h.frames(40);
    assert_eq!(shown(&h), ["Motor flange 2"]);
}

#[test]
fn deleting_asks_first() {
    let mut h = opened_panel(false);
    menu(&mut h, "Rover", "hub:menu_delete");
    h.frames(10);
    assert!(h.app.hub.deleting.is_some());
    press(&mut h, "Escape");
    assert!(h.app.hub.deleting.is_none() && shown(&h).contains(&"Rover".to_string()), "Esc keeps it");
    menu(&mut h, "Rover", "hub:menu_delete");
    h.frames(10);
    press(&mut h, "Enter");
    assert!(h.app.hub.deleting.is_none() && !shown(&h).contains(&"Rover".to_string()));
}

#[test]
fn a_new_version_is_listed_and_waits_to_be_sent() {
    let mut h = opened_panel(false);
    menu(&mut h, "Motor flange", "hub:menu_version");
    let id = named(&h, "Motor flange");
    let node = h.app.hub.hub().unwrap().node(id).unwrap();
    assert_eq!((node.versions.len(), node.sync), (13, mock::Sync::ToSend));
}

/// Insert adds the design to the open one, as a component beside what is there.
#[test]
fn a_design_is_inserted_beside_the_open_one() {
    let mut h = opened_panel(false);
    h.app.run("solid.box", json!({"length": 40, "width": 20, "height": 10})).unwrap();
    for (name, components) in [("Motor flange", 1), ("Bench hinge", 2)] {
        let before = h.app.session.world_state().unwrap();
        let right = before.bodies.iter().map(|b| b.mesh_bounds().max.x).fold(f64::MIN, f64::max);
        menu(&mut h, name, "hub:menu_insert");
        built(&mut h);
        let after = h.app.session.world_state().unwrap();
        assert!(after.bodies.len() > before.bodies.len(), "{name}: {:?}", h.app.status);
        let new = after.bodies.iter().filter(|b| before.bodies.iter().all(|old| old.name != b.name));
        let left = new.map(|b| b.mesh_bounds().min.x).fold(f64::MAX, f64::min);
        assert!((left - right - 20.0).abs() < 0.5, "{name}: {left} beside {right}");
        assert_eq!(h.app.session.doc.occurrences.iter().filter(|o| o.parent == ROOT).count(), components);
    }
    assert_eq!(form_of(&h.app.session), Form::Unified);
}

/// Create drawing adds a drawing to the hub and shows it, with its views.
#[test]
fn a_drawing_is_created_and_shown() {
    let mut h = opened_panel(false);
    menu(&mut h, "Motor flange", "hub:menu_drawing");
    built(&mut h);
    assert!(shown(&h).contains(&"Motor flange drawing 2".to_string()));
    let doc = &h.app.session.doc;
    assert_eq!((doc.drawings.len(), doc.drawings[0].name.as_str()), (1, "Motor flange drawing 2"), "{:?}", h.app.status);
    assert!(h.app.session.open_drawing.is_some());
}
