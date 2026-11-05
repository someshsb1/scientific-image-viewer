use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use thiserror::Error;

/// Core error enum for all tile server operations.
/// All request handling paths convert errors into structured HTTP responses
/// without unwrap or panic.
#[derive(Debug, Error)]
pub enum TileError {
    #[error("Dataset '{0}' not found in registry")]
    DatasetNotFound(String),

    #[error("Tile coordinates out of bounds: z={z}, x={x}, y={y} (max level: {max_z})")]
    CoordinatesOutOfBounds {
        z: u32,
        x: u32,
        y: u32,
        max_z: u32,
    },

    #[error("Tile not found at z={z}, x={x}, y={y}")]
    TileNotFound { z: u32, x: u32, y: u32 },

    #[error("Invalid tile coordinates: {0}")]
    InvalidCoordinates(String),

    #[error("Invalid image format or header: {0}")]
    InvalidFormat(String),

    #[error("Unsupported compression scheme: ID {0}")]
    UnsupportedCompression(u16),

    #[error("Failed to parse file structure: {0}")]
    ParseError(String),

    #[error("Decompression failed: {0}")]
    DecompressError(String),

    #[error("Encoding failed: {0}")]
    EncodeError(String),

    #[error("I/O error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Decoder worker pool error: {0}")]
    WorkerPoolError(String),

    #[error("Internal server error: {0}")]
    InternalError(String),
}

impl IntoResponse for TileError {
    fn into_response(self) -> Response {
        let (status, error_code, message) = match &self {
            TileError::DatasetNotFound(msg) => (
                StatusCode::NOT_FOUND,
                "DATASET_NOT_FOUND",
                msg.clone(),
            ),
            TileError::CoordinatesOutOfBounds { .. } | TileError::TileNotFound { .. } => (
                StatusCode::NOT_FOUND,
                "TILE_NOT_FOUND",
                self.to_string(),
            ),
            TileError::InvalidCoordinates(msg) => (
                StatusCode::BAD_REQUEST,
                "INVALID_COORDINATES",
                msg.clone(),
            ),
            TileError::InvalidFormat(msg) => (
                StatusCode::BAD_REQUEST,
                "INVALID_FORMAT",
                msg.clone(),
            ),
            TileError::UnsupportedCompression(_) => (
                StatusCode::NOT_IMPLEMENTED,
                "UNSUPPORTED_COMPRESSION",
                self.to_string(),
            ),
            TileError::ParseError(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "PARSE_ERROR",
                msg.clone(),
            ),
            TileError::DecompressError(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "DECOMPRESS_ERROR",
                msg.clone(),
            ),
            TileError::EncodeError(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "ENCODE_ERROR",
                msg.clone(),
            ),
            TileError::IoError(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "IO_ERROR",
                err.to_string(),
            ),
            TileError::WorkerPoolError(msg) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "WORKER_POOL_ERROR",
                msg.clone(),
            ),
            TileError::InternalError(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                msg.clone(),
            ),
        };

        let body = Json(json!({
            "status": "error",
            "code": error_code,
            "message": message,
        }));

        (status, body).into_response()
    }
}

