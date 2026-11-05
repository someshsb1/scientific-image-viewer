use crate::cache::TileCacheKey;
use crate::decoder::{process_tile_pipeline, OutputFormat};
use crate::error::TileError;
use crate::state::AppState;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use serde::Deserialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct TileQuery {
    pub min: Option<f32>,
    pub max: Option<f32>,
    pub format: Option<String>,
    pub quality: Option<u8>,
}

/// Asynchronous endpoint: GET /tile/:dataset_id/:z/:x/:y
/// Serves image tiles with zero-copy slice extraction, offloaded multithreaded decoding,
/// and LRU memory caching.
pub async fn get_tile_handler(
    State(state): State<Arc<AppState>>,
    Path((dataset_id, z, x, y)): Path<(String, u32, u32, u32)>,
    Query(query): Query<TileQuery>,
) -> Result<Response, TileError> {
    state.metrics.total_requests.fetch_add(1, Ordering::Relaxed);

    let output_format = OutputFormat::from_str_opt(query.format.as_deref());
    let format_id = match output_format {
        OutputFormat::Jpeg => 0,
        OutputFormat::Png => 1,
        OutputFormat::Raw => 2,
    };

    let cache_key = TileCacheKey::new(
        dataset_id.clone(),
        z,
        x,
        y,
        query.min,
        query.max,
        format_id,
    );

    // Fast-path: Check in-memory LRU cache
    if let Some(cached_bytes) = state.cache.get(&cache_key).await {
        state.record_cache_hit();
        return Ok(build_tile_response(cached_bytes, output_format, true));
    }

    state.record_cache_miss();

    // Retrieve dataset handle from registry
    let dataset = state.get_dataset(&dataset_id)?;

    // Spatial index lookup: Constant-time O(1) mapping to (offset, length)
    let location = *dataset.pyramid.lookup_tile(z, x, y)?;

    let level = &dataset.pyramid.levels[z as usize];
    let tile_w = level.tile_width;
    let tile_h = level.tile_height;
    let compression = dataset.pyramid.compression;
    let bits_per_sample = dataset.pyramid.bits_per_sample;
    let samples_per_pixel = dataset.pyramid.samples_per_pixel;
    let jpeg_quality = query.quality.unwrap_or(85).clamp(1, 100);

    // Grab cloned Arc pointer to underlying memory-mapped file
    let mmap_arc = dataset.mmap_arc();
    let min_val = query.min;
    let max_val = query.max;

    // Offload CPU-intensive decompression & SIMD normalization to worker thread pool
    // Tokio's spawn_blocking prevents blocking the asynchronous network event loop
    let decoded_result = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, TileError> {
        let start = location.offset as usize;
        let end = start + (location.length as usize);

        if end > mmap_arc.len() {
            return Err(TileError::ParseError(format!(
                "Tile slice [{start}..{end}] out of range {}",
                mmap_arc.len()
            )));
        }

        // Direct zero-copy slice from kernel virtual memory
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
            output_format,
            jpeg_quality,
        )
    })
    .await
    .map_err(|join_err| TileError::WorkerPoolError(join_err.to_string()))??;

    let tile_bytes = Arc::new(decoded_result);

    // Store in LRU cache asynchronously
    state.cache.insert(cache_key, Arc::clone(&tile_bytes)).await;

    Ok(build_tile_response(tile_bytes, output_format, false))
}

fn build_tile_response(
    bytes_arc: Arc<Vec<u8>>,
    format: OutputFormat,
    is_cache_hit: bool,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(format.mime_type()),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400, stale-while-revalidate=3600"),
    );
    headers.insert(
        header::HeaderName::from_static("x-cache"),
        HeaderValue::from_static(if is_cache_hit { "HIT" } else { "MISS" }),
    );
    headers.insert(
        header::HeaderName::from_static("x-tile-server"),
        HeaderValue::from_static("rust-axum-zero-copy"),
    );

    let body = Body::from(Bytes::copy_from_slice(&bytes_arc));
    (StatusCode::OK, headers, body).into_response()
}

