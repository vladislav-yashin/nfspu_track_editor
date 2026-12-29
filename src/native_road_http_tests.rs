use super::*;
use crate::{enhanced_export, native_road::GridEdit};
use std::{fs, path::Path};

fn open(root: &Path, id: &str) -> Result<Document> {
    let track = crate::import::Installation::discover(root)?.load(id)?;
    let mut doc = Document::new(track.root, track.files, track.camera_bytes, &track.scene)?;
    doc.load_objects(track.objects, track.object_scene, track.track_geometry);
    doc.load_textures(track.texture_catalog);
    doc.edges = track.edges;
    Ok(doc)
}

#[test]
fn native_road_mcp_save_export_undo_conflict() -> Result<()> {
    let source = tempfile::tempdir()?;
    let export = tempfile::tempdir()?;
    let game = tempfile::tempdir()?;
    let fixture = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
    let tex = crate::textures::test_support::sized_archive(4, 4);
    for ext in ["env", "fsh"] {
        fs::write(
            source.path().join(format!("GameData/Track/coastal.{ext}")),
            &tex,
        )?;
    }
    let package = fixture
        .export_enhanced_package(export.path(), &enhanced_export::Metadata::for_id("coastal"))?;
    let geometry = crate::native_road::tests::fixture();
    for (name, bytes) in enhanced_export::tests::unzip(&fs::read(&package.archive)?) {
        let dst = game.path().join(name);
        fs::create_dir_all(dst.parent().unwrap())?;
        fs::write(dst, bytes)?;
    }
    let dir = game.path().join("CustomTracks/coastal");
    let crp = dir.join("coastal.crp");
    fs::write(&crp, &geometry)?;
    let good =
        |p: &str, data: &[u8]| format!("{p} {}\n", enhanced_export::geometry_bytes_digest(data));
    let markers =
        enhanced_export::GEOMETRY_MARKERS.map(|(s, p)| (dir.join(format!("coastal.crp.{s}")), p));
    for (p, prefix) in &markers {
        fs::write(p, good(prefix, &geometry))?;
    }
    let doc = open(game.path(), "coastal")?;
    let shared = Arc::new(Mutex::new(Some(doc)));
    let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None)?);
    let call = connect(&endpoint);
    let tools = call(1, "tools/list", json!({}));
    assert!(
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "save_installed_track")
    );
    let tool = |i, name, arg| {
        call(i, "tools/call", json!({"name":name,"arguments":arg}))["result"]["structuredContent"]
            .clone()
    };
    let ctx = tool(2, "get_editor_context", json!({}));
    let id = &ctx["document_id"];
    let rev = ctx["revision"].as_u64().unwrap();
    let edit = crate::native_road::tests::refinement(&geometry, (0, 0));
    let change =
        |mode, r| json!({"mode":mode,"document_id":id,"expected_revision":r,"grids":[edit]});
    let save = |r, yes| json!({"document_id":id,"expected_revision":r,"confirm_overwrite":yes});
    let inspect = |r| json!({"document_id":id,"expected_revision":r,"mode":"inspect","article_id":0,"primitive_id":0});
    assert_eq!(
        tool(3, "edit_native_road_collision", inspect(rev))["target"]["grid"]["vertices"]
            .as_array()
            .map(Vec::len),
        Some(4)
    );
    let p = tool(4, "edit_native_road_collision", change("preview", rev));
    assert_eq!(p["revision"], rev, "{p}");
    assert_eq!(p["committed"], false);
    let p = tool(5, "edit_native_road_collision", change("apply", rev));
    assert_eq!(p["revision"], rev + 1, "{p}");
    assert_eq!(
        tool(6, "edit_native_road_collision", change("apply", rev))["code"],
        "conflict"
    );
    let preview = tool(7, "save_installed_track", save(rev + 1, false));
    assert_eq!(
        preview["would_write"].as_array().map(Vec::len),
        Some(3),
        "{preview}"
    );
    assert_eq!(fs::read(&crp)?, geometry);
    let dir2 = tempfile::tempdir()?;
    let exported = shared
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .export_enhanced_package(dir2.path(), &enhanced_export::Metadata::for_id("coastal"))?;
    let zip: BTreeMap<_, _> = enhanced_export::tests::unzip(&fs::read(exported.archive)?)
        .into_iter()
        .collect();
    let output = &zip["CustomTracks/coastal/coastal.crp"];
    assert_ne!(&geometry, output);
    for (s, p) in enhanced_export::GEOMETRY_MARKERS {
        assert_eq!(
            zip[&format!("CustomTracks/coastal/coastal.crp.{s}")],
            good(p, output).as_bytes()
        );
    }
    fs::write(&markers[0].0, "external edit")?;
    let rejected = tool(8, "save_installed_track", save(rev + 1, true));
    assert_eq!(rejected["code"], "installed_save_failed", "{rejected}");
    assert_eq!(fs::read(&crp)?, geometry);
    fs::write(&markers[0].0, good(markers[0].1, &geometry))?;
    assert_eq!(
        tool(9, "save_installed_track", save(rev, true))["code"],
        "conflict"
    );
    let saved = tool(10, "save_installed_track", save(rev + 1, true));
    assert_eq!(
        saved["saved_files"].as_array().map(Vec::len),
        Some(3),
        "{saved}"
    );
    assert_eq!(saved["dirty"], false);
    assert_eq!(&fs::read(&crp)?, output);
    for (p, prefix) in &markers {
        assert_eq!(fs::read_to_string(p)?, good(prefix, output));
    }
    let reopened = open(game.path(), "coastal")?;
    assert_eq!(reopened.inspect_native_road((0, 0))?.grid.vertices.len(), 9);
    let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
    tool(
        11,
        "undo",
        json!({"document_id":id,"expected_revision":rev+1}),
    );
    let restored = tool(12, "save_installed_track", save(rev + 2, true));
    assert_eq!(restored["dirty"], false, "{restored}");
    assert_eq!(fs::read(&crp)?, geometry);
    for (p, prefix) in &markers {
        assert_eq!(fs::read_to_string(p)?, good(prefix, &geometry));
    }
    tool(
        13,
        "redo",
        json!({"document_id":id,"expected_revision":rev+2}),
    );
    pump.join().unwrap();
    assert_eq!(
        tool(14, "edit_native_road_collision", inspect(rev + 3))["target"]["grid"]["vertices"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
    Ok(())
}

#[test]
#[ignore = "requires an explicitly disposable isolated installed package, its original marker-bound CRP, a JSON grid plan, and a sentinel file"]
fn native_road_external_fixture_over_http() -> Result<()> {
    let root = PathBuf::from(std::env::var("NFSPU_TEST_NATIVE_GAME_ROOT")?).canonicalize()?;
    ensure_test_root(&root)?;
    let id = std::env::var("NFSPU_TEST_NATIVE_TRACK_ID")?;
    let edits: Vec<GridEdit> = serde_json::from_slice(&fs::read(root.join("grid-plan.json"))?)?;
    let shared = Arc::new(Mutex::new(Some(open(&root, &id)?)));
    let endpoint = Endpoint::start(shared.clone(), Default::default(), None)?;
    let call = connect_with_timeout(&endpoint, Duration::from_secs(240));
    let tool = |i, name, arg| {
        call(i, "tools/call", json!({"name":name,"arguments":arg}))["result"]["structuredContent"]
            .clone()
    };
    let ctx = tool(2, "get_editor_context", json!({}));
    let did = &ctx["document_id"];
    let rev = ctx["revision"].as_u64().unwrap();
    for (i, mode) in ["preview", "apply"].into_iter().enumerate() {
        let result = tool(
            3 + i as u32,
            "edit_native_road_collision",
            json!({"document_id":did,"expected_revision":rev,"mode":mode,"grids":edits}),
        );
        assert_eq!(result["mode"], mode, "{result}");
    }
    let result = tool(
        5,
        "save_installed_track",
        json!({"document_id":did,"expected_revision":rev+1,"confirm_overwrite":true}),
    );
    assert_eq!(result["committed"], true, "{result}");
    assert_eq!(
        result["saved_files"].as_array().map(Vec::len),
        Some(3),
        "{result}"
    );
    assert_eq!(result["dirty"], false);
    println!("{result}");
    // Read the persisted artifact, rather than relying on the in-memory receipt.
    let geometry = crate::import::Installation::discover(&root)?
        .track(&id)
        .unwrap()
        .geometry
        .clone();
    let path = root.join(geometry);
    let bytes = fs::read(&path)?;
    let hash = enhanced_export::geometry_bytes_digest(&bytes);
    for (s, prefix) in enhanced_export::GEOMETRY_MARKERS {
        let marker = path.with_file_name(format!(
            "{}.{}",
            path.file_name().unwrap().to_string_lossy(),
            s
        ));
        assert_eq!(fs::read_to_string(marker)?, format!("{prefix} {hash}\n"));
    }
    for edit in &edits {
        let target = crate::native_road::inspect(&bytes, (edit.article_id, edit.primitive_id))?;
        assert_eq!(target.grid.along, edit.along);
        assert_eq!(target.grid.across, edit.across);
        assert_eq!(
            target
                .grid
                .vertices
                .iter()
                .map(|p| p[1])
                .collect::<Vec<_>>(),
            edit.heights
        );
    }
    let out = tool(
        6,
        "edit_native_road_collision",
        json!({"document_id":did,"expected_revision":rev+1,"mode":"inspect","article_id":edits[0].article_id,"primitive_id":edits[0].primitive_id}),
    );
    assert_eq!(
        out["target"]["grid"]["vertices"].as_array().unwrap().len(),
        edits[0].heights.len()
    );
    Ok(())
}
fn ensure_test_root(root: &Path) -> Result<()> {
    anyhow::ensure!(
        root.file_name()
            .is_some_and(|s| s == "native-road-mcp-disposable")
            && fs::read(root.join(".isolated-test-only"))?
                == b"ephemeral test; no game data is live",
        "not a disposable QA root"
    );
    Ok(())
}

#[test]
fn native_road_stale_missing_markers_are_never_granted() -> Result<()> {
    let source = tempfile::tempdir()?;
    let dest = tempfile::tempdir()?;
    let old = source.path().join("track.crp");
    let next = dest.path().join("track.crp");
    fs::write(&old, b"original")?;
    fs::write(&next, b"collision-patched")?;
    let marker = |dir: &Path, s: &str| dir.join(format!("track.crp.{s}"));
    let [(s1, p1), (s2, p2)] = enhanced_export::GEOMETRY_MARKERS;
    let good =
        |p: &str, data: &[u8]| format!("{p} {}\n", enhanced_export::geometry_bytes_digest(data));
    fs::write(marker(source.path(), s1), good(p1, b"unrelated"))?;
    enhanced_export::preserve_geometry_markers_from_snapshot(&old, b"original", &next, true)?;
    assert!(!marker(dest.path(), s1).exists() && !marker(dest.path(), s2).exists());
    fs::write(marker(source.path(), s2), good(p2, b"original"))?;
    enhanced_export::preserve_geometry_markers_from_snapshot(&old, b"original", &next, false)?;
    assert!(!marker(dest.path(), s2).exists());
    enhanced_export::preserve_geometry_markers_from_snapshot(&old, b"external drift", &next, true)?;
    assert!(!marker(dest.path(), s2).exists());
    enhanced_export::preserve_geometry_markers_from_snapshot(&old, b"original", &next, true)?;
    assert_eq!(
        fs::read_to_string(marker(dest.path(), s2))?,
        good(p2, b"collision-patched")
    );
    assert!(!marker(dest.path(), s1).exists());
    Ok(())
}
