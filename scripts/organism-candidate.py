#!/usr/bin/env python3
"""Prepare exact Git dependencies for a private nine-repository release rehearsal."""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile


SCRIPTS = Path(__file__).resolve().parent
BASELINE = runpy.run_path(str(SCRIPTS / "organism-baseline.py"))
EVA = runpy.run_path(str(SCRIPTS / "terminal-family-eva-candidate.py"))
git = EVA["GIT"]
scan = EVA["scan"]
save_json = EVA["save_json"]
locks = BASELINE["LOCKS"]
PIN_ORDER = ("jagent", "jsh", "jcompanion", "jterm_core", *BASELINE["APP_LOCKS"])
GIT_URL = re.compile(r'git\s*=\s*"https://github\.com/beamiter/(jagent|jcompanion|jterm_core)(?:\.git)?"')
REV = re.compile(r'\brev\s*=\s*"[0-9a-f]{40}"')
INLINE_DEP = re.compile(r'^\s*[\w.-]+\s*=\s*\{[^}]*\}')
JAGENT_PATH = re.compile(r'^(jagent\s*=\s*\{[^\n}]*?)path\s*=\s*"../../jagent"')
POLICY_GIT_PIN = re.compile(
    r'(?m)^([ \t]*"https://github\.com/beamiter/(jagent|jcompanion|jterm_core)(?:\.git)?\?rev=)'
    r'[0-9a-f]{40}(?=")'
)
NIX_PIN = re.compile(
    r'(?m)^( +# git\+https://github\.com/beamiter/(jagent|jcompanion|jterm_core)\.git\?rev=)'
    r'[0-9a-f]{40}#[0-9a-f]{40}(\n +"[^"]+" = ")sha256-[A-Za-z0-9+/]{43}=(";)'
)


def repos_environment(source):
    env = dict(os.environ, CARGO_NET_GIT_FETCH_WITH_CLI="true", GIT_ALLOW_PROTOCOL="file",
               GIT_TERMINAL_PROMPT="0", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    rewrites = []
    for name in ("jagent", "jcompanion", "jterm_core"):
        path = (source / name).as_uri()
        for suffix in (".git", ""):
            rewrites.append((f"url.{path}.insteadOf", f"https://github.com/beamiter/{name}{suffix}"))
    env["GIT_CONFIG_COUNT"] = str(len(rewrites))
    for index, (key, value) in enumerate(rewrites):
        env[f"GIT_CONFIG_KEY_{index}"] = key
        env[f"GIT_CONFIG_VALUE_{index}"] = value
    return env


def capture(original, target):
    head = git(original, "rev-parse", "HEAD").decode().strip()
    if Path(git(original, "rev-parse", "--show-toplevel").decode().strip()).resolve() != original:
        raise ValueError(f"{original}: expected a sibling Git checkout")
    git(original, "clone", "--quiet", "--local", "--no-checkout", str(original), str(target),
        timeout=EVA["SNAPSHOT_GIT_TIMEOUT"])
    git(target, "remote", "remove", "origin")
    git(target, "update-ref", "HEAD", head)
    fingerprint = scan(original, target)
    git(target, "add", "-f", "-A", "--", ".", timeout=EVA["SNAPSHOT_GIT_TIMEOUT"])
    if (scan(target) != fingerprint or scan(original) != fingerprint
            or git(original, "rev-parse", "HEAD").decode().strip() != head):
        raise ValueError(f"{original.name}: working source changed during capture")
    return {"head": head, **fingerprint}


def commit_candidate(repo, base):
    git(repo, "add", "-f", "-A", "--", ".", timeout=EVA["SNAPSHOT_GIT_TIMEOUT"])
    tree = git(repo, "write-tree").decode().strip()
    if tree == git(repo, "rev-parse", base + "^{tree}").decode().strip():
        return base
    date = git(repo, "show", "-s", "--format=%cI", base).decode().strip()
    env = dict(os.environ, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)
    revision = subprocess.check_output(
        ["git", "-C", str(repo), "-c", "user.name=Organism Candidate",
         "-c", "user.email=organism-candidate@example.invalid", "-c", "commit.gpgSign=false",
         "commit-tree", tree, "-p", base, "-m", "Prepare private Organism release candidate"],
        env=env, text=True,
    ).strip()
    git(repo, "update-ref", "HEAD", revision)
    if git(repo, "status", "--porcelain=v1"):
        raise ValueError(f"{repo.name}: private candidate checkout is dirty")
    return revision


def repin(manifest, revisions, *, permit_sibling=False):
    original = manifest.read_text(encoding="utf-8")
    lines = []
    for line in original.splitlines(keepends=True):
        dependency = GIT_URL.search(line) if INLINE_DEP.match(line) else None
        sibling = JAGENT_PATH.match(line) if permit_sibling else None
        if sibling:
            line = (sibling[1] + 'git = "https://github.com/beamiter/jagent.git", '
                    f'rev = "{revisions["jagent"]}"' + line[sibling.end():])
        elif dependency:
            upstream = dependency[1]
            if upstream not in revisions or len(REV.findall(line)) != 1:
                raise ValueError(f"{manifest}: invalid or unresolved Git dependency on {upstream}")
            line = REV.sub(f'rev = "{revisions[upstream]}"', line, count=1)
        lines.append(line)
    updated = "".join(lines)
    if updated != original:
        manifest.write_text(updated, encoding="utf-8")


def repin_dependency_policy(repo, revisions):
    policy = repo / "deny.toml"
    if policy.is_file():
        old = policy.read_text(encoding="utf-8")
        new = POLICY_GIT_PIN.sub(lambda match: match[1] + revisions[match[2]], old)
        if new != old:
            policy.write_text(new, encoding="utf-8")


def candidate_locks(repo, name):
    result = [repo / path for path in locks[name]]
    for path in ("scripts/link-recovery/Cargo.lock", "scripts/mission-acceptance/harness/Cargo.lock"):
        if (repo / path).is_file():
            result.append(repo / path)
    return result


def verify_source_pins(repo, env):
    for name in ("check-production-core.py", "check-shared-core-pin.py", "verify-provider-sources.py"):
        probe = repo / "scripts" / name
        if probe.is_file():
            subprocess.run([sys.executable, str(probe)], cwd=repo, env=env, check=True, timeout=120)


def resolve(repo, path, env, host):
    manifest = path.with_name("Cargo.toml")
    command = ["cargo", "metadata", "--format-version=1", "--filter-platform", host,
               "--manifest-path", str(manifest)]
    # The first resolution fetches unpublished Git identities through the
    # private transport. Cargo builds can then reuse the verified lock offline.
    subprocess.run(command, cwd=repo, env=env, stdout=subprocess.DEVNULL, check=True, timeout=300)
    subprocess.run(command + ["--offline", "--locked"], cwd=repo, env=env,
                   stdout=subprocess.DEVNULL, check=True, timeout=300)


def source_hash(repo, revision, staging):
    with tempfile.TemporaryDirectory(dir=staging) as archive_dir:
        payload = git(repo, "archive", "--format=tar", revision, timeout=120)
        subprocess.run(["tar", "-xf", "-", "-C", archive_dir], input=payload, check=True, timeout=120)
        return subprocess.check_output(["nix", "hash", "path", archive_dir], text=True, timeout=120).strip()


def update_gtk_packaging(repo, revisions, hashes, source, env):
    flake = repo / "flake.nix"
    found = set()

    def nix_pin(match):
        prefix, owner, assignment, suffix = match.groups()
        if owner in found:
            raise ValueError(f"{repo.name}: duplicate {owner} hash in the Nix package")
        found.add(owner)
        revision = revisions[owner]
        return f"{prefix}{revision}#{revision}{assignment}{hashes[owner]}{suffix}"

    text = NIX_PIN.sub(nix_pin, flake.read_text())
    if len(found) != 3:
        raise ValueError(f"{repo.name}: missing owner hashes in the Nix package")
    flake.write_text(text)

    revision = revisions["jterm_core"]
    save_json(repo / "packaging/jterm-core-production.json", {
        "repository": "https://github.com/beamiter/jterm_core.git",
        "revision": revision,
        "tree": git(source / "jterm_core", "rev-parse", revision + "^{tree}").decode().strip(),
        "source_nar_sha256": hashes["jterm_core"],
        "local_verification_at": datetime.now(timezone.utc).isoformat(),
        "publication_claimed": False,
        "source_policy": "Private Git release candidate",
        "nar_verification": "Recursive Nix hash of the committed Git archive",
    })
    process = repo / "vendor/process-adapter-bundle.json"
    bundle = json.loads(process.read_text())
    bundle["public_core_base"] = revision
    save_json(process, bundle)
    subprocess.run([sys.executable, str(repo / "tools/check-process-bundle.py")], cwd=repo, env=env,
                   check=True, timeout=120)
    regenerate = str(repo / "scripts/update-flatpak-cargo-sources.sh")
    for mode in ("--update", "--check"):
        subprocess.run([regenerate, mode], cwd=repo, env=env, check=True, timeout=300)


def stage(root, output):
    if sys.version_info < (3, 11):
        raise ValueError("prepare the candidate with Python 3.11 or newer")
    if any(output.is_relative_to(root / name) for name in PIN_ORDER):
        raise ValueError("candidate must be outside the nine source checkouts")
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    source = output / "source"
    source.mkdir()
    originals = {}
    for name in PIN_ORDER:
        print(f"Capturing {name}", flush=True)
        originals[name] = capture(root / name, source / name)
    save_json(output / "inputs.json", originals)
    env = repos_environment(source)
    tooling = output / "tools"
    tooling.mkdir()
    (tooling / "python3").symlink_to(sys.executable)
    packaging_env = dict(env, PATH=os.pathsep.join((str(tooling), os.environ.get("PATH", os.defpath))))
    rustc = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
    revisions = {}
    hashes = None
    for name in PIN_ORDER:
        print(f"Staging {name}", flush=True)
        repo = source / name
        areas = candidate_locks(repo, name)
        manifests = [path.with_name("Cargo.toml") for path in areas]
        if name == "jcompanion":
            manifests.extend(repo / path for path in ("daemon/Cargo.toml", "crates/companion-openai/Cargo.toml"))
        provider_sources = repo / "scripts/verify-provider-sources.py"
        if provider_sources.is_file():
            subprocess.run([sys.executable, str(provider_sources)], cwd=repo, env=env, check=True, timeout=120)
        for manifest in manifests:
            repin(manifest, revisions, permit_sibling=manifest == source / "jcompanion/daemon/Cargo.toml")
        repin_dependency_policy(repo, revisions)
        if name in BASELINE["APP_LOCKS"]:
            companion = source / "jcompanion"
            command = [sys.executable, str(companion / "scripts/vendor-host-adapter.py"), str(source),
                       "--write", "--only", name, "--companion-base", revisions["jcompanion"]]
            subprocess.run(command, check=True, timeout=120)
        for path in areas:
            resolve(repo, path, env, host)
        if provider_sources.is_file():
            # Source inputs passed the frozen manifest before changing Cargo's graph.
            subprocess.run([sys.executable, str(provider_sources), "--refresh-hashes"],
                           cwd=repo, env=env, check=True, timeout=120)
        if name in {"anvil", "forge"}:
            if hashes is None:
                hashes = {owner: source_hash(source / owner, revisions[owner], output)
                          for owner in ("jagent", "jcompanion", "jterm_core")}
            update_gtk_packaging(repo, revisions, hashes, source, packaging_env)
        archive_core = repo / "scripts/package-shared-core.sh"
        if archive_core.is_file():
            subprocess.run([str(archive_core), str(source / "jterm_core")], cwd=repo,
                           env=packaging_env, check=True, timeout=120)
        if name in BASELINE["APP_LOCKS"]:
            subprocess.run([sys.executable, str(repo / "tools/check-host-bundle.py")],
                           cwd=repo, check=True, timeout=120)
        verify_source_pins(repo, env)
        revisions[name] = commit_candidate(repo, originals[name]["head"])

    record = BASELINE["inventory"](source, revisions)
    for name, pins in record["shared_pins"].items():
        if set(pins) != {revisions[name]}:
            raise ValueError(f"{name}: candidate lock graphs did not converge")
    for project in PIN_ORDER[1:]:
        for path in locks[project]:
            with (source / project / path).open("rb") as lock:
                packages = BASELINE["tomllib"].load(lock)["package"]
            agents = [package for package in packages if package["name"] == "jagent"]
            revision = revisions["jagent"]
            expected = f"git+https://github.com/beamiter/jagent.git?rev={revision}#{revision}"
            if agents and (len(agents) != 1 or agents[0].get("source") != expected):
                raise ValueError(f"{project}/{path}: jagent is not pinned to the one candidate revision")
    save_json(output / "candidate.json", record)
    print(output / "candidate.json")


def verify(directory):
    source = directory / "source"
    record = json.loads((directory / "candidate.json").read_text())
    revisions = {name: row["commit"] for name, row in record["repositories"].items()}
    if set(revisions) != set(PIN_ORDER):
        raise ValueError("candidate must identify all nine repositories")
    for name, revision in revisions.items():
        repo = source / name
        if git(repo, "rev-parse", "HEAD").decode().strip() != revision:
            raise ValueError(f"{name}: checkout HEAD differs from the candidate")
        if git(repo, "status", "--porcelain=v1", "--untracked-files=all"):
            raise ValueError(f"{name}: candidate checkout has changed files")
    if BASELINE["inventory"](source, revisions) != record:
        raise ValueError("candidate production lock graphs changed")
    for name, pins in record["shared_pins"].items():
        if set(pins) != {revisions[name]}:
            raise ValueError(f"{name}: candidate dependencies diverge")
    env = dict(os.environ, CARGO_NET_OFFLINE="true", PYTHONDONTWRITEBYTECODE="1")
    rustc = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
    for name in PIN_ORDER:
        repo = source / name
        for path in candidate_locks(repo, name):
            subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version=1",
                            "--filter-platform", host,
                            "--manifest-path", str(path.with_name("Cargo.toml"))],
                           cwd=repo, env=env, stdout=subprocess.DEVNULL, check=True, timeout=300)
        if name in BASELINE["APP_LOCKS"]:
            subprocess.run([sys.executable, str(repo / "tools/check-host-bundle.py")],
                           cwd=repo, env=env, check=True, timeout=120)
        verify_source_pins(repo, env)
        if git(repo, "status", "--porcelain=v1", "--untracked-files=all"):
            raise ValueError(f"{name}: verification changed the candidate")
    print(f"Verified nine clean candidate checkouts and their locked dependency graphs: {directory}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=BASELINE["CORE"].parent)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--output", type=Path)
    mode.add_argument("--verify", type=Path, metavar="CANDIDATE_DIRECTORY")
    args = parser.parse_args()
    if args.verify:
        verify(args.verify.resolve(strict=True))
    else:
        stage(args.root.resolve(strict=True), args.output.resolve())


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
