"""Deterministic private software Wayland input/marker cohort."""
KEYS = (("a", 30, 0x13579B), ("b", 48, 0x2468AC), ("c", 46, 0x5AA5C3))
WARMUP = 3
MEASURED = 24
def samples():
    yield from KEYS
    for i in range(MEASURED):
        key, code, _ = KEYS[i % len(KEYS)]
        yield key, code, (0x740000 + i * 0x1039) & 0xffffff
