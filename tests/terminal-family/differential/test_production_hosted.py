import copy
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from dependency_closure import ClosureError, FRONTEND_LOCK
from production_hosted import artifacts_from_build, graph_from_metadata
from run import engine_build_identity, production_host_for


class HostArtifacts(unittest.TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.target = self.root / "target"
        self.target.mkdir()
        self.manifest = self.root / "Cargo.toml"
        self.manifest.touch()
        self.dep_manifest = self.root / "dep.toml"
        self.dep_manifest.touch()
        self.engine = self.target / "nested" / "libjterm_engine.rlib"
        self.engine.parent.mkdir()
        self.engine.touch()
        self.dep = self.target / "deeper" / "libdep.rlib"
        self.dep.parent.mkdir()
        self.dep.touch()
        self.graph = {
            "engine": {"features": [], "package": {"manifest_path": str(self.manifest)}},
            "dep": {"features": ["simd"], "package": {"manifest_path": str(self.dep_manifest)}},
        }
        self.records = [
            {"reason": "compiler-artifact", "package_id": "engine", "features": [],
             "manifest_path": str(self.manifest), "target": {"name": "jterm_engine"},
             "filenames": [str(self.engine)]},
            {"reason": "compiler-artifact", "package_id": "dep", "features": ["simd"],
             "manifest_path": str(self.dep_manifest), "target": {"name": "dep"},
             "filenames": [str(self.dep)]},
            {"reason": "build-finished", "success": True},
        ]

    def test_actual_artifact_directories_not_hardcoded(self):
        rlib, directories, receipt = artifacts_from_build(
            self.records, "engine", self.graph, self.target)
        self.assertEqual(rlib, self.engine)
        self.assertEqual(set(directories), {self.engine.parent, self.dep.parent})
        self.assertEqual(receipt[0]["features"], ["simd"])

    def test_incomplete_or_wrong_artifacts_fail_closed(self):
        for change in ("missing", "feature", "source", "duplicate", "outside", "failed"):
            with self.subTest(change=change):
                records = copy.deepcopy(self.records)
                if change == "missing":
                    records.pop(1)
                elif change == "feature":
                    records[1]["features"] = []
                elif change == "source":
                    records[1]["manifest_path"] = str(self.manifest)
                elif change == "duplicate":
                    records.insert(0, copy.deepcopy(records[0]))
                elif change == "outside":
                    records[1]["filenames"] = [str(self.dep_manifest)]
                elif change == "failed":
                    records[-1]["success"] = False
                with self.assertRaises(ClosureError):
                    artifacts_from_build(records, "engine", self.graph, self.target)


class HostMetadata(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.engine = self.root / "checkout" / "jterm_engine"
        self.snapshot = self.root / "snapshot" / "jterm_engine"
        for path in (self.engine, self.snapshot):
            (path / "src").mkdir(parents=True)
            (path / "Cargo.toml").write_text("[package]\nname = 'jterm_engine'\n")
            (path / "src/lib.rs").write_text("pub fn marker() {}\n")
        self.rev = "a" * 40
        self.git_source = "git+https://github.com/beamiter/jterm_core.git?rev=" + self.rev + "#" + self.rev
        registry = "registry+https://github.com/rust-lang/crates.io-index"
        root = {"name": "jterm_engine", "version": "0.1.0", "dependencies": ["dep"]}
        dep = {"name": "dep", "version": "1.0.0", "source": registry, "checksum": "f" * 64}
        self.closure = {"source_engine": {**root, "source": self.git_source},
                        "packages": [root, dep], "lock_source": FRONTEND_LOCK, "sha256": "b" * 64}
        self.metadata = {
            "packages": [
                {"id": "engine", "name": "jterm_engine", "version": "0.1.0",
                 "source": self.git_source, "manifest_path": str(self.engine / "Cargo.toml")},
                {"id": "dep", "name": "dep", "version": "1.0.0",
                 "source": registry, "manifest_path": str(self.root / "dep.toml")},
            ],
            "resolve": {"nodes": [
                {"id": "engine", "features": [], "dependencies": ["dep"]},
                {"id": "dep", "features": ["simd"], "dependencies": []},
            ]},
        }

    def verify(self, metadata):
        with patch("production_hosted.git", side_effect=[self.rev, ""]):
            return graph_from_metadata(metadata, self.closure, self.rev, self.snapshot)

    def test_metadata_preserves_the_resolved_features(self):
        engine, graph = self.verify(self.metadata)
        self.assertEqual(engine, "engine")
        self.assertEqual(graph["dep"]["features"], ["simd"])

    def test_lock_sources_edges_and_version_fail_closed(self):
        for change in ("source", "version", "edge", "duplicate"):
            with self.subTest(change=change):
                m = copy.deepcopy(self.metadata)
                if change == "source":
                    m["packages"][0]["source"] += "x"
                elif change == "version":
                    m["packages"][1]["version"] = "1.0.1"
                elif change == "edge":
                    m["resolve"]["nodes"][0]["dependencies"] = []
                elif change == "duplicate":
                    m["packages"].append(copy.deepcopy(m["packages"][0]))
                with self.assertRaises(ClosureError):
                    self.verify(m)

    def test_dirty_or_different_snapshot_rejected(self):
        with patch("production_hosted.git", side_effect=[self.rev, " M src/lib.rs"]):
            with self.assertRaises(ClosureError):
                graph_from_metadata(self.metadata, self.closure, self.rev, self.snapshot)
        (self.engine / "src/lib.rs").write_text("pub fn changed() {}\n")
        with self.assertRaises(ClosureError):
            self.verify(self.metadata)

    def test_production_identity_keeps_host_runs_distinct(self):
        from types import SimpleNamespace
        args = SimpleNamespace(family=self.root)
        metadata = {"commit": self.rev}
        anvil = production_host_for(args, "anvil", metadata, "production")
        forge = production_host_for(args, "forge", metadata, "production")
        self.assertNotEqual(engine_build_identity(self.rev, self.closure, anvil),
                            engine_build_identity(self.rev, self.closure, forge))
        self.assertIsNone(production_host_for(args, "anvil", metadata, "candidate"))
        self.assertIsNone(production_host_for(args, "aether", metadata, "production"))


if __name__ == "__main__":
    unittest.main()
