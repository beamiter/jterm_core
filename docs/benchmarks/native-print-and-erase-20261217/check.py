"""Rebuild the workloads and validate the archived redraw measurements."""
import json
from pathlib import Path
import runpy
import zipfile

HERE = Path(__file__).resolve().parent
checks = runpy.run_path(str(HERE.parent / "native-and-hosted-redraw-20261217/check.py"))
prior = HERE.parent / "native-and-hosted-redraw-20261217/binaries.sha256"


def binaries(path):
    return {name: digest for digest, name in (line.split() for line in path.read_text().splitlines())}


if __name__ == "__main__":
    builds = binaries(HERE / "binaries.sha256")
    for probe in ("peer", "native"):
        if builds[f"baseline/{probe}"] != binaries(prior)[f"candidate/{probe}"]:
            raise ValueError("Baseline does not match the prior checkpoint")
    with zipfile.ZipFile(HERE / "measurements.zip") as archive:
        for cpu in (6, 28):
            for suite, count in [("cursor", 4), ("edits", 5), ("control", 16)]:
                name = f"{suite}-{cpu}.json"
                data = json.loads(archive.read(name))
                control = suite == "control"
                if (data["cpu"] != cpu or len(data["cases"]) != count or not data["tracked"]
                        or data["suite"] != ("all" if control else suite)
                        or (data["trials"], data["mib"]) != ((8, 4) if control else (12, 6))
                        or ("ghostty" in data["binaries"]) == control):
                    raise ValueError(f"Unexpected panel {name}")
                for build in ("baseline", "candidate"):
                    if data["binaries"][build] != builds[f"{build}/peer"]:
                        raise ValueError(f"Wrong {build} digest")
                print(name, checks["VERIFY"](data))
            for lane in ("native", "ordinary"):
                checks["native_samples"](HERE / f"{lane}-{cpu}.csv")
