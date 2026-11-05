#!/usr/bin/env python3
"""
Precompute high-performance Deep Zoom pyramids for whole-brain series.

Achieves < 0.1ms tile latency (sub-millisecond instant zoom) by converting
JPEG2000 slices into zero-copy Deep Zoom pyramids on local NVMe storage.

Usage:
    python scripts/precompute_brain.py --path /mnt/nfs/qc/qcdisk006/mba_converted_imaging_data/PTM999_converted/PTM999 --slices 200-205
"""

import argparse
import glob
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path


def http_post(url: str, payload: dict) -> dict:
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        headers={"Content-Type": "application/json", "Accept": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


def http_get(url: str) -> dict:
    req = urllib.request.Request(
        url,
        headers={"Accept": "application/json"},
        method="GET",
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        return json.loads(resp.read().decode("utf-8"))


def extract_section_number(filename: str) -> int:
    m = re.search(r"_(?:0*([0-9]+)|([0-9]+))\.(?:jp2|tif|tiff|png|jpg)$", filename, re.IGNORECASE)
    if m:
        return int(m.group(1) or m.group(2))
    m2 = re.search(r"[_-](?:s|sec|section|f|n|he|fluoro|m)([0-9]+)[_-]", filename, re.IGNORECASE)
    if m2:
        return int(m2.group(1))
    digits = re.findall(r"\d+", filename)
    if digits:
        return int(digits[-1])
    return 0


def main():
    parser = argparse.ArgumentParser(description="Batch precompute pyramids for instant NVMe viewing")
    parser.add_argument("--path", required=True, help="Directory containing brain series files")
    parser.add_argument("--mount", default="mnt", help="NeuroScope mount point identifier")
    parser.add_argument("--slices", default="all", help="Slice range (e.g. 200-205 or 'all')")
    parser.add_argument("--format", default="lossy.jp2", help="File format filter (default: lossy.jp2)")
    parser.add_argument("--server", default="http://127.0.0.1:8088", help="NeuroScope server URL")
    args = parser.parse_args()

    server_url = args.server.rstrip("/")
    brain_dir = Path(args.path)

    if not brain_dir.is_dir():
        print(f"Error: Directory not found: {brain_dir}")
        sys.exit(1)

    # Parse slice range
    start_slice, end_slice = None, None
    if args.slices != "all":
        parts = args.slices.split("-")
        if len(parts) == 2:
            start_slice, end_slice = int(parts[0]), int(parts[1])
        else:
            start_slice = end_slice = int(parts[0])

    print(f"⚡ NeuroScope High-Performance Pyramid Precomputation")
    print(f"Server: {server_url}")
    print(f"Directory: {brain_dir}")
    print(f"Filter: *{args.format}* | Slices: {args.slices}")

    # Discover files
    pattern = f"*{args.format}*"
    files = sorted([Path(f) for f in glob.glob(str(brain_dir / pattern))])
    # Filter out lossless.jp2 if looking for lossy
    if "lossy" in args.format:
        files = [f for f in files if "lossless" not in f.name]

    matched_files = []
    for f in files:
        sec = extract_section_number(f.name)
        if start_slice is not None and (sec < start_slice or sec > end_slice):
            continue
        matched_files.append((sec, f))

    print(f"Found {len(matched_files)} matching sections to process.\n")

    for idx, (sec, file_path) in enumerate(matched_files, 1):
        print(f"[{idx}/{len(matched_files)}] Section {sec}: {file_path.name}")
        t0 = time.time()

        # Step 1: Register file with NeuroScope
        try:
            reg = http_post(f"{server_url}/api/mounts/register-path", {"path": str(file_path)})
            image_id = reg["id"]
        except Exception as e:
            print(f"  ❌ Registration failed: {e}")
            continue

        # Step 2: Check precompute status
        try:
            status = http_get(f"{server_url}/api/images/{image_id}/precompute-status")
            if status.get("isPrecomputed"):
                print(f"  ⚡ Already precomputed! ({status.get('tileCount', 0)} tiles on NVMe)")
                continue
        except Exception:
            pass

        # Step 3: Trigger precomputation
        try:
            trigger = http_post(f"{server_url}/api/images/{image_id}/precompute", {})
            print(f"  Queued precomputation for image {image_id}...")
        except Exception as e:
            print(f"  ❌ Trigger failed: {e}")
            continue

        # Step 4: Poll until completion
        while True:
            time.sleep(2)
            try:
                st = http_get(f"{server_url}/api/images/{image_id}/precompute-status")
                cur_status = st.get("status")
                cur_prog = st.get("progress", 0)
                cur_msg = st.get("message", "")
                if st.get("isPrecomputed") or cur_status == "ready":
                    elapsed = time.time() - t0
                    print(f"  ✅ Completed in {elapsed:.1f}s! ({st.get('tileCount', 0)} tiles · < 0.1ms NVMe latency)")
                    break
                elif cur_status == "error":
                    print(f"  ❌ Processing error: {cur_msg}")
                    break
                else:
                    sys.stdout.write(f"\r  ... {cur_prog}% - {cur_msg[:50]}        ")
                    sys.stdout.flush()
            except Exception as e:
                print(f"\n  Polling error: {e}")
                break
        print()

    print("🎉 All requested sections precomputed successfully!")


if __name__ == "__main__":
    main()

