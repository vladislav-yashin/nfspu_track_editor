#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod asset_preview;
mod circuit;
mod circuit_gameplay;
mod circuit_registration;
mod collision_edges;
mod collision_probe;
mod crp_export;
mod document;
mod enhanced_export;
mod environment;
mod file_transaction;
mod fsh_export;
mod import;
mod intro_camera;
mod knockable;
mod mcp;
mod native_road;
// Decoder/address layer for the `edit_mesh` tool registered in a later change.
pub mod mesh_edit;
mod object_import;
mod objects;
mod runoff;
mod settings;
mod sky;
pub mod sky_builder;
mod staged_tracks;
// Data-driven stream-slot bindings of the track's render methods: the export
// packing path resolves every new primitive's slots through them.
mod stream_binding;
// Local texture resolution and primitive-partition layer for surface materials.
pub mod surface_material;
// Read-only terrain eligibility layer for the `edit_terrain` tool registered in
// a later change.
pub mod terrain_edit;
mod textures;
mod theme;
mod track_geometry;
mod track_loader;
mod validation;
mod viewport;

use anyhow::{Context, Result};
use std::{env, path::Path};

fn main() -> Result<()> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
        }

        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        // SAFETY: This takes a scalar process ID. Desktop launches can have no parent console.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    let mut args = env::args_os().skip(1);
    let Some(mode) = args.next() else {
        return app::run(None, None);
    };
    anyhow::ensure!(
        mode == "--inspect" || mode == "--open",
        "Use --open <game-installation> [track-id] or --inspect <game-installation> [track-id]"
    );
    let root = args
        .next()
        .context("Expected the game installation directory")?;
    let track_id = args
        .next()
        .map(|id| {
            id.into_string()
                .map_err(|_| anyhow::anyhow!("Track ID must be valid UTF-8"))
        })
        .transpose()?;
    anyhow::ensure!(args.next().is_none(), "Unexpected additional arguments");
    if mode == "--open" {
        return app::run(Some(root.into()), track_id);
    }
    let installation = import::Installation::discover(Path::new(&root))?;
    let Some(track_id) = track_id else {
        for track in installation.tracks {
            println!("{}", track.id);
        }
        return Ok(());
    };
    let track = installation.load(&track_id)?;
    println!(
        "{}: {} world articles, {} camera records",
        track.files.id,
        track.geometry.world.len(),
        track
            .scene
            .of_kind(&nfs_formats::scn::ElementKind::Camera)
            .count()
    );
    Ok(())
}
