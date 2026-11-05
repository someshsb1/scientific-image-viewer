# High-Performance Standalone Image Tile Server in Rust

A production-grade, zero-copy, asynchronous image tile server built from scratch in Rust with **Axum**, **Tokio**, and **memmap2** to replace legacy FastCGI engines like `iipsrv`.

Engineered for massive, multi-gigabyte scientific image datasets (e.g., neuroimaging slice stacks, whole slide imaging (WSI), and confocal microscopy TIFF and JPEG2000 files).

---

## Architectural Comparison: Modern Rust vs. Legacy FastCGI (iipsrv)

| Dimension | Legacy iipsrv (FastCGI / C++) | Rust Tile Server (Axum + Tokio + memmap2) |
|---|---|---|
| **Process Model** | Multi-process FastCGI pool behind Nginx/Apache. Inter-process socket communication (IPC) per request. | Single unified asynchronous binary running on Tokio’s multi-threaded work-stealing event loop. Zero IPC. |
| **I/O Mechanism** | Kernel `read()` and `lseek()` syscalls per tile, forcing buffer copying from kernel page cache into user space. | Zero-copy virtual memory (`memmap2`). Virtual address mapping allows direct user-space slice referencing (`&mmap[offset..offset+len]`). |
| **Kernel VM Tuning** | Default sequential readahead can cause catastrophic page thrashing during concurrent random pan/zoom. | Automatic `madvise(MADV_RANDOM)`, informing Linux VM to suppress speculative readahead and optimize cache locality. |
| **Spatial Indexing** | Per-request file directory seeking or parsing on each zoom level request. | Instantaneous O(1) in-memory spatial index parsed at startup into flat coordinate arrays mapping `(z, x, y)` to `(offset, length)`. |
| **Decompression Scheduling** | Worker process blocks single thread during decompression. Heavy queue serialization. | CPU-intensive decompression dispatched to dedicated thread pools (`spawn_blocking` / Rayon), keeping the network event loop 100% non-blocking. |
| **Scientific Dynamic Range** | Slow per-pixel scalar division for 16-bit to 8-bit dynamic windowing. | Explicit **AVX2 SIMD** saturated vectorization and a 64KB **L1/L2 cache-resident LUT** delivering microsecond-level throughput. |
| **Cache Architecture** | Global file-based or primitive lock-contended memory cache. | High-concurrency **Moka** TinyLFU cache with byte-weighted memory enforcement, lock striping, and zero contention. |
| **Memory Safety** | Vulnerable to memory corruption, use-after-free, or buffer overflows in C TIFF/OpenJPEG libraries. | Guaranteed memory safety, fearless concurrency, and lifetime-enforced slice borrowing without crashes or panics. |

---

## Core System Architecture

```text
       HTTP Requests (Browser / OpenSeaDragon / NeuroScope)
                             │
                             ▼
     ┌─────────────────────────────────────────────────────────┐
     │                     Axum Router                         │
     │      (HTTP/1.1, HTTP/2, CORS, Gzip, Tracing Middleware) │
     └──────────────────────────┬──────────────────────────────┘
                                │
                                ▼
     ┌─────────────────────────────────────────────────────────┐
     │              GET /tile/:dataset_id/:z/:x/:y             │
     └─────────────┬─────────────────────────────┬─────────────┘
                   │                             │
                   ▼ [Fast-Path Cache Hit]       ▼ [Cache Miss]
     ┌────────────────────────────┐    ┌─────────────────────────────────┐
     │  Moka LRU In-Memory Cache  │    │      Spatial Index Lookup       │
     │  (Byte-weighted TinyLFU)   │    │  (O(1) Spatial Array Mapping)   │
     └────────────────────────────┘    └────────────────┬────────────────┘
                                                        │
                                                        ▼
                                       ┌─────────────────────────────────┐
                                       │    Zero-Copy Slicing (memmap2)  │
                                       │    &mmap[offset .. offset+len]  │
                                       └────────────────┬────────────────┘
                                                        │
                                                        ▼
                                       ┌─────────────────────────────────┐
                                       │   Tokio Blocking Decoder Pool   │
                                       │    - Deflate / LZW / JPEG       │
                                       │    - OpenJPEG libopenjp2        │
                                       └────────────────┬────────────────┘
                                                        │
                                                        ▼
                                       ┌─────────────────────────────────┐
                                       │   SIMD / 64KB LUT Normalization │
                                       │   (16-bit to 8-bit Window Level)│
                                       └────────────────┬────────────────┘
                                                        │
                                                        ▼
                                       ┌─────────────────────────────────┐
                                       │       JPEG / PNG Encoder        │
                                       │     (Store in Moka Cache)       │
                                       └────────────────┬────────────────┘
                                                        │
                                                        ▼
                                            HTTP 200 OK (Image Stream)
```

---

## API Endpoints

### 1. Tile Retrieval
```http
GET /tile/:dataset_id/:z/:x/:y?min=100&max=2000&format=jpeg&quality=85
```
- `dataset_id`: Filename stem (e.g., `brain_slice_01` for `brain_slice_01.tif`)
- `z`: Resolution level (0 = highest resolution, N = overview)
- `x`, `y`: Tile grid coordinates
- `min`, `max` *(optional)*: Scientific window leveling for 16-bit data
- `format` *(optional)*: `jpeg` (default), `png`, or `raw`
- `quality` *(optional)*: JPEG quality (1-100, default 85)

### 2. Dataset Metadata
```http
GET /metadata/:dataset_id
```
Returns dataset geometry, pyramid levels, tile sizes, bit depth, and channel configuration.

### 3. Server Health & Metrics
```http
GET /health
```
Returns live uptime, cache memory footprint, loaded datasets, and cache hit ratio.

---

## Building and Running

### Development Build
```bash
cargo build --release
```

### Run Server
```bash
# Using CLI arguments
./target/release/rust_tile_server --data-dir ./data --port 8088 --cache-size-mb 4096

# Or using environment variables
export TILE_SERVER_DATA_DIR="./data"
export TILE_SERVER_PORT=8088
export TILE_SERVER_CACHE_MB=4096
./target/release/rust_tile_server
```

