#!/usr/bin/env python3
"""Unit tests for physical dual-machine acceptance helpers."""

from __future__ import annotations

import importlib.util
import json
import os
import stat
import tempfile
import unittest
import zipfile
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
HARNESS_PATH = Path(__file__).resolve().parent / "physical-acceptance.py"
WORKFLOW_PATH = ROOT / ".github/workflows/physical.yml"


def load_harness():
    spec = importlib.util.spec_from_file_location("physical_acceptance", HARNESS_PATH)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


harness = load_harness()


def write_unix_zip(archive: Path, entries: dict[str, tuple[bytes, int]]) -> None:
    """Write a ZIP with Unix create_system and external_attr mode bits."""
    with zipfile.ZipFile(archive, "w") as zf:
        for name, (payload, mode) in entries.items():
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | mode) << 16
            zf.writestr(info, payload)


class ResolveInstallRootTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="lanlink-physical-resolve-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_resolves_macos_platform_directory_prefix(self):
        platform_dir = self.root / "macos-aarch64-apple-darwin"
        app = platform_dir / "LANLink.app" / "Contents" / "MacOS"
        app.mkdir(parents=True)
        (app / "lanlink-agent").write_bytes(b"#!/bin/sh\n")
        self.assertEqual(harness.resolve_install_root(self.root), platform_dir)

    def test_resolves_direct_macos_app_layout(self):
        app = self.root / "LANLink.app" / "Contents" / "MacOS"
        app.mkdir(parents=True)
        (app / "lanlink-agent").write_bytes(b"#!/bin/sh\n")
        self.assertEqual(harness.resolve_install_root(self.root), self.root)

    def test_resolves_windows_root_layout(self):
        (self.root / "lanlink-agent.exe").write_bytes(b"MZ")
        self.assertEqual(harness.resolve_install_root(self.root), self.root)

    def test_rejects_missing_install_root(self):
        with self.assertRaises(harness.TestFailed):
            harness.resolve_install_root(self.root)


class ExtractPermissionsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="lanlink-physical-extract-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_preserves_unix_executable_bits(self):
        archive = self.root / "payload.zip"
        extract_dir = self.root / "out"
        agent_name = "macos-aarch64-apple-darwin/LANLink.app/Contents/MacOS/lanlink-agent"
        write_unix_zip(
            archive,
            {
                agent_name: (b"#!/bin/sh\necho ok\n", 0o755),
                "macos-aarch64-apple-darwin/LANLink.app/Contents/Resources/web/index.html": (
                    b"<html></html>",
                    0o644,
                ),
            },
        )

        harness.extract_archive(archive, extract_dir)
        install_root = harness.resolve_install_root(extract_dir)
        agent = install_root / "LANLink.app" / "Contents" / "MacOS" / "lanlink-agent"
        self.assertTrue(agent.is_file())
        mode = agent.stat().st_mode
        self.assertTrue(mode & stat.S_IXUSR, f"expected executable bit, got {oct(mode)}")
        self.assertTrue(mode & stat.S_IXGRP, f"expected group executable bit, got {oct(mode)}")
        self.assertTrue(mode & stat.S_IXOTH, f"expected other executable bit, got {oct(mode)}")

    def test_ensure_macos_executables_restores_missing_bits(self):
        app_bin = self.root / "LANLink.app" / "Contents" / "MacOS"
        app_bin.mkdir(parents=True)
        agent = app_bin / "lanlink-agent"
        agent.write_bytes(b"#!/bin/sh\n")
        agent.chmod(0o644)
        harness.ensure_macos_executables(self.root)
        mode = agent.stat().st_mode
        self.assertTrue(mode & stat.S_IXUSR)
        self.assertEqual(mode & 0o777, 0o755)


class CoordinationIsolationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="lanlink-physical-coord-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_coordination_dir_is_run_specific(self):
        first = harness.coordination_dir(self.root, "111-1")
        second = harness.coordination_dir(self.root, "222-1")
        self.assertEqual(first, self.root / "111-1")
        self.assertEqual(second, self.root / "222-1")
        self.assertNotEqual(first, second)
        self.assertTrue(first.is_dir())
        self.assertTrue(second.is_dir())

    def test_read_ignores_stale_run_records(self):
        shared = harness.coordination_dir(self.root, "current-1")
        stale_path = shared / "mac.json"
        stale_path.write_text(
            json.dumps(
                {
                    "role": "mac",
                    "device_id": "stale",
                    "address": "10.0.0.1:1",
                    "run_id": "previous-9",
                }
            ),
            encoding="utf-8",
        )
        self.assertIsNone(harness.read_coordination_json(stale_path, "current-1"))

        harness.write_coordination_json(
            stale_path,
            {"role": "mac", "device_id": "fresh", "address": "10.0.0.2:2"},
            "current-1",
        )
        payload = harness.read_coordination_json(stale_path, "current-1")
        self.assertEqual(payload["device_id"], "fresh")
        self.assertEqual(payload["run_id"], "current-1")

    def test_rejects_unsafe_run_id(self):
        with self.assertRaises(harness.TestFailed):
            harness.coordination_dir(self.root, "../escape")
        with self.assertRaises(harness.TestFailed):
            harness.coordination_dir(self.root, "a/b")


class WorkflowYamlTests(unittest.TestCase):
    def test_physical_workflow_parses_and_exposes_rendezvous_inputs(self):
        document = yaml.safe_load(WORKFLOW_PATH.read_text(encoding="utf-8"))
        self.assertEqual(document["name"], "Physical dual-machine acceptance")
        # PyYAML 1.1 treats bare key `on` as boolean True.
        triggers = document.get("on", document.get(True))
        self.assertIsInstance(triggers, dict)
        inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertEqual(inputs["macos_rendezvous_dir"]["default"], "/tmp/lanlink-physical-ci")
        self.assertEqual(inputs["windows_rendezvous_dir"]["default"], "Z:/")
        self.assertEqual(inputs["timeout_seconds"]["default"], "180")

        job = document["jobs"]["physical-acceptance"]
        labels = {row["os"] for row in job["strategy"]["matrix"]["include"]}
        self.assertEqual(labels, {"lanlink-macos", "lanlink-windows"})

        harness_step = next(
            step for step in job["steps"] if step.get("name") == "Run physical acceptance harness"
        )
        script = harness_step["run"]
        self.assertIn("--run-id", script)
        self.assertIn("github.run_id", script)
        self.assertIn("github.run_attempt", script)
        self.assertIn("LANLINK_PHYSICAL_RENDEZVOUS_DIR", script)
        self.assertIn("INPUT_WINDOWS_RENDEZVOUS_DIR", script)
        self.assertIn("INPUT_MACOS_RENDEZVOUS_DIR", script)
        self.assertNotIn("--rendezvous-dir /tmp/lanlink-physical-ci", script)


if __name__ == "__main__":
    if os.name == "nt":
        # Permission-bit assertions target the Unix extraction path used on macOS runners.
        unittest.main(verbosity=2, defaultTest="ResolveInstallRootTests")
    else:
        unittest.main(verbosity=2)
