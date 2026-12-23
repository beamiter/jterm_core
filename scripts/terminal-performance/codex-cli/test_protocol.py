"""Offline tests. These do not open a window or start Codex."""

import hashlib
import unittest
from unittest.mock import patch

from protocol import (
    GUARD_MS,
    MODES,
    TIMEOUT_MS,
    cases,
    cli_args,
    evaluate,
    pause_modes,
    schedule,
    user_request,
)
from report import stats, summarize, verify_inputs

MS = 1_000_000


def request(at, text):
    return user_request(
        {
            "input": [
                {"role": "user", "content": [{"type": "input_text", "text": text}]}
            ]
        },
        at,
    )


class Measurements(unittest.TestCase):
    def test_counterbalanced_comparisons(self):
        apps = ["xterm", "aether", "anvil"]
        trials = list(schedule(apps, MODES, 3))
        self.assertEqual(len(set(trials)), 27)
        for app in apps:
            modes = [mode for name, _, mode in trials if name == app]
            self.assertEqual(set(modes[::3]), set(MODES))
        self.assertEqual(cases("immediate"), cases("fast"))
        self.assertEqual(cli_args("immediate"), cli_args("standard"))
        self.assertEqual(
            cli_args("fast"), ["-c", "disable_paste_burst=true", *cli_args("immediate")]
        )
        self.assertEqual(cases("standard")[1][-1], cases("immediate")[0][-1])

    def test_delay_sweep_is_default_only(self):
        modes = pause_modes("0,50,1500")
        self.assertEqual([cases(m)[0][1] for m in modes], [0, 50, 1500])
        for m in modes:
            self.assertEqual(cli_args(m), cli_args("standard"))
            self.assertEqual(cases(m)[0][-1], cases("immediate")[0][-1])
        for bad in ("-1", "3.5", "0,00", "fast", ""):
            with self.assertRaises(ValueError):
                pause_modes(bad)

    def test_only_final_user_message(self):
        body = {
            "input": [
                {
                    "role": "user",
                    "content": [{"type": "input_text", "text": "benchmark"}],
                },
                {
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": "ok"}],
                },
                {"role": "user", "content": [{"type": "input_text", "text": "abc"}]},
            ]
        }
        self.assertEqual(user_request(body, 17), request(17, "abc"))
        self.assertEqual(
            request(17, "abc")["sha256"], hashlib.sha256(b"abc").hexdigest()
        )

    def test_complete_interval_and_duplicate(self):
        start = 10 * MS
        enter = 20 * MS
        case = dict(
            start_ns=start,
            enter_ns=enter,
            stop_ns=enter + (TIMEOUT_MS + 2) * MS,
            text="abc",
        )
        setup = request(start - 1, "benchmark")
        valid = request(enter + MS, "abc")
        wrong = request(enter + MS, "acb")
        extra = {**valid, "types": ["input_text", "input_image"]}
        for events, result in [
            ([], "timeout"),
            ([valid], "exact"),
            ([wrong], "mismatch"),
            ([extra], "mismatch"),
            ([valid, valid], "duplicate"),
            ([valid, wrong], "duplicate"),
            ([request(enter - 1, "abc")], "premature"),
            ([request(enter + TIMEOUT_MS * MS + 1, "abc")], "late"),
            ([request(enter + TIMEOUT_MS * MS, "abc")], "exact"),
        ]:
            with self.subTest(result=result):
                observed = evaluate(case, [setup, *events])
                self.assertEqual(observed["result"], result)
                self.assertEqual(observed["match"], result == "exact")
                self.assertEqual(observed["extra_requests"], max(0, len(events) - 1))

    def test_reject_retry_or_missing_post_guard(self):
        text = cases("fast")[0][-1]
        start, flush, enter = 2 * MS, 3 * MS, 3 * MS
        posts = [request(MS, "benchmark"), request(4 * MS, text)]
        attempt = dict(
            gap_ms=0,
            pause_ms=0,
            text=text,
            sent=128,
            start_ns=start,
            flushed_ns=flush,
            enter_ns=enter,
            stop_ns=(4 + GUARD_MS) * MS,
            send_ms=1.0,
            settle_ms=0.0,
        )
        attempt.update(evaluate(attempt, posts))
        row = dict(
            app="xterm",
            round=1,
            mode="fast",
            cli_args=cli_args("fast"),
            bursts=[attempt],
            requests=posts,
            enters_ns=[enter],
            status="ok",
            exec_ns=0,
            codex_ms=1.0,
        )
        verify_inputs(row)
        with self.assertRaisesRegex(ValueError, "Return"):
            verify_inputs({**row, "enters_ns": [enter, enter + MS]})
        with self.assertRaisesRegex(ValueError, "wrong CLI"):
            verify_inputs({**row, "cli_args": cli_args("standard")})
        with self.assertRaisesRegex(ValueError, "duplicate watch"):
            verify_inputs(
                {**row, "bursts": [{**attempt, "stop_ns": attempt["stop_ns"] - 1}]}
            )
        with self.assertRaisesRegex(ValueError, "inconsistent request"):
            verify_inputs({**row, "requests": [*posts, posts[-1]]})

    def test_missing_is_distinct_from_timeout(self):
        row = dict(
            app="xterm",
            mode="standard",
            status="timeout",
            bursts=[
                dict(
                    result="timeout",
                    gap_ms=5,
                    extra_requests=0,
                    match=False,
                    settle_ms=1800,
                )
            ],
        )
        result = summarize("xterm", "standard", [row])
        self.assertEqual(
            (result["attempted"], result["timeout"], result["missing"]), (1, 1, 1)
        )
        self.assertIsNone(result["enter_to_post_ms"])
        self.assertEqual(stats(range(1, 21)), (10.5, 19))


class Injection(unittest.TestCase):
    def test_return_uses_last_flush_and_never_retries(self):
        # The driver dependencies are only needed for this test. The verifier and
        # protocol tests also run on hosts without a local X11 installation.
        try:
            import bench
        except ModuleNotFoundError as exc:
            if exc.name in ("PIL", "numpy", "psutil"):
                self.skipTest(f"Missing optional driver dependency {exc.name}")
            raise
        for offsets, wait, expected in [
            ([], 1800, "timeout"),
            ([50], 0, "exact"),
            ([50, 1020], 0, "duplicate"),
        ]:
            with self.subTest(expected=expected):
                events = []
                clock = 0
                enters = []
                text = "x" * 128

                class FakeX:
                    def text(self, *_):
                        nonlocal clock
                        clock = 831 * MS
                        return 0, clock

                    def key(self, key):

                        if key != "\r":
                            raise AssertionError("Unexpected key")
                        enters.append(clock)
                        return clock

                def sleep(seconds):
                    nonlocal clock
                    clock += round(seconds * 1e9)
                    if enters and len(events) < len(offsets):
                        scheduled = enters[0] + offsets[len(events)] * MS
                        if clock >= scheduled:
                            events.append(request(scheduled, text))

                with (
                    patch.object(bench, "now", lambda: clock),
                    patch.object(bench.time, "sleep", sleep),
                ):
                    attempt = bench.submit(FakeX(), events, 0, wait, text)
                self.assertEqual(enters, [(831 + wait) * MS])
                self.assertEqual(attempt["result"], expected)
                self.assertEqual(attempt["settle_ms"], wait)


if __name__ == "__main__":
    unittest.main()
