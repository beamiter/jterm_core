import json
import runpy
import unittest
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory

panel = runpy.run_path(str(Path(__file__).with_name("gtk-gpu-panel.py")))
GL = "Vendor: NVIDIA Corporation\nGLSL version: 4.60 NVIDIA"
EGL = """EGL API version 1.5 found
 - Vendor: NVIDIA
 - Device: /dev/dri/renderD129, 226 129
Using OpenGL backend EGL
OpenGL ES version: 3.2 (core)
* GLSL version: OpenGL ES GLSL ES 3.20"""
VK = (
    "Vulkan Device 0:\n    llvmpipe (CPU)\n    Vendor ID: 0x10005u\n"
    "Vulkan Device 3:\n    NVIDIA Example (Discrete GPU)\n    Vendor ID: 0x10DEu\n"
)
SELECTED = "Using Vulkan device 3, queue 2"


def seal(row):
    row["sha256"] = panel["digest"]({k: v for k, v in row.items() if k != "sha256"})


def fixture(backend="gl", pixel=0):
    name = {
        "gl": "GskGLRenderer",
        "ngl": "GskNglRenderer",
        "vulkan": "GskVulkanRenderer",
    }[backend]
    stdout = f"test example ... gpu-renderer {name}\ngpu-rebuild false\n" + "\n".join(
        f"gpu-sample {case} {i} 1 2 3 {i} {pixel + i:016x}"
        for case in panel["CASES"]
        for i in range(20)
    )
    if backend == "vulkan":
        # GDK enumerates devices on stdout and writes its choice to stderr.
        row = panel["parse"](VK + stdout, SELECTED, backend)
    else:
        row = panel["parse"](stdout, GL, backend)
    rebuilt = deepcopy(row)
    rebuilt["rebuild"] = True
    seal(rebuilt)
    return {
        "backend": backend,
        "trials": 2,
        "binaries": {"baseline": "a" * 64, "candidate": "b" * 64},
        "rebuilt_candidate": rebuilt,
        "pairs": [
            {"order": order, "baseline": deepcopy(row), "candidate": deepcopy(row)}
            for order in (["baseline", "candidate"], ["candidate", "baseline"])
        ],
    }


class PanelTests(unittest.TestCase):
    def test_legacy_gl_evidence_rejects_conflicts_before_recording(self):
        for backend in ("gl", "ngl"):
            # Multiple contexts may report the same vendor and GLSL string.
            repeated = GL + "\n - Vendor: NVIDIA Corporation\n* GLSL version: 4.60 NVIDIA"
            self.assertEqual(panel["device_evidence"](repeated, backend), GL.splitlines())
            for other in (
                "Renderer: llvmpipe (LLVM 17.0.0, 256 bits)",
                "Renderer: Software Rasterizer",
                " - Vendor: Mesa Project",
                "* GLSL version: 3.30",
                "* GLSL version: 4.50 NVIDIA",
            ):
                for log in (GL + "\n" + other, other + "\n" + GL):
                    with self.subTest(backend=backend, log=log), self.assertRaises(ValueError):
                        panel["device_evidence"](log, backend)

    def test_ngl_requires_its_own_renderer_and_desktop_gl_context(self):
        data = fixture("ngl")
        panel["verify"](data)
        with self.assertRaisesRegex(ValueError, "desktop GL"):
            panel["device_evidence"](EGL, "ngl")
        for renderer in ("GskGLRenderer", "GskVulkanRenderer", "GskCairoRenderer"):
            row = data["pairs"][0]["candidate"]
            row["renderer"] = renderer
            seal(row)
            with self.subTest(renderer=renderer), self.assertRaisesRegex(ValueError, "renderer"):
                panel["verify"](data)

    def test_gtk_414_wayland_egl_evidence_survives_offline_verification(self):
        desktop = EGL.replace(" ES version: 3.2", " version: 4.6").replace(
            "OpenGL ES GLSL ES 3.20", "4.60 NVIDIA"
        )
        for log in (EGL, desktop):
            # GDK may initialize more than one context on the same display.
            record = panel["device_evidence"](log + "\n" + log, "gl")
            self.assertEqual(len(record), 6)
            self.assertEqual(panel["device_evidence"]("\n".join(record), "gl"), record)

    def test_incomplete_or_conflicting_egl_evidence_is_rejected(self):
        lines = EGL.splitlines()
        for log in [
            *("\n".join(lines[:i] + lines[i + 1 :]) for i in range(len(lines))),
            EGL.replace("NVIDIA", "Mesa Project"),
            EGL.replace("226 129", "226 128"),
            EGL.replace("renderD129", "card0"),
            EGL.replace("GLSL ES 3.20", "GLSL ES 3.00"),
            EGL + "\n - Device: /dev/dri/renderD128, 226 128",
            EGL + "\n - Vendor: Mesa Project",
            EGL + "\n* GLSL version: 3.30",
            EGL + "\nRenderer: llvmpipe (LLVM 17.0.0, 256 bits)",
        ]:
            with self.subTest(log=log), self.assertRaises(ValueError):
                panel["device_evidence"](log, "gl")

    def test_complete_pairs_and_phase_summary(self):
        for backend in ("gl", "ngl", "vulkan"):
            result = panel["verify"](fixture(backend))
            self.assertEqual(
                result["status"]["candidate"]["total"], {"p50_ns": 15.5, "p95_ns": 24}
            )

    def test_validation_after_recomputing_record_digest(self):
        for change in (
            "pixel",
            "missing",
            "order",
            "time",
            "rebuild",
            "mode",
            "digest",
        ):
            data = fixture()
            pair = data["pairs"][1]
            row = pair["candidate"]
            if change == "pixel":
                row["samples"][2]["pixels"] = "f" * 16
            if change == "missing":
                row["samples"].pop()
            if change == "order":
                pair["order"].reverse()
            if change == "time":
                row["samples"][0]["ns"][1] = -1
            if change == "rebuild":
                row = data["rebuilt_candidate"]
                row["samples"][0]["pixels"] = "f" * 16
            if change == "mode":
                row["rebuild"] = True
            if change == "digest":
                row["samples"][0]["ns"][0] += 1
            else:
                seal(row)
            with self.subTest(change=change), self.assertRaises(ValueError):
                panel["verify"](data)

    def test_renderer_and_device_cannot_fall_back(self):
        for renderer, stderr in [
            ("GskCairoRenderer", GL),
            ("GskGLRenderer", "llvmpipe"),
        ]:
            with self.assertRaises(ValueError):
                panel["parse"](
                    f"gpu-renderer {renderer}\ngpu-rebuild false", stderr, "gl"
                )
        for selected in (
            "Using Vulkan device 0, queue 1",
            "Using Vulkan device 1, queue 0",
        ):
            with self.assertRaises(ValueError):
                panel["device_evidence"](VK + selected, "vulkan")

    def test_offline_checks_match_across_backends(self):
        with TemporaryDirectory() as directory:
            paths = [Path(directory) / name for name in ("gl", "vulkan")]

            def write(path, offset=0, corrupt=False):
                report = fixture(path.name, pixel=offset)
                report["summary"] = {} if corrupt else panel["verify"](report)
                path.write_text(json.dumps(report))

            for path in paths:
                write(path)
            self.assertEqual(set(panel["verify_files"](paths)), {"gl", "vulkan"})
            write(paths[1], offset=1)
            with self.assertRaisesRegex(
                ValueError, "different pixels in 120/120 .*status sample 0"
            ):
                panel["verify_files"](paths)
            report = fixture("vulkan")
            report["binaries"]["candidate"] = "d" * 64
            report["summary"] = panel["verify"](report)
            paths[1].write_text(json.dumps(report))
            with self.assertRaisesRegex(ValueError, "different binaries"):
                panel["verify_files"](paths)
            write(paths[1], corrupt=True)
            with self.assertRaisesRegex(ValueError, "summary"):
                panel["verify_files"](paths)


class PtyTests(unittest.TestCase):
    def fixture(self):
        stdout = "gpu-renderer GskGLRenderer\ngpu-rebuild false\n" + "\n".join(
            f"gpu-pty {case} {index} {index} 1 2 3 4 {index:016x}"
            for case in panel["PTY_CASES"]
            for index in range(24)
        )
        row = panel["parse"](stdout, GL, "gl", "pty")
        report = fixture()
        report["mode"] = "pty"
        report["trials"] = 6
        report["pairs"] = [
            {
                "order": list(panel["BUILDS"][::-1] if index % 2 else panel["BUILDS"]),
                "baseline": deepcopy(row),
                "candidate": deepcopy(row),
            }
            for index in range(6)
        ]
        report["rebuilt_candidate"] = deepcopy(row)
        report["rebuilt_candidate"]["rebuild"] = True
        seal(report["rebuilt_candidate"])
        return report, stdout

    def test_pty_stages_and_nearest_rank(self):
        report, _ = self.fixture()
        summary = panel["verify"](report)
        self.assertEqual(
            summary["echo"]["candidate"]["total"], {"p50_ns": 21.5, "p95_ns": 32}
        )
        self.assertEqual(summary["echo"]["candidate"]["input_to_frame"]["p95_ns"], 22)
        self.assertEqual(set(summary), {"echo", "recolor", "column"})

    def test_modes_and_incomplete_pty_fail(self):
        report, stdout = self.fixture()
        with self.assertRaisesRegex(ValueError, "Mixed"):
            panel["parse"](stdout, GL, "gl")
        with self.assertRaisesRegex(ValueError, "Mixed"):
            panel["parse"](
                stdout + "\ngpu-sample status 0 1 2 3 4 0000000000000000",
                GL,
                "gl",
                "pty",
            )
        for issue in ("mode", "pairs", "missing", "rebuild"):
            data = deepcopy(report)
            if issue == "mode":
                data["pairs"][0]["candidate"].pop("mode")
                seal(data["pairs"][0]["candidate"])
            if issue == "pairs":
                data["trials"] = 1
                data["pairs"] = data["pairs"][:1]
            if issue == "missing":
                data["pairs"][0]["candidate"]["samples"].pop()
                seal(data["pairs"][0]["candidate"])
            if issue == "rebuild":
                data["rebuilt_candidate"]["samples"][0]["pixels"] = "f" * 16
                seal(data["rebuilt_candidate"])
            with self.subTest(issue=issue), self.assertRaises(ValueError):
                panel["verify"](data)


class InteractiveTests(unittest.TestCase):
    def fixture(self):
        report, _ = PtyTests().fixture()
        stdout = "gpu-renderer GskGLRenderer\ngpu-rebuild false\n" + "\n".join(
            f"gpu-interactive {case} {index} 10 2 3 4 5 {index % 2} {index % 2} {index:016x}"
            for case in panel["INTERACTIVE_CASES"]
            for index in range(24)
        )
        row = panel["parse"](stdout, GL, "gl", "interactive")
        report["mode"] = "interactive"
        for pair in report["pairs"]:
            for build in panel["BUILDS"]:
                pair[build] = deepcopy(row)
        report["rebuilt_candidate"] = deepcopy(row)
        report["rebuilt_candidate"]["rebuild"] = True
        seal(report["rebuilt_candidate"])
        return report, stdout

    def test_interactive_summary_busy_and_pair_ratios(self):
        report, _ = self.fixture()
        summary = panel["verify"](report)
        self.assertEqual(set(summary), set(panel["INTERACTIVE_CASES"]))
        paired = panel["paired_summary"](report)
        self.assertEqual(
            paired["echo"]["pairs"][0]["busy_samples"],
            {"baseline": 12, "candidate": 12},
        )
        self.assertEqual(paired["echo"]["pairs"][0]["total_ratio"], 1)
        self.assertEqual(paired["echo"]["improved_pairs"]["prepare"], 0)
        report["pairs"][0]["candidate"]["samples"][0]["busy_wait_ns"] = 11
        seal(report["pairs"][0]["candidate"])
        with self.assertRaisesRegex(ValueError, "busy"):
            panel["verify"](report)

    def test_rotated_prompts_use_actual_order_and_match_by_case(self):
        report, _ = self.fixture()
        report["mode"] = "prompt"
        cases = panel["PROMPT_CASES"]

        def probe(rotation, rebuild=False):
            order = cases[rotation:] + cases[:rotation]
            stdout = (
                "gpu-renderer GskGLRenderer\n"
                f"gpu-rebuild {str(rebuild).lower()}\n"
                + "\n".join(
                    f"gpu-prompt {case} {i} 10 2 3 4 5 0 0 {100 * cases.index(case) + i:016x}"
                    for case in order
                    for i in range(24)
                )
            )
            return panel["parse"](stdout, GL, "gl", "prompt")

        for trial, pair in enumerate(report["pairs"]):
            pair["rotation"] = trial // 2
            for build in panel["BUILDS"]:
                pair[build] = probe(pair["rotation"])
        report["rebuilt_candidate"] = probe(0, True)
        self.assertEqual(set(panel["paired_summary"](report)), set(cases))
        pair = report["pairs"][2]
        pair["candidate"] = probe(0)
        with self.assertRaisesRegex(ValueError, "execution order"):
            panel["verify"](report)
        pair["candidate"] = probe(1)
        pair["rotation"] = -1
        with self.assertRaisesRegex(ValueError, "rotation"):
            panel["verify"](report)
        pair["rotation"] = 1
        changed = pair["candidate"]
        changed["samples"][0]["pixels"] = "f" * 16
        seal(changed)
        with self.assertRaisesRegex(ValueError, "Pixel mismatch"):
            panel["verify"](report)

    def test_interactive_bad_metadata_and_mixed_modes(self):
        report, stdout = self.fixture()
        with self.assertRaisesRegex(ValueError, "Mixed"):
            panel["parse"](stdout, GL, "gl", "pty")
        for key, value in [
            ("busy_count", -1),
            ("busy_count", True),
            ("busy_wait_ns", -1),
            ("busy_wait_ns", 1),
        ]:
            data = deepcopy(report)
            row = data["pairs"][0]["candidate"]
            row["samples"][0][key] = value
            seal(row)
            with (
                self.subTest(key=key, value=value),
                self.assertRaisesRegex(ValueError, "busy"),
            ):
                panel["verify"](data)


class FixedAndUnicodeTests(unittest.TestCase):
    def fixed(self):
        lines = ["gpu-renderer GskGLRenderer", "gpu-texture GdkGLTexture"]
        for cycle in range(12, 60):
            for position in range(3):
                arm = panel["FIXED_ARMS"][
                    (cycle // 2 + (position if cycle % 2 == 0 else 2 - position)) % 3
                ]
                lines.append(f"gpu-fixed {arm} {cycle - 12} 1 2 3")
        row = panel["parse_fixed"]("\n".join(lines), GL, "gl")
        return {
            "mode": "fixed",
            "backend": "gl",
            "binary": "a" * 64,
            "trials": 1,
            "parameters": {
                "width": 900,
                "height": 720,
                "strip_height": 64,
                "warmup": 12,
                "samples": 48,
            },
            "runs": [row],
        }

    def test_fixed_order_duration_and_parameters(self):
        report = self.fixed()
        self.assertEqual(panel["verify_fixed"](report)["full"]["total"]["p50_ns"], 3)
        for issue in ("order", "duration", "parameters", "digest", "texture"):
            data = deepcopy(report)
            row = data["runs"][0]
            if issue == "order":
                row["samples"][:2] = row["samples"][:2][::-1]
            if issue == "duration":
                row["samples"][0]["ns"][1] = 0
            if issue == "parameters":
                data["parameters"]["width"] += 1
            if issue == "digest":
                row["samples"].pop()
            if issue == "texture":
                row["texture"] = "GdkMemoryTexture"
            if issue != "digest":
                seal(row)
            with self.subTest(issue=issue), self.assertRaises(ValueError):
                panel["verify_fixed"](data)

    def test_unicode_is_distinct_and_busy_aware(self):
        report, stdout = InteractiveTests().fixture()
        for old, new in zip(panel["INTERACTIVE_CASES"], panel["UNICODE_CASES"]):
            stdout = stdout.replace(f"gpu-interactive {old} ", f"gpu-unicode {new} ")
        row = panel["parse"](stdout, GL, "gl", "unicode")
        report["mode"] = "unicode"
        for pair in report["pairs"]:
            for build in panel["BUILDS"]:
                pair[build] = deepcopy(row)
        report["rebuilt_candidate"] = deepcopy(row)
        report["rebuilt_candidate"]["rebuild"] = True
        seal(report["rebuilt_candidate"])
        self.assertEqual(
            set(panel["paired_summary"](report)), set(panel["UNICODE_CASES"])
        )
        with self.assertRaises(ValueError):
            panel["parse"](stdout, GL, "gl", "prompt")


if __name__ == "__main__":
    unittest.main()
