"""Track private measurement children adopted after their GUI parent exits."""

import ctypes
import os
from pathlib import Path
import signal
import time


PR_SET_CHILD_SUBREAPER = 36
PR_GET_CHILD_SUBREAPER = 37


def enable_subreaper():
    """Keep orphaned fixture descendants under this collector on Linux."""
    library = ctypes.CDLL(None, use_errno=True)
    prctl = library.prctl
    prctl.restype = ctypes.c_int
    if prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        failure = ctypes.get_errno()
        raise OSError(failure, os.strerror(failure))
    enabled = ctypes.c_int()
    if prctl(PR_GET_CHILD_SUBREAPER, ctypes.byref(enabled), 0, 0, 0) != 0:
        failure = ctypes.get_errno()
        raise OSError(failure, os.strerror(failure))
    if enabled.value != 1:
        raise RuntimeError('private resource collector did not become a subreaper')
    return True


def child_identity(pid):
    """Read one known child's PPID and immutable process birth marker."""
    # A process name need not be UTF-8. Decode only the numeric fields.
    fields = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')', 1)[1].split()
    return {'pid': pid, 'parent_pid': int(fields[1]), 'start_ticks': fields[19].decode('ascii')}


def owned_child_pids():
    """Enumerate this process's direct children, including adopted helpers."""
    children = set()
    candidates = children
    for thread in Path('/proc/self/task').iterdir():
        try:
            children.update(int(pid) for pid in (thread / 'children').read_text().split())
        except FileNotFoundError:
            if not thread.exists():
                continue
            # Linux without CONFIG_PROC_CHILDREN requires a process census
            # during sampling and teardown. Match the RSS collector's bound.
            candidates = children.copy()
            for path in Path('/proc').iterdir():
                if path.name.isdecimal():
                    candidates.add(int(path.name))
                    if len(candidates) > 65536:
                        raise RuntimeError('process census exceeds safety limit')
            break
    owned = []
    for pid in sorted(candidates):
        try:
            if child_identity(pid)['parent_pid'] == os.getpid():
                owned.append(pid)
        except (FileNotFoundError, ProcessLookupError):
            continue
        except PermissionError:
            # Unrelated processes can restrict stat access. Never silently
            # lose a child already identified by a task's children file.
            if pid in children:
                raise
    return owned


def reap_owned_helpers(timeout=3):
    """Stop and reap only direct children still owned after the GUI has exited.

    The caller must wait for its GUI before invoking this teardown. A detached
    helper's own children can be adopted after it exits, so discover them until
    the bounded teardown completes. Signal delivery uses pidfds bound to the
    recorded process birth, never executable names or environment matching.
    """
    if not 0 < timeout <= 60:
        raise ValueError('helper cleanup timeout must be greater than zero and at most 60 seconds')
    records = {}
    descriptors = {}
    began = time.monotonic()
    term_deadline = began + timeout
    kill_deadline = term_deadline + timeout
    try:
        children = owned_child_pids()
        while children and time.monotonic() < kill_deadline:
            for pid in children:
                if pid in records:
                    continue
                try:
                    identity = child_identity(pid)
                    if identity['parent_pid'] != os.getpid():
                        continue
                    descriptor = os.pidfd_open(pid)
                    if child_identity(pid) != identity:
                        os.close(descriptor)
                        raise RuntimeError('owned helper identity changed while opening pidfd')
                except (FileNotFoundError, ProcessLookupError):
                    continue
                record = dict(identity, term_sent=False, kill_sent=False, reaped=False)
                records[pid] = record
                descriptors[pid] = descriptor
                try:
                    waited, status = os.waitpid(pid, os.WNOHANG)
                    if waited:
                        record.update(reaped=True, wait_status=status,
                                      exit_code=os.waitstatus_to_exitcode(status))
                    else:
                        signal.pidfd_send_signal(descriptor, signal.SIGTERM)
                        record['term_sent'] = True
                except ProcessLookupError:
                    pass

            now = time.monotonic()
            pending = [pid for pid, record in records.items() if not record['reaped']]
            for pid in pending:
                record = records[pid]
                try:
                    waited, status = os.waitpid(pid, os.WNOHANG)
                    if waited:
                        record.update(reaped=True, wait_status=status,
                                      exit_code=os.waitstatus_to_exitcode(status))
                        continue
                    if now >= term_deadline and not record['kill_sent']:
                        identity = child_identity(pid)
                        if identity != {key: record[key] for key in ('pid', 'parent_pid', 'start_ticks')}:
                            raise RuntimeError('owned helper identity changed before forced cleanup')
                        signal.pidfd_send_signal(descriptors[pid], signal.SIGKILL)
                        record['kill_sent'] = True
                except ProcessLookupError:
                    pass
            # Without CONFIG_PROC_CHILDREN each census scans all of /proc.
            # Poll known helpers directly until one exits, then rediscover
            # any newly adopted descendants before declaring success.
            if any(pid not in records or records[pid]['reaped'] for pid in children):
                children = owned_child_pids()
            else:
                deadline = term_deadline if now < term_deadline else kill_deadline
                time.sleep(min(.02, max(0, deadline - time.monotonic())))
        remaining = owned_child_pids() if children else []
        return {'helpers': list(records.values()),
                'forced': any(row['kill_sent'] for row in records.values()),
                'remaining': remaining}
    finally:
        for descriptor in descriptors.values():
            os.close(descriptor)
