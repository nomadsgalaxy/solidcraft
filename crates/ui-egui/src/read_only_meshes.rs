//! Display meshes from a server preview have no source design or editable history.
use crate::SolveApp;
use cad_values::Vec3;
use solidcraft_engine::doc::{Document, FeatureKind, MeshData};

/// Refuse malformed or oversized display data before it reaches the viewport or a mesh import.
pub fn validate(meshes: &[MeshData]) -> Result<(), String> {
    let mut vertices = 0usize;
    let mut triangles = 0usize;
    if meshes.len() > 4096 {
        return Err(crate::tr!("teams.invalid_preview").into());
    }
    for mesh in meshes {
        let (v, t) = solidcraft_engine::io::validate_mesh(mesh).map_err(|_| crate::tr!("teams.invalid_preview").to_owned())?;
        vertices = vertices.saturating_add(v);
        triangles = triangles.saturating_add(t);
        if vertices > 1_000_000
            || triangles > 1_000_000
            || mesh.positions.iter().any(|n| n.abs() > 1e7)
            || mesh.color.is_some_and(|c| c.iter().any(|n| !n.is_finite() || !(0.0..=1.0).contains(n)))
        {
            return Err(crate::tr!("teams.invalid_preview").into());
        }
    }
    Ok(())
}

impl SolveApp {
    /// Only meshes enter this fresh, read-only session. This never opens a design container.
    pub fn show_display_meshes(&mut self, mut meshes: Vec<MeshData>) -> Result<(), String> {
        validate(&meshes)?;
        for mesh in &mut meshes {
            mesh.corner_normals = Default::default();
            mesh.fan_diagonals = Default::default();
        }
        let mut doc = Document::default();
        doc.add_feature(FeatureKind::MeshImport { file: String::new(), meshes }, None).map_err(|e| e.to_string())?;
        self.session = solidcraft_engine::Session::new(doc);
        self.session.read_only = true;
        self.session.mark_saved();
        self.home.open = false;
        self.fitted = false;
        Ok(())
    }

    /// An authenticated library preview opens beside the current design, keeping its dirty buffer.
    pub fn open_display_meshes(&mut self, mut meshes: Vec<MeshData>, name: &str) -> Result<(), String> {
        validate(&meshes)?;
        for mesh in &mut meshes {
            mesh.corner_normals = Default::default();
            mesh.fan_diagonals = Default::default();
        }
        let mut doc = Document { name: name.to_owned(), ..Default::default() };
        doc.add_feature(FeatureKind::MeshImport { file: String::new(), meshes }, None).map_err(|e| e.to_string())?;
        let mut session = solidcraft_engine::Session::new(doc);
        session.read_only = true;
        session.mark_saved();
        if !crate::documents::adopt_in_new_tab(self, session) {
            return Err(crate::tr!("library.unavailable").into());
        }
        self.home.open = false;
        self.fitted = false;
        Ok(())
    }

    /// Pick display triangles for a comment pin; this cannot select or change a design entity.
    pub fn display_pin(&self, ui: &egui::Ui) -> Option<[f64; 3]> {
        let rect = self.viewport.rect?;
        if !ui.input(|i| i.pointer.primary_clicked()) {
            return None;
        }
        let pos = ui.input(|i| i.pointer.interact_pos())?;
        if !rect.contains(pos) {
            return None;
        }
        let projection = crate::viewport::projection(self, rect);
        for hit in crate::viewport::pick_3d(self, &projection, pos) {
            use crate::viewport::Hit;
            let point = match hit {
                Hit::Face { point, .. } | Hit::Vertex { point, .. } | Hit::Edge { point, .. } => point,
                _ => continue,
            };
            if point.is_finite() {
                return Some([point.x, point.y, point.z]);
            }
        }
        None
    }
    /// Bring a comment pin into view through the existing fit and camera state.
    pub fn focus_display_pin(&mut self, point: [f64; 3]) {
        if point.iter().any(|n| !n.is_finite() || n.abs() > 1e7) {
            return;
        }
        self.fit_view();
        self.fitted = true;
        self.cam.target = Vec3::new(point[0], point[1], point[2]);
    }
    /// Paint pins with the same camera projection as the shared viewport.
    pub fn display_pin_marker(&self, ui: &egui::Ui, point: [f64; 3]) {
        let Some(rect) = self.viewport.rect else { return };
        let Some(pos) = crate::viewport::projection(self, rect).to_screen(Vec3::new(point[0], point[1], point[2])) else { return };
        if rect.contains(pos) {
            let t = solidcraft_theme::Tokens::get();
            ui.painter().circle_filled(pos, t.space_6, t.form_primary);
            ui.painter().circle_stroke(pos, t.space_6, egui::Stroke::new(t.space_2, t.form_ink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mesh() -> MeshData {
        MeshData {
            name: "Triangle".into(),
            positions: vec![0., 0., 0., 10., 0., 0., 0., 10., 0.].into(),
            triangles: vec![0, 1, 2].into(),
            corner_normals: Default::default(),
            fan_diagonals: Default::default(),
            color: None,
        }
    }
    #[test]
    fn display_meshes_create_a_clean_read_only_session_without_a_source_file() {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), crate::Services::default());
        app.show_display_meshes(vec![mesh()]).unwrap();
        assert!(app.session.read_only);
        assert!(app.session.path.is_none());
        assert!(!app.session.is_dirty());
        assert!(!app.home.open);
    }
    #[test]
    fn hostile_preview_data_is_refused_before_the_renderer() {
        let mut bad = mesh();
        bad.triangles = vec![0, 1, u32::MAX].into();
        assert!(validate(&[bad]).is_err());
        let mut bad = mesh();
        bad.positions = vec![f64::NAN, 0., 0.].into();
        assert!(validate(&[bad]).is_err());
        let mut bad = mesh();
        bad.positions = vec![0., 0.].into();
        assert!(validate(&[bad]).is_err());
        assert!(validate(&[mesh()]).is_ok());
    }
}

#[cfg(test)]
mod library_preview_tests {
    #[test]
    fn a_library_preview_preserves_the_current_dirty_design() {
        let mut app = crate::test_support::sample_app();
        let previous = app.session.uid;
        app.session.mark_unsaved();
        assert!(app.session.is_dirty());
        app.open_display_meshes(Vec::new(), "Preview").unwrap();
        assert_ne!(app.session.uid, previous);
        assert!(app.session.read_only && app.session.path.is_none());
        let kept = app.docs.background().find(|s| s.uid == previous).unwrap();
        assert!(kept.is_dirty());
    }
}
