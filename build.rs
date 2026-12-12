use std::{env, fs, path::PathBuf};

fn main() {
    const SOURCE_VAR: &str = "NFS5_TRACK_LOADER_ASI";
    println!("cargo:rerun-if-env-changed={SOURCE_VAR}");
    let supplied = env::var_os(SOURCE_VAR).map(PathBuf::from);
    let source = supplied
        .clone()
        .unwrap_or_else(|| PathBuf::from("../nfs5_track_loader/dist/nfs5_custom_tracks.asi"));
    println!("cargo:rerun-if-changed={}", source.display());
    let output =
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("nfs5_custom_tracks.asi");
    if source.is_file() || supplied.is_some() {
        fs::copy(&source, output).unwrap_or_else(|error| {
            panic!(
                "Cannot bundle Track Loader from {}: {error}",
                source.display()
            )
        });
    } else {
        println!(
            "cargo:warning=Track Loader ASI was not bundled. Set {SOURCE_VAR} or ship nfs5_custom_tracks.asi next to the editor."
        );
        fs::write(output, []).expect("Cannot prepare the optional Track Loader payload");
    }
}
