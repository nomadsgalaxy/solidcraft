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
    assert_eq!(shown(&h), ["Air grille", "Base plate", "Side bracket"]);
    click(&mut h, "hub:path:Rover");
    h.frames(40);
    assert_eq!(shown(&h), ["Arm", "Chassis", "Electronics", "Rover hinge", "Wheel hub"]);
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

#[test]
fn a_design_opens_under_its_hub_name() {
    let mut h = opened_panel(true);
    let id = h.app.hub.hub().unwrap().nodes.iter().find(|n| n.name == "Mounting plate").unwrap().id;
    let mut hub = std::mem::take(&mut h.app.hub);
    open(&mut h.app, &mut hub, id);
    h.app.hub = hub;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.app.hub.opening.is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frame();
    }
    assert_eq!(h.app.session.doc.name, "Mounting plate");
    assert!(!h.app.home.open && h.app.hub.open, "the hub stays beside the design");
}
