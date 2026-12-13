//! Stream-slot bindings of a track's render methods.
//!
//! A CRP primitive descriptor names its vertex stream by the slot its material's
//! render method owns for it: an index into the method's key table, the sorted,
//! de-duplicated op keys of its `RMth` record (what [`RenderMethod::resolve`]
//! reads back). Prefer direct evidence. A declared but unused cutout can
//! instead inherit unique semantic keys, never slot numbers, from this CRP.

use anyhow::{Context, Result, anyhow};
use nfs_formats::crp::{
    Article, Base, Crp, Material, NO_SLOT, Primitive, PrimitiveRecord, RenderMethod, StreamDesc,
    stream_kind, tags,
};
use std::collections::{BTreeMap, BTreeSet};

/// The diagnostic reason for a method whose native primitives never use it.
const NO_NATIVE_EVIDENCE: &str = "no native primitive in this track uses this render method";

/// The render method this exporter's generated road articles always use.
const OPAQUE_METHOD: &str = "Opaque";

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
    /// `crp`. Never repair conflicting or partial native evidence. Generated
    /// road articles may only confirm `Opaque`: a
    /// circuit stored without native scenery would otherwise have no evidence
    /// at all for its own road material.
    pub(crate) fn resolve(crp: &Crp, source: &[u8]) -> Result<Self> {
        let mut methods = Vec::new();
        let mut duplicate = BTreeSet::new();
        for method in crp.render_methods(source)? {
            if !methods
                .iter()
                .any(|known: &RenderMethod| known.name == method.name)
            {
                methods.push(method);
            } else {
                duplicate.insert(method.name);
            }
        }
        let materials = crp.materials(source)?;
        let mut evidence = methods
            .iter()
            .map(|method| (method.name.as_str(), MethodEvidence::default()))
            .collect::<BTreeMap<_, _>>();
        for (article, geometry) in crp.articles(source)?.iter().enumerate() {
            let native = is_native_article(crp, source, geometry)?;
            // A generated circuit stores no native scenery, so its only
            // descriptors are the ones this exporter wrote into its road
            // articles. Those always use the `Opaque` template (the generator
            // requires that material), and the fixed `Opaque` layout was
            // correct for it, so they may confirm `Opaque` alone; imported and
            // generated visual articles stay out of the evidence.
            let generated_road = !native && is_generated_road_article(crp, source, geometry)?;
            if !native && !generated_road {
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
                if !native && material.render_method != OPAQUE_METHOD {
                    continue;
                }
                let Some(observed) = evidence.get_mut(material.render_method.as_str()) else {
                    continue;
                };
                observed.used = true;
                for stream in &record.streams {
                    if stream.slot != NO_SLOT && STREAM_KINDS.contains(&stream.kind) {
                        observed.observe(stream.kind, stream.slot, article, primitive);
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
            if !native.used {
                bindings
                    .unusable
                    .insert(method.name.clone(), NO_NATIVE_EVIDENCE.to_owned());
                continue;
            }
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
        // A newly generated circuit often has only road primitives. A
        // cutout's first use must not rely on an imported article's slots
        // (possibly from an old exporter) or on another inferred method.
        let mut proved = BTreeMap::<u16, BTreeSet<u32>>::new();
        for slots in bindings.methods.values() {
            if !duplicate.contains(&slots.method.name) {
                for (&kind, &slot) in &slots.slots {
                    proved
                        .entry(kind)
                        .or_default()
                        .insert(slots.keys[slot as usize]);
                }
            }
        }
        for method in methods {
            if matches!(
                method.name.as_str(),
                "FullAmbient" | "Normal" | "NormMatState"
            ) && !duplicate.contains(&method.name)
                && bindings
                    .unusable
                    .get(&method.name)
                    .is_some_and(|s| s == NO_NATIVE_EVIDENCE)
                && let Some(slots) = bindings.infer_unused(&proved, &method)
            {
                bindings.unusable.remove(&method.name);
                bindings.methods.insert(method.name.clone(), slots);
            }
        }
        Ok(bindings)
    }

    fn infer_unused(
        &self,
        proved: &BTreeMap<u16, BTreeSet<u32>>,
        method: &RenderMethod,
    ) -> Option<StreamSlots> {
        let keys = key_table(method);
        let mut slots = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for kind in STREAM_KINDS {
            let Some(values) = self.keys.get(&kind) else {
                if matches!(kind, stream_kind::VT | stream_kind::UV) {
                    return None;
                }
                continue;
            };
            if values.len() != 1 || proved.get(&kind) != Some(values) {
                return None;
            }
            let key = *values.first()?;
            if !seen.insert(key) {
                return None;
            }
            match keys.binary_search(&key) {
                Ok(slot) => {
                    slots.insert(kind, u32::try_from(slot).ok()?);
                }
                Err(_) if matches!(kind, stream_kind::VT | stream_kind::UV) => return None,
                Err(_) => {}
            }
        }
        Some(StreamSlots {
            method: method.clone(),
            keys,
            slots,
        })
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

    /// Verifies the stream descriptors of every primitive of the staged
    /// articles against its material's render-method key table.
    ///
    /// The staged bytes are parsed back, so the check covers what a writer
    /// actually produced: the slot must be inside the method's key table and
    /// equal the slot the method binds for the descriptor's kind. A kind the
    /// method does not bind has no descriptor in the packed output, so a
    /// descriptor naming it fails too. `articles` yields the staged article
    /// index together with the article so a rejection names both.
    pub(crate) fn verify_staged_streams<'a>(
        &self,
        staged: &Crp,
        data: &[u8],
        articles: impl IntoIterator<Item = (usize, &'a Article)>,
    ) -> Result<()> {
        let materials = staged
            .materials(data)
            .context("Cannot read the staged material table")?;
        for (article, staged_article) in articles {
            for (primitive, entry) in staged_article
                .parts
                .iter()
                .filter(|entry| entry.is_part(tags::PR))
                .enumerate()
            {
                let record =
                    PrimitiveRecord::parse(staged.entry_data(data, entry)?, entry.data_offset())
                        .with_context(|| {
                            format!("Cannot parse staged article {article} primitive {primitive}")
                        })?;
                let material = materials.get(usize::from(record.material)).with_context(|| {
                    format!(
                        "Staged article {article} primitive {primitive} references material {}, but the staged material table has {} rows",
                        record.material,
                        materials.len()
                    )
                })?;
                let slots = self.slots(&material.render_method).map_err(|error| {
                    anyhow!(
                        "Staged article {article} primitive {primitive} uses material {} (texture \"{}\", render method \"{}\"): {error}",
                        record.material,
                        material.texture_name(),
                        material.render_method
                    )
                })?;
                for stream in &record.streams {
                    check_staged_stream(
                        article,
                        primitive,
                        record.material,
                        material,
                        slots,
                        stream,
                    )?;
                }
            }
        }
        Ok(())
    }
}

/// Rejects one staged descriptor that does not correspond to its material's
/// render method: one that names no slot, has zero length, or names an unknown
/// stream kind, a slot outside the method's key table, a kind the method does
/// not bind, or a slot the method binds to another kind.
fn check_staged_stream(
    article: usize,
    primitive: usize,
    material_index: u16,
    material: &Material,
    slots: &StreamSlots,
    stream: &StreamDesc,
) -> Result<()> {
    let describe = |problem: String| {
        anyhow!(
            "Staged article {article} primitive {primitive} uses material {material_index} (texture \"{}\", render method \"{}\") and {problem}",
            material.texture_name(),
            material.render_method
        )
    };
    let kind = stream_kind_name(stream.kind);
    if stream.slot == NO_SLOT {
        return Err(describe(format!(
            "carries a {kind} stream descriptor that names no slot"
        )));
    }
    if stream.byte_len == 0 {
        return Err(describe(format!(
            "carries a {kind} stream descriptor of length 0 that the packing should have omitted"
        )));
    }
    if !STREAM_KINDS.contains(&stream.kind) {
        return Err(describe(format!(
            "carries a descriptor for stream kind {:#06x}, which the exporter does not bind",
            stream.kind
        )));
    }
    let expected = slots.slot(stream.kind);
    if expected == Some(stream.slot) {
        return Ok(());
    }
    if stream.slot as usize >= slots.key_count() {
        let binding = expected.map_or_else(String::new, |slot| {
            format!(" (the method binds that stream to slot {slot})")
        });
        return Err(describe(format!(
            "names slot {} for its {kind} stream{binding}, outside the method's {}-key table",
            stream.slot,
            slots.key_count()
        )));
    }
    match expected {
        Some(expected) => Err(describe(format!(
            "names slot {} for its {kind} stream, but the method binds the {kind} stream to slot {expected}",
            stream.slot
        ))),
        None => Err(describe(format!(
            "carries a {kind} stream at slot {}, but the method binds no {kind} stream",
            stream.slot
        ))),
    }
}

/// The resolved bindings of one CRP together with the material table packed
/// primitives are written against.
///
/// Callers append the rows the export adds after the source table, so a cloned
/// material resolves through the same method as its template.
pub(crate) struct SourceBindings {
    bindings: StreamBindings,
    materials: Vec<Material>,
}

impl SourceBindings {
    /// Resolves every render method's binding in `crp` and reads the material
    /// table of `source`.
    pub(crate) fn resolve(crp: &Crp, source: &[u8]) -> Result<Self> {
        Ok(Self::from_materials(
            StreamBindings::resolve(crp, source)?,
            crp.materials(source)?,
        ))
    }

    /// Pairs pre-resolved bindings with the material table the packed article
    /// is written against.
    pub(crate) fn from_materials(bindings: StreamBindings, materials: Vec<Material>) -> Self {
        Self {
            bindings,
            materials,
        }
    }

    /// Records a material row the export writes after the source table.
    pub(crate) fn push(&mut self, material: Material) {
        self.materials.push(material);
    }

    /// The binding of each material in the table the packed article decodes
    /// against.
    pub(crate) fn table(&self) -> PrimitiveBindings<'_> {
        PrimitiveBindings {
            bindings: &self.bindings,
            materials: &self.materials,
        }
    }
}

/// Resolves the material index stored in a primitive to the material table the
/// primitive is written into, then to that material's render-method binding.
pub(crate) struct PrimitiveBindings<'a> {
    bindings: &'a StreamBindings,
    materials: &'a [Material],
}

impl<'a> PrimitiveBindings<'a> {
    /// The binding of one primitive, or a diagnostic naming the primitive, its
    /// material and the reason the material has no usable binding.
    pub(crate) fn resolve(
        &self,
        primitive: &Primitive,
        primitive_index: usize,
    ) -> Result<PrimitiveStreams<'a>> {
        let index = usize::from(primitive.material);
        let material = self.materials.get(index).with_context(|| {
            format!(
                "Primitive {primitive_index} references material {index}, but the material table it is packed into has {} rows",
                self.materials.len()
            )
        })?;
        let slots = self.bindings.slots(&material.render_method).map_err(|error| {
            anyhow!(
                "Primitive {primitive_index} uses material {index} (texture \"{}\", render method \"{}\"), which has no stream binding: {error}",
                material.texture_name(),
                material.render_method
            )
        })?;
        Ok(PrimitiveStreams {
            primitive: primitive_index,
            material_index: index,
            material,
            slots,
            bindings: self.bindings,
        })
    }

    /// Verifies the staged descriptors of the articles this export wrote, using
    /// the same bindings the primitives were packed with.
    pub(crate) fn verify_staged_streams<'s>(
        &self,
        staged: &Crp,
        data: &[u8],
        articles: impl IntoIterator<Item = (usize, &'s Article)>,
    ) -> Result<()> {
        self.bindings.verify_staged_streams(staged, data, articles)
    }
}

/// One primitive's material and the stream slots its render method owns.
pub(crate) struct PrimitiveStreams<'a> {
    primitive: usize,
    material_index: usize,
    material: &'a Material,
    slots: &'a StreamSlots,
    bindings: &'a StreamBindings,
}

impl PrimitiveStreams<'_> {
    /// Whether the material's render method binds `kind`.
    pub(crate) fn bound(&self, kind: u16) -> bool {
        self.slots.slot(kind).is_some()
    }

    /// The slot `kind` is written to, `None` when the stream may be omitted,
    /// or the fail-closed diagnostic when the method cannot bind the kind but
    /// the material's built options consume it.
    pub(crate) fn stream_slot(&self, kind: u16) -> Result<Option<u32>> {
        if let Some(slot) = self.slots.slot(kind) {
            return Ok(Some(slot));
        }
        if !self.bindings.consumes_kind(self.slots, self.material, kind) {
            return Ok(None);
        }
        Err(anyhow!(
            "Primitive {} carries a {} stream, but its material {} (texture \"{}\", render method \"{}\") has no {} stream slot: no native primitive binds that stream for the method's {}-key table, and the material's built options consume its {} op, so the stream cannot be omitted",
            self.primitive,
            stream_kind_name(kind),
            self.material_index,
            self.material.texture_name(),
            self.material.render_method,
            stream_kind_name(kind),
            self.slots.key_count(),
            stream_kind_name(kind),
        ))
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
/// wrote. Imported, private-mesh and generated visual articles carry slots from
/// the exporter that produced them, so they cannot be binding evidence; a
/// generated road is handled separately in [`StreamBindings::resolve`].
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

/// Whether the article is one of the generated road articles this exporter
/// writes. Its descriptors are evidence only for [`OPAQUE_METHOD`], and only
/// when the Base record carries the generator's road flags, so a forged tag-0
/// article cannot ride that exception.
fn is_generated_road_article(crp: &Crp, source: &[u8], article: &Article) -> Result<bool> {
    let Some(entry) = article.level(tags::BASE) else {
        return Ok(false);
    };
    let base = Base::parse(crp.entry_data(source, entry)?, entry.data_offset())?;
    let name = match article.level(tags::NAME) {
        Some(entry) => crp.entry_string(source, entry)?,
        None => String::new(),
    };
    Ok(base.flags == crate::circuit::ROAD_FLAGS
        && crate::circuit::is_generated_road(&name, base.tag_u32()))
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
    used: bool,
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
pub(crate) mod fixtures {
    //! Track fixtures that carry the measured render-method evidence.
    use super::*;
    use crate::crp_export::{NewPart, primitive_parts, write_circuit};
    use nfs_formats::crp::{layer_class, prim_type};

    /// Twelve distinct op keys; the measured `Opaque` table binds NM, DF, UV
    /// and VT at slots 8, 9, 10 and 11.
    pub(crate) const OPAQUE_KEYS: [u32; 12] = [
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
    pub(crate) const OPAQUE_NM_KEY: u32 = OPAQUE_KEYS[8];
    pub(crate) const OPAQUE_DF_KEY: u32 = OPAQUE_KEYS[9];
    pub(crate) const OPAQUE_UV_KEY: u32 = OPAQUE_KEYS[10];
    pub(crate) const OPAQUE_VT_KEY: u32 = OPAQUE_KEYS[11];
    /// The `Opaque` ops in file order, with one key repeated: the table is the
    /// sorted, de-duplicated `OPAQUE_KEYS`.
    pub(crate) const OPAQUE_OPS: [(u32, u32); 13] = [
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
    pub(crate) const FULL_AMBIENT_KEYS: [u32; 10] = [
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
    pub(crate) const CUTOUT_KEYS: [u32; 10] = [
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

    /// The measured `Opaque` descriptors of one native primitive.
    pub(crate) const OPAQUE_STREAMS: [(u16, u32); 4] = [
        (stream_kind::DF, 9),
        (stream_kind::UV, 10),
        (stream_kind::VT, 11),
        (stream_kind::NM, 8),
    ];
    /// The measured `FullAmbient` cutout descriptors of one native primitive.
    pub(crate) const FULL_AMBIENT_STREAMS: [(u16, u32); 3] = [
        (stream_kind::UV, 8),
        (stream_kind::VT, 9),
        (stream_kind::NM, 7),
    ];

    pub(crate) fn write_u32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// One `RMth` record: a single pass over every op, no blocks.
    pub(crate) fn method(name: &str, ops: &[(u32, u32)]) -> NewPart {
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

    pub(crate) fn plain_ops(keys: &[u32]) -> Vec<(u32, u32)> {
        keys.iter().map(|&key| (key, 0)).collect()
    }

    pub(crate) fn material_data(method: &str, op_mask: u32, texture: &[u8; 4]) -> Vec<u8> {
        let mut data = vec![0; 76];
        write_u32(&mut data, 0, 1);
        write_u32(&mut data, 4, 4);
        write_u32(&mut data, 12, op_mask);
        data[16..16 + method.len()].copy_from_slice(method.as_bytes());
        data[40..44].copy_from_slice(texture);
        data
    }

    pub(crate) fn material(index: u16, method: &str, op_mask: u32) -> NewPart {
        NewPart::part(tags::MT, index, 1, material_data(method, op_mask, b"test"))
    }

    /// One material record with a chosen texture name and op mask.
    pub(crate) fn textured_material(
        index: u16,
        method: &str,
        op_mask: u32,
        texture: &[u8; 4],
    ) -> NewPart {
        NewPart::part(tags::MT, index, 1, material_data(method, op_mask, texture))
    }

    pub(crate) fn base_part(flags: u32, tag: &[u8; 4]) -> NewPart {
        let mut data = vec![0; 112];
        write_u32(&mut data, 0, flags);
        data[68..72].copy_from_slice(tag);
        NewPart::level(tags::BASE, data)
    }

    /// A native `pr` record that only carries the stream descriptors the binding
    /// resolution reads.
    pub(crate) fn native_primitive(material: u16, streams: &[(u16, u32)]) -> NewPart {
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

    pub(crate) fn circuit(
        methods: Vec<NewPart>,
        materials: Vec<NewPart>,
        articles: Vec<Vec<NewPart>>,
    ) -> Vec<u8> {
        let mut level = methods;
        level.extend(materials);
        write_circuit(articles, level).unwrap()
    }

    /// One packed primitive that carries all four streams and references
    /// `material`.
    pub(crate) fn opaque_primitive(material: u16) -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material,
            key_hi: 0x8000,
            sphere: [0.5, 0.0, 0.5, 1.0],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        }
    }

    /// The `Opaque` binding of a CRP whose material table has one row.
    pub(crate) fn opaque_bindings() -> SourceBindings {
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![vec![native_primitive(0, &OPAQUE_STREAMS)]],
        );
        let crp = Crp::parse(&bytes).unwrap();
        SourceBindings::resolve(&crp, &bytes).unwrap()
    }

    /// Packs `primitives` with every material index bound to `Opaque`, for test
    /// fixtures that only exercise geometry.
    pub(crate) fn opaque_parts(primitives: &[Primitive]) -> Result<Vec<NewPart>> {
        let mut bindings = opaque_bindings();
        let count = primitives
            .iter()
            .map(|primitive| usize::from(primitive.material) + 1)
            .max()
            .unwrap_or(1)
            .max(1);
        for _ in 1..count {
            bindings.push(Material::parse(&material_data("Opaque", 0, b"test"), 0).unwrap());
        }
        primitive_parts(primitives, &bindings.table())
    }

    /// A native article that proves the `Opaque` binding through a decodable
    /// triangle list.
    pub(crate) fn native_opaque_article(name: &str) -> Vec<NewPart> {
        let mut parts = vec![
            base_part(0x8000, b"nats"),
            NewPart::level(tags::NAME, format!("{name}\0").into_bytes()),
        ];
        parts.extend(opaque_parts(&[opaque_primitive(0)]).unwrap());
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::crp_export::{NewPart, write_circuit};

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

    #[test]
    fn a_method_no_native_primitive_uses_says_so() {
        let bytes = circuit(
            vec![method("Unused", &plain_ops(&FULL_AMBIENT_KEYS))],
            vec![material(0, "Unused", 0)],
            vec![Vec::new()],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("Unused").unwrap_err().to_string();
        assert!(
            error.contains("no native primitive in this track uses this render method"),
            "{error}"
        );
        assert!(!error.contains("bind no"), "{error}");
    }

    #[test]
    fn unused_cutouts_require_unique_verified_keys_and_never_repair_partial_draws() {
        let scene = |keys: &[u32], extra: Vec<NewPart>| {
            circuit(
                vec![
                    method("Opaque", &OPAQUE_OPS),
                    method("FullAmbient", &plain_ops(keys)),
                    method("Other", &OPAQUE_OPS),
                ],
                vec![
                    material(0, "Opaque", 0),
                    material(1, "FullAmbient", 0),
                    material(2, "Other", 0),
                ],
                vec![vec![native_primitive(0, &OPAQUE_STREAMS)], extra],
            )
        };
        let valid = bindings(&scene(&FULL_AMBIENT_KEYS, vec![]));
        let cutout = valid.slots("FullAmbient").unwrap();
        assert_eq!(cutout.slot(stream_kind::UV), Some(8));
        assert_eq!(cutout.slot(stream_kind::VT), Some(9));
        assert_eq!(cutout.slot(stream_kind::DF), None);
        for bytes in [
            scene(&FULL_AMBIENT_KEYS[..9], vec![]),
            scene(&FULL_AMBIENT_KEYS, vec![native_primitive(1, &[])]),
            scene(
                &FULL_AMBIENT_KEYS,
                vec![native_primitive(1, &[(stream_kind::VT, 9)])],
            ),
            scene(
                &FULL_AMBIENT_KEYS,
                vec![native_primitive(
                    2,
                    &[(stream_kind::UV, 7), (stream_kind::VT, 11)],
                )],
            ),
        ] {
            assert!(bindings(&bytes).slots("FullAmbient").is_err());
        }
    }

    #[test]
    fn a_pre_fix_reexport_with_only_editor_articles_has_no_binding() {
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
                vec![base_part(0x8650, b"I002"), native_primitive(0, &prefixed)],
            ],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("FullAmbient").unwrap_err().to_string();
        assert!(
            error.contains("no native primitive in this track uses this render method"),
            "{error}"
        );
    }

    #[test]
    fn resolve_skips_non_evidence_articles_before_parsing_their_primitives() {
        // Editor-written articles may carry records this exporter did not write
        // or that no longer parse. Only native and generated-road articles are
        // evidence, so their primitives are the only ones read.
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![
                vec![
                    base_part(0x8650, b"I001"),
                    NewPart::part(tags::PR, 0, 0, vec![0; 4]),
                ],
                vec![
                    base_part(0x8650, b"I002"),
                    native_primitive(9, &[(stream_kind::VT, 11)]),
                ],
                vec![native_primitive(0, &OPAQUE_STREAMS)],
            ],
        );
        let bindings = bindings(&bytes);
        let opaque = bindings.slots("Opaque").unwrap();
        assert_eq!(opaque.slot(stream_kind::VT), Some(11));

        // A native article is still parsed, so a broken record keeps failing
        // the resolution instead of being skipped.
        let native = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![vec![
                base_part(0x8000, b"nats"),
                NewPart::part(tags::PR, 0, 0, vec![0; 4]),
            ]],
        );
        let crp = Crp::parse(&native).unwrap();
        let error = format!(
            "{:#}",
            StreamBindings::resolve(&crp, &native).err().unwrap()
        );
        assert!(
            error.contains("Cannot parse article 0 primitive 0 streams"),
            "{error}"
        );
    }

    #[test]
    fn a_forged_road_tag_without_the_road_flags_contributes_no_evidence() {
        // A tag-0 "Road N" name only marks a generated road article when the
        // Base record also carries the generator's road flags.
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![vec![
                base_part(0x8000, &[0; 4]),
                NewPart::level(tags::NAME, b"Road 0\0".to_vec()),
                native_primitive(0, &OPAQUE_STREAMS),
            ]],
        );
        let bindings = bindings(&bytes);
        let error = bindings.slots("Opaque").unwrap_err().to_string();
        assert!(
            error.contains("no native primitive in this track uses this render method"),
            "{error}"
        );
    }

    #[test]
    fn generated_road_descriptors_prove_the_opaque_binding() {
        let bytes = circuit(
            vec![method("Opaque", &OPAQUE_OPS)],
            vec![material(0, "Opaque", 0)],
            vec![vec![
                base_part(0x10610, &[0; 4]),
                NewPart::level(tags::NAME, b"Road 0\0".to_vec()),
                native_primitive(0, &OPAQUE_STREAMS),
            ]],
        );
        let bindings = bindings(&bytes);
        let opaque = bindings.slots("Opaque").unwrap();
        assert_eq!(opaque.slot(stream_kind::UV), Some(10));
        assert_eq!(opaque.slot(stream_kind::VT), Some(11));
        assert_eq!(opaque.slot(stream_kind::DF), Some(9));
        assert_eq!(opaque.slot(stream_kind::NM), Some(8));
    }
}
