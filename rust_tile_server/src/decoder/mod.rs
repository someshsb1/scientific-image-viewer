pub mod jp2_decoder;
pub mod tiff_decoder;

use crate::error::TileError;
use crate::index::{CompressionType, TileLocation};
use crate::simd::normalize_16bit_to_8bit;
use image::ImageEncoder;
use jpeg_encoder::{ColorType as JpegColorType, Encoder as JpegEncoder};
use std::io::Cursor;

/// Represents uncompressed raw pixel data after tile decoding.
#[derive(Debug, Clone)]
pub struct DecodedTile {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub bit_depth: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Jpeg,
    Png,
    Raw,
}

impl OutputFormat {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        match s.map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("png") => OutputFormat::Png,
            Some("raw") => OutputFormat::Raw,
            _ => OutputFormat::Jpeg,
        }
    }

    pub fn mime_type(&self) -> &'static str {
        match self {
            OutputFormat::Jpeg => "image/jpeg",
            OutputFormat::Png => "image/png",
            OutputFormat::Raw => "application/octet-stream",
        }
    }
}

/// Pipeline for decoding a raw tile slice, applying scientific normalization,
/// and re-encoding into the target web format (JPEG / PNG).
pub fn process_tile_pipeline(
    raw_tile_slice: &[u8],
    location: &TileLocation,
    compression: CompressionType,
    bits_per_sample: u16,
    samples_per_pixel: u16,
    tile_w: u32,
    tile_h: u32,
    min_val: Option<f32>,
    max_val: Option<f32>,
    out_format: OutputFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, TileError> {
    // 1. Decompress tile byte stream into raw raster pixels
    let decoded = match compression {
        CompressionType::Jpeg2000Codestream => {
            jp2_decoder::decode_jp2_tile(raw_tile_slice, tile_w, tile_h, bits_per_sample, samples_per_pixel)?
        }
        _ => {
            tiff_decoder::decode_tiff_tile(
                raw_tile_slice,
                compression,
                tile_w,
                tile_h,
                bits_per_sample,
                samples_per_pixel,
            )?
        }
    };

    // 2. Perform 16-bit to 8-bit dynamic window leveling if source is 16-bit scientific data
    let normalized_8bit: Vec<u8> = if decoded.bit_depth == 16 {
        let pixel_count = (decoded.width * decoded.height * (decoded.channels as u32)) as usize;
        let mut u16_pixels = vec![0u16; pixel_count];

        // Safe conversion from native/little-endian bytes to u16
        for (i, chunk) in decoded.data.chunks_exact(2).enumerate() {
            if i < pixel_count {
                u16_pixels[i] = u16::from_ne_bytes([chunk[0], chunk[1]]);
            }
        }

        let min_bound = min_val.unwrap_or(0.0);
        let max_bound = max_val.unwrap_or(65535.0);

        let mut out_8bit = vec![0u8; pixel_count];
        normalize_16bit_to_8bit(&u16_pixels, &mut out_8bit, min_bound, max_bound);
        out_8bit
    } else {
        decoded.data
    };

    if out_format == OutputFormat::Raw {
        return Ok(normalized_8bit);
    }

    // 3. Encode into target output image format (JPEG or PNG)
    match out_format {
        OutputFormat::Jpeg => {
            let mut encoded_jpeg = Vec::with_capacity(32 * 1024);
            let color_type = match decoded.channels {
                1 => JpegColorType::Luma,
                3 => JpegColorType::Rgb,
                4 => JpegColorType::Rgba,
                other => {
                    return Err(TileError::EncodeError(format!(
                        "Unsupported channel count {other} for JPEG encoder"
                    )))
                }
            };

            let encoder = JpegEncoder::new(&mut encoded_jpeg, jpeg_quality);
            encoder
                .encode(
                    &normalized_8bit,
                    decoded.width as u16,
                    decoded.height as u16,
                    color_type,
                )
                .map_err(|e| TileError::EncodeError(e.to_string()))?;

            Ok(encoded_jpeg)
        }
        OutputFormat::Png => {
            let mut encoded_png = Vec::with_capacity(48 * 1024);
            let color_type = match decoded.channels {
                1 => image::ExtendedColorType::L8,
                3 => image::ExtendedColorType::Rgb8,
                4 => image::ExtendedColorType::Rgba8,
                other => {
                    return Err(TileError::EncodeError(format!(
                        "Unsupported channel count {other} for PNG encoder"
                    )))
                }
            };

            let mut cursor = Cursor::new(&mut encoded_png);
            let encoder = image::codecs::png::PngEncoder::new(&mut cursor);
            encoder
                .write_image(
                    &normalized_8bit,
                    decoded.width,
                    decoded.height,
                    color_type,
                )
                .map_err(|e| TileError::EncodeError(e.to_string()))?;

            Ok(encoded_png)
        }
        OutputFormat::Raw => unreachable!(),
    }
}

