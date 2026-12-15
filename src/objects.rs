use anyhow::{Context, Result, ensure};
use glam::{EulerRot, Mat3, Mat4, Vec3};
use nfs_assets::track::{TrackGeometry, scn_transform};
use nfs_formats::{
    crp::{Base, Crp, tags},
    scn::{ElementKind, Scene, SceneElement},
};
use serde::Serialize;
use std::{collections::BTreeMap, fmt, io::Write, ops::Range};

use crate::document::Position;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshKey {
    Scn(u32),
    Crp(usize),
    Knockable(u32),
    Retired,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LibraryAsset {
    pub tag: u32,
    pub name: String,
    pub fourcc: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Transform {
    pub position: Position,
    pub rotation_degrees: Position,
}

impl Transform {
    pub fn new(position: Position) -> Self {
        Self {
            position,
            rotation_degrees: [0.0; 3],
        }
    }

    pub fn rotation(self) -> Mat3 {
        let [x, y, z] = self.rotation_degrees.map(f32::to_radians);
        Mat3::from_euler(EulerRot::XYZEx, x, y, z)
    }
}

/// Absolute placement scale, held in the per-cent units written to GEOM records.
///
/// The per-cent representation is canonical so repeated saves preserve the
/// exact serialized value instead of drifting through a float conversion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectScale {
    percent: Vec3,
}

impl ObjectScale {
    pub fn identity() -> Self {
        Self {
            percent: Vec3::splat(100.0),
        }
    }

    pub fn from_multiplier(scale: Vec3) -> std::result::Result<Self, ScaleError> {
        validate_scale(scale)?;
        let percent = scale * 100.0;
        if !percent.is_finite() {
            return Err(ScaleError::NonFinite);
        }
        Ok(Self { percent })
    }

    pub(crate) fn from_percent(percent: Vec3) -> std::result::Result<Self, ScaleError> {
        validate_scale(percent)?;
        Ok(Self { percent })
    }

    pub fn multiplier(self) -> Vec3 {
        self.percent / 100.0
    }

    pub fn percent(self) -> Vec3 {
        self.percent
    }

    fn validate(self) -> std::result::Result<(), ScaleError> {
        validate_scale(self.percent)
    }

    fn is_uniform(self) -> bool {
        self.percent.x == self.percent.y && self.percent.y == self.percent.z
    }
}

fn validate_scale(scale: Vec3) -> std::result::Result<(), ScaleError> {
    if !scale.is_finite() {
        return Err(ScaleError::NonFinite);
    }
    if scale.min_element() <= 0.0 {
        return Err(ScaleError::NonPositive);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScaleError {
    NonFinite,
    NonPositive,
    AnisotropicUniform,
    LegacyCreatedAnisotropic,
    Unsupported,
    MissingScaleTokens,
}

impl fmt::Display for ScaleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NonFinite => "Object scale values must be finite numbers",
            Self::NonPositive => "Object scale values must be positive numbers",
            Self::AnisotropicUniform => "This GEOM record only supports a uniform object scale",
            Self::LegacyCreatedAnisotropic => {
                "A created GEOM record below scene version 5 cannot express an anisotropic object scale"
            }
            Self::Unsupported => "Only forward scene placements support object scale",
            Self::MissingScaleTokens => "This GEOM record has no writable scale tokens",
        })
    }
}

impl std::error::Error for ScaleError {}

/// Absolute transform recorded by object history and applied to one placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectTransform {
    pub transform: Transform,
    pub scale: ObjectScale,
}

impl ObjectTransform {
    pub fn new(transform: Transform) -> Self {
        Self {
            transform,
            scale: ObjectScale::identity(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Object {
    pub id: usize,
    pub name: String,
    pub source: MeshKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_knockable: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_group: Option<usize>,
    #[serde(flatten)]
    pub transform: Transform,
    #[serde(skip)]
    pub deleted: bool,
    #[serde(skip)]
    pub created: bool,
    #[serde(skip)]
    created_name: Option<String>,
    #[serde(skip)]
    original: ObjectTransform,
    #[serde(skip)]
    basis: Mat4,
    #[serde(skip)]
    scale: ObjectScale,
    #[serde(skip)]
    record: Option<ScnRecord>,
}

#[derive(Clone, Debug)]
struct ScnRecord {
    element: usize,
    bytes: Range<usize>,
    tag: Range<usize>,
    position: [Range<usize>; 3],
    orientation: [Range<usize>; 9],
    scale: Vec<Range<usize>>,
}

impl ScnRecord {
    fn check_scale(&self, scale: ObjectScale) -> std::result::Result<(), ScaleError> {
        scale.validate()?;
        match self.scale.len() {
            1 if !scale.is_uniform() => Err(ScaleError::AnisotropicUniform),
            1 | 3 => Ok(()),
            _ => Err(ScaleError::MissingScaleTokens),
        }
    }

    fn scale_values(&self, scale: ObjectScale) -> std::result::Result<Vec<f32>, ScaleError> {
        self.check_scale(scale)?;
        Ok(if self.scale.len() == 1 {
            vec![scale.percent().x]
        } else {
            scale.percent().to_array().to_vec()
        })
    }
}

impl Object {
    pub(crate) fn original_placement(&self) -> ObjectTransform {
        self.original
    }

    pub fn scene_placement(
        id: usize,
        name: String,
        record_name: String,
        tag: u32,
        transform: Transform,
    ) -> Self {
        Self {
            id,
            name,
            source: MeshKey::Scn(tag),
            native_knockable: None,
            model_group: None,
            transform,
            deleted: false,
            created: true,
            created_name: Some(record_name),
            original: ObjectTransform::new(transform),
            basis: Mat4::IDENTITY,
            scale: ObjectScale::identity(),
            record: None,
        }
    }

    pub fn world_edit(&self) -> Mat4 {
        self.world_edit_with(self.transform)
    }

    fn world_edit_with(&self, transform: Transform) -> Mat4 {
        Mat4::from_translation(transform.position.into())
            * Mat4::from_mat3(transform.rotation())
            * Mat4::from_translation(-Vec3::from(self.original.transform.position))
    }

    pub fn model(&self) -> Mat4 {
        self.model_with(self.transform)
    }

    pub fn model_with(&self, transform: Transform) -> Mat4 {
        match self.source {
            MeshKey::Scn(_) | MeshKey::Knockable(_) => {
                let mut model = Mat4::from_mat3(self.orientation(transform));
                model.w_axis = Vec3::from(transform.position).extend(1.0);
                model * Mat4::from_scale(self.scale.multiplier())
            }
            MeshKey::Crp(_) if transform == self.original.transform => self.basis,
            MeshKey::Crp(_) => self.world_edit_with(transform) * self.basis,
            MeshKey::Retired => Mat4::IDENTITY,
        }
    }

    fn orientation(&self, transform: Transform) -> Mat3 {
        let imported = Mat3::from_mat4(self.basis);
        if transform.rotation_degrees == [0.0; 3] {
            imported
        } else {
            transform.rotation() * imported
        }
    }

    pub fn changed(&self) -> bool {
        if self.created {
            !self.deleted
        } else {
            self.deleted
                || self.transform != self.original.transform
                || self.scale != self.original.scale
        }
    }

    pub fn rotated(&self) -> bool {
        self.transform.rotation_degrees != [0.0; 3]
    }

    pub fn placement(&self) -> ObjectTransform {
        ObjectTransform {
            transform: self.transform,
            scale: self.scale,
        }
    }

    pub(crate) fn set_placement(&mut self, placement: ObjectTransform) {
        self.transform = placement.transform;
        self.scale = placement.scale;
    }

    /// Copies this placement under a new ID with the same shared asset.
    ///
    /// The copy is written as a new SCN record, so it keeps the source basis
    /// and scale without retaining or duplicating the original record bytes.
    pub(crate) fn duplicate_placement(&self, id: usize, offset: Position) -> Self {
        let transform = Transform {
            position: [
                self.transform.position[0] + offset[0],
                self.transform.position[1] + offset[1],
                self.transform.position[2] + offset[2],
            ],
            rotation_degrees: self.transform.rotation_degrees,
        };
        let record_name = self.created_name.clone().unwrap_or_else(|| {
            let MeshKey::Scn(tag) = self.source else {
                return self.name.clone();
            };
            let suffix = format!(" ({})", String::from_utf8_lossy(&tag.to_le_bytes()));
            self.name
                .strip_suffix(&suffix)
                .unwrap_or(&self.name)
                .to_owned()
        });
        Self {
            id,
            name: self.name.clone(),
            source: self.source,
            native_knockable: self.native_knockable,
            model_group: None,
            transform,
            deleted: false,
            created: true,
            created_name: Some(record_name),
            original: ObjectTransform {
                transform,
                scale: self.scale,
            },
            basis: self.basis,
            scale: self.scale,
            record: None,
        }
    }

    pub(crate) fn check_scale(
        &self,
        scale: ObjectScale,
        scene_version: u32,
    ) -> std::result::Result<(), ScaleError> {
        scale.validate()?;
        if self.created {
            if scene_version >= 5 || scale.is_uniform() {
                Ok(())
            } else {
                Err(ScaleError::LegacyCreatedAnisotropic)
            }
        } else {
            self.record
                .as_ref()
                .ok_or(ScaleError::Unsupported)?
                .check_scale(scale)
        }
    }
}

pub fn read_assets(geometry: &TrackGeometry) -> Vec<LibraryAsset> {
    let mut assets = BTreeMap::new();
    for article in &geometry.library {
        if article.tag == 0
            || article
                .meshes()
                .iter()
                .all(|mesh| mesh.mesh.indices.is_empty())
        {
            continue;
        }
        let fourcc = String::from_utf8_lossy(&article.tag.to_le_bytes()).into_owned();
        let name = if article.name.trim().is_empty() {
            fourcc.clone()
        } else {
            article.name.clone()
        };
        assets.entry(article.tag).or_insert(LibraryAsset {
            tag: article.tag,
            name,
            fourcc,
        });
    }
    let mut assets: Vec<_> = assets.into_values().collect();
    assets.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then(left.tag.cmp(&right.tag))
    });
    assets
}

fn scene_scale(record: &SceneElement) -> ObjectScale {
    let params = record.params.first().map(Vec::as_slice).unwrap_or(&[]);
    let sx = params.get(7).copied().unwrap_or(100.0);
    let sy = params.get(8).copied().unwrap_or(sx);
    let sz = params.get(9).copied().unwrap_or(sx);
    let valid = |value: f32| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            100.0
        }
    };
    ObjectScale::from_percent(Vec3::new(valid(sx), valid(sy), valid(sz)))
        .expect("GEOM scale fallbacks are positive and finite")
}

pub fn read_scn(source: &[u8], objects: &mut Vec<Object>) -> Result<()> {
    let text = std::str::from_utf8(source).context("Forward scene is not UTF-8")?;
    let scene = Scene::parse(text)?;
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let offset = |line: &str| line.as_ptr() as usize - text.as_ptr() as usize;
    for (element, record) in scene.elements.iter().enumerate() {
        if record.kind != ElementKind::Geom {
            continue;
        }
        let tag = Scene::param_u32(record, 0, 1).context("Missing GEOM object tag")?;
        let header = record.line - 1;
        let next = scene
            .elements
            .get(element + 1)
            .map_or(lines.len(), |next| next.line - 1);
        let end = (header + 1..next)
            .find(|&index| lines[index].trim().is_empty())
            .unwrap_or(next);
        let bytes = offset(lines[header])..lines.get(end).map_or(source.len(), |line| offset(line));
        let tokens = |line: usize| {
            lines
                .get(line)
                .into_iter()
                .flat_map(|line| line.split_whitespace())
                .map(|token| {
                    let start = offset(token);
                    start..start + token.len()
                })
                .collect::<Vec<_>>()
        };
        ensure!(record.orientation.is_some(), "Missing GEOM orientation");
        let original = Transform::new(record.position);
        let scale = scene_scale(record);
        let params = tokens(header + 3);
        let tag_token = params
            .get(1)
            .cloned()
            .context("Missing GEOM object tag token")?;
        let scale_tokens = if record
            .params
            .first()
            .is_some_and(|values| values.len() == params.len())
        {
            params.iter().skip(7).take(3).cloned().collect()
        } else {
            Vec::new()
        };
        let id = objects.len();
        objects.push(Object {
            id,
            name: format!(
                "{} ({})",
                record.name.as_deref().unwrap_or("Geometry Element"),
                String::from_utf8_lossy(&tag.to_le_bytes())
            ),
            source: MeshKey::Scn(tag),
            native_knockable: None,
            model_group: None,
            transform: original,
            deleted: false,
            created: false,
            created_name: None,
            original: ObjectTransform {
                transform: original,
                scale,
            },
            basis: scn_transform(record),
            scale,
            record: Some(ScnRecord {
                element,
                bytes,
                tag: tag_token,
                position: tokens(header + 1)
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid GEOM position"))?,
                orientation: tokens(header + 2)
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid GEOM orientation"))?,
                scale: scale_tokens,
            }),
        });
    }
    Ok(())
}

pub fn read_crp(
    crp: &Crp,
    data: &[u8],
    geometry: &TrackGeometry,
    objects: &mut Vec<Object>,
) -> Result<()> {
    let articles = crp.articles(data)?;
    for mesh in &geometry.world {
        if mesh
            .meshes()
            .iter()
            .all(|mesh| mesh.mesh.indices.is_empty())
        {
            continue;
        }
        let article = &articles[mesh.index];
        let has_transform = article
            .parts
            .iter()
            .any(|entry| entry.is_part(tags::TR) && entry.data_len() >= 64);
        let knockable = if has_transform && mesh.tag == crate::knockable::CONE {
            article
                .level(tags::BASE)
                .map(|entry| {
                    Base::parse(crp.entry_data(data, entry)?, entry.data_offset())
                        .map_err(anyhow::Error::from)
                })
                .transpose()?
                .filter(|base| !base.is_library() && base.flags & 0x40 == 0)
                .map(|base| base.tag_u32())
        } else {
            None
        };
        let position = if article
            .parts
            .iter()
            .any(|entry| entry.is_part(tags::TR) && entry.data_len() >= 64)
        {
            mesh.transform.w_axis.truncate().to_array()
        } else if let Some(base) = article.level(tags::BASE) {
            Base::parse(crp.entry_data(data, base)?, base.data_offset())?.centre
        } else {
            [0.0; 3]
        };
        let id = objects.len();
        let original = Transform::new(position);
        objects.push(Object {
            id,
            name: if mesh.name.is_empty() {
                format!("Article {}", mesh.index)
            } else {
                mesh.name.clone()
            },
            source: MeshKey::Crp(mesh.index),
            native_knockable: knockable,
            model_group: None,
            transform: original,
            deleted: false,
            created: false,
            created_name: None,
            original: ObjectTransform::new(original),
            basis: mesh.transform,
            scale: ObjectScale::identity(),
            record: None,
        });
    }
    Ok(())
}

#[cfg(test)]
pub fn write_scn(source: &[u8], objects: &[Object]) -> Result<Vec<u8>> {
    write_scn_objects(source, objects.iter())
}

pub fn write_scn_objects<'a>(
    source: &[u8],
    objects: impl Iterator<Item = &'a Object> + Clone,
) -> Result<Vec<u8>> {
    write_scn_without(source, objects, |_| false)
}

pub fn write_scn_without<'a>(
    source: &[u8],
    objects: impl Iterator<Item = &'a Object> + Clone,
    omit: impl Fn(&Object) -> bool,
) -> Result<Vec<u8>> {
    let mut output = Vec::with_capacity(source.len());
    let mut cursor = 0;
    let scene = Scene::parse(std::str::from_utf8(source)?)?;
    let version = scene
        .elements
        .iter()
        .find(|element| element.kind == ElementKind::Geom)
        .map_or(5, |element| element.version);
    let line_ending = if source.windows(2).any(|window| window == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut original = scene.elements.into_iter().enumerate().peekable();
    let mut expected = Vec::new();
    for object in objects.clone() {
        let Some(record) = &object.record else {
            continue;
        };
        while original
            .peek()
            .is_some_and(|(index, _)| *index < record.element)
        {
            expected.push(original.next().unwrap().1);
        }
        let (_, mut element) = original.next().context("Missing original GEOM element")?;
        if object.deleted || omit(object) {
            output.extend_from_slice(&source[cursor..record.bytes.start]);
            cursor = record.bytes.end;
            continue;
        }
        let orientation = object.orientation(object.transform);
        for (token, value) in record
            .position
            .iter()
            .zip(object.transform.position)
            .chain(record.orientation.iter().zip(orientation.to_cols_array()))
        {
            if std::str::from_utf8(&source[token.clone()])?.parse::<f32>()? != value {
                output.extend_from_slice(&source[cursor..token.start]);
                write!(output, "{value}")?;
                cursor = token.end;
            }
        }
        // Retargeting a placement writes only its own GEOM tag. An unchanged
        // record keeps its original token bytes, so undoing a retarget restores
        // the source scene byte for byte. The tag token stays before the scale
        // tokens, so it must be emitted while the cursor is still ascending.
        let MeshKey::Scn(tag) = object.source else {
            anyhow::bail!("An SCN record is not an SCN placement");
        };
        if std::str::from_utf8(&source[record.tag.clone()])?.parse::<u32>()? != tag {
            output.extend_from_slice(&source[cursor..record.tag.start]);
            write!(output, "{tag}")?;
            cursor = record.tag.end;
            *element
                .params
                .first_mut()
                .context("Missing GEOM parameters")?
                .get_mut(1)
                .context("Missing GEOM object tag parameter")? = tag as f32;
            *element
                .params_text
                .first_mut()
                .context("Missing GEOM parameter tokens")?
                .get_mut(1)
                .context("Missing GEOM object tag token")? = tag.to_string();
        }
        let scale_values = if object.scale != object.original.scale {
            record.scale_values(object.scale)?
        } else {
            Vec::new()
        };
        let mut scale_writes = Vec::new();
        for (index, (token, value)) in record.scale.iter().zip(scale_values).enumerate() {
            if std::str::from_utf8(&source[token.clone()])?.parse::<f32>()? != value {
                scale_writes.push((index, token.clone(), value));
            }
        }
        for (_, token, value) in &scale_writes {
            output.extend_from_slice(&source[cursor..token.start]);
            write!(output, "{value}")?;
            cursor = token.end;
        }
        for (index, _, value) in scale_writes {
            *element
                .params
                .first_mut()
                .context("Missing GEOM parameters")?
                .get_mut(7 + index)
                .context("Missing GEOM scale parameter")? = value;
            *element
                .params_text
                .first_mut()
                .context("Missing GEOM parameter tokens")?
                .get_mut(7 + index)
                .context("Missing GEOM scale token")? = value.to_string();
        }
        element.position = object.transform.position;
        element.orientation = Some(orientation.to_cols_array_2d());
        expected.push(element);
    }
    expected.extend(original.map(|(_, element)| element));
    output.extend_from_slice(&source[cursor..]);
    for object in objects.filter(|object| object.created && !object.deleted && !omit(object)) {
        let (record, element) = created_geom(object, version, line_ending)?;
        if !output.ends_with(b"\n") {
            output.extend_from_slice(line_ending.as_bytes());
        }
        output.extend_from_slice(record.as_bytes());
        expected.push(element);
    }
    let mut parsed = Scene::parse(std::str::from_utf8(&output)?)?.elements;
    ensure!(
        parsed.len() == expected.len(),
        "Saved scene has the wrong number of elements"
    );
    for (element, expected) in parsed.iter_mut().zip(expected) {
        element.line = expected.line;
        ensure!(
            *element == expected,
            "A saved scene element did not round-trip: expected {expected:?}, found {element:?}"
        );
    }
    Ok(output)
}

fn created_geom(
    object: &Object,
    version: u32,
    line_ending: &str,
) -> Result<(String, SceneElement)> {
    let MeshKey::Scn(tag) = object.source else {
        anyhow::bail!("A created object is not an SCN placement");
    };
    object.scale.validate()?;
    if version < 5 && !object.scale.is_uniform() {
        return Err(ScaleError::LegacyCreatedAnisotropic.into());
    }
    let scale = object.scale.percent().to_array();
    let orientation = object.orientation(object.transform).to_cols_array();
    let rows = [
        [orientation[0], orientation[1], orientation[2]],
        [orientation[3], orientation[4], orientation[5]],
        [orientation[6], orientation[7], orientation[8]],
    ];
    let mut params = vec![
        "0".to_owned(),
        tag.to_string(),
        "0".to_owned(),
        "0".to_owned(),
        "-1".to_owned(),
        "1".to_owned(),
        "1".to_owned(),
        scale[0].to_string(),
    ];
    if version >= 5 {
        params.extend([scale[1].to_string(), scale[2].to_string()]);
    }
    let [x, y, z] = object.transform.position;
    let name = object
        .created_name
        .as_deref()
        .unwrap_or(&object.name)
        .replace(['\r', '\n'], " ");
    let mut record = format!("GEOM_ELEMENT {version}{line_ending}{x} {y} {z}{line_ending}");
    record.push_str(&format!(
        "{} {} {} {} {} {} {} {} {}{line_ending}",
        orientation[0],
        orientation[1],
        orientation[2],
        orientation[3],
        orientation[4],
        orientation[5],
        orientation[6],
        orientation[7],
        orientation[8]
    ));
    record.push_str(&params.join(" "));
    record.push_str(line_ending);
    record.push_str(&name);
    record.push_str(line_ending);
    let element = SceneElement {
        kind: ElementKind::Geom,
        version,
        position: object.transform.position,
        orientation: Some(rows),
        params: vec![
            params
                .iter()
                .map(|token| token.parse::<f32>())
                .collect::<std::result::Result<_, _>>()?,
        ],
        params_text: vec![params],
        name: Some(name),
        line: 0,
    };
    Ok((record, element))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nfs_assets::{
        mesh::article_parts,
        track::{ArticleMeshes, TrackGeometry},
    };
    use nfs_formats::crp::{ArticleGeometry, Primitive};

    fn article(name: &str, tag: u32, index: usize, drawable: bool) -> ArticleMeshes {
        let geometry = ArticleGeometry {
            name: name.into(),
            base: None,
            transform: None,
            transforms: vec![],
            primitives: if drawable {
                vec![Primitive {
                    lod: 0,
                    prim_type: 3,
                    flags: 0,
                    material: 0,
                    key_hi: 0,
                    sphere: [0.0; 4],
                    positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
                    normals: vec![],
                    uvs: vec![],
                    colors: vec![],
                    vertex_indices: vec![],
                    uv_indices: vec![],
                    vt_first: 0,
                }]
            } else {
                vec![]
            },
        };
        ArticleMeshes {
            name: name.into(),
            lods: vec![(0, article_parts(&geometry, 0, &mut 0))],
            transform: Mat4::IDENTITY,
            tag,
            animation: None,
            index,
            collides: false,
        }
    }

    #[test]
    fn created_geom_uses_the_existing_version_and_line_ending() {
        let object = Object::scene_placement(
            1,
            "Talker (TALK)".into(),
            "Talker".into(),
            123,
            Transform {
                position: [4.0, 5.0, 6.0],
                rotation_degrees: [0.0, 90.0, 0.0],
            },
        );
        let v4 = b"GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 100\nProp";
        let saved = write_scn(v4, std::slice::from_ref(&object)).unwrap();
        assert!(saved.starts_with(v4));
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements.len(), 2);
        assert_eq!(parsed.elements[1].version, 4);
        assert_eq!(parsed.elements[1].params[0].len(), 8);
        assert_eq!(parsed.elements[1].name.as_deref(), Some("Talker"));
        assert_eq!(Scene::param_u32(&parsed.elements[1], 0, 1), Some(123));

        let v5 = b"GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nProp\r\n";
        let saved = write_scn(v5, std::slice::from_ref(&object)).unwrap();
        assert!(saved.starts_with(v5));
        assert!(saved.windows(2).any(|window| window == b"\r\n"));
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements[1].version, 5);
        assert_eq!(parsed.elements[1].params[0].len(), 10);
    }

    const LEGACY: &str =
        "GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 61.5\nLegacy\n";
    const VERSION_FIVE: &str = "GEOM_ELEMENT 5\r\n4 5 6\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nProp\r\n";

    fn read_one(source: &str) -> Object {
        let mut objects = Vec::new();
        read_scn(source.as_bytes(), &mut objects).unwrap();
        objects.pop().unwrap()
    }

    #[test]
    fn legacy_uniform_scale_tokens_round_trip() {
        let mut object = read_one(LEGACY);
        assert_eq!(object.placement().scale.multiplier(), Vec3::splat(0.615));
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::splat(0.615)).unwrap(),
            object.placement().scale
        );
        assert_eq!(
            write_scn(LEGACY.as_bytes(), std::slice::from_ref(&object)).unwrap(),
            LEGACY.as_bytes()
        );

        object.scale = ObjectScale::from_multiplier(Vec3::splat(2.0)).unwrap();
        let saved = write_scn(LEGACY.as_bytes(), &[object]).unwrap();
        assert_eq!(saved, LEGACY.replace("61.5", "200").as_bytes());
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements[0].params[0].len(), 8);
        assert_eq!(parsed.elements[0].params[0][7], 200.0);
    }

    #[test]
    fn retargeting_one_scn_record_writes_only_that_placements_tag() {
        let original = u32::from_le_bytes(*b"MESH");
        let private = u32::from_le_bytes(*b"i001");
        let first = format!(
            "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 {original} 0 0 -1 1 1 100 100 100\r\nLeft\r\n"
        );
        let second = format!(
            "GEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 {original} 0 0 -1 1 1 100 100 100\r\nRight\r\n"
        );
        let source = format!("{first}{second}");
        let mut objects = Vec::new();
        read_scn(source.as_bytes(), &mut objects).unwrap();
        assert_eq!(objects.len(), 2);

        objects[0].source = MeshKey::Scn(private);
        let saved = write_scn(source.as_bytes(), &objects).unwrap();
        let text = std::str::from_utf8(&saved).unwrap();
        assert!(text.contains(&second), "the sibling record must not change");
        let parsed = Scene::parse(text).unwrap();
        assert_eq!(Scene::param_u32(&parsed.elements[0], 0, 1), Some(private));
        assert_eq!(Scene::param_u32(&parsed.elements[1], 0, 1), Some(original));

        // Restoring the binding restores the source bytes exactly, including
        // the original tag token spelling.
        objects[0].source = MeshKey::Scn(original);
        assert_eq!(
            write_scn(source.as_bytes(), &objects).unwrap(),
            source.as_bytes()
        );
    }

    #[test]
    fn version_five_scale_tokens_round_trip_xyz_and_keep_rotated_orientation() {
        let mut object = read_one(VERSION_FIVE);
        assert_eq!(
            write_scn(VERSION_FIVE.as_bytes(), std::slice::from_ref(&object)).unwrap(),
            VERSION_FIVE.as_bytes()
        );

        object.scale = ObjectScale::from_multiplier(Vec3::new(2.0, 0.5, 1.25)).unwrap();
        let saved = write_scn(VERSION_FIVE.as_bytes(), &[object]).unwrap();
        assert_eq!(
            saved,
            VERSION_FIVE
                .replace("61.5 61.5 61.5", "200 50 125")
                .as_bytes()
        );
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements[0].params[0][7..], [200.0, 50.0, 125.0]);
        assert_eq!(
            parsed.elements[0].orientation,
            Some([[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]])
        );
    }

    #[test]
    fn nonuniform_scale_keeps_rotated_normals_perpendicular_to_their_surface() {
        let mut object = read_one(VERSION_FIVE);
        object.scale = ObjectScale::from_multiplier(Vec3::new(2.0, 0.5, 1.25)).unwrap();
        let model = object.model();
        let normal_matrix = model.inverse().transpose();
        let tangent = model.transform_vector3(Vec3::X).normalize();
        let normal = normal_matrix.transform_vector3(Vec3::Z).normalize();
        assert!(tangent.dot(normal).abs() < 1e-5);
    }

    #[test]
    fn scale_serialization_rejects_invalid_values() {
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::new(0.0, 1.0, 1.0)),
            Err(ScaleError::NonPositive)
        );
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::new(1.0, -1.0, 1.0)),
            Err(ScaleError::NonPositive)
        );
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::new(f32::NAN, 1.0, 1.0)),
            Err(ScaleError::NonFinite)
        );
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::new(1.0, f32::INFINITY, 1.0)),
            Err(ScaleError::NonFinite)
        );
        assert_eq!(
            ObjectScale::from_multiplier(Vec3::splat(f32::MAX)),
            Err(ScaleError::NonFinite)
        );

        let mut object = read_one(VERSION_FIVE);
        object.scale = ObjectScale {
            percent: Vec3::new(f32::NAN, 100.0, 100.0),
        };
        let error = write_scn(VERSION_FIVE.as_bytes(), &[object]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::NonFinite)
        );

        let mut legacy = read_one(LEGACY);
        legacy.scale = ObjectScale::from_multiplier(Vec3::new(2.0, 1.0, 1.0)).unwrap();
        let error = write_scn(LEGACY.as_bytes(), &[legacy]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::AnisotropicUniform)
        );
    }

    #[test]
    fn created_geom_writes_scale_for_uniform_legacy_and_version_five_xyz() {
        let mut object = Object::scene_placement(
            1,
            "Talker (TALK)".into(),
            "Talker".into(),
            123,
            Transform::new([4.0, 5.0, 6.0]),
        );
        object.scale = ObjectScale::from_multiplier(Vec3::new(2.0, 0.5, 1.25)).unwrap();
        let saved = write_scn(VERSION_FIVE.as_bytes(), std::slice::from_ref(&object)).unwrap();
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements[1].params[0][7..], [200.0, 50.0, 125.0]);

        object.scale = ObjectScale::from_multiplier(Vec3::splat(2.0)).unwrap();
        let saved = write_scn(LEGACY.as_bytes(), std::slice::from_ref(&object)).unwrap();
        let parsed = Scene::parse(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(parsed.elements[1].params[0].len(), 8);
        assert_eq!(parsed.elements[1].params[0][7], 200.0);

        object.scale = ObjectScale::from_multiplier(Vec3::new(2.0, 1.0, 0.5)).unwrap();
        let error = write_scn(LEGACY.as_bytes(), &[object]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::LegacyCreatedAnisotropic)
        );
    }

    #[test]
    fn legacy_created_records_report_the_created_format_scale_limit() {
        const LEGACY_XYZ: &str =
            "GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 100 50 25\nWide\n";
        let existing = read_one(LEGACY_XYZ);
        let anisotropic = ObjectScale::from_multiplier(Vec3::new(2.0, 0.5, 1.25)).unwrap();
        assert_eq!(existing.check_scale(anisotropic, 4), Ok(()));

        let mut created = Object::scene_placement(
            1,
            "Talker (TALK)".into(),
            "Talker".into(),
            123,
            Transform::new([4.0, 5.0, 6.0]),
        );
        let error = created.check_scale(anisotropic, 4).unwrap_err();
        assert_eq!(error, ScaleError::LegacyCreatedAnisotropic);
        assert!(
            error
                .to_string()
                .contains("created GEOM record below scene version 5")
        );
        assert_eq!(created.check_scale(anisotropic, 5), Ok(()));

        created.scale = anisotropic;
        let error = write_scn(LEGACY.as_bytes(), &[created]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::LegacyCreatedAnisotropic)
        );
    }

    #[test]
    fn library_assets_skip_empty_entries_and_keep_the_first_duplicate_name() {
        let prop = u32::from_le_bytes(*b"PROP");
        let geometry = TrackGeometry {
            world: vec![],
            library: vec![
                article("Zulu", 1, 0, true),
                article("Duplicate", 1, 1, true),
                article("", prop, 2, true),
                article("Empty", 3, 3, false),
                article("Zero", 0, 4, true),
            ],
            instances: vec![],
            skipped_primitives: 0,
        };
        let assets = read_assets(&geometry);
        assert_eq!(
            assets,
            [
                LibraryAsset {
                    tag: prop,
                    name: "PROP".into(),
                    fourcc: "PROP".into(),
                },
                LibraryAsset {
                    tag: 1,
                    name: "Zulu".into(),
                    fourcc: "\u{1}\0\0\0".into(),
                },
            ]
        );
    }
}
