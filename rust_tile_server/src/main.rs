mod cache;
mod config;
mod decoder;
mod error;
mod handlers;
mod index;
mod mmap;
mod simd;
mod state;

use axum::{routing::get, Router};
use clap::Parser;
use config::ServerConfig;
use mmap::MmapDataset;
use state::AppState;
use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::{error, info, warn};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Initialize structured logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rust_tile_server=debug".into()),
        )
        .init();

    // 2. Parse server configuration
    let config = ServerConfig::parse();
    info!(
        "Initializing High-Performance Rust Image Tile Server on {}:{}",
        config.host, config.port
    );
    info!("Image dataset directory: {:?}", config.data_dir);
    info!("In-memory LRU cache capacity: {} MB", config.cache_size_mb);

    // 3. Configure Rayon thread pool if custom worker count is specified
    if config.worker_threads > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(config.worker_threads)
            .build_global()
            .unwrap_or_else(|e| warn!("Rayon global thread pool already initialized: {e}"));
        info!("Worker thread pool size: {}", config.worker_threads);
    }

    let state = Arc::new(AppState::new(config.clone()));

    // 4. Startup indexing & memory mapping routine
    index_dataset_directory(&state, &config.data_dir).await;

    // 5. Construct Axum routing hierarchy
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let app = Router::new()
        .route("/health", get(handlers::health_handler))
        .route("/metadata/:dataset_id", get(handlers::get_metadata_handler))
        .route("/tile/:dataset_id/:z/:x/:y", get(handlers::get_tile_handler))
        .route("/neuroscope-iip", get(handlers::iip_handler))
        .route("/iip", get(handlers::iip_handler))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    // 6. Bind TCP socket and run server with graceful shutdown
    let addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("🚀 Tile server listening on http://{}", addr);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("Tile server shutdown completed cleanly.");
    Ok(())
}

/// Recursively traverses the data directory, memory-mapping and spatial-indexing all image files.
async fn index_dataset_directory(state: &Arc<AppState>, data_dir: &std::path::Path) {
    let start_time = Instant::now();
    info!("Scanning dataset directory: {:?}", data_dir);

    if !data_dir.exists() {
        warn!(
            "Dataset directory {:?} does not exist. Creating directory...",
            data_dir
        );
        let _ = fs::create_dir_all(data_dir);
        return;
    }

    let entries = match fs::read_dir(data_dir) {
        Ok(read_dir) => read_dir,
        Err(e) => {
            error!("Failed to read data directory {:?}: {e}", data_dir);
            return;
        }
    };

    let mut indexed_count = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        let is_supported = path
            .extension()
            .and_then(|s| s.to_str())
            .map_or(false, |ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "tif" | "tiff" | "jp2" | "j2k"
                )
            });

        if !is_supported {
            continue;
        }

        let dataset_id = match path.file_stem().and_then(|s| s.to_str()) {
            Some(stem) => stem.to_string(),
            None => continue,
        };

        info!("Indexing dataset '{}' from {:?}", dataset_id, path);

        match MmapDataset::open(dataset_id.clone(), &path) {
            Ok(dataset) => {
                state.register_dataset(dataset);
                indexed_count += 1;
            }
            Err(e) => {
                error!("Failed to index dataset '{}' ({:?}): {e}", dataset_id, path);
            }
        }
    }

    info!(
        "Startup indexing completed: {} datasets ready in {:.2}ms",
        indexed_count,
        start_time.elapsed().as_secs_f64() * 1000.0
    );
}

/// Listens for OS termination signals (SIGINT / SIGTERM) to enable graceful shutdown.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            info!("Received SIGINT (Ctrl+C), initiating graceful shutdown...");
        },
        _ = terminate => {
            info!("Received SIGTERM, initiating graceful shutdown...");
        },
    }
}

