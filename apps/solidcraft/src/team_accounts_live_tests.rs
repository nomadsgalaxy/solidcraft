//! Explicit loopback acceptance test. The server and credentials are supplied by the runner.
use super::*;
use serde_json::{Value, json};
use solidcraft_ui_egui::scenario::Harness;

fn pump(h: &mut Harness, bridge: &mut Bridge, ready: impl Fn(&mut SolveApp) -> bool) {
    for _ in 0..600 {
        bridge.tick(&mut h.app, &h.ctx);
        h.frame();
        if ready(&mut h.app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("loopback Hub timed out: {}", h.app.run("hub.inspect", json!({})).unwrap());
}
fn inspect(app: &mut SolveApp) -> Value {
    app.run("hub.inspect", json!({})).unwrap()
}

#[test]
#[ignore = "requires a disposable loopback serve instance and SOLIDCRAFT_HUB_TEST_* settings"]
fn loopback_hub_browses_inserts_opens_and_captures_real_server_data() {
    solidcraft_ui_egui::i18n::install();
    let _language = solidcraft_ui_text::scope("en");
    let origin = std::env::var("SOLIDCRAFT_HUB_TEST_ORIGIN").unwrap();
    assert!(origin.starts_with("http://127.0.0.1:"));
    let token = std::env::var("SOLIDCRAFT_HUB_TEST_TOKEN").unwrap();
    let user = std::env::var("SOLIDCRAFT_HUB_TEST_USER").unwrap_or_else(|_| "owner".into());
    let folder = std::env::var("SOLIDCRAFT_HUB_TEST_FOLDER").unwrap();
    let item = format!("{folder}/Bracket.solidcraft");
    let mut design = solidcraft_engine::Session::default();
    design.execute("solid.box", &json!({"length":10,"width":20,"height":5})).unwrap();
    let bytes = solidcraft_engine::io::write_design_container(&design.doc).unwrap();
    let response = agent()
        .put(format!("{origin}/api/v1/files/{}", provider::path(&item)))
        .header("Authorization", format!("Bearer {token}"))
        .send(bytes)
        .unwrap();
    assert!(response.status().is_success(), "seed design: {}", response.status());
    let account = Account { origin: origin.clone(), user, device: "loopback-test".into() };
    let mut bridge = Bridge::default();
    bridge.vault.lock().unwrap().credentials.insert(
        origin.clone(),
        Credential {
            account: account.clone(),
            access: token,
            refresh: String::new(),
            expires: std::time::SystemTime::now() + Duration::from_secs(600),
        },
    );
    let mut h = Harness::new();
    h.app.home.open = false;
    bridge.tick(&mut h.app, &h.ctx);
    load_sources(&bridge.vault, &account, Arc::new(AtomicBool::new(false)), &bridge.sender).unwrap();
    pump(&mut h, &mut bridge, |app| !app.teams.provider.sources.is_empty());
    h.app.run("hub.action", json!({"action":"toggle","visible":true})).unwrap();
    pump(&mut h, &mut bridge, |app| app.teams.provider.active.is_some());
    let catalog = inspect(&mut h.app);
    let hub = catalog["active"].as_str().unwrap().to_owned();
    let project_key = folder.clone();
    assert!(catalog["hubs"][0]["items"].as_array().unwrap().iter().any(|node| node["id"] == project_key));
    h.app.run("hub.action", json!({"action":"browse","hub":hub,"node":project_key})).unwrap();
    pump(&mut h, &mut bridge, |app| app.teams.provider.listing.as_ref().is_some_and(|page| page.entries.iter().any(|entry| entry.locator == item)));
    let catalog = inspect(&mut h.app);
    assert!(catalog["hubs"][0]["items"].as_array().unwrap().iter().any(|node| node["id"] == item && node["can"]["insert"] == true));
    h.app.run("hub.action", json!({"action":"search","hub":hub,"query":"Bracket"})).unwrap();
    pump(&mut h, &mut bridge, |app| inspect(app)["loading"] == false);
    assert!(inspect(&mut h.app)["hubs"][0]["items"].as_array().unwrap().iter().any(|node| node["id"] == item));
    h.app.run("hub.action", json!({"action":"browse","hub":hub,"node":project_key})).unwrap();
    pump(&mut h, &mut bridge, |app| {
        app.teams.provider.location.as_ref().is_some_and(|location| location.0 == format!("path:{folder}")) && !app.teams.provider.loading
    });
    assert!(h.app.teams.bindings.is_empty());
    h.app.run("hub.action", json!({"action":"insert","hub":hub,"node":item})).unwrap();
    pump(&mut h, &mut bridge, |app| !app.session.doc.links.is_empty());
    let link = h.app.session.doc.links.values().next().unwrap();
    assert!(link.path.is_empty());
    assert_eq!(link.reference.as_ref().unwrap().item, item);
    assert!(h.app.teams.bindings.is_empty(), "insertion must not bind the assembly to the source file");
    assert_eq!(h.app.session.world_state().unwrap().bodies.len(), 1);
    let assembly = h.dir.join("Assembly.solidcraft");
    std::fs::write(&assembly, solidcraft_engine::io::write_design_container(&h.app.session.doc).unwrap()).unwrap();
    h.app.session.mark_saved();
    // Open uses the existing asynchronous file loader and adopts that tab's server binding.
    h.app.run("hub.action", json!({"action":"open","hub":hub,"node":item})).unwrap();
    pump(&mut h, &mut bridge, |app| app.teams.bindings.get(&app.session.uid).is_some_and(|binding| binding.item.locator == item));
    assert_eq!(h.app.teams.bindings[&h.app.session.uid].origin, origin);
    assert_eq!(h.app.session.world_state().unwrap().bodies.len(), 1);
    let etag = h.app.teams.bindings[&h.app.session.uid].item.etag.clone();
    h.app.run("solid.box", json!({"length":3,"width":4,"height":5})).unwrap();
    assert!(h.app.session.is_dirty());
    h.app.run("file.save", json!({})).unwrap();
    pump(&mut h, &mut bridge, |app| !app.session.is_dirty());
    assert_ne!(h.app.teams.bindings[&h.app.session.uid].item.etag, etag);
    // An external write makes this tab's ETag stale; a failed conditional save stays dirty.
    let bytes = solidcraft_engine::io::write_design_container(&design.doc).unwrap();
    let response = agent()
        .put(format!("{origin}/api/v1/files/{}", provider::path(&item)))
        .header("Authorization", format!("Bearer {}", bridge.vault.lock().unwrap().credentials[&origin].access))
        .send(bytes)
        .unwrap();
    assert!(response.status().is_success());
    h.app.run("solid.box", json!({"length":2,"width":2,"height":2})).unwrap();
    h.app.run("file.save", json!({})).unwrap();
    pump(&mut h, &mut bridge, |app| app.teams.save_failed.contains(&app.session.uid));
    assert!(h.app.session.is_dirty());
    let text = "r".repeat(4000);
    h.app.run("teams.review", json!({"action":"add","text":text})).unwrap();
    let vault = bridge.vault.clone();
    let comments = format!("/comments/{}", provider::path(&item));
    let account_id = provider::AccountId(account.user.clone());
    pump(&mut h, &mut bridge, |_| {
        get(&vault, &origin, Some(&account_id), "/library?location=recent", 2 << 20)
            .ok()
            .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|value| value["entries"].as_array().is_some_and(|rows| rows.iter().any(|row| row["path"] == item)))
    });
    pump(&mut h, &mut bridge, |_| {
        get(&vault, &origin, Some(&account_id), &comments, 2 << 20)
            .ok()
            .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|value| value.as_array().is_some_and(|rows| rows.iter().any(|row| row["text"] == text)))
    });
    // Review loads the server thread and assigns the UI id used by Reply.
    h.app.run("view.review", json!({"visible":true})).unwrap();
    pump(&mut h, &mut bridge, |app| app.run("teams.review", json!({"action":"reply","markup":1,"text":text})).is_ok());
    pump(&mut h, &mut bridge, |_| {
        get(&vault, &origin, Some(&account_id), &comments, 2 << 20)
            .ok()
            .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|value| value.as_array().is_some_and(|rows| rows.iter().any(|row| !row["parent"].is_null() && row["text"] == text)))
    });
    h.app.run("view.review", json!({"visible":false})).unwrap();
    // Captures draw the same production panel and catalog that came from the live adapter.
    let directory = std::path::PathBuf::from(std::env::var("SOLIDCRAFT_HUB_CAPTURE_DIR").unwrap());
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("live-catalog.json"), serde_json::to_vec_pretty(&inspect(&mut h.app)).unwrap()).unwrap();
    let ctx = egui::Context::default();
    solidcraft_ui_egui::fonts::setup_bundled_fonts(&ctx);
    let mut textures = HashMap::new();
    let mut time = 0.0;
    for dark in [false, true] {
        h.app.preferences.theme = if dark { "dark" } else { "light" }.into();
        h.app.ui.dark = dark;
        ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        for (device, width, height) in [("desktop", 1280.0, 720.0), ("phone", 390.0, 844.0)] {
            h.call("ui.prefs", json!({"layout":if device=="phone" {"compact"}else{"desktop"}}));
            h.app.run("view.browser", json!({"visible":false})).unwrap();
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            for frame in 0..24 {
                time += 1.0 / 60.0;
                let out = ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), time: Some(time), ..Default::default() }, |ui| {
                    bridge.tick(&mut h.app, ui.ctx());
                    h.app.logic(ui.ctx());
                    h.app.ui(ui);
                });
                solidcraft_ui_egui::ui_kit::test_textures_update(&mut textures, &out.textures_delta);
                if frame == 23 {
                    solidcraft_ui_egui::ui_kit::test_raster(&ctx, out.shapes, out.pixels_per_point, bounds, &textures)
                        .save(directory.join(format!("live-hub-{device}-{}.png", if dark { "dark" } else { "light" })))
                        .unwrap();
                }
            }
        }
    }
    h.app.run("hub.action", json!({"action":"create_folder","hub":hub,"parent":project_key,"name":"Disposable"})).unwrap();
    let temporary = format!("{folder}/Disposable");
    pump(&mut h, &mut bridge, |app| {
        app.teams.provider.listing.as_ref().is_some_and(|page| page.entries.iter().any(|entry| entry.locator == temporary))
    });
    h.app.run("hub.action", json!({"action":"delete","hub":hub,"node":temporary})).unwrap();
    pump(&mut h, &mut bridge, |app| {
        app.teams.provider.listing.as_ref().is_some_and(|page| !page.entries.iter().any(|entry| entry.locator == temporary))
    });
    h.app.run("hub.action", json!({"action":"rename","hub":hub,"node":item,"name":"Bracket-renamed.solidcraft"})).unwrap();
    let renamed = format!("{folder}/Bracket-renamed.solidcraft");
    pump(&mut h, &mut bridge, |app| {
        app.teams.provider.listing.as_ref().is_some_and(|page| page.entries.iter().any(|entry| entry.locator == renamed))
    });
    assert_eq!(h.app.teams.bindings[&h.app.session.uid].item.locator, item, "renaming a path never silently rebinds an open tab");
}
