//! Stream-slot bindings of a track's render methods.
//!
//! A CRP primitive descriptor names its vertex stream by the slot its material's
//! render method owns for it: an index into the method's key table, the sorted,
//! de-duplicated op keys of its `RMth` record (what [`RenderMethod::resolve`]
//! reads back). The bindings are data-driven: every method's kind-to-slot
//! mapping comes from the native primitives that already use that method in the
//! same CRP, so a new primitive can be written with the slots its material
//! actually drives.

use anyhow::{Context, Result, anyhow};
use nfs_formats::crp::{
    Article, Base, Crp, Material, NO_SLOT, PrimitiveRecord, RenderMethod, stream_kind, tags,
};
use std::collections::{BTreeMap, BTreeSet};

/// The stream kinds a primitive descriptor can name.
const STREAM_KINDS: [u16; 4] = [
    stream_kind::VT,
    stream_kind::NM,
    stream_kind::UV,
    stream_kind::DF,
];

/// The stream slots of one render method, resolved from the native primitives
/// that use it, together with the method's key table.
#[derive(Debug)]
pub(crate) struct StreamSlots {
    method: RenderMethod,
    keys: Vec<u32>,
    slots: BTreeMap<u16, u32>,
}

impl StreamSlots {
    /// The slot the method writes the stream of `kind` to; `None` when it does
    /// not bind that kind.
    pub(crate) fn slot(&self, kind: u16) -> Option<u32> {
        self.slots.get(&kind).copied()
    }

    /// The number of distinct op keys in the method's key table.
    pub(crate) fn key_count(&self) -> usize {
        self.keys.len()
    }
}

/// Every render method's stream-slot binding in one CRP, plus the op key each
/// stream kind stands for, learned from the methods that bind it.
#[derive(Default)]
pub(crate) struct StreamBindings {
    methods: BTreeMap<String, StreamSlots>,
    unusable: BTreeMap<String, String>,
    /// The op keys the CRP's methods associate with each stream kind. A kind
    /// whose methods disagree keeps every learned value, so the consumption
    /// check never silently accepts one of them; a kind no method binds is
    /// absent.
    keys: BTreeMap<u16, BTreeSet<u32>>,
}

impl StreamBindings {
    /// Derives every render method's binding from the native primitives of
    /// `crp`. A method without consistent in-range native evidence, or without
    /// both a VT and a UV binding, has no usable binding and is reported by
    /// [`Self::slots`].
    pub(crate) fn resolve(crp: &Crp, source: &[u8]) -> Result<Self> {
        let mut methods = Vec::new();
        for method in crp.render_methods(source)? {
            if !methods
                .iter()
                .any(|known: &RenderMethod| known.name == method.name)
            {
                methods.push(method);
            }
        }
        let materials = crp.materials(source)?;
        let mut evidence = methods
            .iter()
            .map(|method| (method.name.as_str(), MethodEvidence::default()))
            .collect::<BTreeMap<_, _>>();
        for (article, geometry) in crp.articles(source)?.iter().enumerate() {
            if !is_native_article(crp, source, geometry)? {
                continue;
            }
            for (primitive, entry) in geometry
                .parts
                .iter()
                .filter(|entry| entry.is_part(tags::PR))
                .enumerate()
            {
                let record =
                    PrimitiveRecord::parse(crp.entry_data(source, entry)?, entry.data_offset())
                        .with_context(|| {
                            format!("Cannot parse article {article} primitive {primitive} streams")
                        })?;
                let material = materials
                    .get(usize::from(record.material))
                    .with_context(|| {
                        format!(
                            "Article {article} primitive {primitive} references material {}, but the track CRP has {} materials",
                            record.material,
                            materials.len()
                        )
                    })?;
                let Some(native) = evidence.get_mut(material.render_method.as_str()) else {
                    continue;
                };
                for stream in &record.streams {
                    if stream.slot != NO_SLOT && STREAM_KINDS.contains(&stream.kind) {
                        native.observe(stream.kind, stream.slot, article, primitive);
                    }
                }
            }
        }

        let mut bindings = Self::default();
        for method in &methods {
            let keys = key_table(method);
            let native = &evidence[method.name.as_str()];
            let problem = native.problem.clone().or_else(|| {
                native.slots.iter().find_map(|(&kind, slot)| {
                    (slot.slot as usize >= keys.len()).then(|| {
                        format!(
                            "article {} primitive {} writes the {} stream to slot {}, but the method has only {} keys",
                            slot.article,
                            slot.primitive,
                            stream_kind_name(kind),
                            slot.slot,
                            keys.len()
                        )
                    })
                })
            });
            if let Some(problem) = problem {
                bindings.unusable.insert(method.name.clone(), problem);
                continue;
            }
            for (&kind, slot) in &native.slots {
                bindings
                    .keys
                    .entry(kind)
                    .or_default()
                    .insert(keys[slot.slot as usize]);
            }
            let missing = [stream_kind::VT, stream_kind::UV]
                .into_iter()
                .filter(|kind| !native.slots.contains_key(kind))
                .map(stream_kind_name)
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                bindings.unusable.insert(
                    method.name.clone(),
                    format!(
                        "the native primitives that use it bind no {} stream",
                        missing.join(" or ")
                    ),
                );
                continue;
            }
            bindings.methods.insert(
                method.name.clone(),
                StreamSlots {
                    method: method.clone(),
                    keys,
                    slots: native
                        .slots
                        .iter()
                        .map(|(&kind, slot)| (kind, slot.slot))
                        .collect(),
                },
            );
        }
        Ok(bindings)
    }

    /// The resolved binding of `method`, or a diagnostic naming the method and
    /// why its native primitives do not form one.
    pub(crate) fn slots(&self, method: &str) -> Result<&StreamSlots> {
        if let Some(slots) = self.methods.get(method) {
            return Ok(slots);
        }
        match self.unusable.get(method) {
            Some(reason) => Err(anyhow!(
                "Render method \"{method}\" has no usable stream binding: {reason}"
            )),
            None => Err(anyhow!("Track CRP has no render method \"{method}\"")),
        }
    }

    /// Whether `material`'s built options consume the stream of `kind`. The op
    /// key a kind stands for is learned from the CRP's methods that bind it; a
    /// kind no method binds has no known key and is never consumed.
    ///
    /// The builder is invoked with `flags = 0`, the same way the engine reports
    /// a material's render states.
    pub(crate) fn consumes_kind(
        &self,
        method: &StreamSlots,
        material: &Material,
        kind: u16,
    ) -> bool {
        let Some(keys) = self.keys.get(&kind) else {
            return false;
        };
        method
            .method
            .built_ops(0, material.op_mask)
            .any(|op| keys.contains(&op.key))
    }
}

/// The method's key table as the native lookup enumerates it: every op key,
/// sorted and de-duplicated.
fn key_table(method: &RenderMethod) -> Vec<u32> {
    let mut keys = method.ops.iter().map(|op| op.key).collect::<Vec<_>>();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Whether the article is shipped content rather than an article this editor
/// wrote. Imported, private-mesh and generated articles carry slots from the
/// exporter that produced them, so they cannot be binding evidence.
fn is_native_article(crp: &Crp, source: &[u8], article: &Article) -> Result<bool> {
    let Some(entry) = article.level(tags::BASE) else {
        return Ok(true);
    };
    let base = Base::parse(crp.entry_data(source, entry)?, entry.data_offset())?;
    let name = match article.level(tags::NAME) {
        Some(entry) => crp.entry_string(source, entry)?,
        None => String::new(),
    };
    Ok(!crate::crp_export::is_decorative(&base, &name)
        && !crate::circuit::is_generated_road(&name, base.tag_u32()))
}

fn stream_kind_name(kind: u16) -> &'static str {
    match kind {
        stream_kind::VT => "VT",
        stream_kind::NM => "NM",
        stream_kind::UV => "UV",
        stream_kind::DF => "DF",
        _ => "unknown",
    }
}

#[derive(Clone, Copy)]
struct NativeSlot {
    slot: u32,
    article: usize,
    primitive: usize,
}

#[derive(Default)]
struct MethodEvidence {
    slots: BTreeMap<u16, NativeSlot>,
    problem: Option<String>,
}

impl MethodEvidence {
    fn observe(&mut self, kind: u16, slot: u32, article: usize, primitive: usize) {
        let Some(first) = self.slots.get(&kind).copied() else {
            self.slots.insert(
                kind,
                NativeSlot {
                    slot,
                    article,
                    primitive,
                },
            );
            return;
        };
        if first.slot == slot || self.problem.is_some() {
            return;
        }
        self.problem = Some(
            if (first.article, first.primitive) == (article, primitive) {
                format!(
                    "native examples disagree: article {article} primitive {primitive} writes the {} stream to slots {} and {}",
                    stream_kind_name(kind),
                    first.slot,
                    slot
                )
            } else {
                format!(
                    "native examples disagree: article {} primitive {} writes the {} stream to slot {}, but article {article} primitive {primitive} writes it to slot {slot}",
                    first.article,
                    first.primitive,
                    stream_kind_name(kind),
                    first.slot
                )
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crp_export::{NewPart, write_circuit};
    use nfs_formats::crp::{layer_class, prim_type};

    /// Twelve distinct op keys; the measured `Opaque` table binds NM, DF, UV
    /// and VT at slots 8, 9, 10 and 11.
    const OPAQUE_KEYS: [u32; 12] = [
        0x0001_0001,
        0x0002_0001,
        0x0003_0001,
        0x0004_0001,
        0x0005_0001,
        0x0006_0001,
        0x0007_0001,
        0x0008_0001,
        0x0009_0001,
        0x000A_0001,
        0x000B_0001,
        0x000C_0001,
    ];
    const OPAQUE_NM_KEY: u32 = OPAQUE_KEYS[8];
    const OPAQUE_DF_KEY: u32 = OPAQUE_KEYS[9];
    const OPAQUE_UV_KEY: u32 = OPAQUE_KEYS[10];
    const OPAQUE_VT_KEY: u32 = OPAQUE_KEYS[11];
    /// The `Opaque` ops in file order, with one key repeated: the table is the
    /// sorted, de-duplicated `OPAQUE_KEYS`.
    const OPAQUE_OPS: [(u32, u32); 13] = [
        (OPAQUE_KEYS[11], 0),
        (OPAQUE_KEYS[3], 0),
        (OPAQUE_KEYS[9], 0),
        (OPAQUE_KEYS[0], 0),
        (OPAQUE_KEYS[6], 0),
        (OPAQUE_KEYS[1], 0),
        (OPAQUE_KEYS[10], 0),
        (OPAQUE_KEYS[4], 0),
        (OPAQUE_KEYS[8], 0),
        (OPAQUE_KEYS[2], 0),
        (OPAQUE_KEYS[7], 0),
        (OPAQUE_KEYS[5], 0),
        (OPAQUE_KEYS[9], 0),
    ];
    /// Ten distinct op keys without the `Opaque` DF key: UV and VT sit at slots
    /// 8 and 9, NM at 7, and no slot names DF.
    const FULL_AMBIENT_KEYS: [u32; 10] = [
        0x0001_0001,
        0x0002_0001,
        0x0003_0001,
        0x0004_0001,
        0x0005_0001,
        0x0006_0001,
        0x0007_0001,
        0x0009_0001,
        0x000B_0001,
        0x000C_0001,
    ];
    /// Ten keys that carry the `Opaque` UV and VT keys at slots 8 and 9 and the
    /// DF key at slot 7 without binding it to a stream.
    const CUTOUT_KEYS: [u32; 10] = [
        0x0001_0001,
        0x0002_0001,
        0x0003_0001,
        0x0004_0001,
        0x0005_0001,
        0x0006_0001,
        OPAQUE_NM_KEY,
        OPAQUE_DF_KEY,
        OPAQUE_UV_KEY,
        OPAQUE_VT_KEY,
    ];

    fn write_u32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// One `RMth` record: a single pass over every op, no blocks.
    fn method(name: &str, ops: &[(u32, u32)]) -> NewPart {
        let mut data = vec![0; 0x1C + 16 + ops.len() * 16];
        data[..name.len()].copy_from_slice(name.as_bytes());
        write_u32(&mut data, 0x10, 1);
        write_u32(&mut data, 0x14, u32::try_from(ops.len()).unwrap());
        write_u32(&mut data, 0x18, 0);
        write_u32(&mut data, 0x1C, 0);
        write_u32(&mut data, 0x20, u32::try_from(ops.len()).unwrap());
        for (index, &(key, mask)) in ops.iter().enumerate() {
            let at = 0x1C + 16 + index * 16;
            write_u32(&mut data, at, key);
            write_u32(&mut data, at + 4, layer_class::STATE);
            write_u32(&mut data, at + 8, 0);
            write_u32(&mut data, at + 12, mask);
        }
        NewPart::level(tags::RMTH, data)
    }

    fn plain_ops(keys: &[u32]) -> Vec<(u32, u32)> {
        keys.iter().map(|&key| (key, 0)).collect()
    }

    fn material(index: u16, method: &str, op_mask: u32) -> NewPart {
        let mut data = vec![0; 76];
        write_u32(&mut data, 0, 1);
        write_u32(&mut data, 4, 4);
        write_u32(&mut data, 12, op_mask);
        data[16..16 + method.len()].copy_from_slice(method.as_bytes());
        data[40..44].copy_from_slice(b"test");
        NewPart::part(tags::MT, index, 1, data)
    }

    fn base_part(flags: u32, tag: &[u8; 4]) -> NewPart {
        let mut data = vec![0; 112];
        write_u32(&mut data, 0, flags);
        data[68..72].copy_from_slice(tag);
        NewPart::level(tags::BASE, data)
    }

    /// A native `pr` record that only carries the stream descriptors the binding
    /// resolution reads.
    fn native_primitive(material: u16, streams: &[(u16, u32)]) -> NewPart {
        let mut data = vec![0; 48];
        data[..2].copy_from_slice(&prim_type::LIST.to_le_bytes());
        data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
        data[4..6].copy_from_slice(&material.to_le_bytes());
        data[6..8].copy_from_slice(&0x8000u16.to_le_bytes());
        write_u32(&mut data, 40, u32::try_from(streams.len()).unwrap());
        for &(kind, slot) in streams {
            data.extend(slot.to_le_bytes());
            data.extend(0u32.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(0u16.to_le_bytes());
        }
        NewPart::part(tags::PR, 0, 0, data)
    }

    fn circuit(
        methods: Vec<NewPart>,
        materials: Vec<NewPart>,
        articles: Vec<Vec<NewPart>>,
    ) -> Vec<u8> {
        let mut level = methods;
        level.extend(materials);
        write_circuit(articles, level).unwrap()
    }

    fn bindings(bytes: &[u8]) -> StreamBindings {
        let crp = Crp::parse(bytes).unwrap();
        StreamBindings::resolve(&crp, bytes).unwrap()
    }

    #[test]
    fn the_key_table_is_the_native_sorted_distinct_lookup() {
        let bytes = write_circuit(Vec::new(), vec![method("Opaque", &OPAQUE_OPS)]).unwrap();
        let crp = Crp::parse(&bytes).unwrap();
        let method = crp.render_methods(&bytes).unwrap().remove(0);
        let keys = key_table(&method);
        assert_eq!(keys, OPAQUE_KEYS);
        for (slot, &key) in keys.iter().enumerate() {
            assert_eq!(method.resolve(u32::try_from(slot).unwrap()), Some(key));
        }
        assert_eq!(method.resolve(12), None);
    }

    #[test]
    fn opaque_slots_are_read_from_its_native_primitives() {
        let opaque = [
            (stream_kind::DF, 9),
            (stream_kind::UV, 10),
            (stream_kind::VT, 11),
            (stream_kind::NM, 8),
        ];
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![
                vec![native_primitive(0, &opaque)],
                vec![native_primitive(0, &opaque)],
            ],
        );
        let bindings = bindings(&bytes);
        let opaque = bindings.slots("Opaque").unwrap();
        assert_eq!(opaque.slot(stream_kind::VT), Some(11));
        assert_eq!(opaque.slot(stream_kind::NM), Some(8));
        assert_eq!(opaque.slot(stream_kind::UV), Some(10));
        assert_eq!(opaque.slot(stream_kind::DF), Some(9));
        assert_eq!(opaque.key_count(), 12);
        let error = bindings.slots("Absent").unwrap_err().to_string();
        assert!(error.contains("no render method \"Absent\""), "{error}");
    }

    #[test]
    fn full_ambient_slots_omit_the_unbound_df_stream() {
        let bytes = circuit(
            vec![method("FullAmbient", &plain_ops(&FULL_AMBIENT_KEYS))],
            vec![material(0, "FullAmbient", 0)],
            vec![vec![native_primitive(
                0,
                &[
                    (stream_kind::VT, 9),
                    (stream_kind::UV, 8),
                    (stream_kind::NM, 7),
                ],
            )]],
        );
        let bindings = bindings(&bytes);
        let full = bindings.slots("FullAmbient").unwrap();
        assert_eq!(full.slot(stream_kind::UV), Some(8));
        assert_eq!(full.slot(stream_kind::VT), Some(9));
        assert_eq!(full.slot(stream_kind::NM), Some(7));
        assert_eq!(full.slot(stream_kind::DF), None);
        assert_eq!(full.key_count(), 10);
    }

    #[test]
    fn articles_written_by_the_editor_are_not_native_evidence() {
        let prefixed = [
            (stream_kind::DF, 9),
            (stream_kind::UV, 10),
            (stream_kind::VT, 11),
            (stream_kind::NM, 8),
        ];
        let bytes = circuit(
            vec![method("FullAmbient", &plain_ops(&FULL_AMBIENT_KEYS))],
            vec![material(0, "FullAmbient", 0)],
            vec![
                vec![base_part(0x8650, b"I001"), native_primitive(0, &prefixed)],
                vec![
                    base_part(0x8000, b"SCN1"),
                    native_primitive(
                        0,
                        &[
                            (stream_kind::VT, 9),
                            (stream_kind::UV, 8),
                            (stream_kind::NM, 7),
                        ],
                    ),
                ],
            ],
        );
        let bindings = bindings(&bytes);
        let full = bindings.slots("FullAmbient").unwrap();
        assert_eq!(full.slot(stream_kind::UV), Some(8));
        assert_eq!(full.slot(stream_kind::VT), Some(9));
        assert_eq!(full.slot(stream_kind::DF), None);
    }

    #[test]
    fn a_method_without_vt_or_uv_evidence_is_rejected() {
        let bytes = circuit(
            vec![
                method("NoUv", &plain_ops(&FULL_AMBIENT_KEYS)),
                method("NoVt", &plain_ops(&CUTOUT_KEYS)),
            ],
            vec![material(0, "NoUv", 0), material(1, "NoVt", 0)],
            vec![
                vec![native_primitive(0, &[(stream_kind::VT, 3)])],
                vec![native_primitive(1, &[(stream_kind::UV, 4)])],
            ],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("NoUv").unwrap_err().to_string();
        assert!(error.contains("no usable stream binding"), "{error}");
        assert!(error.contains("no UV stream"), "{error}");
        let error = bindings.slots("NoVt").unwrap_err().to_string();
        assert!(error.contains("no VT stream"), "{error}");
    }

    #[test]
    fn disagreeing_native_evidence_is_rejected() {
        let bytes = circuit(
            vec![method("Split", &plain_ops(&FULL_AMBIENT_KEYS))],
            vec![material(0, "Split", 0), material(1, "Split", 0)],
            vec![
                vec![native_primitive(
                    0,
                    &[(stream_kind::VT, 3), (stream_kind::UV, 8)],
                )],
                vec![native_primitive(
                    1,
                    &[(stream_kind::VT, 4), (stream_kind::UV, 8)],
                )],
            ],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("Split").unwrap_err().to_string();
        assert!(error.contains("disagree"), "{error}");
        assert!(error.contains("writes the VT stream to slot 3"), "{error}");
        assert!(error.contains("slot 4"), "{error}");
    }

    #[test]
    fn native_slots_outside_the_key_table_are_rejected() {
        let bytes = circuit(
            vec![method("Short", &plain_ops(&FULL_AMBIENT_KEYS))],
            vec![material(0, "Short", 0)],
            vec![vec![native_primitive(
                0,
                &[(stream_kind::VT, 9), (stream_kind::UV, 10)],
            )]],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("Short").unwrap_err().to_string();
        assert!(error.contains("writes the UV stream to slot 10"), "{error}");
        assert!(error.contains("only 10 keys"), "{error}");
    }

    #[test]
    fn consumed_stream_kinds_use_the_learned_op_key() {
        let mut cutout_ops = plain_ops(&CUTOUT_KEYS);
        let df = cutout_ops
            .iter_mut()
            .find(|(key, _)| *key == OPAQUE_DF_KEY)
            .unwrap();
        df.1 = 0x100;
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS), method("Cutout", &cutout_ops)],
            vec![
                material(0, "Opaque", 0),
                material(1, "Cutout", 0x100),
                material(2, "Cutout", 0),
            ],
            vec![
                vec![native_primitive(
                    0,
                    &[
                        (stream_kind::DF, 9),
                        (stream_kind::UV, 10),
                        (stream_kind::VT, 11),
                        (stream_kind::NM, 8),
                    ],
                )],
                vec![native_primitive(
                    1,
                    &[(stream_kind::UV, 8), (stream_kind::VT, 9)],
                )],
            ],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let materials = crp.materials(&bytes).unwrap();
        let bindings = StreamBindings::resolve(&crp, &bytes).unwrap();
        let cutout = bindings.slots("Cutout").unwrap();
        assert_eq!(cutout.slot(stream_kind::DF), None);
        assert!(bindings.consumes_kind(cutout, &materials[1], stream_kind::DF));
        assert!(!bindings.consumes_kind(cutout, &materials[2], stream_kind::DF));
    }

    #[test]
    fn kinds_without_a_learned_key_are_never_consumed() {
        let bytes = circuit(
            vec![method("Plain", &plain_ops(&CUTOUT_KEYS))],
            vec![material(0, "Plain", 0x100)],
            vec![vec![native_primitive(
                0,
                &[(stream_kind::UV, 8), (stream_kind::VT, 9)],
            )]],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let materials = crp.materials(&bytes).unwrap();
        let bindings = StreamBindings::resolve(&crp, &bytes).unwrap();
        let plain = bindings.slots("Plain").unwrap();
        assert_eq!(plain.slot(stream_kind::DF), None);
        // The mask-0 op with the `Opaque` DF key is built here, but no method in
        // this CRP binds DF, so its key value is unknown and never consumed.
        assert!(!bindings.consumes_kind(plain, &materials[0], stream_kind::DF));
    }
}
