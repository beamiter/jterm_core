#!/usr/bin/env python3
"""Run Cargo against sibling checkouts without editing release pins or locks."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
try:
    import tomllib
except ModuleNotFoundError:
    import tomli as tomllib


AETHER_CRATES = {
    "aether-session": "session",
    "aether-bridge": "bridge",
    "aether": "src-tauri",
}
AETHER_LOCAL_ENGINE = "../../jterm_core/crates/jterm_engine"
STANDALONE = {"jterm_engine", "jterm_runtime", *AETHER_CRATES}
PROJECTS = (
    "jterm_engine", "jterm_runtime", "jagent", "jterm_core", "jsh",
    "anvil", "ember", "forge", "frost", *AETHER_CRATES,
)
CORE_NAMES = {"jterm_core", "jterm_engine", "jterm_protocol", "jterm_runtime",
              "jterm_gtk_view", "jterm_remote_client", "organism_contracts"}
CORE_GIT = "https://github.com/beamiter/jterm_core.git"
JAGENT_GIT_SOURCE = re.compile(r"git\+https://github\.com/beamiter/jagent(?:\.git)?\?rev=([0-9a-f]{40})#\1")


def sha256(path: Path) -> str:
    with path.open("rb") as handle:
        digest = hashlib.sha256()
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
        return digest.hexdigest()


def effective_core_graph(metadata: dict, core_paths: dict[str, Path]) -> dict:
    """Accept only the one private core package at each canonical path."""
    resolved = {row["id"]: row for row in metadata["resolve"]["nodes"]}
    result = {}
    for package in metadata["packages"]:
        name = package["name"]
        if package["id"] not in resolved:
            continue
        if is_core_git(package["source"]):
            raise ValueError(f"{name}: effective graph retained an upstream core package")
        if name not in CORE_NAMES:
            continue
        expected = core_paths[name] / "Cargo.toml"
        if package["source"] is not None or Path(package["manifest_path"]) != expected or name in result:
            raise ValueError(f"{name}: effective graph escapes the candidate core: {package['manifest_path']}")
        result[name] = {
            "manifest": str(expected.relative_to(core_paths["jterm_core"])),
            "version": package["version"],
            "features": sorted(resolved[package["id"]]["features"]),
        }
    if not result:
        raise ValueError("the effective graph has no shared terminal core")
    return result


def is_core_git(source):
    if not source:
        return False
    return source.split("?", 1)[0].split("#", 1)[0].removesuffix(".git") == f"git+{CORE_GIT.removesuffix('.git')}"


def all_core_patches(paths, lock):
    packages = tomllib.loads(lock.read_text())["package"]
    git_names = {
        row["name"] for row in packages
        if is_core_git(row.get("source"))
    }
    if unknown := git_names - CORE_NAMES:
        raise ValueError(f"unrecognized terminal core packages in lock: {', '.join(sorted(unknown))}")
    return [part for name in sorted(git_names) for part in (
        "--config", f'patch."{CORE_GIT}".{name}.path=' + json.dumps(str(paths[name])),
    )]


def jagent_packages(packages):
    result = []
    for package in packages:
        if package["name"] != "jagent":
            continue
        source = package.get("source")
        match = JAGENT_GIT_SOURCE.fullmatch(source or "")
        if not match:
            raise ValueError(f"jagent: expected an immutable Git source, got {source!r}")
        result.append({"version": package["version"], "source": source, "revision": match[1]})
    return sorted(result, key=lambda package: (package["version"], package["source"]))


def locked_jagent_packages(lock: Path) -> list[dict]:
    return jagent_packages(tomllib.loads(lock.read_text())["package"])


def effective_jagent_packages(metadata: dict, expected: list[dict]) -> list[dict]:
    resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
    packages = jagent_packages(package for package in metadata["packages"] if package["id"] in resolved)
    if packages != expected:
        raise ValueError("jagent: resolved packages differ from the frozen Cargo.lock")
    return packages


def candidate_build(cargo_root, paths, patches, cargo_args, environment, receipt):
    lock = cargo_root / "Cargo.lock"
    locked_jagent = locked_jagent_packages(lock)
    rustc = subprocess.check_output(["rustc", "-vV"], cwd=cargo_root, env=environment, text=True)
    host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
    metadata_flags = []
    build_target = host
    tokens = iter(cargo_args[1:])
    for token in tokens:
        flag, _, value = token.partition("=")
        if flag in {"--features", "--target"}:
            value = value or next(tokens)
            if flag == "--features":
                metadata_flags.extend([flag, value])
            else:
                build_target = value
        elif flag in {"--all-features", "--no-default-features"}:
            metadata_flags.append(token)
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--format-version=1", "--offline", "--filter-platform", build_target,
        *patches, *metadata_flags,
    ], cwd=cargo_root, env=environment))
    graph = effective_core_graph(metadata, paths)
    jagent = effective_jagent_packages(metadata, locked_jagent)
    if locked_jagent_packages(lock) != locked_jagent:
        raise ValueError("jagent: effective lock differs from the frozen Cargo.lock")
    root = metadata["resolve"]["root"]
    root_node = next(node for node in metadata["resolve"]["nodes"] if node["id"] == root)
    lock_hash = sha256(lock)
    command = ["cargo", cargo_args[0], "--locked", "--offline", "--message-format=json-render-diagnostics",
               *patches, *[arg for arg in cargo_args[1:] if arg != "--locked"]]
    artifacts = {}
    with subprocess.Popen(command, cwd=cargo_root, env=environment, stdout=subprocess.PIPE, text=True) as build:
        for line in build.stdout:
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                print(line, end="", flush=True)
                continue
            if message.get("reason") == "compiler-message" and message.get("message", {}).get("rendered"):
                print(message["message"]["rendered"], end="", flush=True)
            if message.get("reason") == "compiler-artifact" and message.get("package_id") == root:
                executable = message.get("executable")
                if executable and "bin" in message["target"]["kind"]:
                    path = Path(executable).resolve()
                    artifacts[message["target"]["name"]] = {"path": str(path), "sha256": sha256(path)}
        status = build.wait()
    if sha256(lock) != lock_hash:
        raise ValueError("the private lock changed after effective resolution")
    evidence_lock = receipt.with_name("effective.Cargo.lock")
    shutil.copyfile(lock, evidence_lock)
    receipt.write_text(json.dumps({
        "schema": "jterm-family-local-build/v1",
        "result": "passed" if status == 0 else "failed",
        "invocation": ["cargo", *cargo_args, "--locked", "--offline"],
        "target": build_target,
        "rustc": rustc.splitlines(),
        "resolved_features": sorted(root_node["features"]),
        "effective_lock_sha256": lock_hash,
        "effective_lock_file": evidence_lock.name,
        "effective_core_packages": graph,
        "jagent": {"source_policy": "locked_git", "packages": jagent},
        "binaries": artifacts,
    }, indent=2, sort_keys=True) + "\n")
    return status


def mirror(source: Path, destination: Path, nested_crates: bool = False,
           private_core_crates: frozenset[str] = frozenset()) -> None:
    """Keep Cargo-owned manifests/locks private; compile the real source files."""
    destination.mkdir()
    for entry in source.iterdir():
        if entry.name in {".git", "target"}:
            continue
        target = destination / entry.name
        if nested_crates and entry.name in AETHER_CRATES.values():
            mirror(entry, target)
        elif entry.name == "crates" and private_core_crates:
            target.mkdir()
            for crate in entry.iterdir():
                crate_target = target / crate.name
                if crate.name in private_core_crates:
                    mirror(crate, crate_target)
                else:
                    crate_target.symlink_to(crate, target_is_directory=crate.is_dir())
        elif entry.name in {"Cargo.toml", "Cargo.lock"}:
            shutil.copyfile(entry, target)
        else:
            target.symlink_to(entry, target_is_directory=entry.is_dir())


def native_test_runner(root: Path, original: Path, environment: dict) -> None:
    """Keep filesystem/Git tests in the real checkout, with the mirror alive."""
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(
        line.removeprefix("host: ")
        for line in version.splitlines()
        if line.startswith("host: ")
    )
    key = "CARGO_TARGET_" + host.upper().replace("-", "_") + "_RUNNER"
    runner = root / "test-runner.py"
    runner.write_text(
        "import os, shlex, sys\n"
        "os.chdir(sys.argv[1])\n"
        "command = shlex.split(os.environ.get('JTERM_FAMILY_TEST_RUNNER', '')) + sys.argv[2:]\n"
        "os.execvp(command[0], command)\n"
    )
    # Preserve an explicitly supplied native runner (e.g. a debugger or wrapper).
    environment["JTERM_FAMILY_TEST_RUNNER"] = environment.get(key, "")
    environment[key] = shlex.join([sys.executable, str(runner), str(original)])


def aether_engine_is_local(source: Path) -> bool:
    declarations = [
        tomllib.loads((source / crate / "Cargo.toml").read_text())
        .get("dependencies", {}).get("jterm_engine", {}).get("path")
        for crate in ("session", "bridge")
    ]
    if any(declarations) and declarations != [AETHER_LOCAL_ENGINE] * 2:
        raise ValueError("Aether session and bridge need the same sibling core engine")
    return all(declarations)


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=(
            "Examples: family-cargo.py jterm_core test --lib organism; "
            "family-cargo.py jsh test --lib; "
            "family-cargo.py all check --all-targets. Cargo runs offline. "
            "Native frontends still require their normal system libraries."
        ),
    )
    parser.add_argument("--forge-shared-terminal", action="store_true",
                        help="build Forge's opt-in shared terminal in the private checkout")
    parser.add_argument("--anvil-shared-terminal", action="store_true",
                        help="build Anvil's opt-in shared terminal in the private checkout")
    parser.add_argument("--aether-checkout", type=Path,
                        help="use a separate Aether worktree for candidate builds")
    parser.add_argument("--root", type=Path,
                        help="root containing the sibling source checkouts")
    parser.add_argument("--candidate-receipt", type=Path,
                        help="check the effective core graph and emit a receipt for one build or check")
    parser.add_argument("project", choices=(*PROJECTS, "all"))
    parser.add_argument("cargo_args", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    gtk_apps = {
        app for app, enabled in (("forge", args.forge_shared_terminal), ("anvil", args.anvil_shared_terminal))
        if enabled
    }
    for app in sorted(gtk_apps):
        if args.project not in {app, "all"}:
            parser.error(f"--{app}-shared-terminal requires {app} or all")
    if args.aether_checkout is not None and args.project not in {*AETHER_CRATES, "all"}:
        parser.error("--aether-checkout requires an Aether target or all")
    cargo_args = args.cargo_args or ["check", "--all-targets"]
    if cargo_args[0] == "--":
        cargo_args = cargo_args[1:]
    if not cargo_args:
        parser.error("a Cargo subcommand is required after --")
    candidate_receipt = args.candidate_receipt.resolve() if args.candidate_receipt else None
    if candidate_receipt and (args.project not in {"anvil", "forge", "ember", "frost", *AETHER_CRATES}
                              or cargo_args[0] not in {"build", "check"}):
        parser.error("--candidate-receipt requires one frontend target and build or check")
    # These would redirect the command away from the private manifests/locks.
    for argument in cargo_args:
        if argument.split("=", 1)[0] in {"--manifest-path", "--lockfile-path"}:
            parser.error(f"{argument} is managed by this runner")

    family = args.root.resolve() if args.root else Path(__file__).resolve().parents[2]
    sources = {project: family / project for project in PROJECTS if project not in AETHER_CRATES}
    sources["aether"] = args.aether_checkout.resolve() if args.aether_checkout else family / "aether"
    # Canonical publication lives in the existing core repository. Retain the
    # legacy sibling layout for older local family checkouts only.
    nested_engine = sources["jterm_core"] / "crates" / "jterm_engine"
    if (nested_engine / "Cargo.toml").is_file():
        sources["jterm_engine"] = nested_engine
    sources["jterm_runtime"] = sources["jterm_core"] / "crates" / "jterm_runtime"
    sources["jterm_protocol"] = sources["jterm_core"] / "crates" / "jterm_protocol"
    sources["jterm_remote_client"] = sources["jterm_core"] / "crates" / "jterm_remote_client"
    sources["jterm_gtk_view"] = sources["jterm_core"] / "crates" / "jterm_gtk_view"
    sources["organism_contracts"] = sources["jterm_core"] / "crates" / "organism_contracts"
    selected = PROJECTS if args.project == "all" else (args.project,)
    required = {"aether" if project in AETHER_CRATES else project for project in selected}
    if candidate_receipt:
        required.add("jterm_core")
    if not candidate_receipt and any(project not in STANDALONE for project in selected):
        required.add("jagent")
    if any(project not in STANDALONE | {"jagent", "jsh"} for project in selected):
        required.add("jterm_core")
    published_gtk = set()
    for app in sorted({"forge", "anvil"}.intersection(selected)):
        manifest = sources[app] / "Cargo.toml"
        if manifest.is_file():
            dependencies = tomllib.loads(manifest.read_text()).get("dependencies", {})
            view = dependencies.get("jterm_gtk_view")
            if isinstance(view, dict) and "git" in view:
                published_gtk.add(app)
    if gtk_apps or any(project in {"ember", "frost", *AETHER_CRATES} for project in selected):
        required.add("jterm_engine")
    if gtk_apps or published_gtk:
        required.add("jterm_gtk_view")
    for project in sorted(required):
        manifest_roots = [sources[project]]
        if project == "aether":
            manifest_roots = [sources[project] / crate for crate in AETHER_CRATES.values()]
        for manifest_root in manifest_roots:
            if not (manifest_root / "Cargo.toml").is_file():
                parser.error(f"missing family manifest: {manifest_root / 'Cargo.toml'}")

    local_aether_engine = False
    aether_git_runtime = False
    aether_dependencies = {}
    if "aether" in required:
        try:
            local_aether_engine = aether_engine_is_local(sources["aether"])
        except ValueError as error:
            parser.error(str(error))
        session = tomllib.loads((sources["aether"] / "session/Cargo.toml").read_text())
        linux = session.get("target", {}).get('cfg(target_os = "linux")', {})
        runtime = linux.get("dependencies", {}).get("jterm_runtime", {})
        desktop = tomllib.loads((sources["aether"] / "src-tauri/Cargo.toml").read_text())
        if "aether" in selected and desktop.get("dependencies", {}).get("jterm_core"):
            desktop_siblings = ("jterm_core",) if candidate_receipt else ("jterm_core", "jagent")
            for package in desktop_siblings:
                if not (sources[package] / "Cargo.toml").is_file():
                    parser.error(f"missing family manifest: {sources[package] / 'Cargo.toml'}")
                required.add(package)
        for crate, package in (("src-tauri", "jterm_remote_client"), ("bridge", "jterm_protocol")):
            manifest = desktop if crate == "src-tauri" else tomllib.loads(
                (sources["aether"] / crate / "Cargo.toml").read_text()
            )
            dependency = manifest.get("dependencies", {}).get(package)
            if dependency:
                aether_dependencies[package] = dependency
                if not (sources[package] / "Cargo.toml").is_file():
                    parser.error(f"missing family manifest: {sources[package] / 'Cargo.toml'}")
                if "git" in dependency:
                    required.add(package)
        aether_git_runtime = isinstance(runtime, dict) and "git" in runtime
        if aether_git_runtime:
            required.add("jterm_runtime")
        if aether_git_runtime or local_aether_engine:
            if not (sources["jterm_runtime"] / "Cargo.toml").is_file():
                parser.error(f"missing family manifest: {sources['jterm_runtime'] / 'Cargo.toml'}")

    failures = []
    with tempfile.TemporaryDirectory(prefix="jterm-family-") as directory:
        root = Path(directory)
        nested_packages = frozenset(
            package for package in CORE_NAMES - {"jterm_core"}
            if sources[package].parent == sources["jterm_core"] / "crates"
        ) if "jterm_core" in required else frozenset()
        mirror_paths = {
            package: root / "jterm_core" / "crates" / package if package in nested_packages
            else root / package
            for package in sources
        }
        # Cargo keys path packages by their declared path as well as their name.
        # A patched core and dependent frontends must see the same nested copy.
        for project in sorted(required - nested_packages):
            mirror(
                sources[project],
                mirror_paths[project],
                nested_crates=project == "aether",
                private_core_crates=nested_packages if project == "jterm_core" else frozenset(),
            )
        if local_aether_engine and "jterm_core" not in required:
            core_crates = root / "jterm_core/crates"
            core_crates.mkdir(parents=True)
            for crate in ("jterm_engine", "jterm_runtime"):
                mirror(sources[crate], core_crates / crate)
            for package, dependency in aether_dependencies.items():
                if "path" in dependency:
                    mirror(sources[package], core_crates / package)
        for app in sorted(gtk_apps - published_gtk):
            manifest = root / app / "Cargo.toml"
            text = manifest.read_text()
            if "[dependencies]\n" not in text:
                parser.error(f"{app} manifest has no dependencies table")
            manifest.write_text(text.replace("[dependencies]\n",
                                             '[dependencies]\njterm_gtk_view = { path = "../jterm_core/crates/jterm_gtk_view" }\n', 1))
        patches = []
        if "jagent" in required:
            patches += [
                "--config",
                'patch."https://github.com/beamiter/jagent.git".jagent.path='
                + json.dumps(str(root / "jagent")),
            ]
        if "jterm_core" in required:
            patches += [
                "--config",
                'patch."https://github.com/beamiter/jterm_core.git".jterm_core.path='
                + json.dumps(str(root / "jterm_core")),
            ]
        for project in selected:
            print(f"\n[{project}] local family sources, private Cargo.lock", flush=True)
            if project in AETHER_CRATES:
                original = sources["aether"] / AETHER_CRATES[project]
                cargo_root = root / "aether" / AETHER_CRATES[project]
            else:
                original = sources[project]
                cargo_root = mirror_paths[project]
            environment = os.environ.copy()
            if project in {"forge", "anvil"}:
                candidate = f"JTERM_{project.upper()}_SHARED_TERMINAL"
                environment.pop(candidate, None)
                if project in gtk_apps - published_gtk:
                    environment[candidate] = "1"
            # Keep the existing cache unless the caller selected another one.
            environment.setdefault("CARGO_TARGET_DIR", str(original / "target"))
            environment["CARGO_TARGET_DIR"] = str(Path(environment["CARGO_TARGET_DIR"]).resolve())
            if cargo_args[0] == "test":
                native_test_runner(root, original, environment)
            if candidate_receipt:
                lock = cargo_root / "Cargo.lock"
                project_patches = all_core_patches(mirror_paths, lock)
                candidate_args = cargo_args + (["--features", "shared-terminal"] if project in gtk_apps and project in published_gtk else [])
                return candidate_build(cargo_root, mirror_paths, project_patches, candidate_args,
                                       environment, candidate_receipt)
            # External Cargo subcommands (notably clippy) must receive the
            # overrides themselves; global flags before the subcommand can
            # be lost when cargo-clippy launches its inner cargo check.
            project_patches = patches.copy()
            if project in published_gtk:
                project_patches += [
                    "--config",
                    'patch."https://github.com/beamiter/jterm_core.git".jterm_gtk_view.path='
                    + json.dumps(str(mirror_paths["jterm_gtk_view"])),
                ]
                if project in gtk_apps:
                    project_patches += ["--features", "shared-terminal"]
            if project in {"ember", "frost"} or (project in AETHER_CRATES and not local_aether_engine):
                project_patches += [
                    "--config",
                    'patch."https://github.com/beamiter/jterm_core.git".jterm_engine.path='
                    + json.dumps(str(mirror_paths["jterm_engine"])),
                ]
            if project in AETHER_CRATES and aether_git_runtime:
                project_patches += [
                    "--config",
                    'patch."https://github.com/beamiter/jterm_core.git".jterm_runtime.path='
                    + json.dumps(str(mirror_paths["jterm_runtime"])),
                ]
            if project == "aether" and "jterm_remote_client" in required:
                project_patches += [
                    "--config",
                    'patch."https://github.com/beamiter/jterm_core.git".jterm_remote_client.path='
                    + json.dumps(str(mirror_paths["jterm_remote_client"])),
                ]
            if project in {"aether", "aether-bridge"} and "jterm_protocol" in required:
                project_patches += [
                    "--config",
                    'patch."https://github.com/beamiter/jterm_core.git".jterm_protocol.path='
                    + json.dumps(str(mirror_paths["jterm_protocol"])),
                ]
            command = ["cargo", cargo_args[0], *project_patches, "--offline", *cargo_args[1:]]
            result = subprocess.run(command, cwd=cargo_root, env=environment)
            if result.returncode:
                failures.append(project)
    if failures:
        print(f"Failed: {', '.join(failures)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
