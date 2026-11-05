use crate::error::TileError;
use crate::index::jp2::Jp2Parser;
use crate::index::tiff::TiffParser;
use crate::index::{ImagePyramid, TileLocation};
use memmap2::{Advice, Mmap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{debug, info};

/// Represents an opened, memory-mapped multi-resolution image dataset.
/// Provides zero-copy slice extraction directly from the kernel page cache into user-space virtual memory.
pub struct MmapDataset {
    pub dataset_id: String,
    pub path: PathBuf,
    pub file_size: u64,
    pub pyramid: ImagePyramid,
    mmap: Arc<Mmap>,
}

impl MmapDataset {
    /// Memory-maps the given image file and pre-parses its spatial tile index.
    pub fn open<P: AsRef<Path>>(dataset_id: String, path: P) -> Result<Self, TileError> {
        let path_buf = path.as_ref().to_path_buf();
        let file = File::open(&path_buf)?;
        let metadata = file.metadata()?;
        let file_size = metadata.len();

        if file_size == 0 {
            return Err(TileError::InvalidFormat(
                "Cannot memory map empty file".to_string(),
            ));
        }

        // Create read-only zero-copy memory map
        // SAFETY: The file is opened read-only and is not modified concurrently by other processes.
        let mmap = unsafe { Mmap::map(&file)? };

        // Hint to the OS kernel virtual memory manager:
        // Image tile serving is non-sequential random access.
        // MADV_RANDOM disables speculative page readahead, dramatically reducing page thrashing.
        #[cfg(unix)]
        {
            if let Err(e) = mmap.advise(Advice::Random) {
                debug!("madvise(Advice::Random) failed (non-fatal): {e}");
            }
        }

        let mmap_bytes = &mmap[..];

        // Determine file type and parse pyramid spatial index
        let pyramid = if path_buf.extension().map_or(false, |ext| {
            ext.eq_ignore_ascii_case("jp2") || ext.eq_ignore_ascii_case("j2k")
        }) {
            let parser = Jp2Parser::new(mmap_bytes)?;
            parser.parse_pyramid()?
        } else {
            // Default to TIFF / BigTIFF
            let parser = TiffParser::new(mmap_bytes)?;
            parser.parse_pyramid()?
        };

        info!(
            "Dataset '{}' memory-mapped ({} MB, {} resolution levels)",
            dataset_id,
            file_size / (1024 * 1024),
            pyramid.num_levels()
        );

        Ok(Self {
            dataset_id,
            path: path_buf,
            file_size,
            pyramid,
            mmap: Arc::new(mmap),
        })
    }

    /// Access the underlying mmap Arc pointer
    #[inline]
    pub fn mmap_arc(&self) -> Arc<Mmap> {
        Arc::clone(&self.mmap)
    }

    /// Zero-copy extraction of a compressed tile byte slice directly from virtual memory.
    pub fn get_tile_slice<'a>(
        &'a self,
        z: u32,
        x: u32,
        y: u32,
    ) -> Result<(&'a [u8], &'a TileLocation), TileError> {
        let location = self.pyramid.lookup_tile(z, x, y)?;

        let start = location.offset as usize;
        let end = start + (location.length as usize);

        if end > self.mmap.len() {
            return Err(TileError::ParseError(format!(
                "Tile slice range [{}..{}] exceeds file boundary {}",
                start,
                end,
                self.mmap.len()
            )));
        }

        let slice = &self.mmap[start..end];
        Ok((slice, location))
    }
}

