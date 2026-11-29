#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare two Copperline save states for the same machine.

usage: tools/compare-states.py A.clstate B.clstate

Two runs that reach the same emulated instant write the same file except
for one field: the wall-clock time the state was saved, `saved_at_unix` in
the clear-text META chunk. Counting differing bytes cannot tell that field
from a byte of machine state, and the field itself differs in none, one or
several bytes depending on the two times. This blanks that one value and
compares everything else, lengths included: the container header, the
machine descriptor, the rest of the metadata, and the compressed machine
body.

Exit status: 0 when the states match, 1 when they do not, 2 when a file is
not a save state this script can read. The layout is described in
docs/internals/savestate.md ("File format").

Give both runs the same paths: a state records the path of each inserted
disk image.
"""

import struct
import sys

MAGIC = b"CLSSTATE"
CHUNK_HEADER = 16
STREAMED = 0xFFFF_FFFF_FFFF_FFFF
TIME_KEY = b"\xadsaved_at_unix"  # MessagePack fixstr of 13 bytes
# MessagePack unsigned integers: the marker and the bytes that follow it.
UINT_WIDTHS = {0xCC: 1, 0xCD: 2, 0xCE: 4, 0xCF: 8}


class NotAState(Exception):
    """The file does not have the framing of a save state."""


def chunk_end(data, pos):
    """Return the offset just past the chunk whose header starts at `pos`."""
    if pos + CHUNK_HEADER > len(data):
        raise NotAState("truncated chunk header")
    (length,) = struct.unpack_from("<Q", data, pos + 8)
    pos += CHUNK_HEADER
    if length != STREAMED:
        if pos + length > len(data):
            raise NotAState("truncated chunk payload")
        return pos + length
    # A run of blocks, each a u32 length and that many bytes, ended by a
    # zero-length block.
    while True:
        if pos + 4 > len(data):
            raise NotAState("truncated chunk block")
        (block,) = struct.unpack_from("<I", data, pos)
        pos += 4 + block
        if block == 0:
            return pos


def blank_save_time(meta):
    """Return the META chunk with the value of `saved_at_unix` removed.

    Raises NotAState when the field is not where a state keeps it, so that a
    change of format fails the comparison instead of passing it.
    """
    start = meta.find(TIME_KEY)
    if start < 0 or meta.find(TIME_KEY, start + 1) >= 0:
        raise NotAState("META chunk without exactly one saved_at_unix")
    value = start + len(TIME_KEY)
    if value >= len(meta):
        raise NotAState("META chunk ends inside saved_at_unix")
    marker = meta[value]
    if marker <= 0x7F:  # positive fixint: the marker is the value
        width = 0
    elif marker in UINT_WIDTHS:
        width = UINT_WIDTHS[marker]
    else:
        raise NotAState("saved_at_unix is not an unsigned integer")
    return meta[:value] + meta[value + 1 + width :]


def sections(data):
    """Split a state into its named parts, the save time blanked."""
    if data[: len(MAGIC)] != MAGIC or len(data) < 12:
        raise NotAState("no CLSSTATE magic")
    parts = [("header", data[:12])]
    pos = 12
    if data[pos : pos + 4] != b"DESC":
        raise NotAState("no DESC chunk after the header")
    end = chunk_end(data, pos)
    parts.append(("descriptor", data[pos:end]))
    pos = end
    # The metadata chunk is optional: version 81 states have none.
    if data[pos : pos + 4] == b"META":
        end = chunk_end(data, pos)
        parts.append(("metadata", blank_save_time(data[pos:end])))
        pos = end
    parts.append(("machine body", data[pos:]))
    return parts


def compare(a, b):
    """Return a list of differences between two states' bytes."""
    found = []
    parts_a, parts_b = sections(a), sections(b)
    names_a = [name for name, _ in parts_a]
    names_b = [name for name, _ in parts_b]
    if names_a != names_b:
        return [f"different sections: {names_a} against {names_b}"]
    for (name, left), (_, right) in zip(parts_a, parts_b):
        if left == right:
            continue
        if len(left) != len(right):
            found.append(f"{name}: {len(left)} bytes against {len(right)}")
            continue
        first = next(i for i in range(len(left)) if left[i] != right[i])
        count = sum(1 for x, y in zip(left, right) if x != y)
        found.append(f"{name}: {count} bytes differ, the first at offset {first} of the section")
    return found


def main(argv):
    if len(argv) != 3:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    try:
        with open(argv[1], "rb") as f:
            a = f.read()
        with open(argv[2], "rb") as f:
            b = f.read()
        differences = compare(a, b)
    except (OSError, NotAState) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    if differences:
        for line in differences:
            print(line)
        return 1
    print("same machine: only the save time may differ")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
