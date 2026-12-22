#!/usr/bin/env python3
"""Local SimpleTree stream for the Vim workbench open/refresh/close test."""

import json
import sys
import time
from pathlib import Path


def emit(kind, request, **fields):
    print(json.dumps(dict(type=kind, id=request.get("id", 0), **fields)), flush=True)


for raw in sys.stdin:
    message = json.loads(raw)
    if message["type"] == "ping":
        emit("pong", message, protocol_version=1, capabilities=[])
    elif message["type"] == "list":
        emit("list_chunk", message, entries=[], done=False)
        time.sleep(1.1)
        entry = dict(name="main.txt", path=str(Path(message["path"]) / "main.txt"), is_dir=False)
        emit("list_chunk", message, entries=[entry], done=True)
    elif message["type"] == "shutdown":
        break
    else:
        emit("ok", message)
