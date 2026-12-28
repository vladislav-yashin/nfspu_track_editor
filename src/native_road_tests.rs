use super::*;

pub(crate) fn fixture() -> Vec<u8> {
    let source = crate::circuit::tests::raw_road_geometry(&crate::circuit::tests::oval());
    crate::crp_export::static_circuit(&source, &source, "test", &[], false)
        .unwrap()
        .0
}
pub(crate) fn refinement(src: &[u8], id: Id) -> GridEdit {
    let g = inspect(src, id).unwrap().grid;
    let [a, b, c, d] = g.corners();
    let mut heights = Vec::new();
    for t in [0., 0.5, 1.] {
        for s in [0., 0.5, 1.] {
            heights.push(mix(mix(a, b, t), mix(c, d, t), s)[1]);
        }
    }
    heights[4] += 0.25;
    GridEdit {
        article_id: id.0,
        primitive_id: id.1,
        along: vec![0., 0.5, 1.],
        across: vec![0., 0.5, 1.],
        heights,
    }
}
#[test]
fn patch_round_trips_native_grid_and_preserves_non_target_draws() {
    let source = fixture();
    let key = (0, 0);
    let baseline = inspect(&source, key).unwrap().grid;
    let original = GridEdit {
        article_id: key.0,
        primitive_id: key.1,
        along: baseline.along,
        across: baseline.across,
        heights: baseline.vertices.iter().map(|p| p[1]).collect(),
    };
    let mut noop = BTreeMap::from([(key, original)]);
    drop_unchanged(&source, &mut noop).unwrap();
    assert!(noop.is_empty());
    let edit = refinement(&source, key);
    let dst = write(&source, &BTreeMap::from([(key, edit.clone())])).unwrap();
    let out = inspect(&dst, key).unwrap();
    assert_eq!(out.grid.vertices.len(), 9);
    assert_eq!(out.grid.vertices[4][1], edit.heights[4]);
    let c = Crp::parse(&source).unwrap();
    let d = Crp::parse(&dst).unwrap();
    let aa = c.articles(&source).unwrap();
    let bb = d.articles(&dst).unwrap();
    assert_eq!(aa.len(), bb.len());
    for (i, (a, b)) in aa.iter().zip(bb.iter()).enumerate() {
        let a = c.article_geometry(&source, a).unwrap();
        let b = d.article_geometry(&dst, b).unwrap();
        assert_eq!(a.primitives.len(), b.primitives.len());
        for (j, (p, q)) in a.primitives.iter().zip(&b.primitives).enumerate() {
            assert_eq!(
                (p.flags, p.material, p.key_hi, p.prim_type),
                (q.flags, q.material, q.key_hi, q.prim_type)
            );
            if (i, j) != key {
                assert_eq!(p.positions, q.positions);
                assert_eq!(p.vertex_indices, q.vertex_indices);
                assert_eq!(p.uvs, q.uvs);
                assert_eq!(p.colors, q.colors);
            } else {
                assert_eq!(q.vertex_indices.len(), 24);
            }
        }
    }
    let mut again = edit;
    again.heights[4] += 0.2;
    let again = write(&dst, &BTreeMap::from([(key, again.clone())])).unwrap();
    assert_eq!(inspect(&again, key).unwrap().grid.vertices.len(), 9);
}
#[test]
fn invalid_topology_visible_targets_and_broken_seams_fail_closed() {
    let source = fixture();
    let key = (0, 0);
    let src = Crp::parse(&source).unwrap();
    let articles = src.articles(&source).unwrap();
    let visible = articles
        .iter()
        .position(|a| {
            src.article_geometry(&source, a)
                .unwrap()
                .primitives
                .iter()
                .any(|p| p.flags & 7 != 0)
        })
        .unwrap();
    assert!(inspect(&source, (visible, 0)).is_err());
    let mut edit = refinement(&source, key);
    edit.heights[7] += 0.1;
    assert!(
        write(&source, &BTreeMap::from([(key, edit.clone())]))
            .unwrap_err()
            .to_string()
            .contains("unmatched changed edge")
    );
    let mut next = refinement(&source, (0, 1));
    next.heights[1] += 0.1;
    let both = BTreeMap::from([(key, edit.clone()), ((0, 1), next)]);
    assert!(write(&source, &both).is_ok());
    // Duplicate the neighbour as an unselected third piece of geometry. Editing
    // just the original pair must not silently open the third boundary.
    let mut branched = source.clone();
    let mut prs = articles[0]
        .parts
        .iter()
        .filter(|p| p.is_part(tags::PR))
        .skip(1);
    let neighbor = prs.next().unwrap();
    let third = prs.next().unwrap();
    append(
        &mut branched,
        third,
        src.entry_data(&source, neighbor).unwrap(),
        neighbor.b(),
        usize::MAX,
    )
    .unwrap();
    assert!(
        write(&branched, &both)
            .unwrap_err()
            .to_string()
            .contains("unedited Road")
    );
    edit.along[1] = 0.;
    assert!(write(&source, &BTreeMap::from([(key, edit)])).is_err());
    let mut edit = refinement(&source, key);
    edit.heights[4] = f32::NAN;
    assert!(write(&source, &BTreeMap::from([(key, edit)])).is_err());
}
