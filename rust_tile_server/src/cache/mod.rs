use moka::future::Cache;
use std::sync::Arc;
use std::time::Duration;
use tracing::debug;

/// Cache key representing uniquely identified tile render output.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TileCacheKey {
    pub dataset_id: String,
    pub z: u32,
    pub x: u32,
    pub y: u32,
    pub min_bits: u32,
    pub max_bits: u32,
    pub format_id: u8,
}

impl TileCacheKey {
    pub fn new(
        dataset_id: String,
        z: u32,
        x: u32,
        y: u32,
        min_val: Option<f32>,
        max_val: Option<f32>,
        format_id: u8,
    ) -> Self {
        Self {
            dataset_id,
            z,
            x,
            y,
            min_bits: min_val.unwrap_or(0.0).to_bits(),
            max_bits: max_val.unwrap_or(0.0).to_bits(),
            format_id,
        }
    }
}

/// In-memory asynchronous LRU tile cache powered by Moka.
/// Enforces memory boundaries via byte-weighted eviction.
#[derive(Clone)]
pub struct TileCache {
    inner: Cache<TileCacheKey, Arc<Vec<u8>>>,
}

impl TileCache {
    pub fn new(capacity_bytes: u64) -> Self {
        let inner = Cache::builder()
            .max_capacity(capacity_bytes)
            .weigher(|_key: &TileCacheKey, value: &Arc<Vec<u8>>| -> u32 {
                // Weight is exact heap allocation of encoded image bytes + key overhead
                (value.len() + std::mem::size_of::<TileCacheKey>()) as u32
            })
            .time_to_idle(Duration::from_secs(7200)) // 2 hours TTI
            .build();

        Self { inner }
    }

    /// Retrieve cached tile if present (non-blocking async lookup)
    pub async fn get(&self, key: &TileCacheKey) -> Option<Arc<Vec<u8>>> {
        self.inner.get(key).await
    }

    /// Insert newly decoded and encoded tile into the LRU cache
    pub async fn insert(&self, key: TileCacheKey, data: Arc<Vec<u8>>) {
        self.inner.insert(key, data).await;
    }

    /// Current approximate total byte size occupied by cached tiles
    pub fn weighted_size(&self) -> u64 {
        self.inner.weighted_size()
    }

    /// Number of items currently resident in cache
    pub fn entry_count(&self) -> u64 {
        self.inner.entry_count()
    }
}

