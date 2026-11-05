use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "rust_tile_server",
    author = "Senior Systems Architect",
    version = "0.1.0",
    about = "Blazing-fast standalone image tile server with zero-copy memmap2 and SIMD normalization"
)]
pub struct ServerConfig {
    /// Host address to bind the HTTP server to
    #[arg(
        long,
        env = "TILE_SERVER_HOST",
        default_value = "0.0.0.0"
    )]
    pub host: String,

    /// Port to listen on
    #[arg(
        short,
        long,
        env = "TILE_SERVER_PORT",
        default_value_t = 8088
    )]
    pub port: u16,

    /// Directory path containing .tif, .tiff, and .jp2 image datasets
    #[arg(
        short,
        long,
        env = "TILE_SERVER_DATA_DIR",
        default_value = "./data"
    )]
    pub data_dir: PathBuf,

    /// In-memory LRU cache capacity in megabytes (MB)
    #[arg(
        long,
        env = "TILE_SERVER_CACHE_MB",
        default_value_t = 2048
    )]
    pub cache_size_mb: u64,

    /// Number of dedicated CPU worker threads for decompression & SIMD processing
    /// (0 = auto-detect based on logical CPU count)
    #[arg(
        long,
        env = "TILE_SERVER_WORKERS",
        default_value_t = 0
    )]
    pub worker_threads: usize,
}

