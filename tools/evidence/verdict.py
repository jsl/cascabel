"""Check the executable line in Rattle's conditional verdict inventories."""

import re

HEADING = b"this verdict is conditional: the program's MIR keeps `main`'s contract if these axioms hold\n"


def body(data: bytes) -> bytes:
    """Check the shape of a reviewed inventory and return its exact assumptions bytes."""
    header, _, assumptions = data.partition(b"\n")
    if not re.fullmatch(rb"executable: [1-9][0-9]* bytes, hash [0-9a-f]{32}", header):
        raise ValueError("missing or malformed verdict executable header")
    if not assumptions.startswith(HEADING):
        raise ValueError("missing conditional verdict heading")
    if b"\nexecutable:" in assumptions:
        raise ValueError("repeated verdict executable header")
    return assumptions


def validate(data: bytes, executable: bytes) -> bytes:
    """Also check the generated inventory against its published executable."""
    assumptions = body(data)
    # Match of_executable in compiler/cli/rattle/src/axioms.rt. Reading the file
    # as bytes includes the zero bytes in any holes in the compiler's Rope.
    first, second = 0xcbf29ce484222325, 0x84222325cbf29ce4
    mask = (1 << 64) - 1
    for byte in executable:
        first = ((first ^ byte) * 0x100000001b3) & mask
        second = ((second ^ byte) * 0x9e3779b97f4a7c15) & mask
    expected = f"executable: {len(executable)} bytes, hash {first:016x}{second:016x}\n"
    if not data.startswith(expected.encode("ascii")):
        raise ValueError("verdict executable size or hash mismatch")
    return assumptions
