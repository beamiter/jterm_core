#!/usr/bin/env python3
"""Verify an extracted desktop CI delivery against its expected source commit."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import tarfile


COMMIT = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"[0-9a-f]{64}")
DEB_BINARIES = ("tauri-terminal-lab", "aether-terminal-host")


def require(test, message):
    if not test:
        raise ValueError(message)


def no_duplicate_keys(items):
    record = dict(items)
    require(len(record) == len(items), "duplicate JSON receipt field")
    return record


def direct_file(directory, name):
    require(isinstance(name, str) and Path(name).name == name and name not in {"", ".", ".."},
            "invalid artifact filename")
    path = directory / name
    require(path.is_file() and not path.is_symlink(), f"missing or linked artifact {name}")
    return path


def read_json(path):
    return json.loads(path.read_text(), object_pairs_hook=no_duplicate_keys)


def stream_digest(stream):
    digest = sha256()
    while chunk := stream.read(1024 * 1024):
        digest.update(chunk)
    return digest.hexdigest()


def verify_checksum(directory, artifact, checksum, expected):
    parts = direct_file(directory, checksum).read_text().strip().split(maxsplit=1)
    require(len(parts) == 2 and DIGEST.fullmatch(parts[0]) and parts[1].removeprefix("*") == artifact.name,
            "checksum receipt does not name the delivered file")
    with artifact.open("rb") as contents:
        digest = stream_digest(contents)
    require(digest == parts[0], "artifact SHA256 differs from its checksum receipt")
    if expected:
        require(digest == expected, "artifact SHA256 differs from the supplied digest")
    return digest


def verify_relocatable(args):
    candidates = sorted(args.directory.glob(f"{args.app}-*.tar.gz"))
    require(len(candidates) == 1, "supply a directory with one matching relocatable archive")
    archive = direct_file(args.directory, candidates[0].name)
    checksum = verify_checksum(args.directory, archive, archive.name + ".sha256", args.expected_sha256)
    prefix = archive.name.removesuffix(".tar.gz")
    binary = f"{prefix}/bin/{args.app}"
    with tarfile.open(archive, "r:gz") as package:
        identity_path = f"{prefix}/share/doc/{args.app}/BUILDINFO"
        members = package.getnames()
        require(members.count(identity_path) == members.count(binary) == 1,
                "missing or duplicate build identity or executable in relocatable archive")
        build_info = package.getmember(identity_path)
        require(build_info.isfile() and build_info.size <= 8192, "invalid archive build identity")
        fields = {}
        with package.extractfile(build_info) as source:
            for line in source.read().decode().splitlines():
                name, separator, value = line.partition("=")
                require(separator and name not in fields, "invalid BUILDINFO record")
                fields[name] = value
        require(fields["git_commit"] == args.source_commit, "relocatable source commit differs")
        require(prefix == f"{args.app}-{fields['version']}-{fields['target']}",
                "relocatable archive name differs from BUILDINFO")
        executable = package.getmember(binary)
        require(executable.isfile() and executable.mode & 0o100, "missing executable in relocatable archive")
        with package.extractfile(executable) as source:
            executable_sha = stream_digest(source)
    return dict(kind="relocatable-release-bundle", artifact=archive.name, artifact_sha256=checksum,
                binary_sha256=executable_sha, version=fields["version"], target=fields["target"])


def verify_installed(args):
    receipt = read_json(direct_file(args.directory, "provenance.json"))
    require(receipt["schema"] == f"{args.app}-tested-executable/v1", "unexpected executable receipt")
    require(receipt["repository"] == f"beamiter/{args.app}" and receipt["source_commit"] == args.source_commit,
            "installed executable source identity differs")
    require(receipt["binary"] == args.app and receipt["build_profile"] == "release" and
            receipt["artifact_kind"] == "standalone-executable" and
            receipt["installed_build_identity_verified"] is True and
            receipt["native_job_gates_before_export"] == "success", "missing installed executable gate")
    binary = direct_file(args.directory, args.app)
    checksum = verify_checksum(args.directory, binary, "SHA256SUMS", args.expected_sha256)
    require(receipt["binary_sha256"] == checksum, "receipt binary digest differs")
    with binary.open("rb") as contents:
        require(contents.read(4) == b"ELF", "installed executable is not ELF")
    if args.app == "ember":
        identities = direct_file(args.directory, "binary-identity.txt").read_text().splitlines()
        require(len(identities) == 2 and all(line.split() and line.split()[0] == checksum for line in identities),
                "Ember installed/build identities differ")
    return dict(kind="standalone-installed-release-executable", artifact=binary.name,
                artifact_sha256=checksum, run_id=receipt["run_id"])


def deb_binary_digests(deb):
    expected = {f"usr/bin/{binary}" for binary in DEB_BINARIES}
    found = {}
    process = subprocess.Popen(["dpkg-deb", "--fsys-tarfile", deb], stdout=subprocess.PIPE)
    try:
        with tarfile.open(fileobj=process.stdout, mode="r|*") as filesystem:
            for member in filesystem:
                name = member.name[2:] if member.name.startswith("./") else member.name
                if name not in expected:
                    continue
                binary = Path(name).name
                require(member.isfile() and member.mode & 0o100 and binary not in found,
                        f"invalid Debian executable {binary}")
                with filesystem.extractfile(member) as contents:
                    found[binary] = stream_digest(contents)
        while process.stdout.read(1024 * 1024):
            pass
        require(process.wait() == 0, "Debian filesystem could not be decoded")
    finally:
        process.stdout.close()
        if process.poll() is None:
            process.terminate()
            process.wait()
    return found


def verify_deb(args):
    receipt = read_json(direct_file(args.directory, "provenance.json"))
    require(receipt["schema"] == "aether-linux-deb-qa/v1" and receipt["repository"] == "beamiter/aether" and
            receipt["source_commit"] == args.source_commit, "unexpected Debian QA receipt")
    require(receipt["build_profile"] == "debug" and receipt["production_release"] is False and
            receipt["lifecycle_exit_code"] == 0, "missing Debian QA lifecycle gate")
    install = read_json(direct_file(args.directory, "lifecycle.json"))
    rollback = read_json(direct_file(args.directory, "workspace-rollback.json"))
    raw = [json.loads(line, object_pairs_hook=no_duplicate_keys)
           for line in direct_file(args.directory, "lifecycle.jsonl").read_text().splitlines() if line.strip()]
    require(len(raw) == 2 and install in raw and rollback in raw and
            install["case"] == "INSTALL.LINUX.DEB.001" and rollback["case"] == "WORKSPACE.ROLLBACK.001",
            "Debian lifecycle receipts differ from their raw records")
    require(all(install[key] is True for key in ("clean_install", "upgraded", "rolled_back", "terminfo_restored"))
            and rollback["incompatible_database_unchanged"] is True and rollback["independent_backup_restored"] is True,
            "missing Debian install, upgrade or rollback result")
    deb = direct_file(args.directory, receipt["package"])
    require(deb.suffix == ".deb", "expected a Debian package")
    checksum = verify_checksum(args.directory, deb, "SHA256SUMS", args.expected_sha256)
    require(checksum == receipt["package_sha256"] == install["candidate_package_sha256"],
            "Debian receipt package digest differs")
    for name, expected in (("Package", "aether-terminal"), ("Version", receipt["package_version"]),
                           ("Architecture", receipt["architecture"])):
        require(subprocess.check_output(["dpkg-deb", "--field", deb, name], text=True).strip() == expected,
                f"Debian {name} differs from its receipt")
    require(install["candidate_version"] == receipt["package_version"], "Debian receipt version differs")
    binaries = deb_binary_digests(deb)
    require(set(binaries) == set(DEB_BINARIES) and binaries == install["candidate_binaries_sha256"] and
            rollback["candidate_sha256"] == binaries["tauri-terminal-lab"] and
            rollback["previous_sha256"] == install["previous_binaries_sha256"]["tauri-terminal-lab"],
            "Debian binary digests differ from their lifecycle receipts")
    return dict(kind="debug-debian-qa-candidate", artifact=deb.name, artifact_sha256=checksum,
                binaries=binaries, version=receipt["package_version"], run_id=receipt["run_id"])


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "Supply the expected source commit and, optionally, a separately recorded payload SHA256. "
        "The command reads package metadata, checksums and retained receipts offline."
    ))
    parser.add_argument("directory", type=Path, help="extracted CI delivery directory")
    parser.add_argument("--app", choices=("aether", "anvil", "ember", "forge", "frost"), required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--expected-sha256", help="trusted digest of the package, archive or executable")
    args = parser.parse_args()
    try:
        require(args.directory.is_dir(), "artifact directory unavailable")
        require(COMMIT.fullmatch(args.source_commit), "supply a full lowercase source commit")
        require(args.expected_sha256 is None or DIGEST.fullmatch(args.expected_sha256),
                "supply a full lowercase payload SHA256")
        verify = verify_deb if args.app == "aether" else verify_installed if args.app in {
            "ember", "frost"} else verify_relocatable
        result = verify(args)
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        parser.exit(1, f"{args.app}: {error}\n")
    print(json.dumps(dict(app=args.app, source_commit=args.source_commit,
                          expected_digest_supplied=args.expected_sha256 is not None, **result), indent=2))


if __name__ == "__main__":
    main()
