//! What changed between two versions of a design, in 3D: the Hub's "Compare versions" viewer.
//!
//! Works on the preview meshes stored inside each version's design file, so nothing is rebuilt.
//! Bodies are matched by name, then leftovers by a similarity score (volume, area, centroid, box).
//! For a matched pair every triangle of each side is measured against the other side's surface
//! (a [`TriangleTree`]): within the tolerance it is unchanged, beyond it changed. Triangles that
//! straddle the two are split into four, down to about twice the tolerance, so a thin change such
//! as a chamfer along one edge is highlighted tightly instead of painting a whole flat face. No
//! Booleans: two versions of one part share almost every surface, the case Booleans handle worst.
//! See docs/design/hub-sources.md, "Comparing versions in 3D".

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use cad_values::Vec3;
use serde::{Deserialize, Serialize};
use solidcraft_doc::MeshData;
use solidcraft_geom::compare::TriangleTree;
use solidcraft_geom::prelude::*;
use solidcraft_geom::{Aabb3, Mesh};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Unchanged,
    Added,
    Removed,
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    A,
    B,
}

/// One coloured piece of one body on one side: all its triangles share `change`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Piece {
    pub side: Side,
    pub body: String,
    pub change: Change,
    pub mesh: MeshData,
}

/// One row of the summary under the views.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BodyChange {
    /// The body's name; `"old → new"` for a body matched across a rename.
    pub body: String,
    pub change: Change,
    pub volume_a: Option<f64>,
    pub volume_b: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VersionCompare {
    pub pieces: Vec<Piece>,
    /// Changed ones first (Added, Removed, Changed), then Unchanged; by name within.
    pub bodies: Vec<BodyChange>,
    /// The tolerance actually used (mm).
    pub tolerance: f64,
    /// A cap was hit: the result is coarser (no subdivision) or bodies were left out.
    pub limited: bool,
}

/// Input triangles per side, at most; bodies past it are left out.
const MAX_INPUT: usize = 2_000_000;
/// Above this many input triangles on a side, its triangles are classified whole.
const MAX_SUBDIVIDE_INPUT: usize = 1_000_000;
/// Output triangles per side, at most: subdivision stops when they run out.
const MAX_OUTPUT: usize = 2_000_000;
/// Times a triangle is split into four, at most.
const MAX_DEPTH: u8 = 8;
/// Unmatched A × unmatched B pairs scored for similarity, at most.
const MAX_PAIRS: usize = 1_000_000;
/// The similarity a renamed pair needs to count as the same body.
const SIMILAR: f64 = 0.5;

type Tri = [Vec3; 3];

/// Watches a comparison under way: asked often whether to stop, and told how far it got (0 to 1).
pub struct Watch<'a> {
    pub stop: &'a dyn Fn() -> bool,
    pub progress: &'a dyn Fn(f32),
}

impl Watch<'_> {
    /// Never stops, reports nowhere.
    pub fn none() -> Watch<'static> {
        Watch { stop: &|| false, progress: &|_| {} }
    }
}

/// Why two versions gave no comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompareError {
    /// That version was saved without a preview to compare.
    NoPreview(Side),
    /// Its watcher asked it to stop (cancelled, or out of time).
    Stopped,
    /// The meshes can't be compared.
    Invalid(String),
}

impl std::fmt::Display for CompareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompareError::NoPreview(Side::A) => f.write_str("version A has no stored preview to compare"),
            CompareError::NoPreview(Side::B) => f.write_str("version B has no stored preview to compare"),
            CompareError::Stopped => f.write_str("the comparison was stopped"),
            CompareError::Invalid(e) => f.write_str(e),
        }
    }
}

/// Triangles classified between two questions to the watcher.
const ASK_EVERY: usize = 4096;

struct Body {
    name: String,
    tris: Vec<Tri>,
    volume: f64,
    area: f64,
    centroid: Vec3,
    bbox: Aabb3,
}

impl Body {
    fn new(name: String, tris: Vec<Tri>) -> Body {
        let mut bbox = Aabb3::EMPTY;
        tris.iter().flatten().for_each(|p| bbox.add(*p));
        let o = bbox.center();
        let (mut volume, mut area, mut weighted) = (0.0, 0.0, Vec3::ZERO);
        for [a, b, c] in &tris {
            volume += (*a - o).dot((*b - o).cross(*c - o)) / 6.0;
            let s = (*b - *a).cross(*c - *a).len() * 0.5;
            area += s;
            weighted += (*a + *b + *c) * (s / 3.0);
        }
        let centroid = if area > 0.0 { weighted / area } else { o };
        Body { name, tris, volume, area, centroid, bbox }
    }
}

/// The bodies of one version, grouped by name; `Err` for malformed meshes.
fn bodies(meshes: &[MeshData], label: &str, limited: &mut bool) -> Result<Vec<Body>, String> {
    let mut groups: BTreeMap<&str, Vec<&MeshData>> = BTreeMap::new();
    for m in meshes {
        groups.entry(m.name.as_str()).or_default().push(m);
    }
    let mut out = Vec::new();
    let mut used = 0usize;
    for (name, parts) in groups {
        let count = parts.iter().fold(0usize, |n, m| n.saturating_add(m.triangles.len() / 3));
        if count == 0 {
            continue;
        }
        if used.saturating_add(count) > MAX_INPUT {
            *limited = true;
            continue;
        }
        used += count;
        let mut tris = Vec::with_capacity(count);
        for m in parts {
            if !m.positions.len().is_multiple_of(3) || !m.triangles.len().is_multiple_of(3) {
                return Err(format!("version {label}: body \"{name}\" has a malformed mesh"));
            }
            let point = |i: u32| -> Result<Vec3, String> {
                let xyz = (i as usize).checked_mul(3).and_then(|k| m.positions.get(k..k.checked_add(3)?));
                match xyz {
                    Some(&[x, y, z]) if x.is_finite() && y.is_finite() && z.is_finite() => Ok(Vec3::new(x, y, z)),
                    Some(&[_, _, _]) => Err(format!("version {label}: body \"{name}\" has a coordinate that is not a number")),
                    _ => Err(format!("version {label}: body \"{name}\" refers to a vertex it doesn't have")),
                }
            };
            for &[i, j, k] in m.triangles.as_chunks::<3>().0 {
                tris.push([point(i)?, point(j)?, point(k)?]);
            }
        }
        out.push(Body::new(name.to_string(), tris));
    }
    Ok(out)
}

fn ratio(x: f64, y: f64) -> f64 {
    let (x, y) = (x.abs(), y.abs());
    let m = x.max(y);
    if m > 0.0 { x.min(y) / m } else { 1.0 }
}

/// How alike two bodies are, 0 to 1, from volume, area, box size and centroid.
fn similarity(a: &Body, b: &Body) -> f64 {
    let (da, db) = (a.bbox.diagonal(), b.bbox.diagonal());
    let size = da.max(db);
    let near = if size > 0.0 { (1.0_f64 - a.centroid.dist(b.centroid) / size).max(0.0) } else { 1.0 };
    let s = ratio(a.volume, b.volume) * ratio(a.area, b.area) * ratio(da, db) * near;
    if s.is_finite() { s } else { 0.0 }
}

fn longest_edge(t: &Tri) -> f64 {
    t[0].dist(t[1]).max(t[1].dist(t[2])).max(t[2].dist(t[0]))
}

/// Sorts one side's triangles into unchanged and changed by their distance to `other`.
struct Classifier<'a> {
    other: &'a TriangleTree,
    tol: f64,
    subdivide: bool,
    /// Output triangles this side may still add by splitting.
    budget: &'a mut usize,
    limited: &'a mut bool,
    stop: &'a dyn Fn() -> bool,
    /// The watcher asked it to stop; what's classified so far is incomplete.
    stopped: bool,
}

impl Classifier<'_> {
    fn far(&self, p: Vec3) -> bool {
        !matches!(self.other.nearest(p), Some((d, _)) if d <= self.tol)
    }

    fn run(&mut self, tris: &[Tri], same: &mut Vec<Tri>, changed: &mut Vec<Tri>) {
        let mut stack: Vec<(Tri, u8)> = Vec::new();
        let mut steps = 0usize;
        for t in tris {
            stack.push((*t, 0));
            while let Some((t, depth)) = stack.pop() {
                steps += 1;
                if steps.is_multiple_of(ASK_EVERY) && (self.stop)() {
                    self.stopped = true;
                    return;
                }
                let [a, b, c] = t;
                let (ab, bc, ca) = ((a + b) * 0.5, (b + c) * 0.5, (c + a) * 0.5);
                let far = [a, b, c, ab, bc, ca, (a + b + c) / 3.0].map(|p| self.far(p));
                let n = far.iter().filter(|f| **f).count();
                if n == 0 {
                    same.push(t);
                    continue;
                }
                if n == far.len() {
                    changed.push(t);
                    continue;
                }
                if self.subdivide && depth < MAX_DEPTH && longest_edge(&t) > 2.0 * self.tol {
                    if *self.budget >= 3 {
                        *self.budget -= 3;
                        let d = depth + 1;
                        stack.extend([([a, ab, ca], d), ([ab, b, bc], d), ([ca, bc, c], d), ([ab, bc, ca], d)]);
                        continue;
                    }
                    *self.limited = true;
                }
                // Too small (or no budget) to split: the centre decides.
                if far[6] { changed.push(t) } else { same.push(t) }
            }
        }
    }
}

fn tree(tris: &[Tri]) -> TriangleTree {
    let positions: Vec<Vec3> = tris.iter().flatten().copied().collect();
    let triangles = (0..tris.len())
        .map(|i: usize| u32::try_from(i.saturating_mul(3)).unwrap_or(u32::MAX))
        .map(|k| [k, k.saturating_add(1), k.saturating_add(2)])
        .collect();
    TriangleTree::new(&Mesh { positions, triangles, ..Mesh::default() })
}

/// Exact key of a point: splits are midpoints, so a vertex shared by two triangles has the same bits.
fn key(p: Vec3) -> [u64; 3] {
    // +0.0 for -0.0, so the two zeros are one point.
    [p.x + 0.0, p.y + 0.0, p.z + 0.0].map(f64::to_bits)
}

/// The split points strictly inside edge `p`-`q`, in order from `p`: every split is a midpoint, so
/// they are found by asking for midpoints, halving as long as there is one.
fn edge_points(p: Vec3, q: Vec3, at: &HashSet<[u64; 3]>, depth: u8, out: &mut Vec<Vec3>) {
    let m = (p + q) * 0.5;
    if depth > MAX_DEPTH || !at.contains(&key(m)) {
        return;
    }
    edge_points(p, m, at, depth + 1, out);
    out.push(m);
    edge_points(m, q, at, depth + 1, out);
}

/// `tris` without T-junctions: a triangle with another one's corner on its edge becomes a fan
/// around its centre through those corners. The viewport groups flat triangles into faces, and a
/// T-junction there shows as triangles of the wrong piece across the face.
fn conform(tris: &[Tri], limited: &mut bool) -> Vec<Tri> {
    let at: HashSet<[u64; 3]> = tris.iter().flatten().map(|p| key(*p)).collect();
    let mut out = Vec::with_capacity(tris.len());
    let mut ring = Vec::new();
    for t in tris {
        ring.clear();
        for i in 0..3 {
            let (p, q) = (t[i], t[(i + 1) % 3]);
            ring.push(p);
            edge_points(p, q, &at, 0, &mut ring);
        }
        if ring.len() == 3 {
            out.push(*t);
            continue;
        }
        let centre = (t[0] + t[1] + t[2]) / 3.0;
        out.extend((0..ring.len()).map(|i| [centre, ring[i], ring[(i + 1) % ring.len()]]));
        if out.len() > MAX_OUTPUT {
            *limited = true;
            return tris.to_vec();
        }
    }
    out
}

fn piece(side: Side, body: &str, change: Change, tris: &[Tri]) -> Piece {
    let positions: Vec<f64> = tris.iter().flatten().flat_map(|p| [p.x, p.y, p.z]).collect();
    let triangles: Vec<u32> = (0..tris.len().saturating_mul(3)).map(|i| u32::try_from(i).unwrap_or(u32::MAX)).collect();
    let mesh = MeshData {
        name: body.to_string(),
        positions: Arc::from(positions),
        triangles: Arc::from(triangles),
        corner_normals: Arc::from(Vec::new()),
        fan_diagonals: Arc::from(Vec::new()),
        color: None,
    };
    Piece { side, body: body.to_string(), change, mesh }
}

/// Compares two versions' preview meshes. `tolerance`: None = 0.1% of the combined box diagonal,
/// clamped to [0.001, 1.0] mm.
pub fn compare_versions(a: &[MeshData], b: &[MeshData], tolerance: Option<f64>) -> Result<VersionCompare, String> {
    compare_watched(a, b, tolerance, &Watch::none()).map_err(|e| e.to_string())
}

/// [`compare_versions`], stopping when `watch` asks and telling it how far it got.
pub fn compare_watched(a: &[MeshData], b: &[MeshData], tolerance: Option<f64>, watch: &Watch) -> Result<VersionCompare, CompareError> {
    let mut limited = false;
    let bodies_a = bodies(a, "A", &mut limited).map_err(CompareError::Invalid)?;
    let bodies_b = bodies(b, "B", &mut limited).map_err(CompareError::Invalid)?;

    let tol = match tolerance {
        Some(t) if t.is_finite() && t > 0.0 => t,
        Some(_) => return Err(CompareError::Invalid("the tolerance must be a positive number".into())),
        None => {
            let all = bodies_a.iter().chain(&bodies_b).fold(Aabb3::EMPTY, |acc, x| acc.union(&x.bbox));
            let d = if all.is_empty() { 0.0 } else { all.diagonal() * 0.001 };
            if d.is_finite() { d.clamp(0.001, 1.0) } else { 0.001 }
        }
    };

    // Pairs by equal name (both lists are sorted by name), then leftovers by similarity.
    let mut pairs: Vec<(Body, Body)> = Vec::new();
    let (mut left_a, mut left_b) = (Vec::new(), Vec::new());
    {
        let mut rest_b: BTreeMap<String, Body> = bodies_b.into_iter().map(|x| (x.name.clone(), x)).collect();
        for x in bodies_a {
            match rest_b.remove(&x.name) {
                Some(y) => pairs.push((x, y)),
                None => left_a.push(x),
            }
        }
        left_b.extend(rest_b.into_values());
    }
    if left_a.len().saturating_mul(left_b.len()) > MAX_PAIRS {
        limited = true;
    } else if !left_a.is_empty() && !left_b.is_empty() {
        let mut scored: Vec<(f64, usize, usize)> = Vec::new();
        for (i, x) in left_a.iter().enumerate() {
            if (watch.stop)() {
                return Err(CompareError::Stopped);
            }
            for (j, y) in left_b.iter().enumerate() {
                let s = similarity(x, y);
                if s >= SIMILAR {
                    scored.push((s, i, j));
                }
            }
        }
        scored.sort_by(|p, q| q.0.total_cmp(&p.0).then(p.1.cmp(&q.1)).then(p.2.cmp(&q.2)));
        // Best pairs first; a body already taken is skipped.
        let mut slots_a: Vec<Option<Body>> = left_a.drain(..).map(Some).collect();
        let mut slots_b: Vec<Option<Body>> = left_b.drain(..).map(Some).collect();
        for (_, i, j) in scored {
            if let (Some(sa), Some(sb)) = (slots_a.get_mut(i), slots_b.get_mut(j))
                && sa.is_some()
                && sb.is_some()
                && let (Some(x), Some(y)) = (sa.take(), sb.take())
            {
                pairs.push((x, y));
            }
        }
        left_a = slots_a.into_iter().flatten().collect();
        left_b = slots_b.into_iter().flatten().collect();
    }

    let count = |side: &[Body]| side.iter().map(|x| x.tris.len()).sum::<usize>();
    let input_a = pairs.iter().map(|p| p.0.tris.len()).sum::<usize>() + count(&left_a);
    let input_b = pairs.iter().map(|p| p.1.tris.len()).sum::<usize>() + count(&left_b);
    let (sub_a, sub_b) = (input_a <= MAX_SUBDIVIDE_INPUT, input_b <= MAX_SUBDIVIDE_INPUT);
    if !pairs.is_empty() && !(sub_a && sub_b) {
        limited = true;
    }
    let mut budget_a = MAX_OUTPUT.saturating_sub(input_a);
    let mut budget_b = MAX_OUTPUT.saturating_sub(input_b);

    let mut pieces = Vec::new();
    let mut rows = Vec::new();
    let total = (input_a + input_b).max(1) as f32;
    let mut done = 0usize;
    (watch.progress)(0.0);
    for (x, y) in &pairs {
        if (watch.stop)() {
            return Err(CompareError::Stopped);
        }
        let (tree_a, tree_b) = (tree(&x.tris), tree(&y.tris));
        let (mut same_a, mut changed_a, mut same_b, mut changed_b) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (tris, other, subdivide, budget, same, changed) in [
            (&x.tris, &tree_b, sub_a, &mut budget_a, &mut same_a, &mut changed_a),
            (&y.tris, &tree_a, sub_b, &mut budget_b, &mut same_b, &mut changed_b),
        ] {
            let mut c = Classifier { other, tol, subdivide, budget, limited: &mut limited, stop: watch.stop, stopped: false };
            c.run(tris, same, changed);
            if c.stopped {
                return Err(CompareError::Stopped);
            }
        }
        done += x.tris.len() + y.tris.len();
        (watch.progress)(done as f32 / total);
        for (side, name, change, tris) in [
            (Side::A, &x.name, Change::Unchanged, &same_a),
            (Side::A, &x.name, Change::Changed, &changed_a),
            (Side::B, &y.name, Change::Unchanged, &same_b),
            (Side::B, &y.name, Change::Changed, &changed_b),
        ] {
            if !tris.is_empty() {
                pieces.push(piece(side, name, change, &conform(tris, &mut limited)));
            }
        }
        let change = if changed_a.is_empty() && changed_b.is_empty() { Change::Unchanged } else { Change::Changed };
        let body = if x.name == y.name { y.name.clone() } else { format!("{} → {}", x.name, y.name) };
        rows.push(BodyChange { body, change, volume_a: Some(x.volume), volume_b: Some(y.volume) });
    }
    for x in &left_a {
        pieces.push(piece(Side::A, &x.name, Change::Removed, &x.tris));
        rows.push(BodyChange { body: x.name.clone(), change: Change::Removed, volume_a: Some(x.volume), volume_b: None });
    }
    for y in &left_b {
        pieces.push(piece(Side::B, &y.name, Change::Added, &y.tris));
        rows.push(BodyChange { body: y.name.clone(), change: Change::Added, volume_a: None, volume_b: Some(y.volume) });
    }
    let rank = |c: Change| match c {
        Change::Added => 0,
        Change::Removed => 1,
        Change::Changed => 2,
        Change::Unchanged => 3,
    };
    rows.sort_by(|p, q| rank(p.change).cmp(&rank(q.change)).then_with(|| p.body.cmp(&q.body)));
    Ok(VersionCompare { pieces, bodies: rows, tolerance: tol, limited })
}

/// Both versions' design file bytes → [`compare_versions`] of their stored previews.
pub fn compare_design_bytes(a: &[u8], b: &[u8], tolerance: Option<f64>) -> Result<VersionCompare, String> {
    compare_design_bytes_watched(a, b, tolerance, &Watch::none()).map_err(|e| e.to_string())
}

/// [`compare_design_bytes`] under a [`Watch`].
pub fn compare_design_bytes_watched(a: &[u8], b: &[u8], tolerance: Option<f64>, watch: &Watch) -> Result<VersionCompare, CompareError> {
    let meshes = |bytes: &[u8], side: Side| -> Result<Vec<MeshData>, CompareError> {
        if let Some(p) = crate::io::read_design_preview(bytes) {
            return Ok(p.meshes);
        }
        if (watch.stop)() {
            return Err(CompareError::Stopped);
        }
        evaluated_meshes(bytes).ok_or(CompareError::NoPreview(side))
    };
    let pa = meshes(a, Side::A)?;
    let pb = meshes(b, Side::B)?;
    compare_watched(&pa, &pb, tolerance, watch)
}

/// A design's bodies meshed by evaluating it, for a version saved without a stored preview (a
/// design too big for one, or saved before its meshes were ready). `None` when it can't be read or
/// has no bodies.
/// shortcut: the evaluation itself can't be stopped part way; the compare's time limit is checked
/// before and after it. Upgrade if big designs make compares overrun their limit.
pub fn evaluated_meshes(bytes: &[u8]) -> Option<Vec<MeshData>> {
    let s = crate::Session::new(crate::io::read_design(bytes).ok()?);
    let world = s.world_state().ok()?;
    (!world.bodies.is_empty()).then(|| world.bodies.iter().map(|b| crate::cmd::mesh_data(&s.doc, b, &b.mesh())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_saved_without_a_preview_is_compared_by_evaluating_it() {
        let design = |height: f64| {
            let mut s = crate::Session::default();
            s.execute("solid.box", &serde_json::json!({"length": 10, "width": 20, "height": height})).unwrap();
            crate::io::write_design_container(&s.doc).unwrap()
        };
        let (low, tall) = (design(5.0), design(8.0));
        assert!(crate::io::read_design_preview(&low).is_none(), "no preview stored");
        let same = compare_design_bytes(&low, &low, None).unwrap();
        assert_eq!(same.bodies.len(), 1);
        assert_eq!(same.bodies[0].change, Change::Unchanged);
        let grew = compare_design_bytes(&low, &tall, None).unwrap();
        assert_eq!(grew.bodies[0].change, Change::Changed);
        // Something that isn't a design still says it has nothing to compare.
        assert!(matches!(compare_design_bytes_watched(b"not a design", &low, None, &Watch::none()), Err(CompareError::NoPreview(Side::A))));
    }

    /// A mesh from polygons (corners counter-clockwise seen from outside), fanned, corners unshared.
    fn mesh(name: &str, polys: &[Vec<[f64; 3]>]) -> MeshData {
        let (mut positions, mut triangles) = (Vec::new(), Vec::new());
        for p in polys {
            let base = (positions.len() / 3) as u32;
            p.iter().for_each(|v| positions.extend_from_slice(v));
            for k in 1..p.len() as u32 - 1 {
                triangles.extend([base, base + k, base + k + 1]);
            }
        }
        MeshData {
            name: name.into(),
            positions: positions.into(),
            triangles: triangles.into(),
            corner_normals: Arc::from(Vec::new()),
            fan_diagonals: Arc::from(Vec::new()),
            color: None,
        }
    }

    /// An axis-aligned box from `o` with size `s`.
    fn cube(name: &str, o: [f64; 3], s: [f64; 3]) -> MeshData {
        let v = |i: usize| [o[0] + s[0] * (i & 1) as f64, o[1] + s[1] * ((i >> 1) & 1) as f64, o[2] + s[2] * ((i >> 2) & 1) as f64];
        let f = |q: [usize; 4]| q.iter().map(|&i| v(i)).collect::<Vec<_>>();
        mesh(name, &[f([0, 2, 3, 1]), f([4, 5, 7, 6]), f([0, 1, 5, 4]), f([2, 6, 7, 3]), f([0, 4, 6, 2]), f([1, 3, 7, 5])])
    }

    /// A 10 mm cube with the edge along x at y = 0, z = 10 chamfered 1 mm.
    fn chamfered(name: &str) -> MeshData {
        let (p0, p1, p2, p3) = ([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]);
        let (t0, t1, t2, t3) = ([0.0, 10.0, 10.0], [10.0, 10.0, 10.0], [0.0, 1.0, 10.0], [10.0, 1.0, 10.0]);
        let (f0, f1) = ([0.0, 0.0, 9.0], [10.0, 0.0, 9.0]);
        mesh(
            name,
            &[
                vec![p0, p3, p2, p1],     // bottom
                vec![p3, t0, t1, p2],     // back y = 10
                vec![t2, t3, t1, t0],     // top
                vec![f0, f1, t3, t2],     // chamfer
                vec![p0, p1, f1, f0],     // front y = 0
                vec![p0, f0, t2, t0, p3], // x = 0
                vec![p1, p2, t1, t3, f1], // x = 10
            ],
        )
    }

    fn area(m: &MeshData) -> f64 {
        let p = |i: u32| Vec3::new(m.positions[i as usize * 3], m.positions[i as usize * 3 + 1], m.positions[i as usize * 3 + 2]);
        m.triangles.chunks(3).map(|t| (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).len() * 0.5).sum()
    }

    #[test]
    fn version_compare_identical_is_unchanged() {
        let a = [cube("Body 1", [0.0; 3], [10.0; 3]), cube("Body 2", [20.0, 0.0, 0.0], [5.0, 6.0, 7.0])];
        let r = compare_versions(&a, &a, None).unwrap();
        assert!(!r.limited);
        assert_eq!(r.bodies.len(), 2);
        assert!(r.bodies.iter().all(|b| b.change == Change::Unchanged));
        assert!(r.pieces.iter().all(|p| p.change == Change::Unchanged));
        assert!((r.bodies[0].volume_a.unwrap() - 1000.0).abs() < 1e-9);
        assert!((0.001..=1.0).contains(&r.tolerance));
    }

    #[test]
    fn version_compare_chamfer_is_a_thin_change() {
        let a = [cube("Body 1", [0.0; 3], [10.0; 3])];
        let b = [chamfered("Body 1")];
        let r = compare_versions(&a, &b, None).unwrap();
        assert_eq!(r.bodies[0].change, Change::Changed);
        assert!((r.bodies[0].volume_b.unwrap() - 995.0).abs() < 1e-9, "{:?}", r.bodies[0]);
        for side in [Side::A, Side::B] {
            let changed: f64 = r.pieces.iter().filter(|p| p.side == side && p.change == Change::Changed).map(|p| area(&p.mesh)).sum();
            let total: f64 = r.pieces.iter().filter(|p| p.side == side).map(|p| area(&p.mesh)).sum();
            // A loses a 1 mm strip on two faces (~20 mm²); B gains the 14 mm² chamfer: not the 600 mm² box.
            assert!(changed > 5.0 && changed < 40.0, "{side:?}: changed {changed} of {total}");
            assert!((total - 600.0).abs() < 10.0, "{side:?}: {total}");
        }
        // Split triangles meet corner to corner: no piece keeps a corner on another's edge, which
        // the viewport would draw as triangles of the wrong colour across a flat face.
        for p in &r.pieces {
            let point = |i: &u32| {
                let k = *i as usize * 3;
                Vec3::new(p.mesh.positions[k], p.mesh.positions[k + 1], p.mesh.positions[k + 2])
            };
            let at: HashSet<[u64; 3]> = p.mesh.triangles.iter().map(|i| key(point(i))).collect();
            for t in p.mesh.triangles.as_chunks::<3>().0 {
                for e in 0..3 {
                    let mut inside = Vec::new();
                    edge_points(point(&t[e]), point(&t[(e + 1) % 3]), &at, 0, &mut inside);
                    assert!(inside.is_empty(), "{:?} {:?}: a T-junction", p.side, p.change);
                }
            }
        }
    }

    #[test]
    fn version_compare_added_and_removed() {
        let one = cube("Body 1", [0.0; 3], [10.0; 3]);
        let other = cube("Body 2", [50.0, 0.0, 0.0], [2.0, 30.0, 1.0]);
        let r = compare_versions(std::slice::from_ref(&one), &[one.clone(), other.clone()], None).unwrap();
        assert_eq!(r.bodies[0].body, "Body 2");
        assert_eq!(r.bodies[0].change, Change::Added);
        assert_eq!(r.bodies[0].volume_a, None);
        assert!(r.pieces.iter().any(|p| p.side == Side::B && p.change == Change::Added && p.body == "Body 2"));
        let r = compare_versions(&[one.clone(), other], &[one], None).unwrap();
        assert_eq!(r.bodies[0].change, Change::Removed);
        assert_eq!(r.bodies[1].change, Change::Unchanged);
        assert!(r.pieces.iter().any(|p| p.side == Side::A && p.change == Change::Removed));
    }

    #[test]
    fn version_compare_matches_a_renamed_body() {
        let a = [cube("Bracket", [0.0; 3], [10.0; 3])];
        let b = [cube("Body 7", [0.0; 3], [10.0; 3])];
        let r = compare_versions(&a, &b, None).unwrap();
        assert_eq!(r.bodies.len(), 1);
        assert_eq!(r.bodies[0].change, Change::Unchanged);
        assert_eq!(r.bodies[0].body, "Bracket → Body 7");
    }

    #[test]
    fn version_compare_merges_meshes_of_one_body() {
        let a = [cube("Body 1", [0.0; 3], [10.0; 3]), cube("Body 1", [20.0, 0.0, 0.0], [10.0; 3])];
        let r = compare_versions(&a, &a, Some(0.01)).unwrap();
        assert_eq!(r.bodies.len(), 1);
        assert!((r.bodies[0].volume_a.unwrap() - 2000.0).abs() < 1e-9);
        assert_eq!(r.tolerance, 0.01);
    }

    #[test]
    fn version_compare_hostile_input_never_panics() {
        let good = cube("Body 1", [0.0; 3], [10.0; 3]);
        let mut nan = good.clone();
        let mut p = nan.positions.to_vec();
        p[4] = f64::NAN;
        nan.positions = p.into();
        assert!(compare_versions(&[nan.clone()], std::slice::from_ref(&good), None).is_err());
        assert!(compare_versions(std::slice::from_ref(&good), &[nan], None).is_err());

        let mut bad = good.clone();
        let mut t = bad.triangles.to_vec();
        t[2] = u32::MAX;
        bad.triangles = t.into();
        assert!(compare_versions(&[bad], std::slice::from_ref(&good), None).is_err());

        let mut ragged = good.clone();
        ragged.positions = ragged.positions[..ragged.positions.len() - 1].to_vec().into();
        assert!(compare_versions(&[ragged], std::slice::from_ref(&good), None).is_err());

        for t in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert!(compare_versions(std::slice::from_ref(&good), std::slice::from_ref(&good), Some(t)).is_err());
        }

        // More triangles than a side may hold: the body is left out, not compared.
        let huge = MeshData { name: "Huge".into(), triangles: [0u32, 1, 2].repeat(MAX_INPUT + 1).into(), ..good.clone() };
        let r = compare_versions(&[good.clone(), huge], std::slice::from_ref(&good), None).unwrap();
        assert!(r.limited);
        assert_eq!(r.bodies.len(), 1);

        // Empty meshes and empty versions.
        let empty = MeshData { triangles: Arc::from(Vec::new()), ..good.clone() };
        let r = compare_versions(&[empty], &[], None).unwrap();
        assert!(r.bodies.is_empty() && r.pieces.is_empty());
        assert!(compare_design_bytes(b"not a design", b"", None).is_err());
    }

    #[test]
    fn version_compare_stops_when_asked_and_reports_progress() {
        let a = [cube("Body 1", [0.0; 3], [10.0; 3])];
        let b = [chamfered("Body 1")];
        let stop = || true;
        let watch = Watch { stop: &stop, progress: &|_| {} };
        assert_eq!(compare_watched(&a, &b, None, &watch).err(), Some(CompareError::Stopped));
        let seen = std::cell::RefCell::new(Vec::new());
        let note = |f: f32| seen.borrow_mut().push(f);
        let watch = Watch { stop: &|| false, progress: &note };
        assert!(compare_watched(&a, &b, None, &watch).is_ok());
        assert_eq!(seen.borrow().first(), Some(&0.0));
        assert_eq!(seen.borrow().last(), Some(&1.0));
        // A design with no stored preview names its side.
        assert_eq!(compare_design_bytes_watched(b"not a design", b"", None, &Watch::none()).err(), Some(CompareError::NoPreview(Side::A)));
    }

    #[test]
    fn version_compare_round_trips_through_json() {
        let r = compare_versions(&[cube("Body 1", [0.0; 3], [10.0; 3])], &[chamfered("Body 1")], None).unwrap();
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"changed\""));
        let back: VersionCompare = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pieces.len(), r.pieces.len());
        assert_eq!(back.bodies[0].change, r.bodies[0].change);
        assert_eq!(back.tolerance, r.tolerance);
        assert_eq!(back.pieces[0].mesh, r.pieces[0].mesh);
    }
}
