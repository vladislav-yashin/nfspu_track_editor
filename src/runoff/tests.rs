use super::*;
use std::path::PathBuf;

fn quad(grid: &mut Grid, points: [Vec3; 4], kind: u8) {
    let [a, b, c, d] = points;
    grid.insert([a, b, c], kind).unwrap();
    grid.insert([b, d, c], kind).unwrap();
}

fn ground(grid: &mut Grid, x: f32, y: f32, h: f32, kind: u8) {
    quad(
        grid,
        [
            Vec3::new(0., y, -20.),
            Vec3::new(0., y, 20.),
            Vec3::new(x, h, -20.),
            Vec3::new(x, h, 20.),
        ],
        kind,
    );
}

fn wall(grid: &mut Grid, x: f32, y: f32, z0: f32, z1: f32) {
    quad(
        grid,
        [
            Vec3::new(x, y, z0),
            Vec3::new(x, y + 1., z0),
            Vec3::new(x, y, z1),
            Vec3::new(x, y + 1., z1),
        ],
        0x10,
    );
}

fn sample(grid: &Grid, z: f32) -> Profile {
    Profile::sample(grid, Vec3::new(0., 0., z), Vec3::X, &mut 100_000).unwrap()
}

#[test]
fn keep_the_supported_level_and_stop_at_the_first_wall() {
    let mut grid = Grid::default();
    ground(&mut grid, 11., 0., 1.1, 3);
    ground(&mut grid, 11., 6., 6., 1);
    wall(&mut grid, 2., 6., -10., 10.);
    wall(&mut grid, 5., 0.4, -10., 10.);
    wall(&mut grid, 8., 0.6, -10., 10.);
    let a = sample(&grid, 0.);
    let b = sample(&grid, 1.);
    assert_eq!(a.wall, Some(0x10));
    assert!(a.end().distance(Vec3::new(5., 0.5, 0.)) < 0.001);
    let mut bake = Bake::default();
    bake.span(0, &[a, b], false).unwrap();
    assert_eq!(bake.stats.wall_segments, 1);
    assert_eq!(bake.triangles.len(), 2);
    assert!(bake.triangles.iter().all(|p| p.kind == 3));
    let fa = |i| f32::from_le_bytes(bake.edges[i..i + 4].try_into().unwrap());
    assert!(fa(24) > fa(12), "normal must face the road (-X)");
}

#[test]
fn welds_a_kerb_step_without_flattening_the_rest_of_the_verge() {
    let mut grid = Grid::default();
    ground(&mut grid, 8., 0.18, 0.18, 1);
    wall(&mut grid, 7., 0.18, -10., 10.);
    let p = sample(&grid, 0.);
    assert!(p.at(0).y == 0. && p.end().y > 0.17 && p.end().y < 0.19);
    assert!(p.at(1).x < 0.4 && p.at(1).y > 0.17);
    assert!(p.at(1).y / p.at(1).x <= 0.56);
}

#[test]
fn preserve_an_opening_between_barriers_and_authored_gaps() {
    let mut grid = Grid::default();
    ground(&mut grid, 6., 0., 0., 2);
    wall(&mut grid, 5., 0., -5., -0.1);
    wall(&mut grid, 5., 0., 0.1, 5.);
    let cuts: Vec<_> = [-2., -1., 0., 1., 2.].map(|z| sample(&grid, z)).into();
    assert_eq!(cuts[2].wall, None);
    let mut bake = Bake::default();
    bake.span(0, &cuts, false).unwrap();
    assert_eq!(bake.stats.wall_segments, 2);
    assert_eq!(bake.stats.open_spans, 2);
    bake.span(0, &cuts, true).unwrap();
    assert_eq!(bake.stats.wall_segments, 2);
}

#[test]
fn narrow_gap_does_not_make_a_vertical_ramp_to_a_second_barrier() {
    let mut grid = Grid::default();
    ground(&mut grid, 3., 0., 0., 3);
    for (x, y, w, h) in [(3., 0., 4., 1.), (4., 1., 8., 1.)] {
        quad(
            &mut grid,
            [
                Vec3::new(x, y, -4.),
                Vec3::new(x, y, 4.),
                Vec3::new(w, h, -4.),
                Vec3::new(w, h, 4.),
            ],
            3,
        );
    }
    wall(&mut grid, 3., 0., -5., 0.);
    wall(&mut grid, 7., 1., 0., 5.);
    let a = sample(&grid, -0.05);
    let b = sample(&grid, 0.05);
    assert!(!a.continuous(&b));
    assert!((a.width() - 3.).abs() < 0.01 && (b.width() - 7.).abs() < 0.01);
    let mut bake = Bake::default();
    bake.span(0, &[a, b], false).unwrap();
    assert_eq!(bake.stats.wall_segments, 0);
    assert!(!bake.triangles.is_empty());
    for p in &bake.triangles {
        let [a, b, c] = p.points;
        let n = (b - a).cross(c - a);
        assert!(xz(n).length() <= 1.25 * n.y.abs());
    }
}

#[test]
fn reject_disconnected_and_misaligned_ground() {
    let mut grid = Grid::default();
    ground(&mut grid, 5., 4., 4., 3);
    wall(&mut grid, 5., 4., -10., 10.);
    let p = sample(&grid, 0.);
    assert!(!p.supported && p.wall.is_none() && p.width() == 0.);
    let result = generate(&grid, &crate::circuit::tests::oval(), Stats::default());
    assert!(result.err().unwrap().to_string().contains("misaligned"));
}

#[test]
fn sidecar_filters_triggers_and_rejects_bad_indices() {
    let tmp = tempfile::tempdir().unwrap();
    let opts = Options {
        sidecar_path: tmp.path().join("physics.json"),
        reflect_x: true,
        yaw_degrees: 0.,
        translation: [0.; 3],
    };
    let mesh = serde_json::json!({"source_mesh":"Wall","source_flags":{"collision":true,"hat":false},"barrier_type":"armco",
        "positions":[-4.,0.,-1.,-4.,1.,-1.,-4.,0.,2.],"indices":[0,1,2],"vertex_count":3,"triangle_count":1});
    let mut data = serde_json::json!({"format":"track_export.collision","version":1,"units":"metres","surfaces":[],"barriers":[mesh,mesh,mesh,mesh,mesh]});
    data["barriers"][0]["source_mesh"] = serde_json::json!("XCornerL2.gmt");
    data["barriers"][1]["source_objects"] = serde_json::json!(["XCornerR6"]);
    data["barriers"][2]["Response"] = serde_json::json!("VEHICLE,CORNER");
    data["barriers"][3]["source_flags"]["render"] = serde_json::json!(false);
    data["barriers"][4]["source_flags"]["render"] = serde_json::json!(false);
    data["barriers"][4]["positions"][4] = serde_json::json!(500.);
    let write = |v: &serde_json::Value| {
        fs::write(&opts.sidecar_path, serde_json::to_vec(v).unwrap()).unwrap()
    };
    write(&data);
    let mut stats = Stats::default();
    let grid = Grid::read(&opts, &mut stats).unwrap();
    assert_eq!(stats.ignored_triggers, 3);
    assert_eq!(stats.ignored_boundary_triangles, 1);
    let hits = grid.intersect(Vec3::ZERO, Vec3::X, 10., &mut 100).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].a.x, 4.);
    data["barriers"][3]["indices"][1] = serde_json::json!(3);
    write(&data);
    assert!(Grid::read(&opts, &mut stats).is_err());
}

#[test]
#[ignore = "requires local circuit and collision sidecar fixtures"]
fn survey_sidecar() {
    let circuit = Circuit::read(&PathBuf::from(
        std::env::var_os("TRACK_EDITOR_TEST_ROUTE").unwrap(),
    ))
    .unwrap();
    let opts =
        serde_json::from_str(&std::env::var("TRACK_EDITOR_TEST_COLLISION").unwrap()).unwrap();
    let mut stats = Stats::default();
    let grid = Grid::read(&opts, &mut stats).unwrap();
    let bake = generate(&grid, &circuit, stats).unwrap();
    println!("Profile: {}", serde_json::to_string(&bake.stats).unwrap());
    assert!(bake.stats.over_one_metre > 0);
    let slices = circuit.slices().unwrap();
    let mut triangles = Vec::new();
    for i in 0..slices.len() {
        for [a, b, c] in crate::circuit_gameplay::road_triangles(&slices, i) {
            triangles.push(nfs_physics::collision::Triangle::new(a, b, c, 1));
        }
    }
    for p in &bake.triangles {
        let [a, b, c] = p.points;
        triangles.push(nfs_physics::collision::Triangle::new(
            a,
            b,
            c,
            u32::from(p.kind),
        ));
    }
    let collision = nfs_physics::collision::TriangleGrid::build(triangles, 20.);
    audit(
        &collision,
        EdgeFile::parse(&bake.edges).unwrap().segments.into_iter(),
    );
    if let Some(output) = std::env::var_os("TRACK_EDITOR_SURVEY_OUTPUT") {
        let path = PathBuf::from(output);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("profile.edg"), bake.edges).unwrap();
        let data: Vec<_> = bake
            .triangles
            .iter()
            .flat_map(|p| {
                p.points
                    .into_iter()
                    .flat_map(|v| v.to_array())
                    .chain([f32::from(p.kind), p.section as f32])
            })
            .collect();
        fs::write(path.join("triangles.bin"), crate::crp_export::floats(data)).unwrap();
    }
}

#[test]
fn append_hidden_surfaces_preserves_road_and_rejects_repeated_baking() {
    use crate::circuit::tests::{oval, raw_road_geometry};
    use nfs_formats::crp::{Crp, tags};
    let route = oval();
    let source = raw_road_geometry(&route);
    let mut stats = Stats::default();
    let mut patches = vec![];
    for i in 0..90 {
        let p = Vec3::new(i as f32, 0., 0.);
        patches.push(Patch {
            points: [p, p + Vec3::X, p + Vec3::Z],
            kind: if i < 85 { 3 } else { 2 },
            section: 0,
        });
    }
    let bytes = pack::append(&source, &patches, &mut stats).unwrap();
    let a = Crp::parse(&source).unwrap();
    let b = Crp::parse(&bytes).unwrap();
    let before = a.articles(&source).unwrap();
    let after = b.articles(&bytes).unwrap();
    assert_eq!(after.len(), before.len() + 1);
    for (old, new) in before.iter().zip(&after) {
        assert_eq!(old.parts.len(), new.parts.len());
        for (lhs, rhs) in old.parts.iter().zip(&new.parts) {
            assert_eq!(
                a.entry_data(&source, lhs).unwrap(),
                b.entry_data(&bytes, rhs).unwrap()
            );
        }
    }
    let shoulder = b.article_geometry(&bytes, after.last().unwrap()).unwrap();
    let materials = b.materials(&bytes).unwrap();
    let surfaces: Vec<_> = shoulder
        .primitives
        .iter()
        .map(|pr| materials[usize::from(pr.material)].flags & 15)
        .collect();
    assert_eq!(surfaces, [2, 3, 3]);
    assert!(shoulder.primitives.iter().all(|pr| pr.flags == 0x0200));
    assert!(after.last().unwrap().level(tags::BASE).is_some());
    assert!(pack::append(&bytes, &patches, &mut Stats::default()).is_err());
}

pub(crate) fn audit(
    grid: &nfs_physics::collision::TriangleGrid,
    walls: impl Iterator<Item = nfs_formats::edg::EdgeSegment>,
) {
    let mut counters = [0; 5];
    let mut samples = 0;
    for wall in walls {
        assert!(collision_edges::usable(wall));
        let (p, q, _) = wall.loaded();
        let (a, b) = (Vec3::from(p), Vec3::from(q));
        let d = b - a;
        let n = Vec3::new(-d.z, 0., d.x).normalize();
        for t in [0.25, 0.5, 0.75] {
            samples += 1;
            let center = a.lerp(b, t) + Vec3::Y * 0.45;
            let on_road = |s: f32| {
                grid.find_patch_height(center + n * s)
                    .is_some_and(|(flags, y)| flags & 15 != 0 && (y - center.y).abs() <= 4.)
            };
            let failures = [
                !on_road(0.5),
                !on_road(0.10),
                !on_road(0.005),
                on_road(-0.10),
                on_road(-0.5),
            ];
            for (counter, fail) in counters.iter_mut().zip(failures) {
                *counter += usize::from(fail);
            }
        }
    }
    println!(
        "Contact audit: {samples} samples, missing start 0.5/0.1/push target 0.005, suppressed beyond 0.1/0.5 m: {counters:?}"
    );
    assert!(samples > 0 && counters.iter().all(|n| *n * 20 < samples));
}
