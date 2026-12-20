use super::*;
use provider::{Abilities, Capabilities, Form, Kind, Node, Saved};
use serde_json::json;
fn node(id: NodeId, parent: Option<NodeId>, name: &str, folder: bool) -> Node {
    Node {
        key: format!("example-{id}"),
        id,
        parent,
        name: name.into(),
        kind: if folder { Kind::Folder } else { Kind::Design { form: Form::Unknown } },
        abilities: Abilities { open: true, insert: !folder, download: true, edit: true, rename: true, delete: true, ..Default::default() },
        owner: (!folder).then(|| "member".into()),
        modified: (!folder).then_some(Saved::Timestamp(1_797_000_000_000)),
        size: (!folder).then_some(4096),
        location: "Example team / Fixture project / Parts".into(),
        count: None,
        sync: None,
        versions: vec![],
        versions_known: true,
        uses: vec![],
        drawings: vec![],
        used_in: vec![],
        opened_by: vec![],
        reservation: None,
        hidden: Default::default(),
        git: None,
        step: None,
    }
}
fn catalog() -> Hub {
    Hub {
        id: "example-hub".into(),
        name: "Example hub".into(),
        nodes: vec![
            node(1, None, "Example team", true),
            node(2, Some(1), "Fixture project", true),
            node(3, Some(2), "Parts", true),
            node(4, Some(3), "Bracket.sc", false),
        ],
        connection: Connection::Connected,
        attention: 2,
        capabilities: Capabilities::default(),
    }
}
fn fixture(app: &mut SolveApp) {
    app.home.open = false;
    app.preferences.library_open = false;
    app.hub.open = true;
    install_provider(&mut app.hub, "example-provider", vec![catalog()], Some("example-hub"));
    app.hub.folder = Some(3);
    app.hub.can_create_folder = true;
}
#[test]
fn a_new_window_has_no_invented_hubs_or_open_panel() {
    assert!(mock::hubs().iter().all(|hub| !hub.name.is_empty()));
    let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
    assert!(app.hub.hubs.is_empty());
    assert!(!app.hub.open);
    app.run("hub.action", json!({"action":"toggle","visible":true})).unwrap();
    assert!(app.hub.open);
    assert!(app.hub.hubs.is_empty());
    app.run("hub.connect", json!({})).unwrap();
    assert!(!app.teams.accounts_open);
    app.start("hub.connect");
    assert!(app.teams.accounts_open);
}
#[test]
fn one_provider_cannot_take_another_catalog_or_request_queue() {
    let mut state = HubState::default();
    install_provider(&mut state, "one", vec![catalog()], Some("example-hub"));
    state.requests.push(Request::Open { hub: "example-hub".into(), node: "example-4".into(), document: Some(1) });
    let mut collision = catalog();
    collision.name = "Other provider".into();
    install_provider(&mut state, "two", vec![collision], None);
    assert_eq!(state.hub().unwrap().name, "Example hub");
    assert!(take_requests(&mut state, "two").is_empty());
    assert_eq!(take_requests(&mut state, "one").len(), 1);
    install_provider(&mut state, "one", vec![], None);
    assert!(state.hubs.is_empty());
}
#[test]
fn removed_paths_drop_selection_but_do_not_reuse_it_for_a_rename() {
    let mut state = HubState::default();
    install_provider(&mut state, "one", vec![catalog()], Some("example-hub"));
    state.selected = Some(4);
    let mut changed = catalog();
    changed.nodes.retain(|node| node.id != 4);
    changed.nodes.push(node(5, Some(3), "New bracket.sc", false));
    install_provider(&mut state, "one", vec![changed], Some("example-hub"));
    assert_eq!(state.selected, None);
    state.selected = Some(5);
    state.deleting = Some(5);
    let mut replacement = catalog();
    let mut reused = node(5, Some(3), "Different source.sc", false);
    reused.key = "different-identity".into();
    replacement.nodes.push(reused);
    install_provider(&mut state, "one", vec![replacement], Some("example-hub"));
    assert!(state.selected.is_none() && state.deleting.is_none());
}
#[test]
fn searching_deduplicates_the_same_item_in_recent_and_project_views() {
    let mut hub = catalog();
    let mut copy = hub.node(4).unwrap().clone();
    copy.id = 5;
    copy.parent = None;
    hub.nodes.push(copy);
    assert_eq!(hub.search("bracket"), vec![4]);
    assert!(hub.search("no result").is_empty());
}
#[test]
fn malformed_tree_parent_cycles_are_bounded() {
    let mut hub = catalog();
    hub.nodes[0].parent = Some(3);
    assert!(hub.path(Some(3)).len() <= 3);
    let mut open = HashSet::new();
    open.extend([1, 2, 3]);
    let mut rows = vec![];
    unfold(&hub, Some(3), 0, &open, &mut rows);
    assert!(rows.len() <= 2_000);
}
#[test]
fn access_problems_never_render_as_an_empty_folder() {
    for connection in [Connection::Expired, Connection::SignedOut, Connection::Disconnected] {
        for cached in [false, true] {
            let mut app = crate::test_support::sample_app();
            fixture(&mut app);
            let mut hub = std::mem::take(&mut app.hub);
            hub.hubs[0].connection = connection;
            hub.motion = Some(Motion { from: HashMap::new(), shift: 1.0, start: 0.0 });
            hub.flash = Some((4, 0.0));
            if !cached {
                hub.hubs[0].nodes.clear();
            }
            let ctx = crate::fonts::test_context();
            let mut output = None;
            for _ in 0..3 {
                output = Some(crate::test_support::frame(&ctx, egui::RawInput::default(), |ui| {
                    items::show(&mut app, &mut hub, ui, 0.0);
                }));
            }
            let output = output.unwrap();
            let labels: Vec<_> = crate::test_support::text_shapes(&output).map(|text| text.galley.text()).collect();
            let expected = match connection {
                Connection::Expired => tr!("library.session_expired_status"),
                Connection::SignedOut => tr!("library.signed_out"),
                _ => tr!("library.disconnected_status"),
            };
            assert!(labels.contains(&expected), "{connection:?}: {labels:?}");
            assert!(!labels.contains(&tr!("hub.empty")) && !labels.contains(&tr!("hub.no_match")));
            assert!(hub.visible.is_empty());
            assert!(hub.motion.is_none() && hub.flash.is_none(), "blocked lists must stop requesting animation frames");
            if connection != Connection::Disconnected {
                assert!(labels.contains(&tr!("library.sign_in")));
            }
        }
    }
}

#[test]
fn phone_hub_keeps_save_failure_notices_readable() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.call("ui.resize", json!({"width":390,"height":844}));
    h.call("ui.prefs", json!({"layout":"compact"}));
    h.app.set_status("A newer save exists. Save As to keep your changes.", true);
    h.frames(20);
    let toast = crate::scenario::rect_of("toast").unwrap();
    assert!(h.ctx.content_rect().contains_rect(toast));
    assert!(
        toast.width() > h.ctx.content_rect().width() / 2.0 && toast.height() < 150.0,
        "the notice must not wrap down the remaining viewport: {toast:?}"
    );
    let panel = crate::scenario::rect_of("hub:panel").unwrap();
    assert!(crate::scenario::rect_of("ribbon:search").is_none_or(|search| search.left() >= panel.right()));
    h.step(&json!({"click":{"handle":"hub:close"}})).unwrap();
    assert!(!h.app.hub.open);
}

#[test]
fn real_panel_layouts_cover_desktop_phone_themes_and_optional_details() {
    use crate::ui_kit::{test_raster, test_textures_update};
    crate::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    assert_ne!(tr!("hub.summary"), "hub.summary");
    let previous = solidcraft_theme::is_dark();
    for dark in [false, true] {
        solidcraft_theme::set_dark(dark);
        for (device, width, height) in [("desktop", 1280.0, 720.0), ("phone", 390.0, 844.0)] {
            for scene in ["root", "large", "compact", "grid", "tree", "details", "disconnected", "expired", "signed_out"] {
                let mut app = crate::test_support::sample_app();
                let ctx = crate::fonts::test_context();
                fixture(&mut app);
                app.preferences.theme = if dark { "dark" } else { "light" }.into();
                app.ui.dark = dark;
                ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
                app.header = if device == "phone" { crate::toolbar::HeaderLayout::COMPACT } else { crate::toolbar::HeaderLayout::DESKTOP };
                if device == "phone" {
                    crate::prefs::control(&mut app, &json!({"layout":"compact"})).unwrap();
                    app.run("view.browser", json!({"visible":false})).unwrap();
                }
                match scene {
                    "root" => app.hub.folder = None,
                    "compact" => app.hub.view = View::Compact,
                    "grid" => app.hub.view = View::Grid,
                    "tree" => {
                        app.hub.view = View::Tree;
                        app.hub.unfolded.extend([1, 2, 3]);
                    }
                    "details" => app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::Summary, picked: Vec::new() }),
                    "disconnected" => app.hub.hubs[0].connection = Connection::Disconnected,
                    "expired" | "signed_out" => {
                        app.hub.hubs[0].connection = if scene == "expired" { Connection::Expired } else { Connection::SignedOut };
                        app.hub.hubs[0].nodes.clear();
                    }
                    _ => {}
                }
                let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height));
                let mut textures = HashMap::new();
                let mut image = None;
                for frame in 0..20 {
                    let mut output =
                        ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), time: Some(frame as f64 / 60.0), ..Default::default() }, |ui| {
                            app.logic(ui.ctx());
                            app.ui(ui);
                        });
                    test_textures_update(&mut textures, &output.textures_delta);
                    output.textures_delta.clear();
                    if frame == 19 {
                        image = Some(test_raster(&ctx, output.shapes, output.pixels_per_point, bounds, &textures));
                    }
                }
                let panel = crate::scenario::rect_of("hub:panel").unwrap();
                let footer = crate::scenario::rect_of("hub:status").unwrap();
                assert!(bounds.contains_rect(panel), "{device}/{scene}: {panel:?}");
                assert!(panel.contains_rect(footer), "{device}/{scene}: {footer:?}");
                assert!(panel.height() > height * 0.6);
                if scene == "details" {
                    let card = crate::scenario::rect_of("hub:details").unwrap();
                    assert!(bounds.contains_rect(card), "{device}/{scene}: {card:?}");
                }
                if let Ok(directory) = std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR") {
                    std::fs::create_dir_all(&directory).unwrap();
                    image
                        .unwrap()
                        .save(std::path::Path::new(&directory).join(format!("hub-{scene}-{device}-{}.png", if dark { "dark" } else { "light" })))
                        .unwrap();
                }
            }
        }
    }
    solidcraft_theme::set_dark(previous);
}

#[test]
fn closing_account_settings_cancels_discovery_before_a_browser_url_arrives() {
    let mut h = crate::scenario::Harness::new();
    h.app.services.library_host = true;
    h.app.start("hub.connect");
    h.frame();
    h.app.teams.authorization_url = None;
    h.frame_with(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert!(!h.app.teams.accounts_open);
    assert!(h.app.teams.account_actions.iter().any(|action| matches!(action, crate::teams::AccountAction::Cancel)));
}

#[test]
fn keyboard_opens_a_design_and_the_details_card_stays_inside_a_phone_window() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.call("ui.resize", json!({"width":390,"height":844}));
    h.call("ui.prefs", json!({"layout":"compact"}));
    h.frames(20);
    h.ctx.memory_mut(|memory| memory.request_focus(Id::unique(("sc_hub_row", 0usize, 4u32))));
    h.step(&json!({"key":"Enter"})).unwrap();
    assert!(h.app.hub.requests.iter().any(|request| matches!(request,Request::Open {node,..} if node=="example-4")));
    h.ctx.memory_mut(|memory| memory.request_focus(Id::unique(("sc_hub_arrow", 0usize, 4u32))));
    h.step(&json!({"key":"Enter"})).unwrap();
    h.frames(20);
    let details = crate::scenario::rect_of("hub:details").unwrap();
    assert!(h.ctx.content_rect().contains_rect(details), "{details:?}");
    h.step(&json!({"key":"Escape"})).unwrap();
    assert!(h.app.hub.details.is_none());
}

#[test]
fn refreshing_one_provider_does_not_reassign_another_hubs_thumbnail() {
    let ctx = crate::fonts::test_context();
    let picture = ui_kit::PreviewTextures::load(
        &ctx,
        "example-preview",
        ui_kit::PreviewImage { picture: egui::ColorImage::filled([1, 1], egui::Color32::WHITE), shadow: None },
    );
    let mut state = HubState::default();
    install_provider(&mut state, "one", vec![catalog()], Some("example-hub"));
    let mut other = catalog();
    other.id = "other-hub".into();
    install_provider(&mut state, "two", vec![other], Some("other-hub"));
    state.pictures.insert(("example-hub".into(), "example-4".into()), picture.art());
    state.pictures.insert(("other-hub".into(), "example-4".into()), picture.art());
    install_provider(&mut state, "one", vec![catalog()], Some("example-hub"));
    assert!(!state.pictures.contains_key(&("example-hub".into(), "example-4".into())));
    assert!(state.pictures.contains_key(&("other-hub".into(), "example-4".into())));
}

fn inserted(h: &crate::scenario::Harness) -> Vec<(Option<u64>, Option<[f64; 3]>)> {
    h.app
        .hub
        .requests
        .iter()
        .filter_map(|request| match request {
            Request::Insert { node, document, at, .. } if node == "example-4" => Some((*document, *at)),
            _ => None,
        })
        .collect()
}

#[test]
fn insert_into_assembly_from_the_menu_goes_into_the_open_design() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.frames(20);
    h.step(&json!({"click":{"handle":"hub:item:Bracket.sc"},"button":"right"})).unwrap();
    h.frames(2);
    h.step(&json!({"widget": tr!("hub.insert_into_assembly")})).unwrap();
    h.frames(2);
    assert_eq!(inserted(&h), vec![(Some(h.app.session.uid), None)]);
    // A double click still opens it in a new tab, as before.
    h.app.hub.requests.clear();
    h.step(&json!({"click":{"handle":"hub:item:Bracket.sc"},"double":true})).unwrap();
    assert!(h.app.hub.requests.iter().any(|request| matches!(request, Request::Open { node, .. } if node == "example-4")));
    assert!(inserted(&h).is_empty());
}

#[test]
fn a_design_dragged_from_the_hub_goes_in_where_it_is_dropped() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.frames(20);
    let item = crate::scenario::rect_of("hub:item:Bracket.sc").unwrap().center();
    let view = h.app.viewport.rect.unwrap();
    let panel = crate::scenario::rect_of("hub:panel").unwrap();
    let to = egui::pos2((panel.right() + view.right()) / 2.0, view.center().y);
    h.step(&json!({"drag":[[item.x, item.y], [to.x, to.y]], "steps": 12})).unwrap();
    h.frames(2);
    let dropped = inserted(&h);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].0, Some(h.app.session.uid));
    assert!(dropped[0].1.is_some_and(|at| at.iter().all(|v| v.is_finite())), "{dropped:?}");
    assert!(!egui::DragAndDrop::has_any_payload(&h.ctx));
}

#[test]
fn a_design_dropped_on_the_browser_goes_in_at_the_origin() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.app.ui.show_browser = true;
    h.frames(20);
    let item = crate::scenario::rect_of("hub:item:Bracket.sc").unwrap().center();
    let browser = h.app.shell.browser.expect("the Browser is shown");
    let to = browser.center();
    h.step(&json!({"drag":[[item.x, item.y], [to.x, to.y]], "steps": 12})).unwrap();
    h.frames(2);
    assert_eq!(inserted(&h), vec![(Some(h.app.session.uid), None)]);
}

#[test]
fn nothing_is_dragged_when_there_is_no_design_to_insert_into() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app);
    h.app.session.read_only = true;
    h.frames(20);
    let item = crate::scenario::rect_of("hub:item:Bracket.sc").unwrap().center();
    let view = h.app.viewport.rect.unwrap();
    h.step(&json!({"drag":[[item.x, item.y], [view.right() - 40.0, view.center().y]], "steps": 12})).unwrap();
    h.frames(2);
    assert!(inserted(&h).is_empty());
}

/// Pictures of the item's menu and of a design on its way to the view, light and dark, into
/// `$SOLIDCRAFT_HUB_CAPTURE_DIR` when that is set.
#[test]
fn insert_menu_and_drag_pictures() {
    use crate::ui_kit::{test_raster, test_textures_update};
    let Ok(directory) = std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR") else { return };
    crate::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    let previous = solidcraft_theme::is_dark();
    for dark in [false, true] {
        solidcraft_theme::set_dark(dark);
        for scene in ["menu", "drag", "used-in"] {
            let mut app = crate::test_support::sample_app();
            let ctx = crate::fonts::test_context();
            fixture(&mut app);
            if scene == "used-in" {
                let catalog = &mut app.hub.hubs[0];
                catalog.capabilities.uses = true;
                let mut frame = node(5, Some(NodeId::MAX), "Frame.sc", false);
                frame.key = "example-5".into();
                catalog.nodes.push(frame);
                let bracket = catalog.nodes.iter_mut().find(|n| n.id == 4).unwrap();
                bracket.opened_by = vec![provider::Opener { name: "Ann".into(), since: Some(Saved::Timestamp(1_797_000_000_000)) }];
                bracket.used_in = vec![5];
                bracket.hidden = provider::Hidden { opened_by: 0, uses: 0, used_in: 2 };
                app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::UsedIn, picked: Vec::new() });
            }
            app.preferences.theme = if dark { "dark" } else { "light" }.into();
            app.ui.dark = dark;
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0));
            let mut textures = HashMap::new();
            let mut image = None;
            let mut item = None;
            for frame in 0..60 {
                let item_at = item.unwrap_or(egui::Pos2::ZERO);
                let target = egui::pos2(820.0, 360.0);
                let pointer = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
                let events = match (scene, frame, item) {
                    ("menu", 20, Some(at)) => vec![egui::Event::PointerMoved(at), pointer(at, egui::PointerButton::Secondary, true)],
                    ("menu", 21, Some(at)) => vec![pointer(at, egui::PointerButton::Secondary, false)],
                    ("menu", 22..=40, Some(_)) => {
                        let over = crate::scenario::rect_of("hub:menu_insert").map_or(item_at, |r| r.center());
                        vec![egui::Event::PointerMoved(over)]
                    }
                    ("drag", 20, Some(at)) => vec![egui::Event::PointerMoved(at), pointer(at, egui::PointerButton::Primary, true)],
                    ("drag", 21..=40, Some(at)) => vec![egui::Event::PointerMoved(at.lerp(target, (frame - 20) as f32 / 20.0))],
                    _ => vec![],
                };
                let input = egui::RawInput { screen_rect: Some(bounds), time: Some(frame as f64 / 60.0), events, ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                });
                test_textures_update(&mut textures, &output.textures_delta);
                output.textures_delta.clear();
                item = item.or_else(|| crate::scenario::rect_of("hub:item:Bracket.sc").map(|r| r.center()));
                if frame == 59 {
                    image = Some(test_raster(&ctx, output.shapes, output.pixels_per_point, bounds, &textures));
                }
            }
            std::fs::create_dir_all(&directory).unwrap();
            let name = format!("hub-insert-{scene}-{}.png", if dark { "dark" } else { "light" });
            image.unwrap().save(std::path::Path::new(&directory).join(name)).unwrap();
        }
    }
    solidcraft_theme::set_dark(previous);
}

/// The Git pieces of the panel, each set up as the server would leave them: what they show, and
/// pictures of each, light and dark, into `$SOLIDCRAFT_HUB_CAPTURE_DIR` when that is set.
#[test]
fn git_pictures() {
    use crate::ui_kit::{test_raster, test_textures_update};
    use git::Linking;
    use solidcraft_engine::schema::hub_git::{
        Commit, Conflict, Host, Incoming, ItemGit, Outgoing, Person, Repo, Repos, Review, ReviewCan, Status, StatusCan,
    };
    crate::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    let directory = std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR").ok();
    let previous = solidcraft_theme::is_dark();
    let themes: &[bool] = if directory.is_some() { &[false, true] } else { &[false] };
    let link = || ItemGit { repo: "research/gearbox".into(), host: "cad".into(), branch: Some("main".into()), ..Default::default() };
    for &dark in themes {
        solidcraft_theme::set_dark(dark);
        for scene in ["git-link", "git-status", "git-conflict", "save-note", "git-reviews", "reservation-expired"] {
            let mut app = crate::test_support::sample_app();
            let ctx = crate::fonts::test_context();
            fixture(&mut app);
            app.preferences.theme = if dark { "dark" } else { "light" }.into();
            app.ui.dark = dark;
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            {
                let catalog = &mut app.hub.hubs[0];
                catalog.capabilities.git = true;
                catalog.capabilities.versions = true;
                catalog.capabilities.compare = true;
                let project = catalog.nodes.iter_mut().find(|n| n.id == 2).unwrap();
                project.git = Some(link());
                project.abilities.link_git = true;
            }
            let (handle, expected) = match scene {
                "git-link" => {
                    app.hub.folder = Some(2);
                    app.hub.hubs[0].nodes.iter_mut().find(|n| n.id == 2).unwrap().git = None;
                    app.hub.git.hosts =
                        Some(vec![Host { id: "cad".into(), name: Some("CAD Git".into()), service: true, lfs: true, ..Default::default() }]);
                    let repo = |name: &str, description: &str, empty: bool| Repo {
                        name: name.into(),
                        full_name: format!("research/{name}"),
                        description: description.into(),
                        empty,
                        default_branch: "main".into(),
                        push: true,
                        ..Default::default()
                    };
                    app.hub.git.repos = Some(Repos {
                        host: "cad".into(),
                        org: Some("research".into()),
                        repos: vec![
                            repo("gearbox", "Gearbox housing and shafts", false),
                            repo("fixture", "", true),
                            repo("bench-rig", "Test bench", false),
                        ],
                    });
                    app.hub.git.linking =
                        Some(Linking { node: 2, host: Some("cad".into()), repo: Some("research/fixture".into()), branch: String::new() });
                    ("hub:git_link", tr!("hub.git_link_title", name = "Fixture project"))
                }
                "git-status" => {
                    app.hub.folder = Some(2);
                    app.hub.git.asked.insert("example-2".into());
                    let incoming = |path: &str, author: &str, message: &str| Incoming {
                        path: path.into(),
                        change: "M".into(),
                        author: Some(author.into()),
                        time: 1_797_000_000,
                        message: Some(message.into()),
                    };
                    app.hub.git.statuses.insert(
                        "example-2".into(),
                        Status {
                            repo: "research/gearbox".into(),
                            host: "cad".into(),
                            host_name: Some("CAD Git".into()),
                            branch: Some("main".into()),
                            last_sync: Some(1_797_000_000),
                            incoming: vec![incoming("arm.solidcraft", "Bob Example", "Longer arm"), incoming("shaft.solidcraft", "Cleo", "Keyway")],
                            outgoing: vec![Outgoing { path: "lid.solidcraft".into(), change: "??".into(), versions: 1 }],
                            can: StatusCan { sync: true, pull: true, resolve: true },
                            push_as: "you".into(),
                            ..Default::default()
                        },
                    );
                    ("hub:git_status", tr!("hub.git_incoming", n = "2"))
                }
                "git-conflict" | "reservation-expired" => {
                    let bracket = app.hub.hubs[0].nodes.iter_mut().find(|n| n.id == 4).unwrap();
                    bracket.versions = vec![provider::Version {
                        id: "3".into(),
                        label: "3".into(),
                        author: Some("member".into()),
                        saved: Some(Saved::Timestamp(1_797_000_000_000)),
                        note: "Thicker wall".into(),
                    }];
                    bracket.abilities.open_version = true;
                    if scene == "git-conflict" {
                        bracket.git = Some(ItemGit {
                            conflict: Some(Conflict {
                                path: "Bracket.sc".into(),
                                kind: "changed".into(),
                                since: 1_797_000_000,
                                theirs: Some(Commit {
                                    author: Some("Bob Example".into()),
                                    time: 1_797_000_000,
                                    message: Some("Thinner flange".into()),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }),
                            unsent: 2,
                            ..link()
                        });
                    } else {
                        bracket.reservation = Some(provider::Reservation {
                            name: Some("Ann".into()),
                            since: Some(Saved::Timestamp(1_700_000_000_000)),
                            mine: false,
                            expires: Some(Saved::Timestamp(1_700_604_800_000)),
                        });
                    }
                    app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::Summary, picked: Vec::new() });
                    if scene == "git-conflict" {
                        ("hub:git_conflict", tr!("hub.git_conflict_changed").to_owned())
                    } else {
                        ("hub:details", tr!("hub.reservation_ended", name = "Ann", when = &items::saved(Saved::Timestamp(1_700_604_800_000))))
                    }
                }
                "save-note" => {
                    let path = "/cache/Bracket.sc".to_owned();
                    app.session.path = Some(path.clone());
                    let item: crate::parts_library::provider::Entry = serde_json::from_value(json!({"id":"teams/example/fixture/Bracket.sc","path":"teams/example/fixture/Bracket.sc","name":"Bracket.sc","kind":"file","can":{"view":true,"download":true,"edit":true}})).unwrap();
                    app.teams.bindings.insert(
                        app.session.uid,
                        crate::parts_library::provider::DocumentBinding {
                            origin: "https://cad.example.org".into(),
                            account: crate::parts_library::provider::AccountId("member".into()),
                            source: crate::parts_library::provider::SourceId("example".into()),
                            item,
                            engine_path: path,
                        },
                    );
                    app.teams.note_prompt = Some("Thicker wall on the left side".into());
                    ("hub:save_note", tr!("hub.save_note_label").to_owned())
                }
                _ => {
                    app.hub.git.reviews_open = true;
                    let review = |by: &str, files: Vec<&str>, state: &str, note: Option<&str>, blocked: Option<&str>| Review {
                        project: "teams/example/fixture".into(),
                        repo: "research/gearbox".into(),
                        branch: format!("work/{}", by.to_lowercase()),
                        by: Person { id: Some(by.to_lowercase()), name: Some(by.into()) },
                        files: files.into_iter().map(String::from).collect(),
                        since: 1_797_000_000,
                        state: state.into(),
                        note: note.map(String::from),
                        blocked: blocked.map(String::from),
                        can: ReviewCan { approve: true, send_back: true, withdraw: false },
                        ..Default::default()
                    };
                    app.hub.git.reviews = Some(vec![
                        review("Alice", vec!["arm.solidcraft", "lid.solidcraft"], "waiting", None, None),
                        review(
                            "Bob",
                            vec!["housing.solidcraft"],
                            "sent_back",
                            Some("The wall is too thin at the hinge"),
                            Some("housing.solidcraft changed on main since"),
                        ),
                    ]);
                    ("hub:git_reviews", tr!("hub.git_review_by", name = "Alice"))
                }
            };
            let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0));
            let mut textures = HashMap::new();
            let mut image = None;
            let mut labels = Vec::new();
            for frame in 0..20 {
                let mut output =
                    ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), time: Some(frame as f64 / 60.0), ..Default::default() }, |ui| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    });
                test_textures_update(&mut textures, &output.textures_delta);
                output.textures_delta.clear();
                if frame == 19 {
                    labels = crate::test_support::text_shapes(&output).map(|text| text.galley.text().to_owned()).collect::<Vec<_>>();
                    image = Some(test_raster(&ctx, output.shapes, output.pixels_per_point, bounds, &textures));
                }
            }
            let shown = crate::scenario::rect_of(handle);
            assert!(shown.is_some_and(|rect| bounds.contains_rect(rect)), "{scene}: {handle} {shown:?}");
            assert!(labels.iter().any(|text| text.contains(&expected)), "{scene}: {expected:?} not in {labels:?}");
            if let Some(directory) = &directory {
                std::fs::create_dir_all(directory).unwrap();
                let name = format!("hub-{scene}-{}.png", if dark { "dark" } else { "light" });
                image.unwrap().save(std::path::Path::new(directory).join(name)).unwrap();
            }
        }
    }
    solidcraft_theme::set_dark(previous);
}

/// Pictures of the fixes from the versions staging pass: Break asks first and names the holder,
/// a refused save names who has the file, the compare legend in 1-bit (every key black) told
/// apart by its fill with messages kept out from under it, and the Versions tab loading.
#[test]
fn staging_pictures() {
    use crate::ui_kit::{test_raster, test_textures_update};
    crate::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    let directory = std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR").ok();
    let previous = solidcraft_theme::is_dark();
    let themes: &[bool] = if directory.is_some() { &[false, true] } else { &[false] };
    for &dark in themes {
        solidcraft_theme::set_dark(dark);
        for scene in ["break-confirm", "save-refused", "compare-1bit", "versions-loading", "step-ready", "step-missing"] {
            let mut app = crate::test_support::sample_app();
            let ctx = crate::fonts::test_context();
            fixture(&mut app);
            let theme = match (scene, dark) {
                ("compare-1bit", false) => "1-bit",
                ("compare-1bit", true) => "1-bit-dark",
                (_, false) => "light",
                (_, true) => "dark",
            };
            app.preferences.theme = theme.into();
            app.ui.dark = dark;
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            app.hub.hubs[0].capabilities.versions = true;
            app.hub.hubs[0].capabilities.locks = true;
            let since = 1_797_204_428;
            let (handle, expected) = match scene {
                "break-confirm" => {
                    let bracket = app.hub.hubs[0].nodes.iter_mut().find(|n| n.id == 4).unwrap();
                    bracket.reservation = Some(provider::Reservation {
                        name: Some("Ann".into()),
                        since: Some(Saved::Timestamp(since * 1000)),
                        mine: false,
                        expires: None,
                    });
                    bracket.abilities.break_reservation = true;
                    app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::Summary, picked: Vec::new() });
                    app.hub.breaking = Some(4);
                    ("hub:break_confirm", "Ann has reserved Bracket.sc since".to_owned())
                }
                "save-refused" => {
                    let holder =
                        crate::parts_library::provider::Holder { id: Some("ann".into()), name: Some("Ann".into()), since, ..Default::default() };
                    let said = view_state::save_reserved(Some(&holder));
                    app.status = Some((said, app.status_now_ms(), true));
                    app.status_sticky_at = app.status.as_ref().map(|s| s.1);
                    ("toast", "Not saved: Ann has reserved this file".to_owned())
                }
                "compare-1bit" => {
                    let result = serde_json::from_str(include_str!("../../../../tests/fixtures/teams/compare-reply.json")).unwrap();
                    compare::open(&mut app, "bracket.solidcraft: versions 2 and 4".into(), result).unwrap();
                    app.status = Some(("Comparison ready".into(), app.status_now_ms(), false));
                    app.status_sticky_at = app.status.as_ref().map(|s| s.1);
                    ("hub:compare", tr!("hub.compare_removed").to_owned())
                }
                "step-ready" | "step-missing" => {
                    let bracket = app.hub.hubs[0].nodes.iter_mut().find(|n| n.id == 4).unwrap();
                    let (state, error) = if scene == "step-ready" {
                        ("ready", None)
                    } else {
                        ("missing", Some("the export failed: no solid body to write".to_owned()))
                    };
                    bracket.step = Some(solidcraft_engine::schema::hub_git::Step {
                        path: "teams/example/Bracket.step".into(),
                        state: state.into(),
                        version: Some(4),
                        error,
                    });
                    app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::Summary, picked: Vec::new() });
                    if scene == "step-ready" {
                        ("hub:step_download", tr!("hub.step_download").to_owned())
                    } else {
                        ("hub:step", "STEP missing: the export failed".to_owned())
                    }
                }
                _ => {
                    let bracket = app.hub.hubs[0].nodes.iter_mut().find(|n| n.id == 4).unwrap();
                    bracket.versions.clear();
                    bracket.versions_known = false;
                    app.hub.details = Some(details::Details { node: 4, since: 0.0, tab: details::Tab::Versions, picked: Vec::new() });
                    ("hub:details", tr!("hub.versions_loading").to_owned())
                }
            };
            let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0));
            let mut textures = HashMap::new();
            let mut image = None;
            let mut labels = Vec::new();
            for frame in 0..20 {
                let mut output =
                    ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), time: Some(frame as f64 / 60.0), ..Default::default() }, |ui| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    });
                test_textures_update(&mut textures, &output.textures_delta);
                output.textures_delta.clear();
                if frame == 19 {
                    labels = crate::test_support::text_shapes(&output).map(|text| text.galley.text().to_owned()).collect::<Vec<_>>();
                    image = Some(test_raster(&ctx, output.shapes, output.pixels_per_point, bounds, &textures));
                }
            }
            let shown = crate::scenario::rect_of(handle);
            assert!(shown.is_some_and(|rect| bounds.contains_rect(rect)), "{scene}: {handle} {shown:?}");
            assert!(labels.iter().any(|text| text.contains(&expected)), "{scene}: {expected:?} not in {labels:?}");
            if scene == "compare-1bit" {
                // A message keeps out from under the legend.
                let (legend, toast) = (crate::scenario::rect_of("hub:compare").unwrap(), crate::scenario::rect_of("toast").unwrap());
                assert!(!legend.intersects(toast), "{legend:?} {toast:?}");
            }
            if let Some(directory) = &directory {
                std::fs::create_dir_all(directory).unwrap();
                let name = format!("hub-{scene}-{}.png", if dark { "dark" } else { "light" });
                image.unwrap().save(std::path::Path::new(directory).join(name)).unwrap();
            }
        }
    }
    solidcraft_theme::set_dark(previous);
}
