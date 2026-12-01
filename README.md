# NeuroScope Scientific Image Viewer

NeuroScope is a browser-based high-resolution viewer for large JPEG2000 (JP2), TIFF, PNG, and JPEG microscopy images with multi-modality image overlays, serial section navigation, and aligned SWC/spatial JSON overlays.

Large JP2 images open in place through on-demand Kakadu/IIPImage tile streaming without upfront expansion, and individual layers can optionally be precomputed to local NVMe storage as 256 px Deep Zoom pyramids for sub-millisecond pan and zoom. TIFF and compatibility uploads are processed into libvips Deep Zoom pyramids.

## Start, stop, and connect

On the application server:

```bash
cd /path/to/scientific-image-viewer
python3 -m venv venv
./venv/bin/pip install -r requirements.txt
./run.sh start
./run.sh status
```

The server listens on `NEUROSCOPE_HOST:8088` (`0.0.0.0:8088` by default, or set `NEUROSCOPE_HOST=127.0.0.1` for local-only access). From another machine, forward the port over SSH and open the forwarded address in your browser:

```bash
ssh -N -L 8088:127.0.0.1:8088 user@your-server
```

Then visit `http://127.0.0.1:8088` (if local port `8088` is busy, forward with e.g. `-L 18088:127.0.0.1:8088`).

Lifecycle commands:

```bash
./run.sh start           # start in the background
./run.sh stop            # stop the server and any active child workers
./run.sh restart
./run.sh status          # process and API health
./run.sh logs            # follow .runtime/neuroscope.log
./run.sh foreground      # attached terminal mode
```

`run.sh` checks port availability and validates stale PID files. A background launch uses an isolated process group and per-launch identity token so `stop` cleanly terminates child `libvips`, Kakadu, or overlay-index processes without affecting unrelated processes.

## Image, series, and overlay workflows

- **Open server path:** Browse configured mount roots (`NEUROSCOPE_MOUNT_ROOTS`) directly in the web dialog or paste an exact file path to a `.jp2`, `.tif`, `.tiff`, `.png`, `.jpg`, `.json`, or `.swc` file. Images open in place without copying source files, and reopening an unchanged file reuses its existing registration. Traversal and symlink escapes outside configured roots are rejected.
- **Multi-modality layers & serial sections:** When opening a section within a serial brain directory, NeuroScope discovers sibling sections and paired stain/modality overlays (such as Nissl, H&E, Myelin, and Fluoro), synchronizes overlays across section changes, and supports jumping by section number, dropdown, slider, or `[` / `]` keyboard shortcuts.
- **Per-layer precomputation & live loading HUD:** Any JP2 base or modality overlay layer can be streamed on demand via IIPImage/Kakadu or precomputed per layer from the Inspector (or in batch via `scripts/precompute_brain.py`) into a local 256 px Deep Zoom pyramid. A floating viewport HUD chip and Inspector progress bar report real-time tile streaming and pyramid generation progress.
- **Available images:** Click **Images** in the header (or press `L`) to search, reopen, or remove stored registrations. Removing a mounted registration never deletes the original source file.
- **Very large JSON & SWC overlays:** With a base image open, `.swc` and `.json`/`.geojson` files can be loaded as overlays. GeoJSON LineString/MultiLineString datasets at least 32 MiB—or smaller linework exceeding the browser geometry budget—are streamed into a persistent `.nsovl` spatial index under `data/_overlays`. Broad views receive an adaptive sample of up to 80,000 visible segments, while zoomed views return full detail.
- **16-bit auto-windowing & live adjustments:** For JP2 data above 8 bits per channel, registration decodes a reduced-resolution overview with Kakadu to estimate a shared-RGB 0.5th–98th percentile display window. Live brightness, contrast, gamma, and colormap/LUT controls adjust rendering in the browser without modifying source files.
- **Alignment tools:** Coordinates use floating-point image pixels with a top-left origin. Both small and indexed JSON overlays detect pure non-positive Y coordinates (`imageY = -sourceY`) when negated bounds fit inside the base image; **Flip Y axis** (`imageY = imageHeight - sourceY`) and manual XY nudging are also supported in the Inspector.
- **Explore demo:** Load the built-in synthetic image with sample SWC and point overlays directly from the empty state.

## Architecture and prerequisites

- **JP2 on-demand path:** `browser -> FastAPI -> loopback Nginx -> IIPImage/Kakadu (iipsrv) -> tile`
- **Precomputed / TIFF path:** `browser -> FastAPI -> local 256 px Deep Zoom pyramid (kdu_expand + vips dzsave) -> static tile`

FastAPI validates source paths, mount containment, and tile bounds; the browser never contacts IIPImage directly.

System prerequisites:
- Python 3 with packages in `requirements.txt`
- `libvips` (`vips`, `vipsheader`) for TIFF handling and Deep Zoom pyramid generation (`dzsave`)
- IIPImage (`iipsrv`) with Kakadu support for on-demand JP2 tile serving, plus `kdu_expand` for 16-bit auto-windowing and fast JP2 decompression
- Loopback Nginx routing configured per [deploy/nginx/README.md](deploy/nginx/README.md)

## Configuration

Environment variables read when NeuroScope starts:

| Variable | Default | Purpose |
| --- | --- | --- |
| `NEUROSCOPE_HOST` | `0.0.0.0` | FastAPI bind address (use `127.0.0.1` for SSH-tunnel-only access) |
| `NEUROSCOPE_PORT` | `8088` | FastAPI listen port |
| `NEUROSCOPE_DATA_DIR` | `./data` | Registration metadata, precomputed/TIFF pyramids, `.nsovl` overlay indexes, and compatibility records |
| `NEUROSCOPE_MOUNT_ROOTS` | `mnt:/mnt` | Comma-separated `id:/absolute/path` roots exposed to the server-path browser |
| `NEUROSCOPE_MAX_UPLOAD_BYTES` | `20 GiB` | Maximum body size accepted by the raw compatibility upload API |
| `NEUROSCOPE_MAX_OVERLAY_BYTES` | `256 MiB` | Maximum mounted SWC/JSON overlay response |
| `NEUROSCOPE_MAX_INDEXED_OVERLAY_BYTES` | `2 GiB` | Maximum GeoJSON size accepted by the spatial indexer |
| `NEUROSCOPE_MAX_UPLOADED_OVERLAY_AGE_SECONDS` | `86400` | Startup retention limit for orphaned compatibility-API overlay records |
| `NEUROSCOPE_OVERLAY_INDEX_TIMEOUT_SECONDS` | `300` | Hard time limit for building one large-overlay index |
| `NEUROSCOPE_PROCESSORS` | `1` | Concurrent pyramid/TIFF preparation workers |
| `NEUROSCOPE_IIP_URL` | `http://127.0.0.1/neuroscope-iip` | Protected loopback IIPImage endpoint |
| `NEUROSCOPE_IIP_TIMEOUT` | `15` | IIP request timeout in seconds |
| `NEUROSCOPE_IIP_RETRIES` | `1` | IIP retry count |
| `NEUROSCOPE_KDU_EXPAND` | `kdu_expand` from `PATH` | Kakadu decoder executable |
| `NEUROSCOPE_KAKADU_THREADS` | `8` | Threads used for Kakadu overview/pyramid decoding |
| `NEUROSCOPE_RUNTIME_DIR` | `./.runtime` | PID, process-group, instance token, and log files |
| `NEUROSCOPE_PYTHON` | `./venv/bin/python` or `python3` | Python executable used by `run.sh` |

Example with multiple storage roots:

```bash
NEUROSCOPE_HOST=127.0.0.1 NEUROSCOPE_MOUNT_ROOTS='data:/path/to/data,scratch:/path/to/scratch' ./run.sh start
```

## Storage and retention

Mounted files are registered in place without copying sources. Precomputed JP2 pyramids, derived TIFF pyramids, and `.nsovl` spatial indexes under `data/_overlays` are stored inside `NEUROSCOPE_DATA_DIR`.

`DELETE /api/images/<image-id>` removes a registration and its derived cache files; it never modifies or deletes original files inside mounted roots. The built-in demo, active jobs, and currently open image are protected from deletion.

## Security boundary and logging

NeuroScope does not include built-in user authentication. For untrusted networks, set `NEUROSCOPE_HOST=127.0.0.1`, connect via SSH port forwarding, and **never expose `/neuroscope-iip` to external interfaces**. Configure only trusted (preferably read-only) mount roots.

Absolute filesystem source paths are stripped from public API responses, IIP errors omit request URLs, and the loopback Nginx route disables access logging so `FIF` query paths are not written to web logs.

## Verification

```bash
./venv/bin/python -m unittest discover -s tests -v
node --check static/app.js
node --check overlay_index_fast.js
node tests/browser-smoke.js
tests/test_run_lifecycle.sh
./run.sh status
curl -fsS http://127.0.0.1:8088/api/health
```

Nginx configuration validation and rollback procedures are documented in [deploy/nginx/README.md](deploy/nginx/README.md).
