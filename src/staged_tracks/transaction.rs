use super::*;
use crate::enhanced_export::{LOADER, MANIFEST, PACKAGE_ROOT};
use serde_json::{Value, json};
use std::io::Write;
use uuid::Uuid;

// The filename is the journal state. The synced receipt itself never changes.
// pending -> active -> removing -> deleting -> absent.
struct Store<'a> {
    roots: &'a Roots,
    state: Dir,
    tracks: Dir,
    _lock: File,
}

fn step(_name: &str) -> Result<()> {
    #[cfg(test)]
    ensure!(
        !FAIL_POINT.with(|fail| fail.get() == _name),
        "Interrupted at {_name}"
    );
    Ok(())
}

#[cfg(test)]
thread_local! {pub(super) static FAIL_POINT:std::cell::Cell<&'static str>=const { std::cell::Cell::new("") };}

fn token(value: &str) -> Result<()> {
    ensure!(
        Uuid::parse_str(value)?.to_string() == value,
        "Invalid receipt"
    );
    Ok(())
}

fn read_small(dir: &Dir, name: &str) -> Result<(String, String)> {
    let file = dir.file(name, false)?;
    let id = identity(&file)?;
    let mut text = String::new();
    file.take(MAX_METADATA + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_METADATA, "Oversized metadata");
    Ok((text, id))
}

impl<'a> Store<'a> {
    fn open(roots: &'a Roots) -> Result<Self> {
        let state = roots.root.ensure_dir(STATE)?;
        let lock = state
            .file("lock", true)
            .or_else(|_| state.file("lock", false))?;
        lock.try_lock().context(Code("staging_busy"))?;
        let tracks = roots.root.ensure_dir(PACKAGE_ROOT)?;
        let store = Self {
            roots,
            state,
            tracks,
            _lock: lock,
        };
        store.recover().context(Code("recovery_conflict"))?;
        Ok(store)
    }

    fn load(&self, receipt: &str, phase: &str) -> Result<(Receipt, String)> {
        token(receipt)?;
        let (json, id) = read_small(&self.state, &format!("{receipt}.{phase}"))?;
        let record: Receipt = serde_json::from_str(&json)?;
        plain(&record.track_id)?;
        ensure!(
            record.receipt == receipt
                && record.root == self.roots.path
                && record.root_identity == self.roots.root.id()?
                && record.files.contains_key(MANIFEST)
                && record.files.len() <= MAX_FILES,
            "Receipt does not match this staging root"
        );
        for (name, file) in &record.files {
            plain(name)?;
            ensure!(
                file.size <= MAX_ENTRY && file.sha256.len() == 64,
                "Invalid file inventory"
            );
        }
        Ok((record, id))
    }

    fn transition(&self, r: &Receipt, id: &str, from: &str, to: &str) -> Result<()> {
        self.state.move_to(
            &format!("{}.{from}", r.receipt),
            &self.state,
            &format!("{}.{to}", r.receipt),
            id,
            false,
        )
    }

    fn recover(&self) -> Result<()> {
        for name in self.state.names()? {
            let Some((key, phase)) = name.rsplit_once('.') else {
                continue;
            };
            if !matches!(phase, "tmp" | "pending" | "removing" | "deleting") || token(key).is_err()
            {
                continue;
            }
            let (r, id) = self.load(key, phase)?;
            let private = self.state.names()?.iter().any(|name| name == key);
            match phase {
                "tmp" | "pending" if private => {
                    r.verify(&self.state.child(key)?, false)?;
                    self.transition(&r, &id, phase, "deleting")?;
                    self.finish(&r, &id)?;
                }
                "pending" | "removing" if !private => {
                    r.verify(&self.tracks.child(&r.track_id)?, false)?;
                    self.transition(&r, &id, phase, "active")?;
                }
                "removing" => self.commit_removal(&r, &id)?,
                "deleting" => self.finish(&r, &id)?,
                _ => anyhow::bail!("Incomplete staging transaction {name}"),
            }
        }
        Ok(())
    }

    fn available(&self, track: &str) -> Result<()> {
        for name in self.tracks.names()? {
            ensure!(
                !name
                    .trim_end_matches(['.', ' '])
                    .eq_ignore_ascii_case(track),
                "Destination {track} exists"
            );
            let Ok(dir) = self.tracks.child(&name) else {
                continue;
            };
            if let Some(filename) = dir
                .names()?
                .iter()
                .find(|f| f.eq_ignore_ascii_case(MANIFEST))
            {
                let (json, _) = read_small(&dir, filename)?;
                let manifest: Value = serde_json::from_str(json.trim_start_matches('\u{feff}'))?;
                ensure!(
                    !manifest["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(track)),
                    "Track ID {track} already used by {name}"
                );
            }
        }
        for name in self.state.names()? {
            if let Some(key) = name.strip_suffix(".active") {
                ensure!(
                    !self
                        .load(key, "active")?
                        .0
                        .track_id
                        .eq_ignore_ascii_case(track),
                    "Track ID already managed"
                );
            }
        }
        Ok(())
    }

    fn publish(&self, package: &mut archive::Package) -> Result<Receipt> {
        let key = Uuid::new_v4().to_string();
        let private = self.state.create_dir(&key)?;
        let mut r = Receipt {
            root: self.roots.path.clone(),
            root_identity: self.roots.root.id()?,
            directory_identity: private.id()?,
            track_id: package.manifest.id.clone(),
            receipt: key.clone(),
            files: BTreeMap::new(),
        };
        if let Err(error) = package.extract(&private, &mut r.files) {
            for (name, file) in &r.files {
                private.remove_owned(name, file)?;
            }
            drop(private);
            self.state.remove(&key, &r.directory_identity, true)?;
            return Err(error);
        }
        r.verify(&private, false)?;
        drop(private);
        let mut file = self.state.file(&format!("{key}.tmp"), true)?;
        let id = identity(&file)?;
        file.write_all(&serde_json::to_vec(&r)?)?;
        file.sync_all()?;
        drop(file);
        step("prepared")?;
        self.transition(&r, &id, "tmp", "pending")?;
        step("pending")?;
        self.available(&r.track_id)
            .context(Code("destination_conflict"))?;
        r.verify(&self.state.child(&key)?, false)?;
        self.state
            .move_to(&key, &self.tracks, &r.track_id, &r.directory_identity, true)
            .context(Code("destination_conflict"))?;
        step("published")?;
        r.verify(&self.tracks.child(&r.track_id)?, false)?;
        self.transition(&r, &id, "pending", "active")?;
        step("active")?;
        Ok(r)
    }

    fn remove(&self, request: &Uninstall) -> Result<()> {
        let (r, id) = self.load(&request.receipt, "active")?;
        ensure!(
            r.track_id == request.track_id,
            "Track ID does not match receipt"
        );
        r.verify(&self.tracks.child(&r.track_id)?, false)?;
        step("verified")?;
        self.transition(&r, &id, "active", "removing")?;
        step("removing")?;
        self.tracks.move_to(
            &r.track_id,
            &self.state,
            &r.receipt,
            &r.directory_identity,
            true,
        )?;
        step("quarantined")?;
        self.commit_removal(&r, &id)
    }

    fn commit_removal(&self, r: &Receipt, id: &str) -> Result<()> {
        r.verify(&self.state.child(&r.receipt)?, false)?;
        self.transition(r, id, "removing", "deleting")?;
        step("deleting")?;
        self.finish(r, id)
    }

    fn finish(&self, r: &Receipt, id: &str) -> Result<()> {
        if self.state.names()?.contains(&r.receipt) {
            let dir = self.state.child(&r.receipt)?;
            r.verify(&dir, true)?;
            for name in dir.names()? {
                let file = r.files.get(&name).context("Foreign file in quarantine")?;
                dir.remove_owned(&name, file)?;
                step("file_removed")?;
            }
            drop(dir);
            self.state.remove(&r.receipt, &r.directory_identity, true)?;
        }
        step("removed")?;
        self.state
            .remove(&format!("{}.deleting", r.receipt), id, false)?;
        step("retired")
    }
}

impl OwnedFile {
    pub(super) fn verify_bytes(&self, file: &mut File, name: &str) -> Result<()> {
        ensure!(
            identity(file)? == self.identity
                && file.metadata()?.len() == self.size
                && digest(file, self.size)? == self.sha256,
            "Changed file {name}"
        );
        Ok(())
    }
}

impl Receipt {
    fn verify(&self, dir: &Dir, partial: bool) -> Result<()> {
        ensure!(
            dir.id()? == self.directory_identity,
            "Replaced package directory"
        );
        let names = dir.names()?;
        ensure!(
            partial || names.len() == self.files.len(),
            "Package inventory changed"
        );
        for name in names {
            self.files
                .get(&name)
                .with_context(|| format!("Unexpected file {name}"))?
                .verify_bytes(&mut dir.file(&name, false)?, &name)?;
        }
        Ok(())
    }
}

pub(crate) fn install(
    config: Option<&Config>,
    game: Option<&Path>,
    request: Install,
) -> Result<Value> {
    request.check().context(Code("invalid_input"))?;
    let roots = Roots::open(config, game).context(Code("staging_configuration"))?;
    let store = Store::open(&roots)?;
    let file = roots
        .inbox
        .file(&request.filename, false)
        .context(Code("inbox_error"))?;
    let mut package = archive::Package::read(file, &request)?;
    store
        .available(&package.manifest.id)
        .context(Code("destination_conflict"))?;
    let metadata = package.manifest.metadata();
    let hint = game
        .filter(|root| root.join(LOADER).is_file())
        .map(crate::track_loader::supports_track_type);
    let r = store.publish(&mut package)?;
    Ok(json!({
        "code":"installed","track_id":r.track_id,"receipt":r.receipt,
        "package_path":format!("{PACKAGE_ROOT}/{}/",r.track_id),"warnings":package.warnings,
        "profile":request.profile,"compatibility":{"schema":1,"track_type":metadata.track_type,
            "accelerate_rendering":metadata.accelerate_rendering,"requires_hd":package.requires_hd,
            "track_type_hint":hint},
        "prerequisites":["Porsche Unleashed PC v3.5","NFS5 Enhanced",LOADER]
    }))
}

pub(crate) fn uninstall(
    config: Option<&Config>,
    game: Option<&Path>,
    request: Uninstall,
) -> Result<Value> {
    let roots = Roots::open(config, game).context(Code("staging_configuration"))?;
    let store = Store::open(&roots)?;
    store.remove(&request).context(Code("ownership_conflict"))?;
    Ok(json!({"code":"uninstalled","track_id":request.track_id}))
}
