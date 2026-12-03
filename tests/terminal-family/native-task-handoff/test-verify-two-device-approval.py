#!/usr/bin/env python3
"""Mutation checks against a separately supplied actual archive; never accesses SSH."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    verifier = Path(__file__).with_name("verify-two-device-approval.py")
    source = args.archive.resolve(strict=True)
    anchor = hashlib.sha256((source / "artifact-sha256.json").read_bytes()).hexdigest()

    def run(root, *extra):
        return subprocess.run([sys.executable, str(verifier), str(root), *extra],
                              capture_output=True, text=True, timeout=10)

    result = run(source, "--manifest-sha256", anchor)
    assert result.returncode == 0, result.stderr
    cases = ["bytes", "unsafe-reference", "duplicate-key", "missing-reference", "anchor",
             "pending", "same-machine", "provider", "release", "duplicate-controller", "decision", "image-reference"]
    with tempfile.TemporaryDirectory(prefix="two-device-evidence-mutations-") as scratch:
        for case in cases:
            root = Path(scratch) / case
            shutil.copytree(source, root)
            manifest_path = root / "artifact-sha256.json"
            manifest = json.loads(manifest_path.read_text())

            def edit(name, change):
                p = root / name
                data = json.loads(p.read_text())
                change(data)
                p.write_text(json.dumps(data))
                # Re-seal changed evidence to test semantics independently of byte hashes.
                manifest[name] = hashlib.sha256(p.read_bytes()).hexdigest()

            extra = []
            if case == "bytes":
                with (root / "receiver/remote-approval.png").open("ab") as stream:
                    stream.write(b"tampered")
            elif case == "unsafe-reference":
                manifest["../escape"] = "0" * 64
            elif case == "duplicate-key":
                manifest_path.write_text('{"x":"' + "0" * 64 + '","x":"' + "1" * 64 + '"}')
            elif case == "missing-reference":
                del manifest["receiver/remote-approval.png"]
            elif case == "anchor":
                manifest_path.write_text(manifest_path.read_text() + "\n")
                extra = ["--manifest-sha256", anchor]
            elif case == "pending":
                edit("receiver/report.json", lambda d: d["active"]["view"]["pending_approvals"].clear())
            elif case == "same-machine":
                edit("receiver/report.json", lambda d: d["remote_identity"].update(machine_sha256=d["local_identity"]["machine_sha256"]))
            elif case == "provider":
                edit("receiver/report.json", lambda d: d["provider_launch"].update(pid=d["provider_launch"]["pid"] + 1))
            elif case == "release":
                edit("receiver/report.json", lambda d: d["released"].update(control={}))
            elif case == "duplicate-controller":
                edit("receiver/report.json", lambda d: d.update(competing_attach={"Ok": {}}))
            elif case == "decision":
                edit("official-result.json", lambda d: d["native_task_external_device_handoff"].update(followup_count=2))
            elif case == "image-reference":
                edit("local-window-evidence.json", lambda d: d[0].update(image="/private/not-an-artifact.png"))
            if case not in ("duplicate-key", "anchor"):
                manifest_path.write_text(json.dumps(manifest))
            result = run(root, *extra)
            assert result.returncode == 1 and "evidence invalid:" in result.stderr, (case, result)
            print(f"rejected {case}")
    print(f"Actual archive passed; {len(cases)} mutations rejected; source untouched.")


if __name__ == "__main__":
    main()
