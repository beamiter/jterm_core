#!/usr/bin/env python3
"""Compare NVIDIA GSK offscreen rendering with paired timings and pixel checks."""

import argparse
import hashlib
import json
import os
import re
import subprocess
from math import ceil
from pathlib import Path
from statistics import median

CASES = ("status", "bands", "stripes", "distinct", "highlight", "unicode")
BUILDS = ("baseline", "candidate")
STAGES = ("prepare", "snapshot", "render", "readback", "total")
RENDERERS = {"gl": "GskGLRenderer", "ngl": "GskNglRenderer", "vulkan": "GskVulkanRenderer"}
GDK_DIAGNOSTICS = {
    "gl": "opengl",
    # GTK 4.14 has a separate unified renderer. On this path require a
    # desktop GL context to compare glyph placement and colors with Vulkan.
    "ngl": "opengl,gl-prefer-gl,gl-disable-gles",
    "vulkan": "vulkan",
}


PTY_CASES = ("echo", "recolor", "column")
INTERACTIVE_CASES = ("echo", "append", "erase", "overwrite")
PROMPT_CASES = ("color_append", "color_erase", "color_overwrite", "wide_append")
UNICODE_CASES = ("han_append", "han_erase", "combining_append", "color_input")
EDIT_MODES = ("interactive", "prompt", "unicode")
PTY_STAGES = ("input_to_frame", *STAGES)


def configuration(mode):
    if mode == "unicode":
        return UNICODE_CASES, 24, PTY_STAGES
    if mode == "prompt":
        return PROMPT_CASES, 24, PTY_STAGES
    if mode == "interactive":
        return INTERACTIVE_CASES, 24, PTY_STAGES
    if mode == "pty":
        return PTY_CASES, 24, PTY_STAGES
    if mode == "scene":
        return CASES, 20, STAGES
    raise ValueError("Unknown measurement mode")


def digest(value):
    return hashlib.sha256(
        json.dumps(value, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest()


def egl_evidence(diagnostics):
    # GTK 4.14 on Wayland reports NVIDIA on the EGL display. Its GLES
    # shading language string does not include the vendor. Keep the whole
    # display/context tuple so that offline verification can replay it.
    lines = {line.strip().lstrip("*- ") for line in diagnostics.splitlines()}

    def unique(prefix):
        matching = [line for line in lines if line.startswith(prefix)]
        if len(matching) != 1:
            raise ValueError(f"Missing or ambiguous EGL evidence for {prefix}")
        return matching[0]

    api = unique("EGL API version")
    vendor = unique("Vendor:")
    device = unique("Device:")
    backend = unique("Using OpenGL backend")
    context = unique(("OpenGL ES version:", "OpenGL version:"))
    glsl = unique("GLSL version:")
    render_node = re.fullmatch(r"Device: /dev/dri/renderD(\d+), 226 \1", device)
    if (
        api != "EGL API version 1.5 found"
        or vendor != "Vendor: NVIDIA"
        or not render_node
        or int(render_node[1]) < 128
        or backend != "Using OpenGL backend EGL"
    ):
        raise ValueError("NVIDIA EGL hardware evidence missing")
    es = re.fullmatch(r"OpenGL ES version: (3\.[012]) \(core\)", context)
    desktop = re.fullmatch(r"OpenGL version: (4\.\d) \(core\)", context)
    if es and glsl != f"GLSL version: OpenGL ES GLSL ES {es[1]}0":
        raise ValueError("Inconsistent GLES versions")
    if not es and (not desktop or glsl != f"GLSL version: {desktop[1]}0 NVIDIA"):
        raise ValueError("NVIDIA GL context evidence missing")
    return [api, vendor, device, backend, context, glsl]


def device_evidence(diagnostics, backend):
    if backend in ("gl", "ngl"):
        if backend == "ngl" and "OpenGL ES" in diagnostics:
            raise ValueError("The ngl comparison requires desktop GL")
        # Reject conflicting contexts before reducing older GLX diagnostics
        # to their two-line offline record. Identical repeats are harmless.
        if re.search(r"llvmpipe|lavapipe|softpipe|software rasterizer", diagnostics, re.I):
            raise ValueError("Software GL renderer detected")
        vendors = {v.strip() for v in re.findall(r"\bVendor:([^\n]*)", diagnostics)}
        versions = {v.strip() for v in re.findall(r"\bGLSL version:([^\n]*)", diagnostics)}
        if vendors - {"NVIDIA Corporation", "NVIDIA"} or len(versions) > 1:
            raise ValueError("Conflicting GL vendor or GLSL evidence")
        if "NVIDIA Corporation" in vendors and versions:
            version = versions.pop()
            if "NVIDIA" in version:
                return ["Vendor: NVIDIA Corporation", "GLSL version: " + version]
        return egl_evidence(diagnostics)
    selected = re.findall(r"Using Vulkan device (\d+), queue (\d+)", diagnostics)
    if not selected or len(set(selected)) != 1:
        raise ValueError("Vulkan selected device is ambiguous")
    index, queue = selected[0]
    blocks = list(
        re.finditer(
            r"^Vulkan Device (\d+):\s*\n([^\n]+)\n\s*Vendor ID: (0x[0-9a-fA-F]+)u?",
            diagnostics,
            re.MULTILINE,
        )
    )
    chosen = [block for block in blocks if block[1] == index]
    if len(chosen) != 1:
        raise ValueError("Selected Vulkan device description missing")
    block = chosen[0]
    name = block[2].strip()
    if (
        int(block[3], 16) != 0x10DE
        or "NVIDIA" not in name
        or any(s in name.lower() for s in ("cpu", "llvmpipe", "lavapipe", "software"))
    ):
        raise ValueError("Selected Vulkan device is not NVIDIA hardware")
    return [
        f"Vulkan Device {index}:",
        "    " + name,
        "    Vendor ID: " + block[3],
        f"Using Vulkan device {index}, queue {queue}",
    ]


def parse(stdout, stderr, backend, mode="scene"):
    renderer = RENDERERS[backend]
    if re.findall(r"gpu-renderer (\w+)", stdout) != [renderer]:
        raise ValueError("Missing or incorrect renderer")
    modes = re.findall(r"gpu-rebuild (true|false)", stdout)
    if len(modes) != 1:
        raise ValueError("Missing rebuild mode")
    _, _, stages = configuration(mode)
    prefixes = {
        "scene": "gpu-sample",
        "pty": "gpu-pty",
        "interactive": "gpu-interactive",
        "prompt": "gpu-prompt",
        "unicode": "gpu-unicode",
    }
    prefix = prefixes[mode]
    if any(
        re.search(rf"{other} \w+ \d+ ", stdout)
        for other in prefixes.values()
        if other != prefix
    ):
        raise ValueError("Mixed measurement modes")
    durations = len(stages) - 1
    fields = durations + (2 if mode in EDIT_MODES else 0)
    pattern = rf"{prefix} (\w+) (\d+)" + r" (\d+)" * fields + r" ([0-9a-fA-F]{16})$"
    samples = []
    for match in re.finditer(pattern, stdout, re.MULTILINE):
        case, index, *values, pixels = match.groups()
        busy = {}
        if mode in EDIT_MODES:
            busy = dict(zip(("busy_count", "busy_wait_ns"), map(int, values[-2:])))
            values = values[:-2]
        samples.append(
            {
                **busy,
                "case": case,
                "index": int(index),
                "ns": list(map(int, values)),
                "pixels": pixels.lower(),
            }
        )
    # GTK lists Vulkan devices on stdout and reports its choice on stderr.
    record = {
        "renderer": renderer,
        "rebuild": modes[0] == "true",
        "evidence": device_evidence(stdout + "\n" + stderr, backend),
        "samples": samples,
    }
    if mode != "scene":
        record["mode"] = mode
    record["sha256"] = digest(record)
    return record


def validate_record(record, backend, rebuild, pixels, mode="scene"):
    cases, count, stages = configuration(mode)
    if record.get("mode", "scene") != mode:
        raise ValueError("Mixed measurement modes")
    raw = {key: value for key, value in record.items() if key != "sha256"}
    if record.get("sha256") != digest(raw):
        raise ValueError("Raw record digest mismatch")
    expected_renderer = RENDERERS[backend]
    if record["renderer"] != expected_renderer or record["rebuild"] is not rebuild:
        raise ValueError("Incorrect renderer or rebuild mode")
    if device_evidence("\n".join(record["evidence"]), backend) != record["evidence"]:
        raise ValueError("Incorrect device evidence")
    rows = record["samples"]
    expected = {(case, index) for case in cases for index in range(count)}
    if (
        len(rows) != len(expected)
        or {(r["case"], r["index"]) for r in rows} != expected
    ):
        raise ValueError("Missing or duplicate samples")
    for row in rows:
        if (
            len(row["ns"]) != len(stages) - 1
            or any(type(v) is not int or v < 0 for v in row["ns"])
            or sum(row["ns"]) <= 0
        ):
            raise ValueError("Invalid duration")
        if mode in EDIT_MODES:
            busy, wait = row.get("busy_count"), row.get("busy_wait_ns")
            if (
                type(busy) is not int
                or type(wait) is not int
                or busy < 0
                or wait < 0
                or wait > row["ns"][0]
                or (busy == 0 and wait != 0)
            ):
                raise ValueError("Invalid busy metadata")
        if not re.fullmatch("[0-9a-f]{16}", row["pixels"]):
            raise ValueError("Invalid pixel digest")
        key = row["case"], row["index"]
        if pixels.setdefault(key, row["pixels"]) != row["pixels"]:
            raise ValueError(f"Pixel mismatch for {key[0]} at sample {key[1]}")
    return rows


def check_rotation(rows, mode, rotation):
    cases, count, _ = configuration(mode)
    if type(rotation) is not int or not 0 <= rotation < len(cases):
        raise ValueError("Invalid case rotation")
    ordered = cases[rotation:] + cases[:rotation]
    if [(r["case"], r["index"]) for r in rows] != [
        (case, i) for case in ordered for i in range(count)
    ]:
        raise ValueError("Incorrect case execution order")


def verify(report):
    backend = report["backend"]
    mode = report.get("mode", "scene")
    cases, _, stages = configuration(mode)
    if (
        backend not in RENDERERS
        or report["trials"] < 2
        or len(report["pairs"]) != report["trials"]
    ):
        raise ValueError("Incomplete panel")
    if set(report["binaries"]) != set(BUILDS) or any(
        not re.fullmatch("[0-9a-f]{64}", value) for value in report["binaries"].values()
    ):
        raise ValueError("Invalid binary identities")
    pixels = {}
    groups = {case: {build: [] for build in BUILDS} for case in cases}
    for trial, pair in enumerate(report["pairs"]):
        if pair["order"] != list(BUILDS[::-1] if trial % 2 else BUILDS):
            raise ValueError("Incorrect pair order")
        for build in BUILDS:
            rows = validate_record(pair[build], backend, False, pixels, mode)
            if "rotation" in pair:
                check_rotation(rows, mode, pair["rotation"])
            for case in cases:
                groups[case][build].append(
                    [r["ns"] + [sum(r["ns"])] for r in rows if r["case"] == case]
                )
    validate_record(report["rebuilt_candidate"], backend, True, pixels, mode)
    return {
        case: {build: summarize(runs, stages) for build, runs in builds.items()}
        for case, builds in groups.items()
    }


def paired_summary(report):
    """Report candidate/baseline ratios with each process pair weighted equally."""
    verify(report)
    if report.get("mode") not in EDIT_MODES:
        raise ValueError("Paired summary requires interactive or prompt measurements")
    cases, _, _ = configuration(report["mode"])
    result = {}
    for case in cases:
        pairs = []
        for pair in report["pairs"]:
            rows = {
                build: [r for r in pair[build]["samples"] if r["case"] == case]
                for build in BUILDS
            }
            record = {
                "order": pair["order"],
                "busy_samples": {
                    build: sum(r["busy_count"] > 0 for r in values)
                    for build, values in rows.items()
                },
            }
            for stage in ("prepare", "total"):
                values = {
                    build: median(
                        r["ns"][1] if stage == "prepare" else sum(r["ns"])
                        for r in samples
                    )
                    for build, samples in rows.items()
                }
                record[stage + "_ratio"] = (
                    values["candidate"] / values["baseline"]
                    if values["baseline"]
                    else None
                )
            pairs.append(record)
        result[case] = {
            "pairs": pairs,
            "improved_pairs": {
                stage: sum(
                    p[stage + "_ratio"] is not None and p[stage + "_ratio"] < 1
                    for p in pairs
                )
                for stage in ("prepare", "total")
            },
        }
    return result


def summarize(runs, stages=STAGES):
    """Weight processes equally and use nearest rank for per-process P95."""
    result = {}
    for i, stage in enumerate(stages):
        values = [sorted(row[i] for row in run) for run in runs]
        result[stage] = {
            "p50_ns": median(median(run) for run in values),
            "p95_ns": median(run[ceil(len(run) * 0.95) - 1] for run in values),
        }
    return result


def verify_files(paths):
    reference = None
    results = {}
    for path in paths:
        report = json.loads(path.read_text())
        summary = (
            verify_fixed(report) if report.get("mode") == "fixed" else verify(report)
        )
        if report.get("summary") != summary:
            raise ValueError("Recorded summary differs from raw measurements")
        backend = report["backend"]
        if backend in results:
            raise ValueError("Provide one report per backend")
        results[backend] = summary
        if report.get("mode") == "fixed":
            identity = "fixed", report["binary"]
            if reference is not None and identity != reference:
                raise ValueError("Fixed reports used different binaries or modes")
            reference = identity
            continue
        frames = {
            (row["case"], row["index"]): row["pixels"]
            for row in report["rebuilt_candidate"]["samples"]
        }
        identity = report.get("mode", "scene"), report["binaries"], frames
        if reference is not None and identity[:2] != reference[:2]:
            raise ValueError("Backends used different binaries or modes")
        if reference is not None and frames != reference[2]:
            changed = [key for key, value in frames.items() if reference[2][key] != value]
            case, index = changed[0]
            raise ValueError(
                f"Backends produced different pixels in {len(changed)}/{len(frames)} "
                f"frames, starting with {case} sample {index}"
            )
        reference = identity
    return results


def run(binary, backend, env, rebuild=False, mode="scene"):
    child = dict(env)
    child.pop("JTERM_GPU_REBUILD", None)
    child.pop("JTERM_GPU_INTERACTIVE", None)
    child.pop("JTERM_GPU_PROMPT", None)
    child.pop("JTERM_GPU_UNICODE", None)
    if mode in EDIT_MODES:
        child[f"JTERM_GPU_{mode.upper()}"] = "1"
    if rebuild:
        child["JTERM_GPU_REBUILD"] = "1"
    result = subprocess.run(
        [
            binary,
            "--ignored",
            "--exact",
            "view::pty_offscreen::gpu_pty_readback"
            if mode != "scene"
            else "view::offscreen::gpu_terminal_readback",
            "--nocapture",
        ],
        env=child,
        capture_output=True,
        text=True,
        check=False,
        timeout=180,
    )
    if result.returncode:
        detail = "\n".join(result.stderr.splitlines()[-10:])
        raise RuntimeError(
            f"{backend} {mode} probe exited with {result.returncode}\n{detail}"
        )
    return parse(result.stdout, result.stderr, backend, mode)


FIXED_ARMS = ("full", "buffer", "strip")


def parse_fixed(stdout, stderr, backend):
    renderer = RENDERERS[backend]
    if re.findall(r"gpu-renderer (\w+)", stdout) != [renderer]:
        raise ValueError("Incorrect fixed renderer")
    textures = re.findall(r"gpu-texture (\w+)", stdout)
    if len(textures) != 1 or textures[0] not in (
        "GdkGLTexture",
        "GdkDmabufTexture",
        "GdkVulkanTexture",
    ):
        raise ValueError("Expected hardware GdkTexture")
    rows = [
        {"arm": arm, "index": int(index), "ns": list(map(int, values))}
        for arm, index, *values in re.findall(
            r"^gpu-fixed (\w+) (\d+) (\d+) (\d+) (\d+)$", stdout, re.MULTILINE
        )
    ]
    record = {
        "renderer": renderer,
        "texture": textures[0],
        "evidence": device_evidence(stdout + "\n" + stderr, backend),
        "samples": rows,
    }
    record["sha256"] = digest(record)
    validate_fixed(record, backend)
    return record


def validate_fixed(record, backend):
    if record["sha256"] != digest({k: v for k, v in record.items() if k != "sha256"}):
        raise ValueError("Fixed record digest mismatch")
    renderer = RENDERERS[backend]
    if record["renderer"] != renderer or record["texture"] not in (
        "GdkGLTexture",
        "GdkDmabufTexture",
        "GdkVulkanTexture",
    ):
        raise ValueError("Incorrect fixed hardware")
    if device_evidence("\n".join(record["evidence"]), backend) != record["evidence"]:
        raise ValueError("Incorrect fixed device")
    expected = []
    for cycle in range(12, 60):
        for position in range(3):
            arm = FIXED_ARMS[
                (cycle // 2 + (position if cycle % 2 == 0 else 2 - position)) % 3
            ]
            expected.append((arm, cycle - 12))
    rows = record["samples"]
    if [(r["arm"], r["index"]) for r in rows] != expected:
        raise ValueError("Incorrect fixed sample order or coverage")
    if any(
        len(r["ns"]) != 3 or any(type(n) is not int or n <= 0 for n in r["ns"])
        for r in rows
    ):
        raise ValueError("Invalid fixed durations")


def verify_fixed(report):
    if report.get("mode") != "fixed" or report["backend"] not in RENDERERS:
        raise ValueError("Incorrect fixed mode")
    if not re.fullmatch("[0-9a-f]{64}", report["binary"]):
        raise ValueError("Invalid fixed binary")
    if report.get("parameters") != {
        "width": 900,
        "height": 720,
        "strip_height": 64,
        "warmup": 12,
        "samples": 48,
    }:
        raise ValueError("Incorrect fixed parameters")
    if (
        type(report["trials"]) is not int
        or report["trials"] < 1
        or len(report["runs"]) != report["trials"]
    ):
        raise ValueError("Incomplete fixed panel")
    groups = {arm: [] for arm in FIXED_ARMS}
    for record in report["runs"]:
        validate_fixed(record, report["backend"])
        for arm in FIXED_ARMS:
            groups[arm].append(
                [
                    r["ns"][:2] + [sum(r["ns"][:2]), r["ns"][2]]
                    for r in record["samples"]
                    if r["arm"] == arm
                ]
            )
    return {
        arm: summarize(runs, ("render", "readback", "total", "again"))
        for arm, runs in groups.items()
    }


def collect_fixed(args, parser):
    if not all((args.candidate, args.backend, args.output)) or args.output.exists():
        parser.error("Fixed measurement needs candidate, backend and fresh output")
    trials = args.trials if args.trials is not None else 3
    if trials < 1:
        parser.error("Fixed trials must be positive")
    binary = args.candidate.resolve(strict=True)
    env = dict(
        os.environ,
        GSK_RENDERER=args.backend,
        GDK_DEBUG=GDK_DIAGNOSTICS[args.backend],
        GTK_A11Y="none",
    )
    for name in (
        "JTERM_GPU_REBUILD",
        "JTERM_GPU_PROMPT",
        "JTERM_GPU_INTERACTIVE",
        "JTERM_GPU_UNICODE",
        "JTERM_GPU_ROTATE",
    ):
        env.pop(name, None)
    if args.library_path:
        env["LD_LIBRARY_PATH"] = args.library_path
    report = {
        "mode": "fixed",
        "backend": args.backend,
        "binary": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "trials": trials,
        "parameters": {
            "width": 900,
            "height": 720,
            "strip_height": 64,
            "warmup": 12,
            "samples": 48,
        },
        "runs": [],
    }
    for _ in range(trials):
        result = subprocess.run(
            [
                binary,
                "--ignored",
                "--exact",
                "view::offscreen::gpu_fixed_scene_readback",
                "--nocapture",
            ],
            env=env,
            capture_output=True,
            text=True,
            check=True,
            timeout=180,
        )
        report["runs"].append(parse_fixed(result.stdout, result.stderr, args.backend))
    report["summary"] = verify_fixed(report)
    with args.output.open("x") as stream:
        json.dump(report, stream, separators=(",", ":"))
    print(json.dumps(report["summary"], indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--verify",
        type=Path,
        nargs="+",
        help="check one report or compare both backends offline",
    )
    for build in BUILDS:
        parser.add_argument("--" + build, type=Path)
    parser.add_argument(
        "--backend", choices=RENDERERS,
        help="request an exact GSK renderer (ngl selects GTK 4.14 unified desktop GL)",
    )
    parser.add_argument(
        "--fixed", action="store_true", help="isolate rendering and texture download"
    )
    parser.add_argument(
        "--pty", action="store_true", help="measure PTY input through GPU readback"
    )
    edits = parser.add_mutually_exclusive_group()
    edits.add_argument(
        "--unicode", action="store_true", help="measure Unicode input with --pty"
    )
    edits.add_argument(
        "--prompt",
        action="store_true",
        help="measure styled prompts including a wide-character prefix with --pty",
    )
    edits.add_argument(
        "--interactive",
        action="store_true",
        help="measure interactive editing responses with --pty",
    )
    parser.add_argument(
        "--paired-summary",
        action="store_true",
        help="include interactive paired ratios",
    )
    parser.add_argument(
        "--rotate",
        action="store_true",
        help="rotate editing cases after each AB/BA block",
    )
    parser.add_argument("--trials", type=int, default=None)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--library-path")
    args = parser.parse_args()
    if args.verify:
        output = verify_files(args.verify)
        if args.paired_summary:
            output = {
                "summary": output,
                "paired": {
                    path.name: paired_summary(json.loads(path.read_text()))
                    for path in args.verify
                },
            }
        print(json.dumps(output, indent=2))
        return
    if args.fixed:
        if any(
            (
                args.pty,
                args.unicode,
                args.interactive,
                args.prompt,
                args.rotate,
                args.paired_summary,
                args.baseline,
            )
        ):
            parser.error(
                "--fixed uses a single candidate with no PTY or paired options"
            )
        collect_fixed(args, parser)
        return
    mode = "pty" if args.pty else "scene"
    if args.interactive or args.prompt or args.unicode:
        if not args.pty:
            parser.error("--interactive, --unicode and --prompt require --pty")
        mode = (
            "unicode"
            if args.unicode
            else ("interactive" if args.interactive else "prompt")
        )
    if (args.paired_summary or args.rotate) and mode not in EDIT_MODES:
        parser.error(
            "--paired-summary and --rotate require --interactive, --unicode or --prompt"
        )
    args.trials = args.trials if args.trials is not None else (6 if args.pty else 4)
    if (
        not all((args.baseline, args.candidate, args.backend, args.output))
        or args.trials < 2
        or args.output.exists()
    ):
        parser.error(
            "Provide both binaries, backend, at least two pairs and a fresh output"
        )
    binaries = {build: getattr(args, build).resolve(strict=True) for build in BUILDS}
    env = dict(
        os.environ,
        GSK_RENDERER=args.backend,
        GDK_DEBUG=GDK_DIAGNOSTICS[args.backend],
        GTK_A11Y="none",
    )
    if args.library_path:
        env["LD_LIBRARY_PATH"] = args.library_path
    report = {
        "backend": args.backend,
        "trials": args.trials,
        "binaries": {
            b: hashlib.sha256(p.read_bytes()).hexdigest() for b, p in binaries.items()
        },
        "pairs": [],
    }
    if args.pty:
        report["mode"] = mode
    # Give each ordering both AB and BA before rotating to the next case.
    env.pop("JTERM_GPU_ROTATE", None)
    for trial in range(args.trials):
        order = list(BUILDS[::-1] if trial % 2 else BUILDS)
        pair = {"order": order}
        if args.rotate:
            pair["rotation"] = (trial // 2) % len(configuration(mode)[0])
            env["JTERM_GPU_ROTATE"] = str(pair["rotation"])
        for build in order:
            pair[build] = run(binaries[build], args.backend, env, mode=mode)
        report["pairs"].append(pair)
    env.pop("JTERM_GPU_ROTATE", None)
    report["rebuilt_candidate"] = run(
        binaries["candidate"], args.backend, env, True, mode
    )
    report["summary"] = verify(report)
    with args.output.open("x") as stream:
        json.dump(report, stream, separators=(",", ":"))
    output = (
        {"summary": report["summary"], "paired": paired_summary(report)}
        if args.paired_summary
        else report["summary"]
    )
    print(json.dumps(output, indent=2))


if __name__ == "__main__":
    main()
