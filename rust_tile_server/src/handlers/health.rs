use crate::state::AppState;
use axum::{extract::State, Json};
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub datasets_loaded: usize,
    pub cache_items: u64,
    pub cache_size_bytes: u64,
    pub cache_size_mb: f64,
    pub total_requests: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub hit_ratio_pct: f64,
}

/// GET /health
/// Provides real-time metrics, cache statistics, and service health status.
pub async fn health_handler(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    let hits = state.metrics.cache_hits.load(Ordering::Relaxed);
    let misses = state.metrics.cache_misses.load(Ordering::Relaxed);
    let total = hits + misses;
    let hit_ratio = if total > 0 {
        (hits as f64 / total as f64) * 100.0
    } else {
        0.0
    };

    let cache_size_bytes = state.cache.weighted_size();
    let cache_size_mb = cache_size_bytes as f64 / (1024.0 * 1024.0);

    Json(HealthResponse {
        status: "ok",
        datasets_loaded: state.datasets.len(),
        cache_items: state.cache.entry_count(),
        cache_size_bytes,
        cache_size_mb,
        total_requests: state.metrics.total_requests.load(Ordering::Relaxed),
        cache_hits: hits,
        cache_misses: misses,
        hit_ratio_pct: hit_ratio,
    })
}

