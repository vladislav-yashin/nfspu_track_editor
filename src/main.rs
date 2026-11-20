mod app;
mod crp_export;
mod document;
mod import;
mod mcp;
mod objects;
mod viewport;

use anyhow::{Context, Result};
use std::{env, path::Path};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(mode) = args.next() else {
        return app::run(None);
    };
    anyhow::ensure!(
        mode == "--inspect" || mode == "--open",
        "Use --open <game-installation> or --inspect <game-installation>"
    );
    let root = args
        .next()
        .context("Expected the game installation directory")?;
    anyhow::ensure!(args.next().is_none(), "Unexpected additional arguments");
    if mode == "--open" {
        return app::run(Some(root.into()));
    }
    let track = import::Alps::load(Path::new(&root))?;
    println!(
        "Alps: {} world articles, {} camera records",
        track.geometry.world.len(),
        track
            .scene
            .of_kind(&nfs_formats::scn::ElementKind::Camera)
            .count()
    );
    Ok(())
}
