use crate::error::TileError;
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    Json,
};
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
pub struct LevelMetadata {
    pub level: u32,
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
}

#[derive(Serialize)]
pub struct DatasetMetadataResponse {
    pub dataset_id: String,
    pub format: String,
    pub full_width: u32,
    pub full_height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub bits_per_sample: u16,
    pub samples_per_pixel: u16,
    pub num_levels: u32,
    pub file_size_bytes: u64,
    pub levels: Vec<LevelMetadata>,
}

/// GET /metadata/:dataset_id
/// Returns structural and spatial pyramid metadata for the requested dataset.
pub async fn get_metadata_handler(
    State(state): State<Arc<AppState>>,
    Path(dataset_id): Path<String>,
) -> Result<Json<DatasetMetadataResponse>, TileError> {
    let dataset = state.get_dataset(&dataset_id)?;
    let pyramid = &dataset.pyramid;

    let levels = pyramid
        .levels
        .iter()
        .map(|lvl| LevelMetadata {
            level: lvl.level_index,
            width: lvl.width,
            height: lvl.height,
            tile_width: lvl.tile_width,
            tile_height: lvl.tile_height,
            tiles_x: lvl.tiles_x,
            tiles_y: lvl.tiles_y,
        })
        .collect();

    let response = DatasetMetadataResponse {
        dataset_id: dataset.dataset_id.clone(),
        format: format!("{:?}", pyramid.format),
        full_width: pyramid.full_width,
        full_height: pyramid.full_height,
        tile_width: pyramid.tile_width,
        tile_height: pyramid.tile_height,
        bits_per_sample: pyramid.bits_per_sample,
        samples_per_pixel: pyramid.samples_per_pixel,
        num_levels: pyramid.num_levels(),
        file_size_bytes: dataset.file_size,
        levels,
    };

    Ok(Json(response))
}

