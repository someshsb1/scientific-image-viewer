pub mod jp2;
pub mod tiff;

use crate::error::TileError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DatasetFormat {
    Tiff,
    BigTiff,
    Jpeg2000,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompressionType {
    Uncompressed,
    Lzw,
    Deflate,
    Jpeg,
    Jpeg2000Codestream,
    Unsupported(u16),
}

/// Exact byte range representing a compressed tile within the memory-mapped file buffer.
/// Stored in 16 bytes for high-density spatial indexing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileLocation {
    pub offset: u64,
    pub length: u64,
}

/// Spatial metadata and tile directory for a single resolution/pyramid level.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PyramidLevel {
    pub level_index: u32,
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    /// Flat array of tile locations in row-major order: index = y * tiles_x + x
    pub tiles: Vec<Option<TileLocation>>,
}

impl PyramidLevel {
    #[inline]
    pub fn get_tile(&self, x: u32, y: u32) -> Option<&TileLocation> {
        if x >= self.tiles_x || y >= self.tiles_y {
            return None;
        }
        let index = (y as usize) * (self.tiles_x as usize) + (x as usize);
        self.tiles.get(index).and_then(|opt| opt.as_ref())
    }
}

/// In-memory spatial index representing the complete multi-resolution image hierarchy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImagePyramid {
    pub format: DatasetFormat,
    pub full_width: u32,
    pub full_height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub bits_per_sample: u16,
    pub samples_per_pixel: u16,
    pub compression: CompressionType,
    pub levels: Vec<PyramidLevel>,
}

impl ImagePyramid {
    /// Max resolution index available (0 = full resolution or lowest resolution depending on convention).
    /// Here level 0 represents highest resolution (full detail),
    /// level N represents lowest resolution (overview thumbnail).
    #[inline]
    pub fn num_levels(&self) -> u32 {
        self.levels.len() as u32
    }

    /// Constant-time O(1) spatial lookup mapping (z, x, y) to byte offset and length.
    pub fn lookup_tile(&self, z: u32, x: u32, y: u32) -> Result<&TileLocation, TileError> {
        let max_z = self.num_levels().saturating_sub(1);
        let level = self.levels.get(z as usize).ok_or(TileError::CoordinatesOutOfBounds {
            z,
            x,
            y,
            max_z,
        })?;

        level.get_tile(x, y).ok_or(TileError::TileNotFound { z, x, y })
    }
}

