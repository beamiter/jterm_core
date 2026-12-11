"""Exact deterministic input load, not an idle presentation benchmark."""
import hashlib

ROWS = 256
COLUMNS = 120
SYMBOLS = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ0123456789"

def payload(marker):
    rows = []
    for index in range(ROWS):
        prefix = f"burst-{marker:06x}-{index:03d} ".encode("ascii")
        repeat = SYMBOLS[(marker + index) % len(SYMBOLS):]
        padding = (repeat + SYMBOLS * 3)[:COLUMNS-len(prefix)]
        rows.append(prefix + padding + b"\r\n")
    return b"".join(rows)

def descriptor(value):
    return {"bytes": len(value), "sha256": hashlib.sha256(value).hexdigest(),
            "lines": ROWS, "columns_before_crlf": COLUMNS}
