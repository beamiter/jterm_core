#!/usr/bin/env python3
"""Build phone-enabled Anvil, Forge and Frost without changing Cargo pins.

Requires Python 3.11+, cached dependencies and each pinned jterm_core commit.
Use --locked-only to verify compatibility with the original dependencies.
No output is installed into PATH, and no Cargo configuration is persisted.
"""

import argparse
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

CORE = Path(__file__).resolve().parents[1]
GTK = "jterm_gtk_view"
ENGINE = "jterm_engine"
APPS = {"anvil": GTK, "forge": GTK, "frost": ENGINE}
PATCH = {
    GTK: ("src/runtime_observer.rs", "src/runtime_shell.rs", "src/pane.rs"),
    ENGINE: ("src/grid.rs", "src/screen.rs"),
}
URL = "https://github.com/beamiter/jterm_core.git"
LOCKED = ["--locked", "--offline"]


def read(*cmd, cwd=CORE):
    return subprocess.check_output(cmd, cwd=cwd)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def adapter_hashes(app):
    return {p.name: sha(p) for p in sorted((app / "vendor/terminal_remote").glob("*.rs"))}


def source_hash(app):
    sources = {str(p.relative_to(app)): sha(p) for p in sorted((app / "src").rglob("*.rs"))}
    return hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest()


def pin(lock, dependency):
    entries = tomllib.loads(lock.read_text())["package"]
    selected = [p for p in entries if p["name"] == dependency]
    if len(selected) != 1:
        raise SystemExit(f"{lock}: expected one {dependency} package")
    package, = selected
    match = re.fullmatch(r"git\+" + re.escape(URL) + r"\?rev=([0-9a-f]{40})#\1",
                         package.get("source", ""))
    if not match:
        raise SystemExit(f"{lock}: expected an exact {dependency} Git pin")
    return match[1]


def overlay(directory, rev, dependency):
    relative = Path("crates") / dependency
    crate = directory / relative
    if crate.exists():
        return crate
    files = [relative / "Cargo.toml", relative / "src"]
    if dependency == ENGINE:
        # Engine unit tests load two frozen parser modules via #[path].
        files.extend((relative / "Cargo.lock", relative / "tests/support"))
    archive = read("git", "archive", rev, *files)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(directory, filter="data")
    for path in PATCH[dependency]:
        shutil.copyfile(CORE / relative / path, crate / path)
    if dependency == GTK:
        # Keep *all* siblings, including the nested PCRE helper, on the lock's
        # exact Git source. This override only replaces one leaf of the graph.
        manifest = crate / "Cargo.toml"
        replaced, n = re.subn(r'\bpath = "(?:\.\./jterm_[a-z_]+|pcre_subject)"',
                              f'git = "{URL}", rev = "{rev}"', manifest.read_text())
        if n != 6:
            raise SystemExit("GTK dependency layout changed; review the local override")
        manifest.write_text(replaced)
    return crate


@contextmanager
def workspace(path):
    """Keep generated source paths stable in an isolated release build."""
    if path is None:
        with tempfile.TemporaryDirectory(prefix="phone-apps-") as tmp:
            yield Path(tmp)
        return
    # Never adopt or remove an existing directory, even if it looks empty.
    path.mkdir(mode=0o700, exist_ok=False)
    try:
        yield path
    finally:
        shutil.rmtree(path)


def metadata(app, config, dependency):
    host = read("rustc", "--print", "host-tuple", cwd=app).decode().strip()
    meta = json.loads(read("cargo", "metadata", *LOCKED, *config, "--format-version",
                           "1", "--filter-platform", host, cwd=app))
    package, = (p for p in meta["packages"] if p["name"] == dependency)

    # Normalize only this one package's source. Check resolved features and
    # every dependency edge (including target conditions and dependency kind).
    def normalize(pkg):
        return dependency + "@" + package["version"] if pkg == package["id"] else pkg

    graph = {}
    for node in meta["resolve"]["nodes"]:
        deps = sorted((d["name"], normalize(d["pkg"]), json.dumps(d["dep_kinds"],
                                                               sort_keys=True))
                      for d in node["deps"])
        graph[normalize(node["id"])] = (sorted(node["features"]), deps)
    return package, graph


def test_frost(app, config, crate, jobs):
    # The legacy pin does not have the new engine method. Assert that both
    # the isolated API tests and the release renderer test actually ran.
    def suite(cwd, name, *options):
        result = subprocess.run(["cargo", "test", *LOCKED, "-j", jobs, *options],
                                cwd=cwd, stdout=subprocess.PIPE, text=True)
        print(result.stdout.strip(), flush=True)
        result.check_returncode()
        if name + " ... ok" not in result.stdout:
            raise SystemExit("Frost verification did not run " + name)

    suite(crate, "surviving_heads_and_transferred_rows_keep_text_only_on_opt_in",
          "--lib", "frost_text_resize_tests")
    suite(app, "native_resize_keeps_rendered_clusters_in_live_and_transferred_rows",
          *config, "--release", "--bin", "frost", "--", "p06_frozen_cluster_renderer_tests",
          "--include-ignored", "--test-threads=2")


def build(app, args, tmp):
    lock = app / "Cargo.lock"
    checksum = sha(lock)
    dependency = APPS[app.name]
    rev = pin(lock, dependency)
    package, graph = metadata(app, [], dependency)
    if package["source"] != f"git+{URL}?rev={rev}#{rev}":
        raise SystemExit(f"{app}: expected the original locked {dependency} graph")
    config = []
    patch = {}
    if not args.locked_only:
        crate = overlay(tmp / rev, rev, dependency)
        config = ["--config", "paths=" + json.dumps([str(crate)])]
        package, candidate = metadata(app, config, dependency)
        if Path(package["manifest_path"]) != crate / "Cargo.toml" or candidate != graph:
            raise SystemExit(f"{app}: {dependency} replacement failed or changed the graph")
        patch = {str(Path("crates") / dependency / p): sha(crate / p) for p in PATCH[dependency]}
    mode = "locked" if args.locked_only else f"local {dependency}"
    print(f"{app.name}: {mode}, base {rev}, verified {len(graph)} packages", flush=True)
    if args.check:
        return
    adapter = adapter_hashes(app)
    source = source_hash(app)
    jobs = str(args.jobs)
    if args.test_frost and app.name == "frost" and not args.locked_only:
        test_frost(app, config, crate, jobs)
    command = ["cargo", "build", *LOCKED, *config, "--release", "--bin", app.name,
               "-j", jobs, "--message-format=json-render-diagnostics"]
    records = read(*command, cwd=app)
    artifacts = [m for m in map(json.loads, records.splitlines())
                 if m["reason"] == "compiler-artifact"]
    if not any(m["package_id"] == package["id"] for m in artifacts):
        raise SystemExit(f"Cargo did not use the verified {dependency} crate")
    binary, = (Path(m["executable"]) for m in artifacts if m.get("executable")
               and m["target"]["name"] == app.name)
    if sha(lock) != checksum:
        raise SystemExit(f"{lock}: changed during build")
    if (adapter_hashes(app) != adapter or any(sha(CORE / p) != h for p, h in patch.items())
            or source_hash(app) != source):
        raise SystemExit(f"{app.name}: sources changed during build, rebuild before packaging")
    out = args.output.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=True)
    target = out / app.name
    prefix = "gtk" if dependency == GTK else "engine"
    receipt = {
        "app": app.name,
        "app_head": read("git", "rev-parse", "HEAD", cwd=app).decode().strip(),
        "core_head": read("git", "rev-parse", "HEAD").decode().strip(),
        "rustc": read("rustc", "-V", cwd=app).decode().strip(),
        "cargo_lock_sha256": checksum,
        f"{prefix}_base": rev,
        f"{prefix}_patch_sha256": patch,
        "adapter_sha256": adapter,
        "src_sha256": source,
        "binary": str(target),
        "binary_sha256": sha(binary),
    }
    with tempfile.TemporaryDirectory(dir=out) as stage:
        staged = Path(stage) / app.name
        shutil.copyfile(binary, staged)
        staged.chmod(0o700)
        if sha(staged) != receipt["binary_sha256"]:
            raise SystemExit("binary changed during copy")
        staged.replace(target)
        staged.write_text(json.dumps(receipt, indent=2) + "\n")
        staged.replace(out / f"{app.name}.build.json")
    print(f'{target}  sha256 {receipt["binary_sha256"]}', flush=True)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Examples from jterm_core:
  python3 scripts/build-phone-apps.py --check
  BIN=$(mktemp -d)
  python3 scripts/build-phone-apps.py --output "$BIN" -j 4
  python3 scripts/build-phone-apps.py --app frost --test-frost --output "$BIN"
  python3 scripts/build-phone-apps.py --locked-only --output "$BIN/locked"
""")
    parser.add_argument("--root", type=Path, default=CORE.parent)
    parser.add_argument("--app", action="append", choices=list(APPS),
                        help="select one app, repeatable (default: all three)")
    parser.add_argument("--output", type=Path, help="directory for binaries and build receipts")
    parser.add_argument("--work-dir", type=Path,
                        help="optional fixed scratch directory for an isolated build, must not exist")
    parser.add_argument("--locked-only", action="store_true", help="use original locked dependencies")
    parser.add_argument("--check", action="store_true", help="verify dependency graph only")
    parser.add_argument("--test-frost", action="store_true",
                        help="include the isolated engine and desktop renderer resize tests")
    parser.add_argument("-j", "--jobs", type=int, default=4)
    args = parser.parse_args()
    if args.jobs < 1 or (not args.check and not args.output):
        parser.error("use positive --jobs and supply --output for builds")
    apps = dict.fromkeys(args.app or APPS)
    if args.test_frost and (args.locked_only or args.check or "frost" not in apps):
        parser.error("--test-frost requires a local Frost build")
    if args.work_dir:
        if args.work_dir.exists() or args.work_dir.is_symlink() or not args.work_dir.parent.is_dir():
            parser.error("--work-dir requires a new directory under an existing parent")
        args.work_dir = args.work_dir.resolve()
        if args.output and args.output.resolve().is_relative_to(args.work_dir):
            parser.error("--output must be outside --work-dir")
    os.umask(0o077)
    with workspace(args.work_dir) as tmp:
        for name in apps:
            build((args.root / name).resolve(), args, tmp)


if __name__ == "__main__":
    main()
