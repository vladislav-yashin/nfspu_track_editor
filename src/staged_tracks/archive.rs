//! Only the exporter's stored, single-disk ZIP32 layout is accepted.
//! Index the stream before interpreting resources. Every subsequent read
//! must match the bytes covered by the caller's archive digest.
use super::*;
use crate::{
    circuit_gameplay::{Direction, parse_racing_line},
    enhanced_export::{ALTERNATE_README, MANIFEST, Manifest, PACKAGE_ROOT, README, crc32_update},
    fsh_export,
    validation::{self, Diagnostic},
};
use std::io::{Seek, SeekFrom, Write};

pub(super) struct Package {
    pub manifest: Manifest,
    pub warnings: Vec<Diagnostic>,
    pub requires_hd: bool,
    members: BTreeMap<String, Member>,
    source: File,
}

struct Member {
    offset: u64,
    size: u64,
    hash: String,
}

struct Stream {
    source: File,
    hash: Sha256,
    pos: u64,
}

impl Stream {
    fn read(&mut self, bytes: &mut [u8]) -> Result<()> {
        self.source.read_exact(bytes).context("Truncated ZIP")?;
        self.hash.update(&*bytes);
        self.pos += bytes.len() as u64;
        Ok(())
    }

    fn header<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.read(&mut bytes)?;
        Ok(bytes)
    }

    fn index(&mut self) -> Result<(String, BTreeMap<String, Member>)> {
        let length = self.source.metadata()?.len();
        ensure!(
            length <= MAX_TOTAL + MAX_METADATA,
            "ZIP exceeds input limit"
        );
        let mut files = BTreeMap::new();
        let mut names = std::collections::BTreeSet::new();
        let mut expected = Vec::new();
        let mut buffer = vec![0; 65536];
        let mut id = String::new();
        let mut total = 0;
        loop {
            let start = self.pos;
            let signature = self.header::<4>()?;
            if signature == *b"PK\x01\x02" {
                break;
            }
            ensure!(
                signature == *b"PK\x03\x04" && files.len() < MAX_FILES,
                "Invalid ZIP signature or too many entries"
            );
            let local = self.header::<26>()?;
            ensure!(
                local[..6] == [20, 0, 0, 8, 0, 0]
                    && local[24..] == [0, 0]
                    && local[14..18] == local[18..22],
                "Expected editor ZIP32 stored entry without extensions"
            );
            let size = u32::from_le_bytes(local[18..22].try_into()?) as u64;
            let len = u16::from_le_bytes(local[22..24].try_into()?) as usize;
            ensure!(
                len <= 140 && size <= MAX_ENTRY && self.pos + size + len as u64 <= length,
                "Invalid ZIP entry size"
            );
            let mut path = vec![0; len];
            self.read(&mut path)?;
            let path = String::from_utf8(path)?;
            let mut parts = path.split('/');
            ensure!(parts.next() == Some(PACKAGE_ROOT), "Expected CustomTracks");
            let folder = parts.next().context("Missing package folder")?;
            if files.is_empty() {
                id = folder.to_owned();
            }
            let name = parts.next().context("Missing package filename")?;
            plain(name)?;
            ensure!(
                id == folder
                    && parts.next().is_none()
                    && name.len() <= 96
                    && names.insert(name.to_uppercase()),
                "Duplicate or escaping ZIP path {path:?}"
            );
            let limit = match name {
                MANIFEST | README | ALTERNATE_README => MAX_METADATA,
                _ if matches!(
                    name.to_ascii_lowercase().rsplit('.').next(),
                    Some("crp" | "fsh")
                ) =>
                {
                    MAX_ENTRY
                }
                _ => 64 * MIB,
            };
            total += size;
            ensure!(
                size <= limit && total <= MAX_TOTAL,
                "ZIP expansion limit exceeded at {name}"
            );
            let offset = self.pos;
            let mut hash = Sha256::new();
            let mut crc = !0;
            let mut remaining = size;
            while remaining > 0 {
                let n = remaining.min(buffer.len() as u64) as usize;
                self.read(&mut buffer[..n])?;
                hash.update(&buffer[..n]);
                crc = crc32_update(crc, &buffer[..n]);
                remaining -= n as u64;
            }
            ensure!((!crc).to_le_bytes() == local[10..14], "Bad CRC for {name}");
            files.insert(
                name.to_owned(),
                Member {
                    offset,
                    size,
                    hash: hex(&hash.finalize()),
                },
            );
            expected.push((start as u32, local, path));
        }
        let central = self.pos - 4;
        for (index, (start, header, path)) in expected.iter().enumerate() {
            if index > 0 {
                ensure!(
                    self.header::<4>()? == *b"PK\x01\x02",
                    "Missing central entry"
                );
            }
            let entry = self.header::<42>()?;
            ensure!(
                entry[..2] == [20, 0]
                    && entry[2..28] == *header
                    && entry[28..38] == [0; 10]
                    && entry[38..] == start.to_le_bytes(),
                "Inconsistent or unsupported ZIP attributes for {path}"
            );
            let mut actual = vec![0; path.len()];
            self.read(&mut actual)?;
            ensure!(actual == path.as_bytes(), "Inconsistent ZIP name");
        }
        let central_size = self.pos - central;
        let end = self.header::<22>()?;
        let count = (files.len() as u16).to_le_bytes();
        ensure!(
            !files.is_empty()
                && end[..8] == *b"PK\x05\x06\0\0\0\0"
                && end[8..10] == count
                && end[10..12] == count
                && end[12..16] == (central_size as u32).to_le_bytes()
                && end[16..20] == (central as u32).to_le_bytes()
                && end[20..] == [0, 0]
                && self.pos == length
                && self.source.read(&mut [0])? == 0,
            "Invalid ZIP directory or trailing data"
        );
        Ok((id, files))
    }
}

impl Member {
    fn copy(&self, source: &mut File, mut target: impl Write) -> Result<()> {
        source.seek(SeekFrom::Start(self.offset))?;
        let mut input = source.take(self.size);
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 65536];
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            target.write_all(&buffer[..n])?;
        }
        ensure!(
            input.limit() == 0 && hex(&hash.finalize()) == self.hash,
            "ZIP changed while staging"
        );
        Ok(())
    }

    fn bytes(&self, source: &mut File) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        data.try_reserve_exact(self.size as usize)?;
        self.copy(source, &mut data)?;
        Ok(data)
    }
}

impl Package {
    pub fn read(source: File, request: &Install) -> Result<Self> {
        let mut stream = Stream {
            source,
            hash: Sha256::new(),
            pos: 0,
        };
        let (id, members) = stream.index().context(Code("invalid_archive"))?;
        ensure!(
            hex(&stream.hash.finalize()).eq_ignore_ascii_case(&request.sha256),
            Code("digest_mismatch")
        );
        let mut source = stream.source;
        let bytes = members
            .get(MANIFEST)
            .context("Missing manifest.json")?
            .bytes(&mut source)?;
        let manifest = Manifest::parse(std::str::from_utf8(&bytes)?)?;
        ensure!(manifest.id == id, "Manifest ID differs from ZIP folder");
        let mut package = Self {
            manifest,
            members,
            source,
            warnings: Vec::new(),
            requires_hd: false,
        };
        package.validate(request.profile)?;
        Ok(package)
    }

    fn validate(&mut self, profile: Profile) -> Result<()> {
        let metadata = self.manifest.metadata();
        let check = || -> Result<()> {
            ensure!(
                profile != Profile::Legacy || metadata.track_type.is_none(),
                "Profile does not support track_type"
            );
            ensure!(
                matches!(profile, Profile::Enhanced | Profile::Hd)
                    || metadata.accelerate_rendering.is_none(),
                "Profile does not support accelerate_rendering"
            );
            Ok(())
        };
        check().context(Code("incompatible_loader"))?;
        let mut expected = std::collections::BTreeSet::from([MANIFEST]);
        let mut expanded = 0;
        for (native, name) in self.manifest.files() {
            plain(name)?;
            expected.insert(name);
            let member = self
                .members
                .get(name)
                .with_context(|| format!("Missing resource {name}"))?;
            let track_fsh = native == crate::import::package_track_path(&self.manifest.id, ".fsh");
            let crp = native.extension().is_some_and(|ext| ext == "crp");
            if !track_fsh && !crp {
                ensure!(
                    member.size <= 64 * MIB,
                    "Resource limit exceeded for {name}"
                );
            }
            if crp {
                for (suffix, prefix) in crate::enhanced_export::GEOMETRY_MARKERS {
                    let marker = format!("{name}.{suffix}");
                    if let Some((key, sidecar)) = self.members.get_key_value(&marker) {
                        let text = format!("{prefix} {}\n", member.hash);
                        ensure!(
                            sidecar.size == text.len() as u64
                                && sidecar.bytes(&mut self.source)? == text.as_bytes(),
                            "Invalid geometry marker {marker}"
                        );
                        expected.insert(key.as_str());
                    }
                }
            }
            let data = member.bytes(&mut self.source)?;
            let decoded = if (track_fsh || crp) && nfs_formats::refpack::is_refpack(&data) {
                refpack_size(&data).with_context(|| format!("Invalid RefPack resource {name}"))?
            } else {
                member.size
            };
            expanded += decoded;
            ensure!(
                decoded <= MAX_ENTRY && expanded <= MAX_TOTAL,
                "Decoded resource limit exceeded for {name}"
            );
            if track_fsh {
                fsh_export::validate_enhanced_archive(&data)
                    .with_context(|| format!("Invalid track textures {name}"))?;
                self.requires_hd = member.size > fsh_export::CIRCUIT_TEXTURE_BUDGET
                    || decoded > fsh_export::CIRCUIT_TEXTURE_BUDGET
                    || fsh_export::validate_archive(&data).is_err();
                if self.requires_hd {
                    ensure_hd(profile).context(Code("incompatible_loader"))?;
                    if metadata.accelerate_rendering == Some(false) {
                        self.warnings.push(Diagnostic::warning(
                            "native_texture_compatibility",
                            "Verify native renderer compatibility with acceleration disabled",
                        ));
                    }
                }
            }
            if native.extension().is_some_and(|ext| ext == "lsp") {
                let dir = if native == crate::circuit::line_path(&self.manifest.id, false) {
                    Direction::Forward
                } else {
                    Direction::Backward
                };
                parse_racing_line(&data, dir, None)
                    .with_context(|| format!("Invalid racing line {name}"))?;
            }
            let report = validation::check_loader_resource(&native, name, &data);
            ensure!(
                report.publishable,
                "Invalid {name}: {} ({})",
                report.code_summary(),
                report.diagnostics[0].message
            );
            self.warnings.extend(report.diagnostics);
        }
        let readme = if expected
            .iter()
            .any(|name| name.eq_ignore_ascii_case(README))
        {
            ALTERNATE_README
        } else {
            README
        };
        expected.insert(readme);
        ensure!(
            self.members.keys().map(String::as_str).eq(expected),
            "Missing README or undeclared ZIP member"
        );
        Ok(())
    }

    pub fn extract(&mut self, dir: &Dir, files: &mut BTreeMap<String, OwnedFile>) -> Result<()> {
        for (name, member) in &self.members {
            let mut file = dir.file(name, true)?;
            files.insert(
                name.clone(),
                OwnedFile {
                    identity: identity(&file)?,
                    size: member.size,
                    sha256: member.hash.clone(),
                },
            );
            member.copy(&mut self.source, &mut file)?;
            file.sync_all()?;
        }
        Ok(())
    }
}

fn ensure_hd(profile: Profile) -> Result<()> {
    ensure!(
        profile == Profile::Hd,
        "Track textures require HD support (native limits are 64 MiB and 2048 pixels per side)"
    );
    Ok(())
}

// The shared decoder checks the declared length only after expanding the
// stream. Count literal and copy runs first, without allocating the output.
fn refpack_size(data: &[u8]) -> Result<u64> {
    let header = nfs_formats::refpack::read_header(data)?;
    let declared = u64::from(header.uncompressed_size);
    ensure!(
        declared <= MAX_ENTRY,
        "RefPack size exceeds the resource limit"
    );
    let mut pos = header.payload_offset;
    let mut total = 0;
    let byte = |index| {
        data.get(index)
            .copied()
            .context("Truncated RefPack command")
    };
    loop {
        let op = byte(pos)? as usize;
        let (command, literals, copied) = match op {
            0..=0x7f => (2, op & 3, 3 + ((op >> 2) & 7)),
            0x80..=0xbf => (3, (byte(pos + 1)? >> 6) as usize, 4 + (op & 63)),
            0xc0..=0xdf => (4, op & 3, 5 + ((op & 12) << 6) + byte(pos + 3)? as usize),
            0xe0..=0xfb => (1, 4 + 4 * (op & 31), 0),
            _ => (1, op & 3, 0),
        };
        pos += command + literals;
        total += (literals + copied) as u64;
        ensure!(
            pos <= data.len() && total <= declared,
            "RefPack command exceeds input or declared output"
        );
        if op >= 0xfc {
            ensure!(total == declared, "Incorrect RefPack output size");
            return Ok(total);
        }
    }
}

#[test]
fn counted_refpack_output_is_bounded_even_with_a_false_header() {
    let mut bytes = vec![0x10, 0xfb, 0, 0, 7, 0xe0, 1, 2, 3, 4, 0, 0, 0xfc];
    assert_eq!(
        refpack_size(&bytes).unwrap(),
        nfs_formats::refpack::decompress(&bytes).unwrap().len() as u64
    );
    bytes[4] = 4;
    assert!(refpack_size(&bytes).is_err());
    assert!(refpack_size(&bytes[..10]).is_err());
}
