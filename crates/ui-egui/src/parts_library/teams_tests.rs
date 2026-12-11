use super::*;
use provider::*;
use serde_json::json;

fn fixture(app: &mut SolveApp, ctx: &egui::Context) {
    app.services.library_host = true;
    app.services.team_origin = Some(|input| (input == "https://cad.example.com").then(|| input.to_owned()));
    app.home.open = false;
    let sources: Sources = serde_json::from_value(json!({"account":{"id":"reviewer","name":"Reviewer"},"unread":2,"sources":[{"location":"path:teams/example","kind":"team","name":"Example Team","projects":[{"location":"path:teams/example/fixture","name":"Fixture project"}]}]})).unwrap();
    install_sources(app, "https://cad.example.com", sources);
    app.run("library.source", json!({"source":"https://cad.example.com|reviewer|path:teams/example"})).unwrap();
    app.run("library.navigate", json!({"location":"path:teams/example/fixture"})).unwrap();
    let ticket = app.parts_library.provider.drain().remove(0).ticket;
    let listing: provider::Listing = serde_json::from_value(json!({
        "location":{"location":"path:teams/example/fixture","name":"Fixture project"},
        "ancestors":[{"location":"path:teams/example","name":"Example Team"},{"location":"path:teams/example/fixture","name":"Fixture project"}],
        "can":{"list":true,"save":true,"create_folder":true},"revision":"example-1","next_cursor":null,
        "entries":[
            {"id":"teams/example/fixture/Parts","path":"teams/example/fixture/Parts","kind":"folder","name":"Parts","can":{"view":true}},
            {"id":"teams/example/fixture/Bracket.solidcraft","path":"teams/example/fixture/Bracket.solidcraft","kind":"file","name":"Bracket.solidcraft","size":4096,"modified":(crate::now_ms()/1000.0) as u64,"modified_by":"Reviewer","etag":"\"example-1\"","thumbnail":false,"can":{"view":true,"download":true,"edit":true,"comment":true}}
        ]
    })).unwrap();
    accept_response(app, ctx, Response { ticket, result: Ok(Payload::Listing(listing)) });
    app.parts_library.selected = Some(PathBuf::from("teams/example/fixture/Bracket.solidcraft"));
}
#[test]
fn teams_source_is_available_and_closed_by_default() {
    let mut h = crate::scenario::Harness::new();
    let before = h.app.preferences.library_open;
    fixture(&mut h.app, &h.ctx);
    assert_eq!(h.app.preferences.library_open, before);
    assert!(available(&h.app));
    assert_eq!(h.app.parts_library.entries.len(), 2);
    assert!(h.app.parts_library.bindings.is_empty(), "selecting does not bind a document");
}
#[test]
fn switching_sources_drops_private_cards_and_old_local_work() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    h.app.run("library.source", json!({"source":null})).unwrap();
    assert!(h.app.parts_library.entries.is_empty());
    assert!(h.app.parts_library.selected.is_none());
    assert!(h.app.parts_library.thumbs.is_empty());
}
#[test]
fn source_and_detail_use_the_actual_panel_at_desktop_and_phone_widths() {
    use crate::ui_kit::{test_raster, test_textures_update};
    crate::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    assert_ne!(tr!("ui.file"), "ui.file", "the generated catalog must match its message references");
    assert_ne!(tr!("library.design_file"), "library.design_file");
    let previous = solidcraft_theme::is_dark();
    for dark in [false, true] {
        solidcraft_theme::set_dark(dark);
        for (name, width, height) in [("desktop", 1280.0, 720.0), ("phone", 390.0, 844.0)] {
            for scene in ["team-root", "detail", "sources", "accounts", "waiting", "picker", "disconnected", "review", "pagination"] {
                let ctx = crate::fonts::test_context();
                ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
                let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
                let mut app = crate::test_support::sample_app();
                app.preferences.theme = if dark { "dark" } else { "light" }.into();
                app.ui.dark = dark;
                app.header = if name == "phone" { crate::toolbar::HeaderLayout::COMPACT } else { crate::toolbar::HeaderLayout::DESKTOP };
                if name == "phone" {
                    crate::prefs::control(&mut app, &json!({"layout":"compact"})).unwrap();
                }
                fixture(&mut app, &ctx);
                app.preferences.library_open = true;
                match scene {
                    "team-root" => {
                        app.run("library.navigate", json!({"location":"path:teams/example"})).unwrap();
                        let ticket = app.parts_library.provider.drain().remove(0).ticket;
                        let listing = serde_json::from_value(json!({"location":{"location":"path:teams/example","name":"Example Team"},"ancestors":[],"can":{"list":true},"revision":"root-1","next_cursor":null,"entries":[{"id":"teams/example/fixture","path":"teams/example/fixture","kind":"folder","name":"fixture","can":{"view":true}}]})).unwrap();
                        accept_response(&mut app, &ctx, Response { ticket, result: Ok(Payload::Listing(listing)) });
                        assert!(app.parts_library.entries.iter().any(|entry| entry.name == "Fixture project"));
                    }
                    "pagination" => {
                        let mut listing = app.parts_library.provider.listing.clone().unwrap();
                        let file = listing.entries.iter().find(|entry| entry.kind == "file").unwrap().clone();
                        listing.entries = (0..100)
                            .map(|index| {
                                let mut entry = file.clone();
                                entry.name = format!("Part-{index:03}.solidcraft");
                                entry.locator = format!("teams/example/fixture/{}", entry.name);
                                entry.id = ItemId(entry.locator.clone());
                                entry
                            })
                            .collect();
                        listing.next_cursor = Some("example-next-page".into());
                        app.run("library.refresh", json!({})).unwrap();
                        let ticket = app.parts_library.provider.drain().remove(0).ticket;
                        accept_response(&mut app, &ctx, Response { ticket, result: Ok(Payload::Listing(listing)) });
                        app.parts_library.selected = None;
                    }
                    "sources" => app.parts_library.source_menu = true,
                    "accounts" | "waiting" => {
                        app.parts_library.accounts_open = true;
                        app.parts_library.server_url = "https://cad.example.com".into();
                        if scene == "waiting" {
                            app.parts_library.account_status = Some(tr!("library.waiting").into());
                            app.parts_library.authorization_url = Some("https://cad.example.com/oauth/authorize?state=public-fixture".into());
                        }
                    }
                    "picker" => {
                        let (answer, _) = std::sync::mpsc::channel();
                        app.parts_library.picker = Some(picker::Picker::new(true, "Bracket copy.solidcraft".into(), answer));
                    }
                    "disconnected" => {
                        for source in &mut app.parts_library.provider.sources {
                            source.connection = Connection::Disconnected;
                        }
                        app.parts_library.error = Some(tr!("library.disconnected").into());
                    }
                    "review" => {
                        let source = app.parts_library.provider.source().unwrap().clone();
                        let mut item =
                            app.parts_library.provider.listing.as_ref().unwrap().entries.iter().find(|item| item.kind == "file").unwrap().clone();
                        item.can.download = false;
                        item.can.edit = false;
                        app.session.path = None;
                        bind_document(&mut app, source, item);
                        app.review.open = true;
                        if name == "phone" {
                            app.run("view.browser", json!({"visible":false})).unwrap();
                        }
                        app.services.team_http = Some(Box::new(|request, done| {
                            let value = if request.endpoint.starts_with("/comments/") {
                                json!([{"id":"thread-one","parent":null,"author":"reviewer","author_name":"Reviewer","time":(crate::now_ms()/1000.0) as u64,"text":"Check the bracket clearance.","resolved":false,"pin":{"point":[0,0,0]}}])
                            } else {
                                json!({"unread":2,"locations":[]})
                            };
                            let _ = done.send(Ok(value));
                        }));
                    }
                    _ => {}
                }
                let mut textures = HashMap::new();
                let mut image = None;
                for frame in 0..20 {
                    if scene == "review" && frame == 2 {
                        app.review.chosen = Some(1);
                    }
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
                assert!(crate::scenario::rect_of("library:source").is_some());
                if matches!(scene, "detail" | "pagination") {
                    let body = crate::scenario::rect_of("parts_library_catalog:body").unwrap();
                    let footer = crate::scenario::rect_of("parts_library_catalog:footer").unwrap();
                    let content = crate::scenario::rect_of("parts_library_catalog:content").unwrap();
                    assert!(body.bottom() <= footer.top() + 1.0, "{name}/{scene}: body {body:?}, footer {footer:?}");
                    assert!(footer.bottom() <= content.bottom() + 1.0, "{name}/{scene}: footer {footer:?}, content {content:?}");
                    assert!(body.height() >= Tokens::get().control_height * 2.0, "{name}/{scene}: {body:?}");
                }
                if scene == "detail" {
                    let metadata = crate::scenario::rect_of("library:detail_metadata").unwrap();
                    let location = crate::scenario::rect_of("library:detail_location").unwrap();
                    assert!(
                        location.top() >= metadata.top() - 1.0 && location.bottom() <= metadata.bottom() + 1.0,
                        "{name}: save metadata stays visible, location {location:?}, viewport {metadata:?}"
                    );
                }
                if scene == "pagination" {
                    assert!(crate::scenario::handle_at("library:Part-099.solidcraft").is_none(), "off-screen cards stay virtualized");
                }
                if let Ok(directory) = std::env::var("SOLIDCRAFT_TEAM_CAPTURE_DIR") {
                    std::fs::create_dir_all(&directory).unwrap();
                    image
                        .unwrap()
                        .save(Path::new(&directory).join(format!("teams-{scene}-{name}-{}.png", if dark { "dark" } else { "light" })))
                        .unwrap();
                }
            }
        }
    }
    solidcraft_theme::set_dark(previous);
}

#[test]
fn a_different_account_clears_private_navigation_and_keeps_the_dirty_tab_bound() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    let source = h.app.parts_library.provider.source().unwrap().clone();
    let item = h.app.parts_library.provider.listing.as_ref().unwrap().entries.iter().find(|item| item.kind == "file").unwrap().clone();
    h.app.session.path = Some("/cache/Bracket.solidcraft".into());
    h.app.session.mark_unsaved();
    bind_document(&mut h.app, source, item);
    let uid = h.app.session.uid;
    let sources = serde_json::from_value(
        json!({"account":{"id":"other-reviewer","name":null},"unread":0,"sources":[{"location":"recent","kind":"recent","name":null}]}),
    )
    .unwrap();
    install_sources(&mut h.app, "https://cad.example.com", sources);
    assert!(h.app.session.is_dirty());
    assert_eq!(h.app.parts_library.bindings.get(&uid).unwrap().account.0, "reviewer");
    assert!(h.app.parts_library.entries.is_empty());
    assert!(h.app.parts_library.thumbs.is_empty());
    assert!(h.app.parts_library.changed_accounts.contains(&("https://cad.example.com".into(), AccountId("reviewer".into()))));
}

#[test]
fn a_source_removed_by_discovery_drops_its_private_cards() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    let sources = serde_json::from_value(json!({"account":{"id":"reviewer","name":null},"unread":0,"sources":[]})).unwrap();
    install_sources(&mut h.app, "https://cad.example.com", sources);
    assert!(h.app.parts_library.entries.is_empty());
    assert!(h.app.parts_library.selected.is_none());
    assert!(h.app.parts_library.provider.active.is_none());
}

#[test]
fn account_settings_open_through_the_interactive_command_route() {
    let mut h = crate::scenario::Harness::new();
    h.app.session.read_only = true;
    h.app.run("teams.accounts", json!({})).unwrap();
    assert!(!h.app.parts_library.accounts_open, "explicit execution does not open a dialog");
    h.app.start("teams.accounts");
    assert!(h.app.parts_library.accounts_open);
}

#[test]
fn hostile_attention_counts_do_not_overflow_the_library_button() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    h.app.parts_library.attention_counts.insert(("https://cad.example.com".into(), AccountId("reviewer".into())), usize::MAX);
    h.app.parts_library.attention_counts.insert(("https://other.example.com".into(), AccountId("reviewer".into())), 1);
    for frame in 0..4 {
        h.ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0))),
                    time: Some(frame as f64),
                    ..Default::default()
                },
                |ui| {
                    h.app.logic(ui.ctx());
                    h.app.ui(ui);
                },
            )
            .drop_without_applying_deltas();
    }
    assert!(crate::scenario::rect_of("library:toggle").is_some());
}

#[test]
fn a_preview_only_binding_refuses_copy_and_export_before_opening_a_picker() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    let source = h.app.parts_library.provider.source().unwrap().clone();
    let mut item = h.app.parts_library.provider.listing.as_ref().unwrap().entries.iter().find(|item| item.kind == "file").unwrap().clone();
    item.can.download = false;
    item.can.edit = false;
    h.app.session.path = None;
    bind_document(&mut h.app, source, item);
    assert!(preview_only(&h.app));
    let path = h.dir.join("copy.solidcraft");
    assert!(h.app.run("file.save_as", json!({"path":path})).is_err());
    assert!(h.app.run("file.export_stl", json!({"path":h.dir.join("copy.stl")})).is_err());
    h.app.start("file.save_as");
    assert!(!h.app.file_picker_busy());
    assert!(!path.exists());
    assert!(!crate::toolbar::FileAction::SaveAs.enabled(&h.app));
    assert!(!crate::toolbar::FileAction::ExportMesh("stl").enabled(&h.app));
    let rows = crate::toolbar::file_rows(&h.app);
    let save = rows.iter().find(|row| row.id == "save_as").unwrap();
    assert!(!save.enabled);
    assert!(save.tip.is_some());
}

#[test]
fn creating_a_folder_pins_the_request_to_the_current_account_and_location() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    let location = h.app.parts_library.provider.listing.as_ref().unwrap().location.id.clone();
    h.app.parts_library.provider.listing.as_mut().unwrap().can.create_folder = true;
    let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = requests.clone();
    h.app.services.team_http = Some(Box::new(move |request, done| {
        captured.borrow_mut().push(request);
        let _ = done.send(Ok(json!({})));
    }));
    h.app.run("library.create_folder", json!({"name":"Mounts"})).unwrap();
    let request = requests.borrow().first().unwrap().clone();
    assert_eq!(request.method, "PUT");
    assert_eq!(request.account.0, "reviewer");
    let folder = location.0.strip_prefix("path:").unwrap();
    assert_eq!(request.endpoint, format!("/folder/{}/Mounts", provider::path(folder)));
    attention(&mut h.app, &h.ctx);
    assert!(h.app.parts_library.folder_job.is_none());
    assert!(h.app.parts_library.provider.loading);
}

#[test]
fn sign_out_cancels_pending_opens_and_preserves_the_dirty_document_and_its_binding() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    let source = h.app.parts_library.provider.source().unwrap().clone();
    let item = h.app.parts_library.provider.listing.as_ref().unwrap().entries.iter().find(|item| item.kind == "file").unwrap().clone();
    let cache = h.dir.join("remote-cache.solidcraft").to_string_lossy().into_owned();
    h.app.session.path = Some(cache.clone());
    h.app.session.mark_unsaved();
    bind_document(&mut h.app, source.clone(), item.clone());
    let binding = h.app.parts_library.bindings.get(&h.app.session.uid).unwrap().clone();
    h.app.services.remote_binding = Some(Box::new(move |path| (path == binding.engine_path).then(|| binding.clone())));
    let writes = std::rc::Rc::new(std::cell::Cell::new(0));
    let calls = writes.clone();
    h.app.services.persist_remote = Some(Box::new(move |_, _| {
        calls.set(calls.get() + 1);
        std::sync::mpsc::channel().1
    }));
    h.app.parts_library.provider.queue(Intent::Open { item, target_document: h.app.session.uid });
    let ticket = h.app.parts_library.provider.drain().remove(0).ticket;
    h.app.run("teams.sign_out", json!({"source":source.id.0})).unwrap();
    assert!(!h.app.parts_library.provider.is_current(&ticket));
    assert!(h.app.parts_library.entries.is_empty());
    assert!(h.app.session.is_dirty());
    assert_eq!(h.app.parts_library.bindings.get(&h.app.session.uid).unwrap().account.0, "reviewer");
    assert!(!can_open_bound(&h.app, &cache));
    assert!(h.app.run("file.open", json!({"path":cache})).is_err());
    assert!(h.app.run("file.save", json!({})).is_err());
    assert_eq!(writes.get(), 0);
    assert!(h.app.session.is_dirty());
}

#[test]
fn signing_in_again_refreshes_the_retained_source_without_opening_the_library() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    h.app.preferences.library_open = false;
    sign_out_origin(&mut h.app, "https://cad.example.com");
    h.app.parts_library.error = Some("expired session".into());
    let sources = serde_json::from_value(
        json!({"account":{"id":"reviewer","name":null},"unread":0,"sources":[{"location":"path:teams/example","kind":"team","name":"Example Team"}]}),
    )
    .unwrap();
    install_sources(&mut h.app, "https://cad.example.com", sources);
    assert!(!h.app.preferences.library_open);
    assert!(h.app.parts_library.error.is_none());
    assert!(h.app.parts_library.provider.loading);
    assert_eq!(h.app.parts_library.provider.source().unwrap().connection, Connection::Connected);
}

#[test]
fn explicit_remote_saves_use_the_host_and_keep_failed_writes_dirty() {
    for through_control in [false, true] {
        let mut h = crate::scenario::Harness::new();
        fixture(&mut h.app, &h.ctx);
        let source = h.app.parts_library.provider.source().unwrap().clone();
        let item = h.app.parts_library.provider.listing.as_ref().unwrap().entries.iter().find(|item| item.kind == "file").unwrap().clone();
        let cache = h.dir.join("explicit-remote.solidcraft");
        h.app.session.path = Some(cache.to_string_lossy().into_owned());
        h.app.session.mark_unsaved();
        bind_document(&mut h.app, source, item);
        let writes = std::rc::Rc::new(std::cell::Cell::new(0));
        let calls = writes.clone();
        h.app.services.persist_remote = Some(Box::new(move |_, bytes| {
            assert!(!bytes.is_empty());
            calls.set(calls.get() + 1);
            let (done, answer) = std::sync::mpsc::channel();
            done.send(Err("fixture server refused the write".into())).unwrap();
            answer
        }));
        let response = if through_control {
            let (request, response) =
                crate::control::ControlRequest::new("engine.execute", json!({"command":"file.save","params":{"preview":false}}));
            assert!(crate::control::host_save(&mut h.app, &request));
            assert!(matches!(response.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
            Some(response)
        } else {
            let result = h.app.run("file.save", json!({"preview":false})).unwrap();
            assert_eq!(result["saving"], true);
            None
        };
        assert_eq!(writes.get(), 1);
        assert!(!cache.exists(), "the cache is not a substitute for a server acknowledgement");
        crate::save_job::tick(&mut h.app, false);
        assert!(h.app.session.is_dirty());
        assert!(!cache.exists());
        if let Some(response) = response {
            assert_eq!(response.try_recv().unwrap()["ok"], false);
        }
    }
}

#[test]
fn dismissing_accounts_cancels_sign_in_before_its_browser_url_arrives() {
    let mut h = crate::scenario::Harness::new();
    fixture(&mut h.app, &h.ctx);
    h.app.parts_library.accounts_open = true;
    h.app.parts_library.authorization_url = None;
    h.frames(3);
    h.step(&json!({"key":"Escape"})).unwrap();
    h.frames(2);
    assert!(!h.app.parts_library.accounts_open);
    assert!(h.app.parts_library.account_actions.iter().any(|action| matches!(action, AccountAction::Cancel)));
}
