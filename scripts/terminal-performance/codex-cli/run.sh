#!/bin/bash
set -eu
cd "$(dirname "$0")"
exec xvfb-run -a -s "-screen 0 1600x1000x24 -nolisten tcp" bash runner.sh "$@"
