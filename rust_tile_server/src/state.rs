use crate::cache::TileCache;
use crate::config::ServerConfig;
use crate::error::TileError;
use crate::mmap::MmapDataset;
use dashmap::DashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Global performance counters for observability.
#[derive(Default)]
pub struct ServerMetrics {
    pub total_requests: AtomicU64,
    pub cache_hits: AtomicU64,
    pub cache_misses: AtomicU64,
    pub decode_errors: AtomicU64,
}

/// Shared application state injected into Axum route handlers.
pub struct AppState {
    pub config: ServerConfig,
    pub cache: TileCache,
    pub datasets: DashMap<String, Arc<MmapDataset>>,
    pub metrics: ServerMetrics,
}

impl AppState {
    pub fn new(config: ServerConfig) -> Self {
        let cache_bytes = config.cache_size_mb * 1024 * 1024;
        Self {
            cache: TileCache::new(cache_bytes),
            config,
            datasets: DashMap::new(),
            metrics: ServerMetrics::default(),
        }
    }

    pub fn get_dataset(&self, id: &str) -> Result<Arc<MmapDataset>, TileError> {
        self.datasets
            .get(id)
            .map(|entry| Arc::clone(entry.value()))
            .ok_or_else(|| TileError::DatasetNotFound(id.to_string()))
    }

    pub fn register_dataset(&self, dataset: MmapDataset) {
        let id = dataset.dataset_id.clone();
        self.datasets.insert(id, Arc::new(dataset));
    }

    #[inline]
    pub fn record_cache_hit(&self) {
        self.metrics.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_cache_miss(&self) {
        self.metrics.cache_misses.fetch_add(1, Ordering::Relaxed);
    }
}

