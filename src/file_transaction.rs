use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};

const STAGING_PREFIX: &str = ".track-editor-save-";
const JOURNAL_NAME: &str = "journal.json";
const JOURNAL_VERSION: u32 = 1;

pub struct PendingWrite {
    pub path: PathBuf,
    pub expected: Vec<u8>,
    pub bytes: Vec<u8>,
}

/// A save journal that still needs the recovery writer.
#[derive(Debug)]
pub struct RecoveryPending {
    pub journal: PathBuf,
}

impl std::fmt::Display for RecoveryPending {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "A previous save of this track was interrupted. Open it in the desktop editor to restore the previous files before retrying: {}",
            self.journal.display()
        )
    }
}

impl std::error::Error for RecoveryPending {}

#[derive(Deserialize, Serialize)]
struct Journal {
    version: u32,
    entries: Vec<JournalEntry>,
}

#[derive(Deserialize, Serialize)]
struct JournalEntry {
    target: PathBuf,
    backup: String,
}

struct Staging {
    path: PathBuf,
    keep: bool,
}

impl Staging {
    fn create(track_dir: &Path) -> Result<Self> {
        let path = Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(track_dir)
            .context("Cannot create save staging directory")?
            .keep();
        Ok(Self { path, keep: false })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub fn save<'a>(
    installation: &Path,
    writes: impl IntoIterator<Item = &'a PendingWrite>,
) -> Result<Vec<PathBuf>> {
    let writes: Vec<_> = writes.into_iter().collect();
    if writes.is_empty() {
        return Ok(Vec::new());
    }
    let installation = installation
        .canonicalize()
        .context("Cannot open the active installation")?;
    let mut targets = Vec::with_capacity(writes.len());
    for write in &writes {
        let target = write
            .path
            .canonicalize()
            .with_context(|| format!("Cannot open {}", write.path.display()))?;
        ensure!(
            target.starts_with(&installation),
            "Resource resolves outside the active installation"
        );
        let on_disk =
            fs::read(&target).with_context(|| format!("Cannot read {}", write.path.display()))?;
        ensure!(
            on_disk == write.expected,
            "{}: Resource changed on disk since it was opened or saved",
            write.path.display()
        );
        let relative = target
            .strip_prefix(&installation)
            .context("Resource is outside the active installation")?
            .to_owned();
        ensure!(
            is_safe_relative(&relative),
            "Resource has an invalid relative path"
        );
        targets.push((target, relative));
    }

    let track_dir = targets[0].0.parent().context("Invalid resource path")?;
    let staging = Staging::create(track_dir)?;
    let journal = Journal {
        version: JOURNAL_VERSION,
        entries: targets
            .iter()
            .enumerate()
            .map(|(index, (_, target))| JournalEntry {
                target: target.clone(),
                backup: format!("backup-{index}"),
            })
            .collect(),
    };
    let journal_path = staging.path.join(JOURNAL_NAME);
    write_new(&journal_path, &serde_json::to_vec_pretty(&journal)?)?;

    let mut files = Vec::with_capacity(writes.len());
    for write in &writes {
        let mut file =
            NamedTempFile::new_in(&staging.path).context("Cannot create a temporary save file")?;
        file.write_all(&write.bytes)
            .context("Cannot write a temporary save file")?;
        file.as_file()
            .sync_all()
            .context("Cannot flush a temporary save file")?;
        files.push(file);
    }
    for (index, write) in writes.iter().enumerate() {
        write_new(
            &staging.path.join(format!("backup-{index}")),
            &write.expected,
        )
        .with_context(|| format!("Cannot back up {}", write.path.display()))?;
    }

    for (index, file) in files.into_iter().enumerate() {
        if let Err(error) = file.persist(&targets[index].0) {
            drop(error.file);
            return rollback_after_failure(
                installation.as_path(),
                staging,
                &journal,
                index,
                anyhow!(
                    "Cannot replace {}: {}",
                    targets[index].0.display(),
                    error.error
                ),
            );
        }
    }

    if let Err(error) = fs::remove_file(&journal_path) {
        return rollback_after_failure(
            installation.as_path(),
            staging,
            &journal,
            targets.len(),
            anyhow!("Cannot complete the save transaction: {error}"),
        );
    }
    Ok(targets.into_iter().map(|(target, _)| target).collect())
}

fn rollback_after_failure(
    installation: &Path,
    mut staging: Staging,
    journal: &Journal,
    published: usize,
    error: anyhow::Error,
) -> Result<Vec<PathBuf>> {
    if let Err(rollback) = rollback(installation, &staging, &journal.entries[..published]) {
        staging.keep = true;
        return Err(anyhow!(
            "{error:#}; restoring the previous files also failed: {rollback:#}. Recovery data is in {}",
            staging.path.display()
        ));
    }
    Err(anyhow!("{error:#}; the previous files were restored"))
}

fn rollback(installation: &Path, staging: &Staging, entries: &[JournalEntry]) -> Result<()> {
    for entry in entries {
        let target = safe_join(installation, &entry.target)?;
        let backup = staging.path.join(&entry.backup);
        ensure!(
            backup.exists(),
            "Missing save backup for {}",
            target.display()
        );
        fs::copy(&backup, &target)
            .with_context(|| format!("Cannot restore {}", target.display()))?;
        flush(&target)?;
    }
    Ok(())
}

fn flush(path: &Path) -> Result<()> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("Cannot reopen {}", path.display()))?
        .sync_all()
        .with_context(|| format!("Cannot flush {}", path.display()))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("Cannot create {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("Cannot write {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("Cannot flush {}", path.display()))
}

/// Reports a save journal without restoring it or removing any staging data.
pub fn pending_recovery(track_dir: &Path) -> Result<Option<RecoveryPending>> {
    let track_dir = track_dir
        .canonicalize()
        .with_context(|| format!("Cannot open {}", track_dir.display()))?;
    let mut journals = Vec::new();
    for entry in
        fs::read_dir(&track_dir).with_context(|| format!("Cannot list {}", track_dir.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry
                .file_name()
                .to_string_lossy()
                .starts_with(STAGING_PREFIX)
        {
            continue;
        }
        let journal = entry.path().join(JOURNAL_NAME);
        if inspect_journal(&journal)? {
            journals.push(journal);
        }
    }
    journals.sort();
    Ok(journals
        .into_iter()
        .next()
        .map(|journal| RecoveryPending { journal }))
}

/// A missing journal is absent; any other inspection failure must surface so the
/// probe cannot silently treat an unreadable journal as a safe state.
fn inspect_journal(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("Cannot inspect {}", path.display())),
    }
}

pub fn recover(installation: &Path, track_dir: &Path) -> Result<bool> {
    let installation = installation
        .canonicalize()
        .context("Cannot open the active installation")?;
    let track_dir = track_dir
        .canonicalize()
        .with_context(|| format!("Cannot open {}", track_dir.display()))?;
    let mut recovered = false;
    for entry in
        fs::read_dir(&track_dir).with_context(|| format!("Cannot list {}", track_dir.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry
                .file_name()
                .to_string_lossy()
                .starts_with(STAGING_PREFIX)
        {
            continue;
        }
        let staging = entry.path();
        let journal_path = staging.join(JOURNAL_NAME);
        if !journal_path.exists() {
            fs::remove_dir_all(&staging)
                .with_context(|| format!("Cannot remove {}", staging.display()))?;
            continue;
        }
        let journal: Journal = serde_json::from_slice(
            &fs::read(&journal_path)
                .with_context(|| format!("Cannot read {}", journal_path.display()))?,
        )
        .with_context(|| format!("Cannot parse {}", journal_path.display()))?;
        ensure!(
            journal.version == JOURNAL_VERSION,
            "Unsupported save journal version in {}",
            journal_path.display()
        );
        for item in &journal.entries {
            let target = safe_join(&installation, &item.target)?;
            let backup = staging.join(&item.backup);
            if backup.exists() {
                fs::copy(&backup, &target)
                    .with_context(|| format!("Cannot restore {}", target.display()))?;
                flush(&target)?;
            }
        }
        fs::remove_file(&journal_path)
            .with_context(|| format!("Cannot remove {}", journal_path.display()))?;
        fs::remove_dir_all(&staging)
            .with_context(|| format!("Cannot remove {}", staging.display()))?;
        recovered = true;
    }
    Ok(recovered)
}

fn safe_join(root: &Path, relative: &Path) -> Result<PathBuf> {
    ensure!(
        is_safe_relative(relative),
        "Save journal contains an invalid path"
    );
    Ok(root.join(relative))
}

fn is_safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Publish a fully written snapshot, allowing Windows to release transient file handles.
pub fn publish_snapshot(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<()> {
    for delay in [20, 50, 100] {
        match std::fs::rename(source, destination) {
            Err(error) if cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    std::fs::rename(source, destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn writes(root: &Path) -> Vec<PendingWrite> {
        vec![
            PendingWrite {
                path: root.join("GameData/Track/one.bin"),
                expected: b"old one".to_vec(),
                bytes: b"new one".to_vec(),
            },
            PendingWrite {
                path: root.join("GameData/Track/two.bin"),
                expected: b"old two".to_vec(),
                bytes: b"new two".to_vec(),
            },
        ]
    }

    fn setup() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("GameData/Track/one.bin"), b"old one");
        write(&root.path().join("GameData/Track/two.bin"), b"old two");
        root
    }

    #[test]
    fn saves_all_files_and_removes_the_journal() {
        let root = setup();
        let saved = save(root.path(), &writes(root.path())).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(
            fs::read(root.path().join("GameData/Track/one.bin")).unwrap(),
            b"new one"
        );
        assert_eq!(
            fs::read(root.path().join("GameData/Track/two.bin")).unwrap(),
            b"new two"
        );
        assert!(
            fs::read_dir(root.path().join("GameData/Track"))
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(STAGING_PREFIX))
        );
    }

    #[test]
    fn a_conflict_writes_nothing() {
        let root = setup();
        let mut pending = writes(root.path());
        pending[1].expected = b"unexpected".to_vec();
        assert!(save(root.path(), &pending).is_err());
        assert_eq!(
            fs::read(root.path().join("GameData/Track/one.bin")).unwrap(),
            b"old one"
        );
        assert_eq!(
            fs::read(root.path().join("GameData/Track/two.bin")).unwrap(),
            b"old two"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_late_replacement_failure_restores_published_files() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = setup();
        let second = root.path().join("GameData/Track/two.bin");
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&second)
            .unwrap();
        let error = save(root.path(), &writes(root.path())).unwrap_err();
        assert!(format!("{error:#}").contains("previous files were restored"));
        assert_eq!(
            fs::read(root.path().join("GameData/Track/one.bin")).unwrap(),
            b"old one"
        );
        assert_eq!(fs::read(&second).unwrap(), b"old two");
        drop(locked);
    }

    #[test]
    fn recovery_restores_a_partial_transaction() {
        let root = setup();
        let track = root.path().join("GameData/Track");
        let staging = track.join(format!("{STAGING_PREFIX}test"));
        fs::create_dir_all(&staging).unwrap();
        write(&staging.join("backup-0"), b"old one");
        write(&track.join("one.bin"), b"partial");
        write(
            &staging.join(JOURNAL_NAME),
            &serde_json::to_vec(&Journal {
                version: JOURNAL_VERSION,
                entries: vec![JournalEntry {
                    target: PathBuf::from("GameData/Track/one.bin"),
                    backup: "backup-0".into(),
                }],
            })
            .unwrap(),
        );

        assert!(recover(root.path(), &track).unwrap());
        assert_eq!(fs::read(track.join("one.bin")).unwrap(), b"old one");
        assert!(!staging.exists());
    }

    #[test]
    fn recovery_ignores_staging_without_a_journal() {
        let root = setup();
        let track = root.path().join("GameData/Track");
        let staging = track.join(format!("{STAGING_PREFIX}test"));
        fs::create_dir_all(&staging).unwrap();
        assert!(!recover(root.path(), &track).unwrap());
        assert!(!staging.exists());
    }

    #[test]
    fn probing_ignores_staging_without_a_journal_and_removes_nothing() {
        let root = setup();
        let track = root.path().join("GameData/Track");
        let staging = track.join(format!("{STAGING_PREFIX}test"));
        fs::create_dir_all(&staging).unwrap();
        assert!(pending_recovery(&track).unwrap().is_none());
        assert!(staging.exists());
    }

    #[test]
    fn probing_surfaces_inspection_errors_instead_of_treating_them_as_absence() {
        let error = inspect_journal(Path::new("unreadable\0journal.json")).unwrap_err();
        assert!(format!("{error:#}").contains("Cannot inspect"), "{error:#}");
    }
}
