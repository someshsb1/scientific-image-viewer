import shutil
import subprocess
import tempfile
import unittest
from concurrent.futures import Future
from pathlib import Path
from unittest import mock

import app as backend


JP2_FIXTURE = Path("/home/mitralab/MapMarmosetUG3/Marmoset/test16bit.jp2")
TIFF_FIXTURE = Path("/home/mitralab/dm2d/2D-Skeletonization/data/stp/img/190322_59_2501_4431.tif")


class DeferredExecutor:
    def __init__(self):
        self.submissions = []

    def submit(self, function, *args):
        future = Future()
        self.submissions.append((function, args, future))
        return future


class BackendTests(unittest.TestCase):
    def test_safe_filename_and_public_metadata(self):
        self.assertEqual(backend.safe_filename("../../unsafe brain?.jp2"), "unsafe brain_.jp2")
        self.assertEqual(backend.public_metadata({"id": "x", "_source": "/private"}), {"id": "x", "queuePosition": None, "queueDepth": 0})
        with self.assertRaises(ValueError):
            backend.record_dir("../escape")

    def test_image_library_is_bounded_ordered_private_and_resilient(self):
        original_root = backend.DATA_ROOT
        with backend.JOB_LOCK:
            original_queue = list(backend.QUEUED_JOBS)
            original_active = set(backend.ACTIVE_JOBS)
            backend.QUEUED_JOBS.clear()
            backend.ACTIVE_JOBS.clear()

        with tempfile.TemporaryDirectory() as temporary:
            backend.DATA_ROOT = Path(temporary)
            try:
                def add_record(image_id, status, updated_at, **extra):
                    metadata = {
                        "id": image_id,
                        "filename": f"{image_id}.jp2",
                        "format": "JP2",
                        "status": status,
                        "createdAt": updated_at,
                        "updatedAt": updated_at,
                        "_source": f"/private/{image_id}.jp2",
                        "_sourceFingerprint": {"inode": 123},
                    }
                    metadata.update(extra)
                    backend.write_metadata(image_id, metadata)

                add_record("ready-old", "ready", "2026-01-01T00:00:00+00:00")
                add_record("ready-new", "ready", "2026-03-01T00:00:00+00:00")
                add_record("queued-newest", "processing", "2026-04-01T00:00:00+00:00")
                add_record("error-record", "error", "2026-02-01T00:00:00+00:00")
                add_record(
                    "nonfinite-record",
                    "ready",
                    "2026-05-01T00:00:00+00:00",
                    width=float("nan"),
                    displayWindows=[{"min": 0, "max": float("inf")}],
                )
                with backend.JOB_LOCK:
                    backend.QUEUED_JOBS.append("queued-newest")

                corrupt = Path(temporary) / "corrupt-record"
                corrupt.mkdir()
                (corrupt / "metadata.json").write_text("{not json", encoding="utf-8")

                mismatch = Path(temporary) / "mismatch-record"
                mismatch.mkdir()
                (mismatch / "metadata.json").write_text(
                    '{"id":"different-record","filename":"private.jp2","status":"ready"}',
                    encoding="utf-8",
                )

                private = Path(temporary) / "_overlays"
                private.mkdir()
                (private / "metadata.json").write_text(
                    '{"id":"_overlays","filename":"private.json","status":"ready"}',
                    encoding="utf-8",
                )

                symlink = Path(temporary) / "linked-record"
                symlink.symlink_to(backend.record_dir("ready-new"), target_is_directory=True)

                metadata_link = Path(temporary) / "linked-metadata"
                metadata_link.mkdir()
                (metadata_link / "metadata.json").symlink_to(
                    backend.metadata_path("ready-new")
                )

                oversized = Path(temporary) / "oversized-record"
                oversized.mkdir()
                (oversized / "metadata.json").write_text(
                    " " * (backend.MAX_IMAGE_METADATA_BYTES + 1),
                    encoding="utf-8",
                )

                page = backend.list_images(limit=2)
                self.assertEqual(page["total"], 4)
                self.assertTrue(page["truncated"])
                self.assertEqual(
                    [record["id"] for record in page["images"]],
                    ["queued-newest", "ready-new"],
                )
                for record in page["images"]:
                    self.assertFalse(any(key.startswith("_") for key in record))

                complete = backend.list_images(limit=10)
                self.assertFalse(complete["truncated"])
                self.assertEqual(
                    [record["id"] for record in complete["images"]],
                    ["queued-newest", "ready-new", "error-record", "ready-old"],
                )
                queued = complete["images"][0]
                self.assertEqual(queued["status"], "queued")
                self.assertEqual(queued["queuePosition"], 1)
                self.assertEqual(queued["queueDepth"], 1)

                for invalid_limit in (0, backend.IMAGE_LIBRARY_MAX_LIMIT + 1):
                    with self.assertRaises(backend.HTTPException) as caught:
                        backend.list_images(limit=invalid_limit)
                    self.assertEqual(caught.exception.status_code, 400)
            finally:
                backend.DATA_ROOT = original_root
                with backend.JOB_LOCK:
                    backend.QUEUED_JOBS.clear()
                    backend.QUEUED_JOBS.extend(original_queue)
                    backend.ACTIVE_JOBS.clear()
                    backend.ACTIVE_JOBS.update(original_active)

    def test_image_library_keeps_recent_nonready_records_beyond_limit(self):
        original_root = backend.DATA_ROOT
        with tempfile.TemporaryDirectory() as temporary:
            backend.DATA_ROOT = Path(temporary)
            try:
                def add_record(image_id, status, updated_at):
                    backend.write_metadata(
                        image_id,
                        {
                            "id": image_id,
                            "filename": f"{image_id}.jp2",
                            "format": "JP2",
                            "status": status,
                            "createdAt": updated_at,
                            "updatedAt": updated_at,
                        },
                    )

                for index in range(backend.IMAGE_LIBRARY_MAX_LIMIT + 5):
                    add_record(
                        f"archive-{index:03d}",
                        "ready",
                        f"2025-01-01T00:{index // 60:02d}:{index % 60:02d}+00:00",
                    )

                add_record("latest-error", "error", "2026-01-01T00:00:00+00:00")
                add_record("latest-processing", "processing", "2026-02-01T00:00:00+00:00")
                add_record("latest-queued", "queued", "2026-03-01T00:00:00+00:00")
                add_record("latest-uploading", "uploading", "2026-04-01T00:00:00+00:00")

                page = backend.list_images(limit=backend.IMAGE_LIBRARY_MAX_LIMIT)
                self.assertEqual(page["total"], backend.IMAGE_LIBRARY_MAX_LIMIT + 9)
                self.assertTrue(page["truncated"])
                self.assertEqual(len(page["images"]), backend.IMAGE_LIBRARY_MAX_LIMIT)
                self.assertEqual(
                    [record["id"] for record in page["images"][:5]],
                    [
                        "latest-uploading",
                        "latest-queued",
                        "latest-processing",
                        "latest-error",
                        "archive-204",
                    ],
                )
                self.assertEqual(page["images"][-1]["id"], "archive-009")
            finally:
                backend.DATA_ROOT = original_root

    def test_vips_inspection(self):
        if not backend.VIPS:
            self.skipTest("vips not installed")
        with tempfile.TemporaryDirectory() as temporary:
            fixture = Path(temporary) / "test.tif"
            subprocess.run([backend.VIPS, "black", str(fixture), "32", "32", "--bands=3"], check=True)
            fixture16 = Path(temporary) / "test16.tif"
            subprocess.run([backend.VIPS, "cast", str(fixture), str(fixture16), "ushort"], check=True)
            details = backend.inspect_image(fixture16)
            self.assertEqual((details["width"], details["height"]), (32, 32))
            self.assertEqual(details["bands"], 3)
            self.assertEqual(details["pixelFormat"], "ushort")

    def test_jp2_and_tiff_build_real_pyramids(self):
        if not backend.VIPS:
            self.skipTest("vips not installed")
        original_root = backend.DATA_ROOT
        with tempfile.TemporaryDirectory() as temporary:
            backend.DATA_ROOT = Path(temporary)
            try:
                image_id = "tiff-fixture"
                directory = backend.record_dir(image_id)
                directory.mkdir()
                source = directory / "source.tif"
                subprocess.run([backend.VIPS, "black", str(source), "32", "32", "--bands=3"], check=True)
                backend.write_metadata(image_id, {
                    "id": image_id,
                    "filename": "source.tif",
                    "format": "TIFF",
                    "fileSize": source.stat().st_size,
                    "status": "queued",
                    "progress": 0,
                    "_source": str(source),
                })
                backend.build_tile_pyramid(image_id)
                metadata = backend.read_metadata(image_id)
                self.assertEqual(metadata["status"], "ready")
                levels = [path for path in (directory / "image_files").iterdir() if path.is_dir()]
                self.assertEqual(metadata["maxLevel"], len(levels) - 1)
                self.assertTrue((directory / "image_files" / str(metadata["maxLevel"]) / "0_0.jpg").is_file())
                self.assertTrue((directory / "image.dzi").is_file())
            finally:
                backend.DATA_ROOT = original_root

    def test_invalid_image_records_clear_error(self):
        original_root = backend.DATA_ROOT
        with tempfile.TemporaryDirectory() as temporary:
            backend.DATA_ROOT = Path(temporary)
            try:
                directory = backend.record_dir("invalid-fixture")
                directory.mkdir()
                source = directory / "source.tif"
                source.write_bytes(b"this is not a tiff")
                backend.write_metadata("invalid-fixture", {
                    "id": "invalid-fixture",
                    "filename": "invalid.tif",
                    "status": "queued",
                    "_source": str(source),
                })
                backend.build_tile_pyramid("invalid-fixture")
                metadata = backend.read_metadata("invalid-fixture")
                self.assertEqual(metadata["status"], "error")
                self.assertTrue(metadata["error"])
            finally:
                backend.DATA_ROOT = original_root


    def test_queue_positions_and_safe_deletion(self):
        original_root = backend.DATA_ROOT
        original_processors = backend.PROCESSORS
        with backend.JOB_LOCK:
            original_queue = list(backend.QUEUED_JOBS)
            original_active = set(backend.ACTIVE_JOBS)
            original_futures = dict(backend.JOB_FUTURES)
            backend.QUEUED_JOBS.clear()
            backend.ACTIVE_JOBS.clear()
            backend.JOB_FUTURES.clear()

        with tempfile.TemporaryDirectory() as temporary:
            backend.DATA_ROOT = Path(temporary)
            deferred = DeferredExecutor()
            backend.PROCESSORS = deferred
            try:
                for image_id, status in (
                    ("first-job", "processing"),
                    ("second-job", "queued"),
                ):
                    directory = backend.record_dir(image_id)
                    directory.mkdir()
                    source = directory / "source.jp2"
                    source.write_bytes(b"fixture")
                    backend.write_metadata(image_id, {
                        "id": image_id,
                        "filename": f"{image_id}.jp2",
                        "status": status,
                        "message": "Building deep-zoom pyramid",
                        "_source": str(source),
                    })
                    backend.queue_processing(image_id)

                first = backend.public_metadata(backend.read_metadata("first-job"))
                second = backend.public_metadata(backend.read_metadata("second-job"))
                self.assertEqual(first["status"], "queued")
                self.assertEqual(first["message"], "Queued for processing")
                self.assertEqual((first["queuePosition"], first["queueDepth"]), (1, 2))
                self.assertEqual((second["queuePosition"], second["queueDepth"]), (2, 2))

                first_future = deferred.submissions[0][2]
                self.assertEqual(backend.delete_image("first-job"), {"removed": "first-job"})
                self.assertTrue(first_future.cancelled())
                self.assertFalse(backend.record_dir("first-job").exists())

                second = backend.public_metadata(backend.read_metadata("second-job"))
                self.assertEqual((second["queuePosition"], second["queueDepth"]), (1, 1))

                def assert_active_delete_is_rejected(active_id):
                    active = backend.public_metadata(backend.read_metadata(active_id))
                    self.assertEqual(active["status"], "processing")
                    self.assertIsNone(active["queuePosition"])
                    self.assertEqual(active["queueDepth"], 0)
                    with self.assertRaises(backend.HTTPException) as caught:
                        backend.delete_image(active_id)
                    self.assertEqual(caught.exception.status_code, 409)
                    self.assertTrue(backend.record_dir(active_id).is_dir())

                function, args, _ = deferred.submissions[1]
                with mock.patch.object(
                    backend,
                    "build_tile_pyramid",
                    side_effect=assert_active_delete_is_rejected,
                ):
                    function(*args)
                self.assertNotIn("second-job", backend.ACTIVE_JOBS)
                self.assertNotIn("second-job", backend.JOB_FUTURES)
            finally:
                backend.DATA_ROOT = original_root
                backend.PROCESSORS = original_processors
                with backend.JOB_LOCK:
                    backend.QUEUED_JOBS.clear()
                    backend.QUEUED_JOBS.extend(original_queue)
                    backend.ACTIVE_JOBS.clear()
                    backend.ACTIVE_JOBS.update(original_active)
                    backend.JOB_FUTURES.clear()
                    backend.JOB_FUTURES.update(original_futures)

    def test_batch_delete_images(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            original_root = backend.DATA_ROOT
            backend.DATA_ROOT = Path(temp_dir)
            try:
                # Create two dummy image records
                for image_id in ("batch-1", "batch-2"):
                    directory = backend.record_dir(image_id)
                    directory.mkdir()
                    backend.write_metadata(image_id, {
                        "id": image_id,
                        "filename": f"{image_id}.jp2",
                        "status": "ready",
                    })

                res = backend.batch_delete_images({
                    "image_ids": ["batch-1", "batch-2", "demo-neural-section-v1", "non-existent"]
                })
                self.assertEqual(set(res["removed"]), {"batch-1", "batch-2"})
                self.assertIn("demo-neural-section-v1", res["skipped"])
                self.assertIn("non-existent", res["skipped"])
                self.assertEqual(res["total_removed"], 2)
                self.assertFalse(backend.record_dir("batch-1").exists())
                self.assertFalse(backend.record_dir("batch-2").exists())
            finally:
                backend.DATA_ROOT = original_root


    def test_brain_series_formats_and_lossless_exclusion(self):
        with tempfile.TemporaryDirectory() as mount_dir:
            mount_path = Path(mount_dir)
            brain_folder = mount_path / "MDTestBrain"
            brain_folder.mkdir()

            # Create mixed files
            # 1) Lossless (MUST be excluded)
            (brain_folder / "MDTest-N1-0001_1_0001_lossless.jp2").write_bytes(b"lossless1")
            (brain_folder / "MDTest-N2-0002_1_0002_lossless.jp2").write_bytes(b"lossless2")

            # 2) Lossy JP2 (Nissl + Fluoro sister)
            (brain_folder / "MDTest-N1-0001_1_0001_lossy.jp2").write_bytes(b"lossy_n1")
            (brain_folder / "MDTest-N2-0002_1_0002_lossy.jp2").write_bytes(b"lossy_n2")
            (brain_folder / "MDTest-F1-0001_1_0001_lossy.jp2").write_bytes(b"lossy_f1")

            # 3) TIFF
            (brain_folder / "MDTest-N1-0001_1_0001.tif").write_bytes(b"tif_n1")
            (brain_folder / "MDTest-N2-0002_1_0002.tif").write_bytes(b"tif_n2")

            # 4) PNG
            (brain_folder / "MDTest-N1-0001_1_0001.png").write_bytes(b"png_n1")
            (brain_folder / "MDTest-N2-0002_1_0002.png").write_bytes(b"png_n2")

            original_mounts = backend.MOUNT_ROOTS
            backend.MOUNT_ROOTS = {"test": mount_path}
            try:
                # 1. Default call (no format specified) -> discovers formats, excludes lossless
                res = backend.get_brain_series("test", "MDTestBrain")
                self.assertEqual(res["brainId"], "MDTestBrain")
                format_ids = [f["format"] for f in res["availableFormats"]]
                self.assertIn("lossy_jp2", format_ids)
                self.assertIn("tif", format_ids)
                self.assertIn("png", format_ids)
                self.assertNotIn("lossless", format_ids)

                # Lossless files must NEVER be in slices
                for s in res["slices"]:
                    self.assertNotIn("lossless", s["filename"].lower())

                # Default picks lossy_jp2 (3 files: N1, N2, F1)
                self.assertEqual(res["selectedFormat"], "lossy_jp2")
                self.assertEqual(res["sliceCount"], 3)

                # Cross-modality sister matching test:
                # N1 slice should have F1 as sisterModality for section 1 chamber 1
                n1_slice = next(s for s in res["slices"] if "N1" in s["filename"])
                self.assertEqual(n1_slice["modality"], "Nissl")
                self.assertEqual(len(n1_slice["sisterModalities"]), 1)
                self.assertEqual(n1_slice["sisterModalities"][0]["modality"], "Fluoro")
                self.assertIn("MDTest-F1", n1_slice["sisterModalities"][0]["filename"])

                # 2. Explicit TIFF filter
                tif_res = backend.get_brain_series("test", "MDTestBrain", format="tif")
                self.assertEqual(tif_res["selectedFormat"], "tif")
                self.assertEqual(tif_res["sliceCount"], 2)
                for s in tif_res["slices"]:
                    self.assertTrue(s["filename"].endswith(".tif"))

                # 3. Explicit PNG filter
                png_res = backend.get_brain_series("test", "MDTestBrain", format="png")
                self.assertEqual(png_res["selectedFormat"], "png")
                self.assertEqual(png_res["sliceCount"], 2)
                for s in png_res["slices"]:
                    self.assertTrue(s["filename"].endswith(".png"))

                # 4. Modality filter: Fluoro only
                fluoro_res = backend.get_brain_series("test", "MDTestBrain", format="lossy_jp2", modality="Fluoro")
                self.assertEqual(fluoro_res["sliceCount"], 1)
                self.assertIn("MDTest-F1", fluoro_res["slices"][0]["filename"])
            finally:
                backend.MOUNT_ROOTS = original_mounts


if __name__ == "__main__":
    unittest.main()
