use anyhow::{Context, Result, ensure};
use glam::{EulerRot, Mat3, Mat4, Vec3};
use nfs_assets::track::{TrackGeometry, geom_scale, scn_transform};
use nfs_formats::{
    crp::{Base, Crp, tags},
    scn::{ElementKind, Scene},
};
use serde::Serialize;
use std::{io::Write, ops::Range};

use crate::document::Position;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshKey {
    Scn(u32),
    Crp(usize),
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

#[derive(Debug, Serialize)]
pub struct Object {
    pub id: usize,
    pub name: String,
    pub source: MeshKey,
    #[serde(flatten)]
    pub transform: Transform,
    #[serde(skip)]
    pub deleted: bool,
    #[serde(skip)]
    original: Transform,
    #[serde(skip)]
    basis: Mat4,
    #[serde(skip)]
    scale: Vec3,
    #[serde(skip)]
    record: Option<ScnRecord>,
}

#[derive(Debug)]
struct ScnRecord {
    element: usize,
    bytes: Range<usize>,
    position: [Range<usize>; 3],
    orientation: [Range<usize>; 9],
}

impl Object {
    pub fn world_edit(&self) -> Mat4 {
        self.world_edit_with(self.transform)
    }

    fn world_edit_with(&self, transform: Transform) -> Mat4 {
        Mat4::from_translation(transform.position.into())
            * Mat4::from_mat3(transform.rotation())
            * Mat4::from_translation(-Vec3::from(self.original.position))
    }

    pub fn model(&self) -> Mat4 {
        self.model_with(self.transform)
    }

    pub fn model_with(&self, transform: Transform) -> Mat4 {
        match self.source {
            MeshKey::Scn(_) => {
                let mut model = Mat4::from_mat3(self.orientation(transform));
                model.w_axis = Vec3::from(transform.position).extend(1.0);
                model * Mat4::from_scale(self.scale)
            }
            MeshKey::Crp(_) if transform == self.original => self.basis,
            MeshKey::Crp(_) => self.world_edit_with(transform) * self.basis,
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
        self.deleted || self.transform != self.original
    }

    pub fn rotated(&self) -> bool {
        self.transform.rotation_degrees != [0.0; 3]
    }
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
        let id = objects.len();
        objects.push(Object {
            id,
            name: format!(
                "{} ({})",
                record.name.as_deref().unwrap_or("Geometry Element"),
                String::from_utf8_lossy(&tag.to_le_bytes())
            ),
            source: MeshKey::Scn(tag),
            transform: original,
            deleted: false,
            original,
            basis: scn_transform(record),
            scale: geom_scale(record),
            record: Some(ScnRecord {
                element,
                bytes,
                position: tokens(header + 1)
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid GEOM position"))?,
                orientation: tokens(header + 2)
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid GEOM orientation"))?,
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
            transform: original,
            deleted: false,
            original,
            basis: mesh.transform,
            scale: Vec3::ONE,
            record: None,
        });
    }
    Ok(())
}

pub fn write_scn(source: &[u8], objects: &[Object]) -> Result<Vec<u8>> {
    let mut output = Vec::with_capacity(source.len());
    let mut cursor = 0;
    let mut original = Scene::parse(std::str::from_utf8(source)?)?
        .elements
        .into_iter()
        .enumerate()
        .peekable();
    let mut expected = Vec::new();
    for object in objects {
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
        if object.deleted {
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
        element.position = object.transform.position;
        element.orientation = Some(orientation.to_cols_array_2d());
        expected.push(element);
    }
    expected.extend(original.map(|(_, element)| element));
    output.extend_from_slice(&source[cursor..]);
    let mut parsed = Scene::parse(std::str::from_utf8(&output)?)?.elements;
    ensure!(
        parsed.len() == expected.len(),
        "Staged scene has the wrong number of elements"
    );
    for (element, expected) in parsed.iter_mut().zip(expected) {
        element.line = expected.line;
        ensure!(
            *element == expected,
            "A staged scene element did not round-trip"
        );
    }
    Ok(output)
}
