#!/usr/bin/env python3
"""Exhaustively check the bounded incoming checkpoint and publication model."""

from collections import deque
from dataclasses import dataclass, replace

CHUNK = 2
COLLISION = b"existing user file"


@dataclass(frozen=True)
class State:
    offset: int = 0
    acknowledged: int = 0
    synced: int = 0
    partial: bytes | None = b""
    destination: bytes | None = None
    verified: bool = False
    status: str = "receiving"


def reconcile(state: State, partial: bytes | None) -> State:
    if partial is None or len(partial) < state.offset:
        return replace(state, partial=None, synced=0, verified=False, status="failed")
    return replace(
        state, partial=partial[:state.offset], synced=state.offset, verified=False
    )


def transitions(state: State, source: bytes, expected: bytes):
    if state.status != "receiving":
        if state.partial is not None:
            if state.status == "completed":
                # Failed cleanup leaves the published file and its record intact for a retry.
                yield state
            yield replace(state, partial=None, synced=0)
        return

    partial = state.partial
    assert partial is not None
    yield reconcile(state, partial)
    yield reconcile(state, partial[:state.synced])

    boundary = min(state.offset + CHUNK, len(source))
    for end in range(len(partial) + 1, boundary + 1):
        yield replace(state, partial=partial + source[len(partial):end])
    if len(partial) == boundary and boundary > state.offset:
        yield replace(state, synced=boundary)
        if state.synced == boundary:
            yield replace(state, offset=boundary)
    if state.offset > state.acknowledged:
        yield replace(state, acknowledged=state.offset)

    if state.offset == len(expected):
        if partial == expected:
            yield replace(state, verified=True)
        else:
            yield replace(state, status="failed")
    if state.verified:
        if state.destination is None:
            yield replace(state, destination=partial)
        elif state.destination == expected:
            yield replace(state, status="completed")
        else:
            yield replace(state, status="failed")


def check(source: bytes, expected: bytes, destination: bytes | None) -> tuple[int, int]:
    initial = State(destination=destination)
    seen = {initial}
    pending = deque([initial])
    edge_count = 0
    while pending:
        state = pending.popleft()
        assert 0 <= state.acknowledged <= state.offset <= len(source), state
        assert state.offset == len(source) or state.offset % CHUNK == 0, state
        if state.status == "receiving":
            assert state.partial is not None, state
            assert state.offset <= state.synced <= len(state.partial), state
            assert state.partial == source[:len(state.partial)], state
        if state.status == "completed":
            assert state.offset == len(expected) and state.destination == expected, state
        if destination is not None:
            assert state.destination == destination, state

        for successor in transitions(state, source, expected):
            edge_count += 1
            assert successor.offset >= state.offset, (state, successor)
            if state.status == "completed":
                assert successor.status == "completed", (state, successor)
            if successor not in seen:
                seen.add(successor)
                pending.append(successor)
    can_complete = any(state.status == "completed" for state in seen)
    assert can_complete == (source == expected and destination in (None, expected))
    return len(seen), edge_count


def check_reconciliation() -> int:
    cases = 0
    for offset in range(5):
        for length in [None, *range(5)]:
            partial = None if length is None else bytes(range(length))
            result = reconcile(State(offset=offset), partial)
            assert result.offset == offset
            if partial is None or len(partial) < offset:
                assert result.status == "failed" and result.partial is None
            else:
                assert result.status == "receiving" and result.partial == partial[:offset]
            cases += 1
    return cases


if __name__ == "__main__":
    states = edges = 0
    for size in range(5):
        expected = bytes(range(size))
        sources = (expected, b"?" + expected[1:]) if size else (expected,)
        for source in sources:
            for destination in (None, expected, COLLISION):
                count, edge_count = check(source, expected, destination)
                states += count
                edges += edge_count
    print(f"Checked {states} reachable states, {edges} transitions, "
          f"and {check_reconciliation()} checkpoint reconciliation cases.")
