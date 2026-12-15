//! Native CRP level `CmAn` payloads for the pre-race AnimCam.
use anyhow::{Context, Result, ensure};
use glam::Quat;
use serde::{Deserialize, Serialize};

const HEADER: usize = 0x2c;
const KEY: usize = 0x34;
const NAME_BYTES: usize = 0x24;
const MAX_KEYS: usize = 4096;
const KEYS_PER_SECOND: f32 = 28.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct IntroKeyframe {
    pub(crate) position: [f32; 3],
    pub(crate) rotation: [f32; 4],
    pub(crate) scale: [f32; 3],
    // Homogeneous position and two unread words in native keys.
    opaque: [u32; 3],
}

impl IntroKeyframe {
    pub(crate) fn new(position: [f32; 3], rotation: [f32; 4]) -> Self {
        Self {
            position,
            rotation,
            scale: [1.0; 3],
            opaque: [1.0f32.to_bits(), 1.0f32.to_bits(), 0],
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.position
                .iter()
                .chain(&self.rotation)
                .chain(&self.scale)
                .all(|n| n.is_finite()),
            "non-finite intro camera key"
        );
        let q = Quat::from_array(self.rotation);
        ensure!(
            q.length_squared().is_finite() && q.length_squared() > 1e-8,
            "invalid intro camera quaternion"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct IntroClip {
    pub(crate) name: String,
    pub(crate) frames: Vec<IntroKeyframe>,
    // Stock files contain non-zero padding after the C string. Retain all of it
    // for a load/save of an unchanged name, and retain the unused interval word.
    native_prefix: Vec<u8>,
    native_tail: Vec<u8>,
}

impl IntroClip {
    pub(crate) fn decode(payload: &[u8]) -> Result<Self> {
        ensure!(payload.len() >= HEADER, "truncated CmAn header");
        let count = word(payload, 0x28) as usize;
        ensure!(
            (2..=MAX_KEYS).contains(&count),
            "unsupported CmAn key count: {count}"
        );
        let key_end = HEADER + count * KEY;
        ensure!(
            matches!(payload.len().checked_sub(key_end), Some(0 | 4)),
            "CmAn key length does not match count"
        );
        let name = std::str::from_utf8(c_name(&payload[..NAME_BYTES]))
            .context("invalid CmAn name")?
            .to_owned();
        let frames = payload[HEADER..key_end]
            .as_chunks::<KEY>()
            .0
            .iter()
            .map(|b| IntroKeyframe {
                rotation: std::array::from_fn(|i| scalar(b, i * 4)),
                position: std::array::from_fn(|i| scalar(b, 0x10 + i * 4)),
                scale: std::array::from_fn(|i| scalar(b, 0x20 + i * 4)),
                opaque: [word(b, 0x1c), word(b, 0x2c), word(b, 0x30)],
            })
            .collect::<Vec<_>>();
        let clip = Self {
            name,
            frames,
            native_prefix: payload[..0x28].to_vec(),
            native_tail: payload[key_end..].to_vec(),
        };
        clip.validate()?;
        Ok(clip)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.is_empty()
                && self.name.len() < NAME_BYTES
                && self.name.bytes().all(|c| (0x20..=0x7e).contains(&c)),
            "intro name must be 1–35 printable ASCII bytes"
        );
        ensure!(
            (2..=MAX_KEYS).contains(&self.frames.len()),
            "unsupported CmAn key count"
        );
        ensure!(
            matches!(self.native_tail.len(), 0 | 4),
            "invalid CmAn trailing bytes"
        );
        ensure!(self.native_prefix.len() == 0x28, "invalid CmAn prefix");
        for (i, key) in self.frames.iter().enumerate() {
            key.validate()
                .with_context(|| format!("intro camera key {i}"))?;
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = self.native_prefix.clone();
        if c_name(&bytes[..NAME_BYTES]) != self.name.as_bytes() {
            let name = self.name.as_bytes();
            bytes[..NAME_BYTES].fill(0);
            bytes[..name.len()].copy_from_slice(name);
        }
        bytes.extend((self.frames.len() as u32).to_le_bytes());
        for key in &self.frames {
            for value in key.rotation.into_iter().chain(key.position) {
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend(key.opaque[0].to_le_bytes());
            for value in key.scale {
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend(key.opaque[1].to_le_bytes());
            bytes.extend(key.opaque[2].to_le_bytes());
        }
        bytes.extend_from_slice(&self.native_tail);
        Ok(bytes)
    }

    pub(crate) fn duration_seconds(&self) -> f32 {
        self.frames.len().saturating_sub(2) as f32 / KEYS_PER_SECOND
    }

    pub(crate) fn from_two_poses(
        name: String,
        duration_seconds: f32,
        start: IntroKeyframe,
        end: IntroKeyframe,
    ) -> Result<Self> {
        ensure!(
            duration_seconds.is_finite()
                && (1.0 / KEYS_PER_SECOND..=6.0).contains(&duration_seconds),
            "intro duration must fit in the pre-race countdown (1/28–6 seconds)"
        );
        start.validate()?;
        end.validate()?;
        let steps = (duration_seconds * KEYS_PER_SECOND).round() as usize;
        let mut frames = Vec::with_capacity(steps + 2);
        let q0 = Quat::from_array(start.rotation).normalize();
        let q1 = Quat::from_array(end.rotation).normalize();
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let mut key = IntroKeyframe::new(
                std::array::from_fn(|axis| {
                    start.position[axis] * (1.0 - t) + end.position[axis] * t
                }),
                q0.slerp(q1, t).to_array(),
            );
            key.scale =
                std::array::from_fn(|axis| start.scale[axis] * (1.0 - t) + end.scale[axis] * t);
            frames.push(key);
        }
        // At i >= len - 2 the engine switches view; the extra final copy
        // lets the previous interval approach the requested endpoint.
        frames.push(frames.last().unwrap().clone());
        let mut native_prefix = vec![0; 0x28];
        native_prefix[0x24..0x28].copy_from_slice(&0.1f32.to_le_bytes());
        let clip = Self {
            name,
            frames,
            native_prefix,
            native_tail: vec![0; 4],
        };
        clip.validate()?;
        Ok(clip)
    }
}

fn c_name(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn scalar(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(word(bytes, offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> IntroClip {
        let q = [0., 0., 0., 1.];
        IntroClip::from_two_poses(
            "camera00".into(),
            4.25,
            IntroKeyframe::new([0., 2., -4.], q),
            IntroKeyframe::new([0., 1., -2.], q),
        )
        .unwrap()
    }

    #[test]
    fn stock_timing_and_native_layout() {
        let clip = clip();
        assert_eq!(clip.frames.len(), 121);
        assert_eq!(clip.duration_seconds(), 4.25);
        let bytes = clip.encode().unwrap();
        assert_eq!(bytes.len(), 6340);
        assert_eq!(&bytes[..9], b"camera00\0");
        assert_eq!(scalar(&bytes, 0x24), 0.1);
        assert_eq!(word(&bytes, 0x28), 121);
        assert_eq!(scalar(&bytes, 0x2c + 0x14), 2.);
    }

    #[test]
    fn preserves_opaque_words_and_unmodified_name_padding() {
        let mut b = clip().encode().unwrap();
        b[0x20..0x24].copy_from_slice(&0xABCD_1234u32.to_le_bytes());
        b[0x2c + 0x30..0x2c + 0x34].copy_from_slice(&0xFFC0_1234u32.to_le_bytes());
        let mut parsed = IntroClip::decode(&b).unwrap();
        assert_eq!(parsed.encode().unwrap(), b);
        parsed.frames[0].position[0] = 3.0;
        b[0x2c + 0x10..0x2c + 0x14].copy_from_slice(&3.0f32.to_le_bytes());
        assert_eq!(parsed.encode().unwrap(), b);
    }

    #[test]
    fn rejects_malformed_payload() {
        let mut b = clip().encode().unwrap();
        assert!(IntroClip::decode(&b[..43]).is_err());
        assert!(IntroClip::decode(&b[..b.len() - 1]).is_err());
        b[0x28..0x2c].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(IntroClip::decode(&b).is_err());
    }
}
