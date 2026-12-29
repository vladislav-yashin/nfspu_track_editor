//! In-place writes are restricted to the active, existing CustomTracks manifest.
//! The caller cannot supply a path. Sidecars join the native save journal.
use super::{Document, PreparedSave, SaveReport, SavedResource};
use crate::enhanced_export::geometry_bytes_digest;
use crate::{
    enhanced_export::GEOMETRY_MARKERS,
    file_transaction::{self, PendingWrite},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MarkerState {
    Missing,
    Bytes(Vec<u8>),
    Unsupported,
}
fn path(crp: &Path, suffix: &str) -> PathBuf {
    let mut p = crp.as_os_str().to_owned();
    p.push(".");
    p.push(suffix);
    p.into()
}
fn snapshot_one(path: &Path) -> MarkerState {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return MarkerState::Missing,
        _ => return MarkerState::Unsupported,
    };
    if !meta.file_type().is_file() || meta.len() > 256 {
        return MarkerState::Unsupported;
    }
    let mut bytes = Vec::new();
    if fs::File::open(path)
        .and_then(|f| f.take(257).read_to_end(&mut bytes))
        .is_ok()
        && bytes.len() <= 256
    {
        MarkerState::Bytes(bytes)
    } else {
        MarkerState::Unsupported
    }
}
pub(super) fn markers(p: &Path) -> [MarkerState; 2] {
    GEOMETRY_MARKERS.map(|(suffix, _)| snapshot_one(&path(p, suffix)))
}
impl Document {
    pub(crate) fn installed_save_target(&self) -> Option<PathBuf> {
        self.files
            .package
            .as_ref()
            .map(|p| self.installation.join(&p.directory))
    }
    pub(crate) fn save_installed(&mut self, commit: bool) -> Result<Value> {
        let target=self.installed_save_target().context("Not an installed CustomTracks package; this tool cannot write stock tracks or arbitrary folders")?;
        self.files
            .package
            .as_ref()
            .unwrap()
            .refresh(&self.installation)?;
        ensure!(
            file_transaction::pending_recovery(&target)?.is_none(),
            "Pending save journal: reopen the installation for recovery before writing"
        );
        ensure!(
            !self.has_edge_changes()
                && self.gameplay.route.is_none()
                && self.gameplay.installed_surfaces.is_empty(),
            "Stage or export pending EDG or gameplay route/surface edits; in-place saving would leave them unsaved"
        );
        let SaveReport { saved, failed } = self.save_changes_internal(!commit);
        ensure!(failed.is_empty(), "{}", failed.join("; "));
        Ok(
            json!({"operation":"overwrite_existing_installed_track","mode":if commit{"apply"}else{"preview"},
            "track_id":self.track_id(),"installation":self.installation,"target_directory":target,
            "document_id":self.id.to_string(),"revision":self.revision(),"dirty":self.has_unsaved_changes(),
            "would_write":saved,"saved_files":if commit{saved.as_slice()}else{&[]},"committed":commit&&!saved.is_empty()}),
        )
    }

    pub(super) fn prepare_geometry_markers(
        &self,
        writes: &mut Vec<PreparedSave>,
        crp: &PendingWrite,
    ) -> Result<()> {
        if self.files.package.is_none() {
            return Ok(());
        }
        let now = markers(&crp.path);
        ensure!(
            now == self.native_markers,
            "Renderer marker changed on disk since open/save; reopen the package"
        );
        let before = geometry_bytes_digest(&crp.expected);
        let after = geometry_bytes_digest(&crp.bytes);
        let preserves = self.marker_semantics_preserved();
        for (i, (suffix, prefix)) in GEOMETRY_MARKERS.iter().enumerate() {
            let marker = &now[i];
            ensure!(
                *marker != MarkerState::Unsupported,
                "Unreadable, oversized or non-regular {suffix} marker; refusing to overwrite the package"
            );
            let MarkerState::Bytes(bytes) = marker else {
                continue;
            };
            let before = format!("{prefix} {before}\n").into_bytes();
            let after = format!("{prefix} {after}\n").into_bytes();
            if *bytes == before && preserves {
                writes.push(PreparedSave {
                    kind: SavedResource::Marker(i),
                    write: PendingWrite {
                        path: path(&crp.path, suffix),
                        expected: before,
                        bytes: after,
                    },
                });
            } else {
                ensure!(
                    *bytes != after,
                    "An invalid marker would become valid after this write; remove or verify it explicitly first"
                );
            }
        }
        Ok(())
    }
}
