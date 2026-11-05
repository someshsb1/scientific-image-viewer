use byteorder::{BigEndian, ByteOrder};
use crate::error::TileError;
use crate::index::{CompressionType, DatasetFormat, ImagePyramid, PyramidLevel, TileLocation};
use tracing::{debug, info};

// JPEG2000 Box Types
const BOX_JP: &[u8; 4] = b"jP  ";
const BOX_FTYP: &[u8; 4] = b"ftyp";
const BOX_JP2H: &[u8; 4] = b"jp2h";
const BOX_IHDR: &[u8; 4] = b"ihdr";
const BOX_JP2C: &[u8; 4] = b"jp2c";

// JPEG2000 Codestream Markers
const MARKER_SOC: u16 = 0xFF4F; // Start of Codestream
const MARKER_SIZ: u16 = 0xFF51; // Image and Tile SIZe
const MARKER_COD: u16 = 0xFF52; // Coding style Default
const MARKER_QCD: u16 = 0xFF5C; // Quantization Default
const MARKER_TLM: u16 = 0xFF55; // Tile-part Lengths Marker
const MARKER_SOT: u16 = 0xFF90; // Start Of Tile-part
const MARKER_SOD: u16 = 0xFF93; // Start Of Data
const MARKER_EOC: u16 = 0xFFD9; // End Of Codestream

/// Zero-copy JPEG2000 JP2 container and codestream marker parser.
pub struct Jp2Parser<'a> {
    data: &'a [u8],
}

#[derive(Debug, Default)]
struct CodestreamInfo {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    num_components: u16,
    bits_per_sample: u16,
    decomposition_levels: u8,
    tile_parts: Vec<TilePartInfo>,
}

#[derive(Debug)]
struct TilePartInfo {
    tile_index: u16,
    offset: u64,
    length: u64,
}

impl<'a> Jp2Parser<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, TileError> {
        if data.len() < 12 {
            return Err(TileError::InvalidFormat(
                "File too small for JPEG2000 JP2 header".to_string(),
            ));
        }

        // Validate JPEG2000 Signature box or raw codestream (SOC 0xFF4F)
        let is_jp2_box = BigEndian::read_u32(&data[0..4]) == 12 && &data[4..8] == BOX_JP;
        let is_raw_codestream = BigEndian::read_u16(&data[0..2]) == MARKER_SOC;

        if !is_jp2_box && !is_raw_codestream {
            return Err(TileError::InvalidFormat(
                "Neither valid JP2 signature box nor raw JPEG2000 codestream found".to_string(),
            ));
        }

        Ok(Self { data })
    }

    /// Extract spatial pyramid from the JPEG2000 boxes and codestream markers.
    pub fn parse_pyramid(&self) -> Result<ImagePyramid, TileError> {
        // Find codestream offset and length
        let (cs_offset, cs_len) = self.locate_codestream()?;
        let codestream_slice = &self.data[cs_offset..cs_offset + cs_len];

        let cs_info = self.parse_codestream(codestream_slice, cs_offset as u64)?;

        let num_resolutions = (cs_info.decomposition_levels as u32) + 1;
        let mut levels = Vec::with_capacity(num_resolutions as usize);

        let tiles_x = (cs_info.width + cs_info.tile_width - 1) / cs_info.tile_width;
        let tiles_y = (cs_info.height + cs_info.tile_height - 1) / cs_info.tile_height;
        let total_tiles = (tiles_x * tiles_y) as usize;

        // Build mapping of tile_index to tile-part location
        let mut tile_locations: Vec<Option<TileLocation>> = vec![None; total_tiles];
        for tp in &cs_info.tile_parts {
            let idx = tp.tile_index as usize;
            if idx < total_tiles {
                tile_locations[idx] = Some(TileLocation {
                    offset: tp.offset,
                    length: tp.length,
                });
            }
        }

        // If no explicit SOT markers were found (e.g. single-tile codestream),
        // treat the entire codestream as the single tile 0
        if cs_info.tile_parts.is_empty() {
            tile_locations = vec![Some(TileLocation {
                offset: cs_offset as u64,
                length: cs_len as u64,
            })];
        }

        // Generate pyramid levels:
        // Level 0 = full resolution (zoom 0 or highest detail)
        // Level r = downsampled by 2^r
        for r in 0..num_resolutions {
            let scale_div = 1u32 << r;
            let level_w = (cs_info.width + scale_div - 1) / scale_div;
            let level_h = (cs_info.height + scale_div - 1) / scale_div;

            // Compute tile dimensions at this resolution
            let lvl_tile_w = cs_info.tile_width.min(level_w);
            let lvl_tile_h = cs_info.tile_height.min(level_h);

            let lvl_tiles_x = (level_w + lvl_tile_w - 1) / lvl_tile_w;
            let lvl_tiles_y = (level_h + lvl_tile_h - 1) / lvl_tile_h;
            let total_lvl_tiles = (lvl_tiles_x * lvl_tiles_y) as usize;

            let is_single_tile = cs_info.tile_parts.len() <= 1;
            let level_tiles = if is_single_tile {
                let loc = cs_info
                    .tile_parts
                    .first()
                    .map(|tp| TileLocation {
                        offset: tp.offset,
                        length: tp.length,
                    })
                    .unwrap_or(TileLocation {
                        offset: cs_offset as u64,
                        length: cs_len as u64,
                    });
                vec![Some(loc); total_lvl_tiles]
            } else {
                tile_locations.clone()
            };

            levels.push(PyramidLevel {
                level_index: r,
                width: level_w,
                height: level_h,
                tile_width: lvl_tile_w,
                tile_height: lvl_tile_h,
                tiles_x: lvl_tiles_x,
                tiles_y: lvl_tiles_y,
                tiles: level_tiles,
            });
        }

        info!(
            "JPEG2000 parsed successfully: base={}x{}, tile={}x{}, resolutions={}, components={}, bpc={}",
            cs_info.width,
            cs_info.height,
            cs_info.tile_width,
            cs_info.tile_height,
            num_resolutions,
            cs_info.num_components,
            cs_info.bits_per_sample
        );

        Ok(ImagePyramid {
            format: DatasetFormat::Jpeg2000,
            full_width: cs_info.width,
            full_height: cs_info.height,
            tile_width: cs_info.tile_width,
            tile_height: cs_info.tile_height,
            bits_per_sample: cs_info.bits_per_sample,
            samples_per_pixel: cs_info.num_components,
            compression: CompressionType::Jpeg2000Codestream,
            levels,
        })
    }

    /// Locate contiguous codestream (jp2c box) or raw codestream range.
    fn locate_codestream(&self) -> Result<(usize, usize), TileError> {
        if BigEndian::read_u16(&self.data[0..2]) == MARKER_SOC {
            // Raw codestream starting at offset 0
            return Ok((0, self.data.len()));
        }

        let mut pos = 0;
        while pos + 8 <= self.data.len() {
            let box_len = BigEndian::read_u32(&self.data[pos..pos + 4]) as usize;
            let box_type = &self.data[pos + 4..pos + 8];

            let (header_len, total_box_len) = if box_len == 1 {
                // Extended 64-bit length
                if pos + 16 > self.data.len() {
                    return Err(TileError::ParseError("Truncated extended JP2 box".into()));
                }
                let ext_len = BigEndian::read_u64(&self.data[pos + 8..pos + 16]) as usize;
                (16, ext_len)
            } else if box_len == 0 {
                // Runs to end of file
                (8, self.data.len() - pos)
            } else {
                (8, box_len)
            };

            if box_type == BOX_JP2C {
                let payload_offset = pos + header_len;
                let payload_len = total_box_len.saturating_sub(header_len);
                return Ok((payload_offset, payload_len));
            }

            if total_box_len < header_len {
                break;
            }
            pos += total_box_len;
        }

        Err(TileError::InvalidFormat(
            "jp2c codestream box not found in JP2 container".to_string(),
        ))
    }

    /// Walk JPEG2000 codestream markers (SOC, SIZ, COD, QCD, TLM, SOT)
    fn parse_codestream(
        &self,
        cs: &[u8],
        base_file_offset: u64,
    ) -> Result<CodestreamInfo, TileError> {
        if cs.len() < 2 || BigEndian::read_u16(&cs[0..2]) != MARKER_SOC {
            return Err(TileError::InvalidFormat(
                "Missing SOC (0xFF4F) marker in codestream".to_string(),
            ));
        }

        let mut info = CodestreamInfo::default();
        let mut pos = 2; // skip SOC

        while pos + 2 <= cs.len() {
            let marker = BigEndian::read_u16(&cs[pos..pos + 2]);
            pos += 2;

            if marker == MARKER_SOD {
                // Reached start of tile data - following bytes are entropy-coded packet streams
                break;
            } else if marker == MARKER_EOC {
                break;
            }

            // All markers except SOC, SOD, EOC have a 16-bit marker segment length
            if pos + 2 > cs.len() {
                break;
            }
            let marker_len = BigEndian::read_u16(&cs[pos..pos + 2]) as usize;
            if pos + marker_len > cs.len() || marker_len < 2 {
                break;
            }

            let payload = &cs[pos + 2..pos + marker_len];

            match marker {
                MARKER_SIZ => {
                    // SIZ marker contains image and tile dimensions
                    if payload.len() >= 36 {
                        info.width = BigEndian::read_u32(&payload[2..6]);
                        info.height = BigEndian::read_u32(&payload[6..10]);
                        info.tile_width = BigEndian::read_u32(&payload[18..22]);
                        info.tile_height = BigEndian::read_u32(&payload[22..26]);
                        info.num_components = BigEndian::read_u16(&payload[34..36]);

                        if payload.len() >= 37 {
                            // Bits per sample is (Ssiz & 0x7F) + 1
                            let ssiz = payload[36];
                            info.bits_per_sample = ((ssiz & 0x7F) + 1) as u16;
                        }
                    }
                }
                MARKER_COD => {
                    // COD marker: Scod (1 byte), SGcod (4 bytes: ProgOrder 1B, NumLayers 2B, MCT 1B)
                    // SPcod (5 bytes: Decomposition levels 1B, Codeblock W 1B, Codeblock H 1B, Mode 1B, Transform 1B)
                    // Number of decomposition levels is at offset: 1 (Scod) + 4 (SGcod) = byte 5
                    if payload.len() >= 6 {
                        info.decomposition_levels = payload[5];
                    }
                }
                MARKER_SOT => {
                    // SOT: Isot (2 bytes), Psot (4 bytes), TPsot (1 byte), TNsot (1 byte)
                    if payload.len() >= 8 {
                        let isot = BigEndian::read_u16(&payload[0..2]);
                        let psot = BigEndian::read_u32(&payload[2..6]) as u64;

                        let sot_file_offset = base_file_offset + (pos as u64) - 2;
                        info.tile_parts.push(TilePartInfo {
                            tile_index: isot,
                            offset: sot_file_offset,
                            length: psot,
                        });
                    }
                }
                _ => {}
            }

            pos += marker_len;
        }

        // Fallbacks if tile dimensions are unset or image is single-tile
        if info.tile_width == 0 || info.tile_width >= info.width {
            info.tile_width = 256;
        }
        if info.tile_height == 0 || info.tile_height >= info.height {
            info.tile_height = 256;
        }

        // IIP and Deep Zoom image viewers require pyramid reduction until overview fits in 256px
        let max_dim = info.width.max(info.height);
        let pyramid_levels = (max_dim as f64 / 256.0).log2().ceil() as u8;
        info.decomposition_levels = info.decomposition_levels.max(pyramid_levels.clamp(1, 12));
        if info.bits_per_sample == 0 {
            info.bits_per_sample = 8;
        }
        if info.num_components == 0 {
            info.num_components = 1;
        }

        Ok(info)
    }
}

