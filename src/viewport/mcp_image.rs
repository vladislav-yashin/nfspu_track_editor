//! Bounded PNG delivery shared by MCP image tools.

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use png::{BitDepth, ColorType, Compression, Encoder};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Map, Value};
use std::io::{self, Write};

pub const PNG_MIME_TYPE: &str = "image/png";
pub const MAX_DIMENSION: u32 = 2048;
pub const MAX_SOURCE_PIXELS: u32 = 16 * 1024 * 1024;
pub const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowOrder {
    TopDown,
    BottomUp,
}

pub struct RgbaView<'a> {
    width: u32,
    height: u32,
    rows: RowOrder,
    pixels: &'a [u8],
}

impl<'a> RgbaView<'a> {
    pub fn new(width: u32, height: u32, pixels: &'a [u8], rows: RowOrder) -> Result<Self> {
        let expected = checked_rgba_len(width, height)?;
        ensure!(
            pixels.len() == expected,
            "RGBA buffer has {} bytes; expected {expected}",
            pixels.len()
        );
        Ok(Self {
            width,
            height,
            rows,
            pixels,
        })
    }

    fn row(&self, y: u32) -> &'a [u8] {
        let y = match self.rows {
            RowOrder::TopDown => y,
            RowOrder::BottomUp => self.height - 1 - y,
        };
        let row_bytes = self.width as usize * 4;
        let start = y as usize * row_bytes;
        &self.pixels[start..start + row_bytes]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PngImage {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl PngImage {
    pub fn encode(source: RgbaView<'_>, max_dimension: u32) -> Result<Self> {
        let (width, height) = fit_dimensions(source.width, source.height, max_dimension)?;
        let pixels = resized_pixels(&source, width, height);
        let data = encode_png(width, height, &pixels)?;
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn content(&self) -> ContentBlock {
        ContentBlock::image(STANDARD.encode(self.data()), PNG_MIME_TYPE)
    }
}

#[derive(Clone, Debug)]
pub struct ImageResponse {
    pub image: PngImage,
    pub document_id: String,
    pub track_id: Option<String>,
    pub revision: u64,
    pub details: Map<String, Value>,
}

impl ImageResponse {
    pub fn new(
        image: PngImage,
        document_id: impl Into<String>,
        track_id: Option<String>,
        revision: u64,
    ) -> Self {
        Self {
            image,
            document_id: document_id.into(),
            track_id,
            revision,
            details: Map::new(),
        }
    }

    pub fn metadata(&self) -> Value {
        let mut metadata = self.details.clone();
        // Response fields take precedence over details, including an absent track_id.
        metadata.remove("track_id");
        metadata.insert("document_id".into(), Value::from(self.document_id.clone()));
        if let Some(track_id) = &self.track_id {
            metadata.insert("track_id".into(), Value::from(track_id.clone()));
        }
        metadata.insert("revision".into(), Value::from(self.revision));
        metadata.insert("width".into(), Value::from(self.image.width()));
        metadata.insert("height".into(), Value::from(self.image.height()));
        Value::Object(metadata)
    }

    pub fn into_call_tool_result(self) -> CallToolResult {
        let metadata = self.metadata();
        let mut result = CallToolResult::success(vec![self.image.content()]);
        result.structured_content = Some(metadata);
        result
    }
}

pub fn checked_rgba_len(width: u32, height: u32) -> Result<usize> {
    ensure!(
        width > 0 && height > 0,
        "Image dimensions must be greater than zero"
    );
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        pixels <= u64::from(MAX_SOURCE_PIXELS),
        "Image of {width} × {height} exceeds the 16 megapixel source limit"
    );
    usize::try_from(pixels * 4).context("Image dimensions exceed the address space")
}

pub fn resolve_max_dimension(requested: Option<u32>, default: u32) -> Result<u32> {
    ensure!(
        (1..=MAX_DIMENSION).contains(&default),
        "Default max_dimension must be between 1 and {MAX_DIMENSION} pixels"
    );
    let max_dimension = requested.unwrap_or(default);
    ensure!(
        (1..=MAX_DIMENSION).contains(&max_dimension),
        "max_dimension must be between 1 and {MAX_DIMENSION} pixels"
    );
    Ok(max_dimension)
}

pub fn fit_dimensions(width: u32, height: u32, max_dimension: u32) -> Result<(u32, u32)> {
    ensure!(
        width > 0 && height > 0,
        "Image dimensions must be greater than zero"
    );
    ensure!(
        (1..=MAX_DIMENSION).contains(&max_dimension),
        "max_dimension must be between 1 and {MAX_DIMENSION} pixels"
    );
    if width.max(height) <= max_dimension {
        return Ok((width, height));
    }
    let long = u64::from(width.max(height));
    let short = u64::from(width.min(height));
    let scaled = u32::try_from((short * u64::from(max_dimension) + long / 2) / long)
        .context("Scaled image dimension exceeds the supported range")?
        .max(1);
    if width >= height {
        Ok((max_dimension, scaled))
    } else {
        Ok((scaled, max_dimension))
    }
}

fn resized_pixels(source: &RgbaView<'_>, width: u32, height: u32) -> Vec<u8> {
    if width == source.width && height == source.height {
        if source.rows == RowOrder::TopDown {
            return source.pixels.to_vec();
        }
        // A pure row flip must copy bytes directly so transparent RGB is preserved.
        let row_bytes = width as usize * 4;
        let mut result = Vec::with_capacity(row_bytes * height as usize);
        for y in 0..height {
            result.extend_from_slice(source.row(y));
        }
        return result;
    }
    let mut result = Vec::with_capacity(width as usize * height as usize * 4);
    let source_width = u64::from(source.width);
    let source_height = u64::from(source.height);
    for y in 0..height {
        let top = u64::from(y) * source_height / u64::from(height);
        let bottom = (((u64::from(y) + 1) * source_height) / u64::from(height)).max(top + 1);
        for x in 0..width {
            let left = u64::from(x) * source_width / u64::from(width);
            let right = (((u64::from(x) + 1) * source_width) / u64::from(width)).max(left + 1);
            let mut color = [0_u64; 3];
            let mut alpha = 0_u64;
            let mut count = 0_u64;
            for sy in top..bottom {
                let row = source.row(sy as u32);
                for sx in left..right {
                    let pixel = &row[sx as usize * 4..][..4];
                    let pixel_alpha = u64::from(pixel[3]);
                    for (channel, value) in color.iter_mut().zip(&pixel[..3]) {
                        *channel += u64::from(*value) * pixel_alpha;
                    }
                    alpha += pixel_alpha;
                    count += 1;
                }
            }
            result.extend(color.map(|value| ((value + alpha / 2) / alpha.max(1)) as u8));
            result.push(((alpha + count / 2) / count.max(1)) as u8);
        }
    }
    result
}

fn encode_png(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>> {
    let mut output = LimitedWriter::new(MAX_PNG_BYTES);
    let encoded = {
        let mut encoder = Encoder::new(&mut output, width, height);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(Compression::Fast);
        let mut writer = encoder
            .write_header()
            .context("Cannot start PNG encoding")?;
        writer
            .write_image_data(pixels)
            .context("Cannot encode PNG pixels")
    };
    if output.exceeded {
        anyhow::bail!("PNG exceeds the 8 MiB size limit");
    }
    encoded?;
    Ok(output.data)
}

struct LimitedWriter {
    data: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl LimitedWriter {
    fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            limit,
            exceeded: false,
        }
    }
}

impl Write for LimitedWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.data.len().saturating_add(buffer.len()) > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("PNG exceeds the 8 MiB size limit"));
        }
        self.data.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        pixels.truncate(frame.buffer_size());
        (frame.width, frame.height, pixels)
    }

    #[test]
    fn png_round_trip_preserves_rgba_pixels() {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100,
            110, 120,
        ];
        let image = PngImage::encode(
            RgbaView::new(3, 2, &pixels, RowOrder::TopDown).unwrap(),
            MAX_DIMENSION,
        )
        .unwrap();
        assert_eq!((image.width(), image.height()), (3, 2));
        assert!(image.data().starts_with(b"\x89PNG\r\n\x1a\n"));
        let (width, height, decoded) = decode_png(image.data());
        assert_eq!((width, height), (3, 2));
        assert_eq!(decoded, pixels);
    }

    #[test]
    fn bottom_up_gl_rows_are_flipped_to_top_down() {
        // glReadPixels stores the bottom row first.
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, // bottom
            0, 0, 255, 255, 255, 255, 255, 255, // top
        ];
        let image = PngImage::encode(
            RgbaView::new(2, 2, &pixels, RowOrder::BottomUp).unwrap(),
            MAX_DIMENSION,
        )
        .unwrap();
        let (_, _, decoded) = decode_png(image.data());
        assert_eq!(
            decoded,
            [
                0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255,
            ]
        );
    }

    #[test]
    fn bottom_up_flip_preserves_transparent_rgb_bytes_without_resizing() {
        let pixels = [
            1, 2, 3, 0, 4, 5, 6, 255, // bottom row
            7, 8, 9, 0, 10, 11, 12, 255, // top row
        ];
        let image = PngImage::encode(
            RgbaView::new(2, 2, &pixels, RowOrder::BottomUp).unwrap(),
            MAX_DIMENSION,
        )
        .unwrap();
        let (_, _, decoded) = decode_png(image.data());
        assert_eq!(
            decoded,
            [7, 8, 9, 0, 10, 11, 12, 255, 1, 2, 3, 0, 4, 5, 6, 255]
        );
    }

    #[test]
    fn resizing_preserves_aspect_ratio_and_pixel_layout() {
        let mut pixels = Vec::new();
        for _ in 0..2 {
            for _ in 0..2 {
                pixels.extend([255, 0, 0, 255]);
            }
            for _ in 0..2 {
                pixels.extend([0, 0, 255, 255]);
            }
        }
        let image =
            PngImage::encode(RgbaView::new(4, 2, &pixels, RowOrder::TopDown).unwrap(), 2).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        let (_, _, decoded) = decode_png(image.data());
        assert_eq!(decoded, [255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn mixed_alpha_downscaling_weights_visible_samples() {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 0, // top row
            0, 0, 255, 128, 255, 255, 255, 0, // bottom row
        ];
        let image =
            PngImage::encode(RgbaView::new(2, 2, &pixels, RowOrder::TopDown).unwrap(), 1).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        let (_, _, decoded) = decode_png(image.data());
        assert_eq!(decoded, [170, 0, 85, 96]);
    }

    #[test]
    fn wide_downscaling_keeps_the_last_pixel_in_range() {
        let source_width = 2_097_152_u32;
        let bucket = source_width as usize / MAX_DIMENSION as usize;
        let last_bucket = source_width as usize - bucket;
        let mut pixels = vec![0; source_width as usize * 4];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[10, 20, 30, 255]);
        }
        // Give the final bucket distinct samples. Its weighted average rounds up
        // only while the last source pixel is included.
        for (index, pixel) in pixels[last_bucket * 4..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let value = if index + 1 == bucket {
                255
            } else {
                100 + (index % 2) as u8
            };
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        let last_bucket_values = (0..bucket)
            .map(|index| {
                if index + 1 == bucket {
                    255
                } else {
                    100 + index % 2
                }
            })
            .collect::<Vec<_>>();
        let average = |values: &[usize]| {
            let total: usize = values.iter().sum();
            (total * 255 + values.len() * 255 / 2) / (values.len() * 255)
        };
        assert_eq!(average(&last_bucket_values), 101);
        assert_eq!(
            average(&last_bucket_values[..last_bucket_values.len() - 1]),
            100
        );
        let image = PngImage::encode(
            RgbaView::new(source_width, 1, &pixels, RowOrder::TopDown).unwrap(),
            MAX_DIMENSION,
        )
        .unwrap();
        assert_eq!((image.width(), image.height()), (2048, 1));
        let (_, _, decoded) = decode_png(image.data());
        assert_eq!(decoded.len(), 2048 * 4);
        assert_eq!(&decoded[2046 * 4..2047 * 4], [10, 20, 30, 255]);
        assert_eq!(&decoded[2047 * 4..2048 * 4], [101, 101, 101, 255]);
    }

    #[test]
    fn dimension_fixtures_preserve_orientation_and_do_not_upscale() {
        assert_eq!(fit_dimensions(4096, 3072, 1280).unwrap(), (1280, 960));
        assert_eq!(fit_dimensions(3072, 4096, 1280).unwrap(), (960, 1280));
        assert_eq!(fit_dimensions(1280, 720, 1280).unwrap(), (1280, 720));
        assert_eq!(fit_dimensions(640, 360, 1280).unwrap(), (640, 360));
        assert_eq!(fit_dimensions(1, 5000, 1280).unwrap(), (1, 1280));
        assert_eq!(fit_dimensions(5000, 1, 1280).unwrap(), (1280, 1));
        assert_eq!(fit_dimensions(500, 500, 2048).unwrap(), (500, 500));
        assert_eq!(fit_dimensions(5000, 5000, 2048).unwrap(), (2048, 2048));
    }

    #[test]
    fn requested_max_dimension_is_bounded() {
        assert_eq!(resolve_max_dimension(None, 1280).unwrap(), 1280);
        assert_eq!(resolve_max_dimension(Some(1), 1280).unwrap(), 1);
        assert_eq!(resolve_max_dimension(Some(2048), 1280).unwrap(), 2048);
        assert!(resolve_max_dimension(Some(0), 1280).is_err());
        assert!(resolve_max_dimension(Some(2049), 1280).is_err());
        assert!(resolve_max_dimension(None, 0).is_err());
        assert!(resolve_max_dimension(None, 2049).is_err());
        assert!(fit_dimensions(100, 100, 0).is_err());
        assert!(fit_dimensions(100, 100, 2049).is_err());
        assert!(fit_dimensions(0, 100, 100).is_err());
    }

    #[test]
    fn oversized_source_dimensions_are_rejected_before_allocation() {
        assert_eq!(checked_rgba_len(4096, 4096).unwrap(), 4096 * 4096 * 4);
        assert!(checked_rgba_len(4097, 4096).is_err());
        assert!(checked_rgba_len(u32::MAX, u32::MAX).is_err());
        assert!(checked_rgba_len(0, 1).is_err());
        assert!(checked_rgba_len(1, 0).is_err());
    }

    #[test]
    fn source_buffer_must_match_dimensions() {
        let short = vec![0; 3 * 2 * 4 - 1];
        assert!(RgbaView::new(3, 2, &short, RowOrder::TopDown).is_err());
        let long = vec![0; 3 * 2 * 4 + 4];
        assert!(RgbaView::new(3, 2, &long, RowOrder::TopDown).is_err());
    }

    #[test]
    fn mcp_response_carries_one_png_block_and_metadata() {
        let pixels = [12, 34, 56, 78];
        let image =
            PngImage::encode(RgbaView::new(1, 1, &pixels, RowOrder::TopDown).unwrap(), 1).unwrap();
        let png = image.data().to_vec();
        let mut details = Map::new();
        details.insert("kind".into(), Value::from("texture"));
        details.insert("texture_name".into(), Value::from("base"));
        let mut response = ImageResponse::new(image, "doc-7", Some("coastal".into()), 12);
        response.details = details;
        let metadata = response.metadata();
        assert_eq!(
            metadata,
            json!({
                "document_id": "doc-7",
                "track_id": "coastal",
                "revision": 12,
                "width": 1,
                "height": 1,
                "kind": "texture",
                "texture_name": "base",
            })
        );
        let result = response.into_call_tool_result();
        assert_eq!(result.content.len(), 1);
        let ContentBlock::Image(content) = &result.content[0] else {
            panic!("expected one image block");
        };
        assert_eq!(content.mime_type, PNG_MIME_TYPE);
        assert_eq!(STANDARD.decode(&content.data).unwrap(), png);
        assert_eq!(result.structured_content, Some(metadata));
        assert_eq!(result.is_error, Some(false));
    }

    #[test]
    fn mcp_response_omits_an_absent_track_id() {
        let pixels = [0, 0, 0, 255];
        let image =
            PngImage::encode(RgbaView::new(1, 1, &pixels, RowOrder::TopDown).unwrap(), 1).unwrap();
        let metadata = ImageResponse::new(image, "doc-8", None, 0).metadata();
        assert_eq!(
            metadata,
            json!({
                "document_id": "doc-8",
                "revision": 0,
                "width": 1,
                "height": 1,
            })
        );
    }

    #[test]
    fn mcp_response_reserves_an_absent_track_id_from_details() {
        let pixels = [0, 0, 0, 255];
        let image =
            PngImage::encode(RgbaView::new(1, 1, &pixels, RowOrder::TopDown).unwrap(), 1).unwrap();
        let mut details = Map::new();
        details.insert("track_id".into(), Value::from("ghost"));
        let metadata = {
            let mut response = ImageResponse::new(image, "doc-9", None, 0);
            response.details = details;
            response.metadata()
        };
        assert_eq!(
            metadata,
            json!({
                "document_id": "doc-9",
                "revision": 0,
                "width": 1,
                "height": 1,
            })
        );
    }

    #[test]
    fn oversized_png_output_is_rejected() {
        let width = 2048;
        let height = 2048;
        let mut state = 0x1234_5678_u32;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..width as usize * height as usize {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            pixels.extend(state.to_le_bytes());
        }
        let error = PngImage::encode(
            RgbaView::new(width, height, &pixels, RowOrder::TopDown).unwrap(),
            MAX_DIMENSION,
        )
        .unwrap_err();
        assert!(error.to_string().contains("8 MiB"), "{error}");
    }
}
