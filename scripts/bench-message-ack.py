#!/usr/bin/env python3
"""Compare durable chat acknowledgement latency between two release Agent builds."""

import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter

from smoke import Agent, pair, ports, require, wait_for


def trial(binary, history):
    args = argparse.Namespace(agent=binary, timeout=15, web_dir=None)
    with TemporaryDirectory(prefix="lanlink-bench-") as directory:
        root = Path(directory)
        a_http, a_tcp, b_http, b_tcp = ports(4)
        sender = Agent("A", args, root, a_http, a_tcp)
        recipient = Agent("B", args, root, b_http, b_tcp)
        try:
            recipient.argv.append("--no-mdns")
            recipient.start()
            sender.argv.extend(["--no-mdns", "--peer", f"{recipient.id}@127.0.0.1:{b_tcp}"])
            sender.start()
            pair(sender, recipient, right_discovers_left=False)

            with (
                closing(sqlite3.connect(sender.data_dir / "lanlink.sqlite3", isolation_level=None)) as sent,
                closing(sqlite3.connect(recipient.data_dir / "lanlink.sqlite3", isolation_level=None)) as received,
            ):
                # Prepare already acknowledged history outside the timed interval.
                template = json.dumps({
                    "peer_id": recipient.id, "body": "Past message " * 10,
                    "created_at": 0, "direction": "outgoing", "status": "sent",
                })
                sent.execute(
                    """
                    WITH RECURSIVE ids(n) AS (
                        SELECT 1 WHERE ?>0 UNION ALL SELECT n+1 FROM ids WHERE n<?
                    )
                    INSERT INTO messages SELECT CAST(n AS TEXT), ?,
                        json_set(?, '$.id', CAST(n AS TEXT)) FROM ids
                    """,
                    (history, history, recipient.id, template),
                )

                def message(connection, message_id):
                    row = connection.execute(
                        "SELECT value FROM messages WHERE id=?", (message_id,),
                    ).fetchone()
                    return json.loads(row[0]) if row else None

                body = "LANLink benchmark message"
                start = perf_counter()
                created = sender.request("POST", "/messages", payload={
                    "peer_id": recipient.id, "body": body,
                })
                outgoing = wait_for(
                    "durable acknowledgement", lambda: message(sent, created["id"]),
                    lambda row: row is not None and row["status"] == "sent",
                    args.timeout, interval=0.001,
                )
                elapsed = perf_counter() - start
                incoming = message(received, created["id"])
                require(outgoing["body"] == body and outgoing["direction"] == "outgoing"
                        and outgoing["peer_id"] == recipient.id,
                        f"Unexpected sender output: {outgoing!r}")
                require(incoming is not None and incoming["body"] == body
                        and incoming["direction"] == "incoming"
                        and incoming["status"] == "sent" and incoming["peer_id"] == sender.id,
                        f"Unexpected recipient output: {incoming!r}")
                return elapsed * 1000
        finally:
            sender.stop()
            recipient.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--history", type=int, default=99_000)
    parser.add_argument("--trials", type=int, default=7)
    args = parser.parse_args()
    if not 0 <= args.history < 100_000 or args.trials < 1:
        parser.error("history must be in 0..99999 and trials must be positive")
    paths = [args.baseline.resolve(strict=True), args.candidate.resolve(strict=True)]
    samples = [[], []]
    for run in range(args.trials):
        for index in (run % 2, 1 - run % 2):
            samples[index].append(trial(paths[index], args.history))
    for name, values in zip(("baseline", "candidate"), samples):
        print(f"{name}: median={median(values):.2f} ms, "
              f"range={min(values):.2f}–{max(values):.2f} ms, "
              f"runs={[round(value, 2) for value in values]}")
    print(f"{median(samples[0]) / median(samples[1]):.2f}x at {args.history} history rows")


if __name__ == "__main__":
    main()
