//! Portable identity and cached geometry of provider-managed linked components.
use super::*;
#[test]
fn provider_insert_keeps_identity_and_geometry_without_a_device_path() {
    let mut source = Session::default();
    source.execute("solid.box", &json!({"length":10,"width":20,"height":5})).unwrap();
    let document = source.doc.to_json_checked().unwrap();
    let reference =
        json!({"backend":"solidcraft-server","source":"https://cad.example.org","item":"teams/example/fixture/Bracket.sc","revision":"\"etag-one\""});
    let mut target = Session::default();
    let inserted = target
        .execute("component.insert_design", &json!({"document":document,"reference":reference,"translate":[30,0,0],"structure":false}))
        .unwrap();
    let component = inserted["component"].as_u64().unwrap();
    let link = target.doc.links.get(&component).unwrap();
    assert!(link.path.is_empty());
    assert_eq!(serde_json::to_value(link.reference.as_ref().unwrap()).unwrap(), reference);
    let listed = target.execute("component.links", &json!({})).unwrap();
    assert_eq!(listed["links"][0]["reference"], reference);
    let mut design = std::borrow::Cow::Borrowed(target.doc.as_ref());
    leave_out_linked_bodies(&mut design, &target.doc, None);
    let encoded = design.to_json_checked().unwrap();
    assert!(!encoded.contains("team-files"));
    let decoded = Document::from_json(&encoded).unwrap();
    assert!(decoded.links.get(&component).unwrap().path.is_empty());
    let mut opened = Session::new(decoded);
    let world = opened.world_state().unwrap();
    assert_eq!(world.bodies.len(), 1);
    let bounds = world.bodies[0].mesh_bounds();
    let size = bounds.max - bounds.min;
    assert!((size.x - 10.0).abs() < 1e-6 && (size.y - 20.0).abs() < 1e-6 && (size.z - 5.0).abs() < 1e-6);
    let failure = opened.execute("component.update_links", &json!({"component":component})).unwrap_err().to_string();
    assert!(!failure.contains("document.provider_source"), "headless source errors need embedded English");
    assert_eq!(opened.world_state().unwrap().bodies.len(), 1, "a provider resolver is required; failure keeps geometry");
    opened.execute("component.break_link", &json!({"component":component})).unwrap();
    assert!(!opened.doc.links.contains_key(&component));
    assert_eq!(opened.world_state().unwrap().bodies.len(), 1);
}
#[test]
fn invalid_provider_references_never_read_a_cache_path_or_change_the_design() {
    let mut session = Session::default();
    let before = session.doc.to_json_checked().unwrap();
    for reference in [
        json!({"backend":"solidcraft-server","source":"https://cad.example.org","item":"part.sc","credential":"not-allowed"}),
        json!({"backend":"bad backend","source":"source","item":"part.sc"}),
        json!({"backend":"git","source":"source","item":"x".repeat(4097)}),
    ] {
        assert!(session.execute("component.insert_design", &json!({"document":"{}","reference":reference})).is_err());
        assert_eq!(session.doc.to_json_checked().unwrap(), before);
    }
    assert!(
        session
            .execute(
                "component.insert_design",
                &json!({"path":"/a/device/cache/part.sc","reference":{"backend":"git","source":"repo","item":"part.sc"}})
            )
            .is_err()
    );
    assert_eq!(session.doc.to_json_checked().unwrap(), before);
}

#[test]
fn provider_insert_retains_binary_canvas_assets_through_the_saved_design_input() {
    let mut source = Session::default();
    source.execute("solid.box", &json!({"length":3,"width":4,"height":5})).unwrap();
    let mut picture = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut picture, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&[80, 120, 160, 255]).unwrap();
    }
    let id = source.doc_mut().allocate_id().unwrap();
    source.doc_mut().canvases.push(solidcraft_doc::canvas::Canvas {
        id,
        name: "Reference image".into(),
        format: "png".into(),
        data: picture.clone().into(),
        pixels: [1, 1],
        plane: solidcraft_doc::PlaneRef::Origin { name: "XY".into() },
        center: cad_values::Vec2::ZERO,
        width: 10.0,
        angle: 0.0,
        opacity: 0.5,
        flip: false,
        visible: true,
        locked: false,
        component: 0,
        anchor: None,
    });
    let bytes = solidcraft_io::write_design_container(&source.doc).unwrap();
    let mut target = Session::default();
    target.execute("component.insert_design",&json!({"design_data":solidcraft_doc::canvas::base64_encode(&bytes),"reference":{"backend":"solidcraft-server","source":"https://cad.example.org","item":"Part.solidcraft"}})).unwrap();
    assert_eq!(target.doc.canvases.len(), 1);
    assert_eq!(target.doc.canvases[0].data.as_bytes(), picture);
    assert!(target.doc.links.values().all(|link| link.path.is_empty() && link.reference.is_some()));
    let saved = solidcraft_io::write_design_container(&target.doc).unwrap();
    let opened = solidcraft_io::read_design(&saved).unwrap();
    assert_eq!(opened.canvases[0].data.as_bytes(), picture);
    let before = target.doc.to_json_checked().unwrap();
    for value in [json!({"design_data":"not base64!"}), json!({"design_data":"","document":"{}"})] {
        assert!(target.execute("component.insert_design", &value).is_err());
        assert_eq!(target.doc.to_json_checked().unwrap(), before);
    }
}
