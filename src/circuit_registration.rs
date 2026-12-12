use anyhow::{Context, Result, ensure};
use nfs_assets::{GamePaths, track::TrackAssets};
use nfs_formats::{
    career::{TRACK_RECORD_SIZE, parse_track_table},
    loc::LocTable,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub const CATALOGUE: &str = "FEData/Data/nfs5.trk";
pub(crate) const LOCALE: &str = "FEData/Locale/festrings.loc";
pub(crate) const ENHANCED_LOCALE: &str = "GameplayFixes/FEData/Locale/festrings.loc";
pub(crate) const RECORDS: &str = "SaveData/nfs5.trk";
pub(crate) const SELECTOR_OFFSET: u16 = 0x28;
const MANIFEST: &str = "registration/targets.json";

pub type Files = Vec<(PathBuf, Vec<u8>)>;

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub installation: PathBuf,
    /// Override the installation's SaveData directory, for example for an OpenUnleashed profile.
    pub save_directory: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Registration {
    pub directory: PathBuf,
    pub files: Vec<PathBuf>,
}

pub fn prepare(target: &Target, id: &str, directory: PathBuf) -> Result<(Registration, Files)> {
    let root = target
        .installation
        .canonicalize()
        .context("Cannot open registration installation")?;
    let paths = GamePaths { root: root.clone() };
    ensure!(
        !TrackAssets::list(&paths)
            .iter()
            .any(|track| track.eq_ignore_ascii_case(id)),
        "The registration installation already has a track named {id}"
    );
    let catalogue = read(&root.join(CATALOGUE))?;
    let entries = parse_track_table(&catalogue)?;
    ensure!(
        !entries
            .iter()
            .any(|entry| entry.file.eq_ignore_ascii_case(id)),
        "The source track catalogue already includes {id}"
    );
    let primary = read(&root.join(LOCALE))?;
    let override_path = root.join(ENHANCED_LOCALE);
    let enhanced = override_path
        .is_file()
        .then(|| read(&override_path))
        .transpose()?;
    let mut used: BTreeSet<u16> = entries
        .iter()
        .filter_map(|entry| u16::try_from(entry.name_string_id).ok())
        .flat_map(|id| {
            [Some(id), id.checked_add(SELECTOR_OFFSET)]
                .into_iter()
                .flatten()
        })
        .collect();
    for bytes in std::iter::once(&primary).chain(enhanced.iter()) {
        let locale = LocTable::parse(bytes.clone())?;
        used.extend(locale.ids());
    }
    let last = used.last().copied().unwrap_or_default();
    let max_title = u16::MAX - SELECTOR_OFFSET;
    let title = (last.saturating_add(1)..=max_title)
        .chain(1..=last.min(max_title))
        .find(|number| !used.contains(number) && !used.contains(&(number + SELECTOR_OFFSET)))
        .context("No free circuit title and selector IDs")?;
    let name = display_name(id);
    let row = track_record(&catalogue, id, &name, title)?;
    let mut files = vec![
        (
            PathBuf::from(CATALOGUE),
            [catalogue.as_slice(), &row].concat(),
        ),
        (
            PathBuf::from(LOCALE),
            add_title(&primary, title, name.as_bytes()).context(LOCALE)?,
        ),
    ];
    if let Some(enhanced) = enhanced {
        files.push((
            PathBuf::from(ENHANCED_LOCALE),
            add_title(&enhanced, title, name.as_bytes()).context(ENHANCED_LOCALE)?,
        ));
    }
    let records_path = target
        .save_directory
        .as_ref()
        .map_or_else(|| root.join(RECORDS), |save| save.join("nfs5.trk"));
    match fs::read(&records_path) {
        Ok(records) => {
            let updated = append_saved_records(&catalogue, &records, &row)
                .with_context(|| format!("Saved records {}", records_path.display()))?;
            files.push((PathBuf::from(RECORDS), updated));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot read {}", records_path.display()));
        }
    }
    let registration = Registration {
        directory: directory.clone(),
        files: files.iter().map(|(path, _)| path.clone()).collect(),
    };
    for (path, _) in &mut files {
        *path = directory.join(&path);
    }
    Ok((registration, files))
}

pub fn add_targets(
    files: &mut Files,
    registration: &mut Vec<Registration>,
    targets: &[Target],
    id: &str,
    parent: &Path,
) -> Result<()> {
    for (index, target) in targets.iter().enumerate() {
        let root = target.installation.canonicalize()?;
        ensure!(
            !parent.starts_with(&root),
            "Choose a staging directory outside registration installations"
        );
        let directory = PathBuf::from("registration").join(format!("target-{}", index + 1));
        let (target, resources) = prepare(target, id, directory)
            .with_context(|| format!("Registration for {}", root.display()))?;
        registration.push(target);
        files.extend(resources);
    }
    Ok(())
}

pub fn manifest(registration: &[Registration]) -> Result<(PathBuf, Vec<u8>)> {
    Ok((
        PathBuf::from(MANIFEST),
        serde_json::to_vec_pretty(registration)?,
    ))
}

pub(crate) fn display_name(id: &str) -> String {
    id.split('_')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn registrations(root: &Path) -> Result<Vec<Registration>> {
    match fs::read(root.join(MANIFEST)) {
        Ok(bytes) => {
            Ok(serde_json::from_slice(&bytes).context("Invalid circuit registration manifest")?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub fn saved_files(root: &Path, reports: &[Registration]) -> Result<Files> {
    let mut files = Vec::new();
    for report in reports {
        ensure!(
            report.directory.as_os_str().is_empty()
                || (report.directory.parent() == Some(Path::new("registration"))
                    && report
                        .directory
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_prefix("target-"))
                        .is_some_and(|number| number.parse::<usize>().is_ok())),
            "Invalid registration directory in circuit manifest"
        );
        for path in &report.files {
            ensure!(
                [CATALOGUE, LOCALE, ENHANCED_LOCALE, RECORDS]
                    .iter()
                    .any(|known| path == Path::new(known)),
                "Invalid registration resource in circuit manifest"
            );
            let relative = report.directory.join(path);
            files.push((relative.clone(), read(&root.join(relative))?));
        }
    }
    Ok(files)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("Cannot read {}", path.display()))
}

fn track_record(source: &[u8], id: &str, name: &str, title: u16) -> Result<Vec<u8>> {
    let entries = parse_track_table(source)?;
    let reference = entries
        .iter()
        .position(|entry| entry.circuit && entry.lock_mode == 0)
        .context("The source track catalogue has no unlocked circuit")?;
    let number = (1..=i16::MAX as u32)
        .find(|number| !entries.iter().any(|entry| entry.id == *number))
        .context("No free race catalogue ID")?;
    ensure!(
        id.len() <= 19 && name.len() <= 19,
        "Circuit name does not fit the track catalogue"
    );
    let mut entry = source[reference * TRACK_RECORD_SIZE..][..TRACK_RECORD_SIZE].to_vec();
    entry[0..4].copy_from_slice(&number.to_le_bytes());
    entry[4..8].copy_from_slice(&u32::from(title).to_le_bytes());
    entry[0x08..0x30].fill(0);
    entry[0x08..0x08 + id.len()].copy_from_slice(id.as_bytes());
    entry[0x30..0x44].fill(0);
    entry[0x30..0x30 + name.len()].copy_from_slice(name.as_bytes());
    entry[0x1ae..].fill(0);
    let parsed = parse_track_table(&entry)?;
    ensure!(
        parsed[0].file == id && parsed[0].circuit,
        "Generated track record did not round-trip"
    );
    Ok(entry)
}

fn append_saved_records(catalogue: &[u8], saved: &[u8], row: &[u8]) -> Result<Vec<u8>> {
    let base = parse_track_table(catalogue)?;
    let records = parse_track_table(saved)?;
    ensure!(
        base.len() == records.len()
            && base
                .iter()
                .zip(&records)
                .all(|(a, b)| a.id == b.id && a.file.eq_ignore_ascii_case(&b.file)),
        "Saved track IDs and order differ from the installation catalogue"
    );
    Ok([saved, row].concat())
}

fn word(bytes: &[u8], offset: usize) -> Result<usize> {
    let field = bytes
        .get(offset..offset + 4)
        .context("Truncated locale field")?;
    Ok(u32::from_le_bytes(field.try_into()?) as usize)
}

fn set_word(bytes: &mut [u8], offset: usize, value: usize) -> Result<()> {
    bytes[offset..offset + 4].copy_from_slice(&u32::try_from(value)?.to_le_bytes());
    Ok(())
}

fn add_title(source: &[u8], title: u16, name: &[u8]) -> Result<Vec<u8>> {
    let table = LocTable::parse(source.to_vec())?;
    let langs = table.language_count();
    let index = word(source, 4)?;
    let index_end = index
        .checked_add(word(source, index + 4)?)
        .context("Locale index overflow")?;
    let count = word(source, index + 8)?;
    ensure!(
        langs > 0
            && word(source, 8)? & 1 == 1
            && index >= 16 + usize::from(langs) * 4
            && index_end <= source.len()
            && source.get(index..index + 4) == Some(b"LOCI")
            && index_end == index + 16 + count * 4,
        "Unsupported FE string index layout"
    );
    let pairs = table.index();
    ensure!(
        pairs.windows(2).all(|pair| pair[0].0 <= pair[1].0)
            && !pairs
                .iter()
                .any(|pair| [title, title + SELECTOR_OFFSET].contains(&pair.0)),
        "FE string IDs are unsorted or collide with the circuit title"
    );
    let mut output = source[..index + 16].to_vec();
    set_word(&mut output, index + 4, 16 + (count + 2) * 4)?;
    set_word(&mut output, index + 8, count + 2)?;

    let first = table
        .block_offset(0)
        .context("Missing first locale block")? as usize;
    ensure!(
        first >= index_end && first <= source.len(),
        "Locale language overlaps its index"
    );
    let new_slot = u16::try_from(word(source, first + 12)?).context("FE string table is full")?;
    let mut pairs = pairs;
    pairs.extend([(title, new_slot), (title + SELECTOR_OFFSET, new_slot)]);
    pairs.sort_by_key(|pair| pair.0);
    for (id, slot) in pairs {
        output.extend(id.to_le_bytes());
        output.extend(slot.to_le_bytes());
    }
    let mut previous = index_end;
    for lang in 0..langs {
        let start = table
            .block_offset(lang)
            .context("Missing locale language pointer")? as usize;
        let size = word(source, start + 4)?;
        let data_start = 16 + usize::from(new_slot) * 4;
        ensure!(
            start >= previous
                && start + size <= source.len()
                && size >= data_start
                && word(source, start + 12)? == usize::from(new_slot)
                && source.get(start..start + 4) == Some(b"LOCL"),
            "Unsupported FE string language block {lang}"
        );
        output.extend_from_slice(&source[previous..start]);
        let at = output.len();
        set_word(&mut output, 16 + usize::from(lang) * 4, at)?;
        output.extend_from_slice(&source[start..start + 16]);
        let size_out = (size + 4 + name.len() + 1).next_multiple_of(4);
        set_word(&mut output, at + 4, size_out)?;
        set_word(&mut output, at + 12, usize::from(new_slot) + 1)?;
        for slot in 0..usize::from(new_slot) {
            let pointer = word(source, start + 16 + slot * 4)?;
            ensure!(
                (data_start..size).contains(&pointer),
                "FE string offset outside language block {lang}"
            );
            output.extend(u32::try_from(pointer + 4)?.to_le_bytes());
        }
        output.extend(u32::try_from(size + 4)?.to_le_bytes());
        output.extend_from_slice(&source[start + data_start..start + size]);
        output.extend_from_slice(name);
        output.resize(at + size_out, 0);
        previous = start + size;
    }
    output.extend_from_slice(&source[previous..]);
    let mut verified = LocTable::parse(output.clone())?;
    for lang in 0..langs {
        verified.set_language(lang);
        for id in [title, title + SELECTOR_OFFSET] {
            ensure!(
                verified.get(u32::from(id)) == Some(name),
                "Circuit name did not round-trip in language {lang}"
            );
        }
    }
    Ok(output)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn locale(id: u16, strings: [&[u8]; 2]) -> Vec<u8> {
        let mut bytes = vec![0; 24];
        bytes[..4].copy_from_slice(b"LOCH");
        set_word(&mut bytes, 4, 24).unwrap();
        set_word(&mut bytes, 8, 1).unwrap();
        bytes[12..14].copy_from_slice(&2u16.to_le_bytes());
        bytes.extend(b"LOCI");
        bytes.extend(20u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(id.to_le_bytes());
        bytes.extend([0; 2]);
        for (language, string) in strings.into_iter().enumerate() {
            let offset = bytes.len();
            set_word(&mut bytes, 16 + 4 * language, offset).unwrap();
            bytes.extend(b"LOCL");
            bytes.extend(u32::try_from(21 + string.len()).unwrap().to_le_bytes());
            bytes.extend([0; 4]);
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(20u32.to_le_bytes());
            bytes.extend(string);
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn registration_keeps_catalogue_records_and_both_locale_tables() {
        let installation = tempfile::tempdir().unwrap();
        let root = installation.path();
        let mut catalogue = vec![0; TRACK_RECORD_SIZE];
        catalogue[0] = 1;
        catalogue[4] = 5;
        catalogue[8..13].copy_from_slice(b"stock");
        catalogue[0x6e] = 1;
        let mut saves = catalogue.clone();
        saves[0x94] = 123;
        for (file, bytes) in [
            (CATALOGUE, catalogue.clone()),
            (LOCALE, locale(5, [b"Base", b"Origine"])),
            (ENHANCED_LOCALE, locale(60, [b"Enhanced", b"Ameliore"])),
            ("profile/nfs5.trk", saves.clone()),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let target = Target {
            installation: root.into(),
            save_directory: Some(root.join("profile")),
        };
        let (registration, files) = prepare(&target, "test_track", PathBuf::new()).unwrap();
        assert_eq!(registration.files.len(), 4);
        let files: std::collections::BTreeMap<_, _> = files.into_iter().collect();
        let published = &files[Path::new(CATALOGUE)];
        let records = &files[Path::new(RECORDS)];
        assert_eq!(published[..TRACK_RECORD_SIZE], catalogue);
        assert_eq!(records[..TRACK_RECORD_SIZE], saves);
        assert_eq!(published[TRACK_RECORD_SIZE..], records[TRACK_RECORD_SIZE..]);
        let entries = parse_track_table(published).unwrap();
        assert_eq!(entries[1].id, 2);
        let title = entries[1].name_string_id;
        assert!(title > 60);
        for (file, old_id, old_strings) in [
            (LOCALE, 5, [b"Base".as_slice(), b"Origine".as_slice()]),
            (
                ENHANCED_LOCALE,
                60,
                [b"Enhanced".as_slice(), b"Ameliore".as_slice()],
            ),
        ] {
            let mut strings = LocTable::parse(files[Path::new(file)].clone()).unwrap();
            for (language, existing) in old_strings.into_iter().enumerate() {
                strings.set_language(language as u16);
                assert_eq!(strings.get(old_id), Some(existing));
                assert_eq!(strings.get(title), Some(b"Test Track".as_slice()));
                assert_eq!(
                    strings.get(title + u32::from(SELECTOR_OFFSET)),
                    Some(b"Test Track".as_slice())
                );
            }
        }
        assert!(prepare(&target, "stock", PathBuf::new()).is_err());
        saves[0] = 42;
        fs::write(root.join("profile/nfs5.trk"), saves).unwrap();
        assert!(
            prepare(&target, "other", PathBuf::new())
                .unwrap_err()
                .to_string()
                .contains("Saved records")
        );
    }
}
