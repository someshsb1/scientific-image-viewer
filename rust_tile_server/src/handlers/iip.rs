use crate::cache::TileCacheKey;
use crate::decoder::{process_tile_pipeline, OutputFormat};
use crate::error::TileError;
use crate::mmap::MmapDataset;
use crate::state::AppState;
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing::{debug, info, warn};

/// Handler for the legacy IIPImage protocol endpoint: GET /neuroscope-iip
/// Provides a drop-in replacement for iipsrv.fcgi, responding to FIF, OBJ, JTL, MINMAX, GAM.
pub async fn iip_handler(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, TileError> {
    state.metrics.total_requests.fetch_add(1, Ordering::Relaxed);

    // Probe request (empty query string or no FIF)
    let fif = match params.get("FIF") {
        Some(path_str) if !path_str.trim().is_empty() => path_str.trim(),
        _ => {
            // Health / Probe check
            return Ok((
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain")],
                "IIPServer 1.0 (Rust Axum Engine drop-in replacement)\n",
            )
                .into_response());
        }
    };

    // Locate or register dataset on-the-fly by filepath
    let dataset = get_or_register_dataset(&state, fif).await?;

    // Check if this is a metadata request (OBJ commands present)
    if params.keys().any(|k| k.starts_with("OBJ")) {
        return handle_iip_metadata(&dataset);
    }

    // Check if this is a tile request (JTL command present)
    if let Some(jtl_str) = params.get("JTL") {
        return handle_iip_tile(&state, &dataset, jtl_str, &params).await;
    }

    // Default fallback
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain")],
        "IIPImage Rust Tile Server Ready\n",
    )
        .into_response())
}

/// Retrieve or lazily memory-map dataset on-demand given absolute file path.
async fn get_or_register_dataset(
    state: &Arc<AppState>,
    path_str: &str,
) -> Result<Arc<MmapDataset>, TileError> {
    let raw_path = PathBuf::from(path_str);
    // Resolve symlink or canonicalize path if available
    let path = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
    let dataset_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path_str)
        .to_string();

    if let Ok(dataset) = state.get_dataset(&dataset_id) {
        return Ok(dataset);
    }

    // Dataset not in registry; attempt load from filesystem
    if !path.exists() {
        return Err(TileError::DatasetNotFound(format!(
            "File does not exist: {}",
            path.display()
        )));
    }

    let dataset = MmapDataset::open(dataset_id.clone(), &path)?;
    state.register_dataset(dataset);
    state.get_dataset(&dataset_id)
}

/// Generates standard IIPImage key-value metadata response.
fn handle_iip_metadata(dataset: &MmapDataset) -> Result<Response, TileError> {
    let pyr = &dataset.pyramid;
    let resolutions = pyr.num_levels();
    let max_sample_val = (1u32 << pyr.bits_per_sample.min(30)) - 1;

    let mut min_max_strs = Vec::new();
    for _ in 0..pyr.samples_per_pixel {
        min_max_strs.push(format!("0 {}", max_sample_val));
    }
    let min_max_formatted = min_max_strs.join(" ");

    let response_body = format!(
        "Max-size:{} {}\r\nTile-size:{} {}\r\nResolution-number:{}\r\nBits-per-channel:{}\r\nMin-Max-sample-values:{}\r\n",
        pyr.full_width,
        pyr.full_height,
        pyr.tile_width,
        pyr.tile_height,
        resolutions,
        pyr.bits_per_sample,
        min_max_formatted
    );

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );

    Ok((StatusCode::OK, headers, response_body).into_response())
}

/// Decodes and renders requested IIP tile: JTL=<level>,<tile_index>
async fn handle_iip_tile(
    state: &Arc<AppState>,
    dataset: &MmapDataset,
    jtl_str: &str,
    params: &HashMap<String, String>,
) -> Result<Response, TileError> {
    let parts: Vec<&str> = jtl_str.split(',').collect();
    if parts.len() != 2 {
        return Err(TileError::InvalidCoordinates(format!(
            "Invalid JTL syntax: '{jtl_str}', expected 'level,tile_index'"
        )));
    }

    let iip_level: u32 = parts[0].trim().parse().map_err(|_| {
        TileError::InvalidCoordinates(format!("Invalid JTL level: '{}'", parts[0]))
    })?;
    let tile_index: u32 = parts[1].trim().parse().map_err(|_| {
        TileError::InvalidCoordinates(format!("Invalid JTL tile_index: '{}'", parts[1]))
    })?;

    let max_level = dataset.pyramid.num_levels().saturating_sub(1);
    if iip_level > max_level {
        return Err(TileError::CoordinatesOutOfBounds {
            z: iip_level,
            x: 0,
            y: tile_index,
            max_z: max_level,
        });
    }

    // Map IIP level convention (0 = thumbnail, max_level = full resolution)
    // to internal pyramid convention (0 = full resolution, max_level = thumbnail)
    let internal_z = max_level - iip_level;
    let level_meta = &dataset.pyramid.levels[internal_z as usize];

    let columns = level_meta.tiles_x;
    if columns == 0 {
        return Err(TileError::InternalError("Level tile columns is 0".into()));
    }

    let tile_x = tile_index % columns;
    let tile_y = tile_index / columns;

    if tile_y >= level_meta.tiles_y {
        return Err(TileError::CoordinatesOutOfBounds {
            z: iip_level,
            x: tile_x,
            y: tile_y,
            max_z: max_level,
        });
    }

    // Parse MINMAX: e.g. "0:12,640" or "0:12.0,640.0"
    let mut min_val: Option<f32> = None;
    let mut max_val: Option<f32> = None;
    if let Some(minmax_str) = params.get("MINMAX") {
        if let Some(colon_pos) = minmax_str.find(':') {
            let range = &minmax_str[colon_pos + 1..];
            let vals: Vec<&str> = range.split(',').collect();
            if vals.len() == 2 {
                if let (Ok(mn), Ok(mx)) = (vals[0].trim().parse::<f32>(), vals[1].trim().parse::<f32>()) {
                    min_val = Some(mn);
                    max_val = Some(mx);
                }
            }
        }
    }

    let cache_key = TileCacheKey::new(
        dataset.dataset_id.clone(),
        internal_z,
        tile_x,
        tile_y,
        min_val,
        max_val,
        0, // JPEG
    );

    // Fast-path: Check LRU cache
    if let Some(cached_bytes) = state.cache.get(&cache_key).await {
        state.record_cache_hit();
        return Ok(build_iip_response(cached_bytes, true));
    }

    state.record_cache_miss();

    // Zero-copy lookup
    let location = *dataset.pyramid.lookup_tile(internal_z, tile_x, tile_y)?;
    let tile_w = level_meta.tile_width;
    let tile_h = level_meta.tile_height;
    let compression = dataset.pyramid.compression;
    let bits_per_sample = dataset.pyramid.bits_per_sample;
    let samples_per_pixel = dataset.pyramid.samples_per_pixel;

    let mmap_arc = dataset.mmap_arc();

    let decoded_result = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, TileError> {
        let start = location.offset as usize;
        let end = start + (location.length as usize);
        if end > mmap_arc.len() {
            return Err(TileError::ParseError("Tile slice out of bounds".into()));
        }

        let raw_slice = &mmap_arc[start..end];
        process_tile_pipeline(
            raw_slice,
            &location,
            compression,
            bits_per_sample,
            samples_per_pixel,
            tile_w,
            tile_h,
            min_val,
            max_val,
            OutputFormat::Jpeg,
            90,
        )
    })
    .await
    .map_err(|e| TileError::WorkerPoolError(e.to_string()))??;

    let tile_bytes = Arc::new(decoded_result);
    state.cache.insert(cache_key, Arc::clone(&tile_bytes)).await;

    Ok(build_iip_response(tile_bytes, false))
}

fn build_iip_response(bytes_arc: Arc<Vec<u8>>, is_cache_hit: bool) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    headers.insert(
        header::HeaderName::from_static("x-cache-status"),
        HeaderValue::from_static(if is_cache_hit { "HIT" } else { "MISS" }),
    );
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );

    let body = Body::from(Bytes::copy_from_slice(&bytes_arc));
    (StatusCode::OK, headers, body).into_response()
}

