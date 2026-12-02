#!/usr/bin/env python3
"""Keep one AT-SPI connection to an owned GUI in a private palette fixture."""
from collections import deque
import importlib.util
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
path = Path(__file__).resolve().parent.parent / 'eva-draft/creation/gtk_ui.py'
spec = importlib.util.spec_from_file_location('palette_observer_support', path)
support = importlib.util.module_from_spec(spec)
spec.loader.exec_module(support)
root = support.private_environment(os.environ, display=True)
pid = int(sys.argv[1])
support.require(pid > 0, 'invalid target process')
environment = Path(f'/proc/{pid}/environ').read_bytes().split(b'\0')
support.require(f'XDG_RUNTIME_DIR={root}'.encode() in environment, 'target is outside the private runtime')
support.require(os.environ.get('AT_SPI_BUS_ADDRESS', '').startswith('unix:'), 'private AT-SPI address missing')

import gi

gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, GLib

Atspi.init()
context = GLib.MainContext.default()
desktop = Atspi.get_desktop(0)
# Children and states are read through the live bus. Immutable names, roles
# and interfaces can stay cached across requests.
mask = Atspi.Cache(Atspi.Cache.DEFAULT & ~(Atspi.Cache.STATES | Atspi.Cache.CHILDREN))
print(json.dumps({'ready': True, 'pid': pid}), flush=True)
for line in sys.stdin:
    support.require(len(line) <= 4096, 'observer request exceeds its bound')
    request = json.loads(line)
    started = time.monotonic_ns()
    for _ in range(64):
        if not context.iteration(False):
            break
    applications = 0
    found = []
    visited = 0
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is None or app.get_process_id() != pid:
            continue
        applications += 1
        support.require(applications == 1, 'multiple applications claim the target process')
        app.set_cache_mask(mask)
        pending = [app]
        dialog = None
        while pending:
            node = pending.pop()
            if node is None:
                continue
            visited += 1
            support.require(visited <= 4096, 'unexpectedly large accessibility tree')
            try:
                if (node.get_role() == Atspi.Role.DIALOG and node.get_name() == request['palette']
                        and node.get_state_set().contains(Atspi.StateType.SHOWING)):
                    dialog = node
                    break
                pending.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
            except GLib.Error:
                continue
        if dialog is None:
            continue
        pending = deque([dialog])
        editor_found = False
        while pending:
            node = pending.popleft()
            if node is None:
                continue
            visited += 1
            support.require(visited <= 4096, 'unexpectedly large palette accessibility tree')
            try:
                states = node.get_state_set()
                showing = states.contains(Atspi.StateType.SHOWING)
                editable = states.contains(Atspi.StateType.EDITABLE)
                focused = states.contains(Atspi.StateType.FOCUSED)
                name = node.get_name()
                role = node.get_role_name()
                if showing and ((editable and focused) or role == 'list item' or name in (request['palette'], 'Ask Eva')):
                    text = None
                    if editable:
                        iface = node.get_text_iface()
                        text = Atspi.Text.get_text(iface, 0, Atspi.Text.get_character_count(iface))
                    found.append({'pid': pid, 'name': name, 'role': role,
                                  'showing': True, 'focused': focused, 'editable': editable, 'text': text})
                    editor_found |= editable and focused
                if editor_found and request['state'] != 'filtered':
                    break
                pending.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
            except GLib.Error:
                continue
    finished = time.monotonic_ns()
    print(json.dumps({'pid': pid, 'application_found': applications == 1, 'nodes': found,
                      'started_ns': started, 'finished_ns': finished, 'visited_nodes': visited}), flush=True)
