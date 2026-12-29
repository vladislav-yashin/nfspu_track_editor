//! Emit the icon's Win32 resource tree directly as a COFF object.
//! This avoids requiring a separate Windows SDK or MinGW resource compiler.

use object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, pe,
    write::{Object, Relocation},
};

const DIRECTORY: u32 = 0x8000_0000;

fn write_u16(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn directory(data: &mut Vec<u8>, count: u16) -> usize {
    let offset = data.len();
    data.resize(offset + 16 + usize::from(count) * 8, 0);
    write_u16(data, offset + 14, count);
    offset
}

fn directory_entry(
    data: &mut [u8],
    directory: usize,
    index: usize,
    id: u16,
    target: usize,
    child: bool,
) {
    let offset = directory + 16 + index * 8;
    write_u32(data, offset, u32::from(id));
    write_u32(
        data,
        offset + 4,
        u32::try_from(target).unwrap() | if child { DIRECTORY } else { 0 },
    );
}

pub fn icon_object(ico: &[u8], target: &str) -> Vec<u8> {
    let (arch, relocation) = match target {
        "x86_64" => (Architecture::X86_64, pe::IMAGE_REL_AMD64_ADDR32NB),
        "x86" => (Architecture::I386, pe::IMAGE_REL_I386_DIR32NB),
        "aarch64" => (Architecture::Aarch64, pe::IMAGE_REL_ARM64_ADDR32NB),
        _ => panic!("Unsupported Windows architecture: {target}"),
    };
    assert_eq!(&ico[..4], &[0, 0, 1, 0], "Invalid ICO header");
    let count = u16::from_le_bytes(ico[4..6].try_into().unwrap());
    assert!(count > 0 && count <= 256, "Invalid ICO image count");
    let entries_end = 6 + usize::from(count) * 16;
    let entries = &ico[6..entries_end];
    let mut group = ico[..6].to_vec();
    let mut data = Vec::new();
    let root = directory(&mut data, 2);
    let icons = directory(&mut data, count);
    let groups = directory(&mut data, 1);
    directory_entry(&mut data, root, 0, 3, icons, true); // RT_ICON
    directory_entry(&mut data, root, 1, 14, groups, true); // RT_GROUP_ICON

    // The first section holds directories and data entries. Each entry's RVA
    // receives a COFF image-relative relocation to the second section.
    let mut payloads = Vec::new();
    let mut relocations = Vec::new();
    let mut insert = |tree: &mut Vec<u8>, parent, index, id, bytes: &[u8]| {
        let lang = directory(tree, 1);
        directory_entry(tree, parent, index, id, lang, true);
        let entry = tree.len();
        tree.resize(entry + 16, 0);
        directory_entry(tree, lang, 0, 0, entry, false);
        payloads.resize(payloads.len().next_multiple_of(4), 0);
        relocations.push((entry as u64, payloads.len() as i64));
        write_u32(tree, entry + 4, u32::try_from(bytes.len()).unwrap());
        payloads.extend_from_slice(bytes);
    };
    for (index, entry) in entries.as_chunks::<16>().0.iter().enumerate() {
        let id = u16::try_from(index + 1).unwrap();
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        assert!(size > 0 && offset >= entries_end, "Invalid ICO image range");
        let end = offset.checked_add(size).expect("ICO image range overflow");
        insert(&mut data, icons, index, id, &ico[offset..end]);
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    insert(&mut data, groups, 0, 1, &group);

    let mut obj = Object::new(BinaryFormat::Coff, arch, Endianness::Little);
    let tree = obj.add_section(Vec::new(), b".rsrc$01".to_vec(), SectionKind::ReadOnlyData);
    let images = obj.add_section(Vec::new(), b".rsrc$02".to_vec(), SectionKind::ReadOnlyData);
    obj.append_section_data(tree, &data, 4);
    obj.append_section_data(images, &payloads, 4);
    let symbol = obj.section_symbol(images);
    for (offset, addend) in relocations {
        obj.add_relocation(
            tree,
            Relocation {
                offset,
                symbol,
                addend,
                flags: RelocationFlags::Coff { typ: relocation },
            },
        )
        .expect("Cannot relocate icon resource");
    }
    obj.write().expect("Cannot write icon resource object")
}
