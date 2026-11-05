use byteorder::{BigEndian, ByteOrder, LittleEndian};
use crate::error::TileError;
use crate::index::{CompressionType, DatasetFormat, ImagePyramid, PyramidLevel, TileLocation};
use tracing::{debug, info, warn};

/// TIFF Tag identifiers according to TIFF 6.0 and BigTIFF specifications.
const TAG_IMAGE_WIDTH: u16 = 256;
const TAG_IMAGE_LENGTH: u16 = 257;
const TAG_BITS_PER_SAMPLE: u16 = 258;
const TAG_COMPRESSION: u16 = 259;
const TAG_SAMPLES_PER_PIXEL: u16 = 277;
const TAG_TILE_WIDTH: u16 = 322;
const TAG_TILE_LENGTH: u16 = 323;
const TAG_TILE_OFFSETS: u16 = 324;
const TAG_TILE_BYTE_COUNTS: u16 = 325;
const TAG_SUB_IFDS: u16 = 330;

/// TIFF Field Types
const TYPE_BYTE: u16 = 1;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_LONG8: u16 = 16;
const TYPE_IFD8: u16 = 18;

#[derive(Debug, Clone, Copy)]
enum Endianness {
    Little,
    Big,
}

impl Endianness {
    #[inline]
    fn read_u16(self, buf: &[u8]) -> u16 {
        match self {
            Endianness::Little => LittleEndian::read_u16(buf),
            Endianness::Big => BigEndian::read_u16(buf),
        }
    }

    #[inline]
    fn read_u32(self, buf: &[u8]) -> u32 {
        match self {
            Endianness::Little => LittleEndian::read_u32(buf),
            Endianness::Big => BigEndian::read_u32(buf),
        }
    }

    #[inline]
    fn read_u64(self, buf: &[u8]) -> u64 {
        match self {
            Endianness::Little => LittleEndian::read_u64(buf),
            Endianness::Big => BigEndian::read_u64(buf),
        }
    }
}

/// Zero-copy TIFF & BigTIFF Image File Directory (IFD) parser.
pub struct TiffParser<'a> {
    data: &'a [u8],
    endian: Endianness,
    is_bigtiff: bool,
}

#[derive(Default, Debug)]
struct RawIfd {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    compression: u16,
    bits_per_sample: u16,
    samples_per_pixel: u16,
    tile_offsets: Vec<u64>,
    tile_byte_counts: Vec<u64>,
    sub_ifd_offsets: Vec<u64>,
    next_ifd_offset: u64,
}

impl<'a> TiffParser<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, TileError> {
        if data.len() < 8 {
            return Err(TileError::InvalidFormat(
                "Buffer too small for TIFF header".to_string(),
            ));
        }

        let endian = match &data[0..2] {
            b"II" => Endianness::Little,
            b"MM" => Endianness::Big,
            _ => {
                return Err(TileError::InvalidFormat(
                    "Invalid TIFF byte order indicator".to_string(),
                ))
            }
        };

        let magic = endian.read_u16(&data[2..4]);
        let is_bigtiff = match magic {
            42 => false, // Classic TIFF
            43 => {
                // BigTIFF requires offset byte size == 8 and zero reserved word
                if data.len() < 16 {
                    return Err(TileError::InvalidFormat(
                        "BigTIFF header truncated".to_string(),
                    ));
                }
                let offset_size = endian.read_u16(&data[4..6]);
                if offset_size != 8 {
                    return Err(TileError::InvalidFormat(format!(
                        "Unsupported BigTIFF offset size: {offset_size}"
                    )));
                }
                true
            }
            other => {
                return Err(TileError::InvalidFormat(format!(
                    "Unrecognized TIFF magic number: {other}"
                )))
            }
        };

        Ok(Self {
            data,
            endian,
            is_bigtiff,
        })
    }

    /// Extract all pyramidal IFD levels from the memory-mapped TIFF file buffer.
    pub fn parse_pyramid(&self) -> Result<ImagePyramid, TileError> {
        let first_ifd_offset = if self.is_bigtiff {
            self.endian.read_u64(&self.data[8..16])
        } else {
            self.endian.read_u32(&self.data[4..8]) as u64
        };

        let mut ifd_queue = vec![first_ifd_offset];
        let mut parsed_levels = Vec::new();
        let mut level_index = 0u32;
        let mut full_width = 0u32;
        let mut full_height = 0u32;
        let mut global_tile_w = 0u32;
        let mut global_tile_h = 0u32;
        let mut bits_per_sample = 8u16;
        let mut samples_per_pixel = 1u16;
        let mut compression_id = 1u16;

        while let Some(offset) = ifd_queue.pop() {
            if offset == 0 || (offset as usize) >= self.data.len() {
                continue;
            }

            let ifd = self.parse_single_ifd(offset)?;

            // Check if this IFD contains tiled image data
            if ifd.tile_width > 0 && ifd.tile_height > 0 && !ifd.tile_offsets.is_empty() {
                if level_index == 0 {
                    full_width = ifd.width;
                    full_height = ifd.height;
                    global_tile_w = ifd.tile_width;
                    global_tile_h = ifd.tile_height;
                    bits_per_sample = ifd.bits_per_sample;
                    samples_per_pixel = ifd.samples_per_pixel;
                    compression_id = ifd.compression;
                }

                let tiles_x = (ifd.width + ifd.tile_width - 1) / ifd.tile_width;
                let tiles_y = (ifd.height + ifd.tile_height - 1) / ifd.tile_height;
                let expected_tiles = (tiles_x as usize) * (tiles_y as usize);

                let mut tiles = Vec::with_capacity(expected_tiles);
                for i in 0..expected_tiles {
                    if i < ifd.tile_offsets.len() && i < ifd.tile_byte_counts.len() {
                        let t_offset = ifd.tile_offsets[i];
                        let t_len = ifd.tile_byte_counts[i];
                        if t_len > 0 && (t_offset + t_len) as usize <= self.data.len() {
                            tiles.push(Some(TileLocation {
                                offset: t_offset,
                                length: t_len,
                            }));
                        } else {
                            tiles.push(None);
                        }
                    } else {
                        tiles.push(None);
                    }
                }

                parsed_levels.push(PyramidLevel {
                    level_index,
                    width: ifd.width,
                    height: ifd.height,
                    tile_width: ifd.tile_width,
                    tile_height: ifd.tile_height,
                    tiles_x,
                    tiles_y,
                    tiles,
                });

                level_index += 1;
            }

            // Enqueue SubIFDs (pyramidal layers)
            for sub_offset in ifd.sub_ifd_offsets.into_iter().rev() {
                ifd_queue.push(sub_offset);
            }

            // Enqueue chained next IFD
            if ifd.next_ifd_offset > 0 {
                ifd_queue.push(ifd.next_ifd_offset);
            }
        }

        if parsed_levels.is_empty() {
            return Err(TileError::InvalidFormat(
                "No tiled IFD layers found in TIFF dataset".to_string(),
            ));
        }

        // Sort levels by resolution descending (level 0 = largest full resolution)
        parsed_levels.sort_by(|a, b| b.width.cmp(&a.width));
        for (idx, lvl) in parsed_levels.iter_mut().enumerate() {
            lvl.level_index = idx as u32;
        }

        let compression = match compression_id {
            1 => CompressionType::Uncompressed,
            5 => CompressionType::Lzw,
            6 | 7 => CompressionType::Jpeg,
            8 | 32946 => CompressionType::Deflate,
            other => CompressionType::Unsupported(other),
        };

        info!(
            "TIFF parsed successfully: format={:?}, levels={}, base={}x{}, tile={}x{}, compression={:?}",
            if self.is_bigtiff {
                DatasetFormat::BigTiff
            } else {
                DatasetFormat::Tiff
            },
            parsed_levels.len(),
            full_width,
            full_height,
            global_tile_w,
            global_tile_h,
            compression
        );

        Ok(ImagePyramid {
            format: if self.is_bigtiff {
                DatasetFormat::BigTiff
            } else {
                DatasetFormat::Tiff
            },
            full_width,
            full_height,
            tile_width: global_tile_w,
            tile_height: global_tile_h,
            bits_per_sample: if bits_per_sample == 0 { 8 } else { bits_per_sample },
            samples_per_pixel: if samples_per_pixel == 0 { 1 } else { samples_per_pixel },
            compression,
            levels: parsed_levels,
        })
    }

    fn parse_single_ifd(&self, offset: u64) -> Result<RawIfd, TileError> {
        let mut ifd = RawIfd {
            bits_per_sample: 8,
            samples_per_pixel: 1,
            compression: 1,
            ..Default::default()
        };

        let mut pos = offset as usize;
        if self.is_bigtiff {
            if pos + 8 > self.data.len() {
                return Err(TileError::ParseError("IFD offset outside bounds".into()));
            }
            let entry_count = self.endian.read_u64(&self.data[pos..pos + 8]);
            pos += 8;

            for _ in 0..entry_count {
                if pos + 20 > self.data.len() {
                    break;
                }
                let tag = self.endian.read_u16(&self.data[pos..pos + 2]);
                let type_id = self.endian.read_u16(&self.data[pos + 2..pos + 4]);
                let count = self.endian.read_u64(&self.data[pos + 4..pos + 12]);
                let val_or_offset_bytes = &self.data[pos + 12..pos + 20];
                pos += 20;

                self.extract_tag_value_bigtiff(
                    tag,
                    type_id,
                    count,
                    val_or_offset_bytes,
                    &mut ifd,
                )?;
            }

            if pos + 8 <= self.data.len() {
                ifd.next_ifd_offset = self.endian.read_u64(&self.data[pos..pos + 8]);
            }
        } else {
            if pos + 2 > self.data.len() {
                return Err(TileError::ParseError("IFD offset outside bounds".into()));
            }
            let entry_count = self.endian.read_u16(&self.data[pos..pos + 2]) as usize;
            pos += 2;

            for _ in 0..entry_count {
                if pos + 12 > self.data.len() {
                    break;
                }
                let tag = self.endian.read_u16(&self.data[pos..pos + 2]);
                let type_id = self.endian.read_u16(&self.data[pos + 2..pos + 4]);
                let count = self.endian.read_u32(&self.data[pos + 4..pos + 8]) as u64;
                let val_or_offset_bytes = &self.data[pos + 8..pos + 12];
                pos += 12;

                self.extract_tag_value_classic(
                    tag,
                    type_id,
                    count,
                    val_or_offset_bytes,
                    &mut ifd,
                )?;
            }

            if pos + 4 <= self.data.len() {
                ifd.next_ifd_offset = self.endian.read_u32(&self.data[pos..pos + 4]) as u64;
            }
        }

        Ok(ifd)
    }

    fn extract_tag_value_classic(
        &self,
        tag: u16,
        type_id: u16,
        count: u64,
        value_field: &[u8],
        ifd: &mut RawIfd,
    ) -> Result<(), TileError> {
        let single_val = match type_id {
            TYPE_SHORT => self.endian.read_u16(&value_field[0..2]) as u64,
            TYPE_LONG => self.endian.read_u32(&value_field[0..4]) as u64,
            TYPE_BYTE => value_field[0] as u64,
            _ => 0,
        };

        match tag {
            TAG_IMAGE_WIDTH => ifd.width = single_val as u32,
            TAG_IMAGE_LENGTH => ifd.height = single_val as u32,
            TAG_TILE_WIDTH => ifd.tile_width = single_val as u32,
            TAG_TILE_LENGTH => ifd.tile_height = single_val as u32,
            TAG_COMPRESSION => ifd.compression = single_val as u16,
            TAG_BITS_PER_SAMPLE => ifd.bits_per_sample = single_val as u16,
            TAG_SAMPLES_PER_PIXEL => ifd.samples_per_pixel = single_val as u16,
            TAG_TILE_OFFSETS => {
                ifd.tile_offsets = self.read_array_values(type_id, count, value_field, false)?;
            }
            TAG_TILE_BYTE_COUNTS => {
                ifd.tile_byte_counts = self.read_array_values(type_id, count, value_field, false)?;
            }
            TAG_SUB_IFDS => {
                ifd.sub_ifd_offsets = self.read_array_values(type_id, count, value_field, false)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn extract_tag_value_bigtiff(
        &self,
        tag: u16,
        type_id: u16,
        count: u64,
        value_field: &[u8],
        ifd: &mut RawIfd,
    ) -> Result<(), TileError> {
        let single_val = match type_id {
            TYPE_SHORT => self.endian.read_u16(&value_field[0..2]) as u64,
            TYPE_LONG => self.endian.read_u32(&value_field[0..4]) as u64,
            TYPE_LONG8 | TYPE_IFD8 => self.endian.read_u64(&value_field[0..8]),
            TYPE_BYTE => value_field[0] as u64,
            _ => 0,
        };

        match tag {
            TAG_IMAGE_WIDTH => ifd.width = single_val as u32,
            TAG_IMAGE_LENGTH => ifd.height = single_val as u32,
            TAG_TILE_WIDTH => ifd.tile_width = single_val as u32,
            TAG_TILE_LENGTH => ifd.tile_height = single_val as u32,
            TAG_COMPRESSION => ifd.compression = single_val as u16,
            TAG_BITS_PER_SAMPLE => ifd.bits_per_sample = single_val as u16,
            TAG_SAMPLES_PER_PIXEL => ifd.samples_per_pixel = single_val as u16,
            TAG_TILE_OFFSETS => {
                ifd.tile_offsets = self.read_array_values(type_id, count, value_field, true)?;
            }
            TAG_TILE_BYTE_COUNTS => {
                ifd.tile_byte_counts = self.read_array_values(type_id, count, value_field, true)?;
            }
            TAG_SUB_IFDS => {
                ifd.sub_ifd_offsets = self.read_array_values(type_id, count, value_field, true)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn read_array_values(
        &self,
        type_id: u16,
        count: u64,
        val_slice: &[u8],
        is_bigtiff: bool,
    ) -> Result<Vec<u64>, TileError> {
        let count = count as usize;
        let mut results = Vec::with_capacity(count);

        let elem_size = match type_id {
            TYPE_BYTE => 1,
            TYPE_SHORT => 2,
            TYPE_LONG => 4,
            TYPE_LONG8 | TYPE_IFD8 => 8,
            _ => return Ok(results),
        };

        let inline_capacity = if is_bigtiff { 8 } else { 4 };
        let total_bytes = count * elem_size;

        let array_bytes: &[u8] = if total_bytes <= inline_capacity {
            &val_slice[0..total_bytes]
        } else {
            let offset = if is_bigtiff {
                self.endian.read_u64(&val_slice[0..8]) as usize
            } else {
                self.endian.read_u32(&val_slice[0..4]) as usize
            };

            if offset + total_bytes > self.data.len() {
                return Err(TileError::ParseError(format!(
                    "Array data out of bounds: offset={offset}, len={total_bytes}, file_len={}",
                    self.data.len()
                )));
            }
            &self.data[offset..offset + total_bytes]
        };

        for i in 0..count {
            let elem_offset = i * elem_size;
            let val = match type_id {
                TYPE_BYTE => array_bytes[elem_offset] as u64,
                TYPE_SHORT => {
                    self.endian.read_u16(&array_bytes[elem_offset..elem_offset + 2]) as u64
                }
                TYPE_LONG => {
                    self.endian.read_u32(&array_bytes[elem_offset..elem_offset + 4]) as u64
                }
                TYPE_LONG8 | TYPE_IFD8 => {
                    self.endian.read_u64(&array_bytes[elem_offset..elem_offset + 8])
                }
                _ => 0,
            };
            results.push(val);
        }

        Ok(results)
    }
}

