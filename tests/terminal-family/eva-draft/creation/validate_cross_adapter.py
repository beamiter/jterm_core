#!/usr/bin/env python3
"""Validate one real creation/recovery/adoption report across distinct products."""
import argparse
import importlib.util
import json
from pathlib import Path

spec = importlib.util.spec_from_file_location("cross_adapter_creation_gate", Path(__file__).with_name("validate_creation.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def validate(report_path, inputs_path, source, target):
    record = gate.read_json(report_path)
    gate.require(record.get("unit_test_fixture") is not True,
                 "unit-only fabricated evidence cannot pass actual cross-adapter acceptance")
    gate.require(source != target and record.get("app") == source,
                 "cross-adapter acceptance requires the requested distinct source product")
    cross = record.get("cross_adapter", {})
    gate.require(cross.get("target_app") == target and cross.get("passed") is True,
                 "report lacks the requested cross-adapter adoption")
    gate.require(record.get("restart_mode") == "both", "cross-adapter acceptance requires coordinator crash recovery")
    inputs = gate.family.load_inputs(inputs_path)
    observed = gate.validate_case(report_path, record, inputs, inputs_path)
    return {"schema": "jterm-cross-adapter-creation/v1", "passed": True,
            "source": source, "target": target, "case": observed["case"],
            "task_id": cross["saved_task_id"], "workspace_id": cross["workspace_id"],
            "task_provider_starts": 0, "coordinator_requests": 1,
            "report": str(report_path), "report_sha256": gate.digest(report_path)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--inputs", type=Path, required=True)
    parser.add_argument("--source", choices=gate.family.APPS, required=True)
    parser.add_argument("--target", choices=gate.family.APPS, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        result = validate(args.report, args.inputs, args.source, args.target)
    except (ValueError, RuntimeError, OSError, KeyError, TypeError, IndexError) as error:
        result = {"schema": "jterm-cross-adapter-creation/v1", "passed": False, "error": str(error)}
    gate.runner.write_json(args.output, result)
    print(json.dumps(result))
    return int(not result["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
