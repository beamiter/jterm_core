#!/usr/bin/env python3
"""Run the shared native pixel probe with 100,000 generated lines by default.

All five frontends run through wheel-up with the same assertions. Scrollbar
and session-boundary checks belong to the full native CLI reading suite and
are explicitly excluded from this probe's recorded scope. Timings include
input dispatch and screenshot overhead on an Xvfb software display.
"""
from importlib import import_module


def main(argv=None):
    return import_module("native-cli-reading-smoke").main(argv, long_history=True)


if __name__ == '__main__':
    main()
