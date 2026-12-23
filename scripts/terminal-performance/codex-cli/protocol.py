"""Single-Return protocol shared by the X11 driver and offline verifier."""

import hashlib
import random

MODES = ("standard", "immediate", "fast")
TIMEOUT_MS = 8000
GUARD_MS = 1000
SEED = 731
SCRIPTS = ("bench.py", "probe.py", "protocol.py", "run.sh", "runner.sh")


def pause_modes(value):
    """Separate diagnostic, with one fresh default CLI per requested pause."""
    numbers = value.split(",")
    if any(not n.isascii() or not n.isdecimal() for n in numbers):
        raise ValueError("Use comma-separated nonnegative integer pauses in ms")
    modes = [f"pause-{int(n)}" for n in numbers]
    if len(modes) != len(set(modes)):
        raise ValueError("Select each pause only once")
    return modes


def cli_args(mode):
    override = ["-c", "disable_paste_burst=true"] if mode == "fast" else []
    return [*override, "--no-daemon", "benchmark"]


def cases(mode):
    """Yield the inter-key delay, post-flush pause and exact expected bytes."""
    base = "0123456789abcdefghijklmnopqrstuv"
    if mode == "standard":
        return [(5, 1800, base * 4), (0, 1800, base[::-1] * 4)]
    # Hold the text and inter-key cadence fixed across immediate and pause cases.
    wait = int(mode[6:]) if mode.startswith("pause-") else 0
    return [(0, wait, base[::-1] * 4)]


def schedule(apps, modes, rounds):
    # Rotate which condition goes first for each app, and keep each comparison
    # close together. Round numbers are one-based in the raw data.
    rng = random.Random(SEED)
    for index in range(rounds):
        order = list(apps)
        if rounds > 1:
            rng.shuffle(order)
        for app in order:
            offset = (index + apps.index(app)) % len(modes)
            for mode in modes[offset:] + modes[:offset]:
                yield app, index + 1, mode


def user_request(body, at_ns):
    """Capture only the final synthetic user message, never HTTP headers."""
    final = next((x for x in reversed(body["input"]) if x.get("role") == "user"), {})
    content = final.get("content", [])
    text = "".join(p.get("text", "") for p in content if p.get("type") == "input_text")
    return {
        "ns": at_ns,
        "types": [part.get("type") for part in content],
        "text": text,
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
    }


def outcome(attempt, posts):
    """Classify the entire observed window, including any early or extra POST."""
    entered = attempt["enter_ns"]
    if not posts:
        return "timeout"
    if len(posts) > 1:
        return "duplicate"
    first = posts[0]
    if first["ns"] < entered:
        return "premature"
    if first["ns"] - entered > TIMEOUT_MS * 1_000_000:
        return "late"
    if first["types"] != ["input_text"] or first["text"] != attempt["text"]:
        return "mismatch"
    return "exact"


def evaluate(attempt, events):
    """Derive a verifiable result from monotonic input and HTTP timestamps."""
    posts = [p for p in events if attempt["start_ns"] <= p["ns"] <= attempt["stop_ns"]]
    status = outcome(attempt, posts)
    return {
        "result": status,
        "match": status == "exact",
        "requests": len(posts),
        "extra_requests": max(0, len(posts) - 1),
        "enter_to_post_ms": (
            round((posts[0]["ns"] - attempt["enter_ns"]) / 1e6, 3)
            if posts and posts[0]["ns"] >= attempt["enter_ns"]
            else None
        ),
    }
