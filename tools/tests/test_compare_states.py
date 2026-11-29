# SPDX-License-Identifier: GPL-3.0-or-later
"""Check that the state comparison ignores the save time and nothing else."""

import contextlib
import importlib.util
import io
from pathlib import Path
import struct
import sys
import tempfile
import unittest


spec = importlib.util.spec_from_file_location(
    "compare_states", Path(__file__).resolve().parents[1] / "compare-states.py"
)
compare_states = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = compare_states
spec.loader.exec_module(compare_states)


def chunk(tag, payload, streamed=False):
    if not streamed:
        return tag + struct.pack("<IQ", 1, len(payload)) + payload
    blocks = struct.pack("<I", len(payload)) + payload + struct.pack("<I", 0)
    return tag + struct.pack("<IQ", 1, compare_states.STREAMED) + blocks


def u32(value):
    return b"\xce" + struct.pack(">I", value)


def state(time=u32(1_795_956_822), body=b"\x78\x01machine", media=b"disk.adf", meta=True, streamed=False):
    """A file with the framing of a save state and stand-in payloads."""
    out = b"CLSSTATE" + struct.pack("<I", 82) + chunk(b"DESC", b"A500 OCS", streamed)
    if meta:
        payload = (
            b"\x83\xadthumbnail_png\xc4\x03PNG"
            + b"\xa5media"
            + bytes([0xA0 + len(media)])
            + media
            + b"\xadsaved_at_unix"
            + time
        )
        out += chunk(b"META", payload)
    return out + body


class CompareStates(unittest.TestCase):
    def test_the_save_time_alone_is_not_a_difference(self):
        base = state()
        # One byte of the time differs, then three (a later hour), then none.
        self.assertEqual(compare_states.compare(base, state(time=u32(1_795_956_823))), [])
        self.assertEqual(compare_states.compare(base, state(time=u32(1_795_960_422))), [])
        self.assertEqual(compare_states.compare(base, state()), [])

    def test_one_machine_byte_differs_while_the_times_agree(self):
        # The case a count of differing bytes cannot tell from a clean run.
        found = compare_states.compare(state(), state(body=b"\x78\x01machinf"))
        self.assertEqual(len(found), 1)
        self.assertIn("machine body: 1 bytes differ", found[0])

    def test_a_longer_body_is_a_difference(self):
        found = compare_states.compare(state(), state(body=b"\x78\x01machine!"))
        self.assertEqual(found, ["machine body: 9 bytes against 10"])

    def test_the_rest_of_the_metadata_is_compared(self):
        found = compare_states.compare(state(), state(media=b"disc.adf"))
        self.assertEqual(len(found), 1)
        self.assertIn("metadata", found[0])

    def test_the_descriptor_is_compared(self):
        other = state().replace(b"A500 OCS", b"A500 ECS")
        found = compare_states.compare(state(), other)
        self.assertEqual(len(found), 1)
        self.assertIn("descriptor", found[0])

    def test_states_without_metadata_compare_by_body(self):
        self.assertEqual(compare_states.compare(state(meta=False), state(meta=False)), [])
        found = compare_states.compare(state(meta=False), state())
        self.assertIn("different sections", found[0])

    def test_a_streamed_chunk_and_a_small_time_are_read(self):
        a = state(time=b"\x05", streamed=True)
        b = state(time=b"\x06", streamed=True)
        self.assertEqual(compare_states.compare(a, b), [])

    def test_a_file_that_is_not_a_state_is_refused(self):
        with self.assertRaises(compare_states.NotAState):
            compare_states.compare(b"not a state at all", state())
        with self.assertRaises(compare_states.NotAState):
            compare_states.compare(state()[:20], state())

    def test_metadata_without_the_save_time_is_refused(self):
        broken = state().replace(b"saved_at_unix", b"saved_at_unit")
        with self.assertRaises(compare_states.NotAState):
            compare_states.compare(broken, broken)

    def test_the_exit_status_says_which(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = {}
            for name, data in {
                "a": state(),
                "later": state(time=u32(1_795_956_999)),
                "other": state(body=b"\x78\x01machinf"),
                "junk": b"junk",
            }.items():
                paths[name] = Path(directory) / f"{name}.clstate"
                paths[name].write_bytes(data)

            def run(left, right):
                out, err = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    status = compare_states.main(["compare-states.py", str(paths[left]), str(paths[right])])
                return status, out.getvalue(), err.getvalue()

            self.assertEqual(run("a", "later")[0], 0)
            status, out, _ = run("a", "other")
            self.assertEqual(status, 1)
            self.assertIn("machine body", out)
            status, _, err = run("a", "junk")
            self.assertEqual(status, 2)
            self.assertIn("error", err)


if __name__ == "__main__":
    unittest.main()
