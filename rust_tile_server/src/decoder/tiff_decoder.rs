use super::DecodedTile;
use crate::error::TileError;
use crate::index::CompressionType;
use flate2::read::ZlibDecoder;
use std::io::Read;

/// Decompresses a single TIFF tile byte stream into raw pixel data.
pub fn decode_tiff_tile(
    data: &[u8],
    compression: CompressionType,
    tile_width: u32,
    tile_height: u32,
    bits_per_sample: u16,
    samples_per_pixel: u16,
) -> Result<DecodedTile, TileError> {
    let bytes_per_pixel = ((bits_per_sample as usize + 7) / 8) * (samples_per_pixel as usize);
    let expected_len = (tile_width as usize) * (tile_height as usize) * bytes_per_pixel;

    let decompressed_bytes = match compression {
        CompressionType::Uncompressed => {
            if data.len() < expected_len {
                return Err(TileError::DecompressError(format!(
                    "Uncompressed tile truncated: expected {expected_len} bytes, got {}",
                    data.len()
                )));
            }
            data[0..expected_len].to_vec()
        }
        CompressionType::Deflate => {
            let mut decoder = ZlibDecoder::new(data);
            let mut out = Vec::with_capacity(expected_len);
            if let Err(e) = decoder.read_to_end(&mut out) {
                // Retry with raw Deflate if zlib header is absent
                let mut raw_decoder = flate2::read::DeflateDecoder::new(data);
                out.clear();
                raw_decoder
                    .read_to_end(&mut out)
                    .map_err(|err| TileError::DecompressError(format!("Deflate decompression error: {e} / {err}")))?;
            }
            out
        }
        CompressionType::Lzw => {
            // TIFF LZW decompression using weezl
            let mut decoder = weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8);
            decoder
                .decode(data)
                .map_err(|e| TileError::DecompressError(format!("LZW decompression error: {e:?}")))?
        }
        CompressionType::Jpeg => {
            let img = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg)
                .map_err(|e| TileError::DecompressError(format!("JPEG decompression error: {e}")))?;
            
            let channels = if img.color().has_color() { 3 } else { 1 };
            let raw_bytes = img.into_bytes();
            return Ok(DecodedTile {
                width: tile_width,
                height: tile_height,
                channels,
                bit_depth: 8,
                data: raw_bytes,
            });
        }
        CompressionType::Unsupported(id) => {
            return Err(TileError::UnsupportedCompression(id));
        }
        CompressionType::Jpeg2000Codestream => {
            return Err(TileError::InternalError("JP2 codestream sent to TIFF decoder".into()));
        }
    };

    Ok(DecodedTile {
        width: tile_width,
        height: tile_height,
        channels: samples_per_pixel as u8,
        bit_depth: bits_per_sample as u8,
        data: decompressed_bytes,
    })
}

