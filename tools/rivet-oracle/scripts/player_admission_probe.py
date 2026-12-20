#!/usr/bin/env python3
"""Paper 26.2 PlayerList admission and duplicate lifecycle over loopback TCP.

Run run_player_admission_probe.sh DIR to regenerate, --live RIVET_BIN for
Paper twins + differential, or --replay RIVET_BIN for recorded replay.
The test server's lists contain only local fixture profiles. UTC makes
SimpleDateFormat's display of expiring bans reproducible across hosts.
"""
import hashlib
import json
import sys
import time
import uuid

from server_network_probe import (
    FIXTURES, HOST, configure, connect, hello, join, login, login_finished, packet,
    read_exact, read_length, require, server, status, transcript, varint,
)


def profile(name):
    # Input to the server's stored lists. The expected profile on the wire is
    # always captured from Paper itself, as in the status probe.
    digest = hashlib.md5(("OfflinePlayer:" + name).encode(), usedforsecurity=False)
    return {"uuid": str(uuid.UUID(bytes=digest.digest(), version=3)), "name": name}


def denied(port, name):
    with connect(port) as sock:
        hello(sock, port, name)
        frame = read_exact(sock, read_length(sock))
        require(frame[0] == 0, f"{name}: expected login_disconnect before compression: {frame!r}")
        require(sock.recv(1) == b"", f"{name}: disconnect did not close socket")
        return frame


def play_disconnect(sock, *, placed):
    # A placed player still has the remainder of the play join burst in flight.
    # A configuration rejection must be the *first* packet after switching to play.
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        body = packet(sock)
        if body[0] == 32:
            require(sock.recv(1) == b"", "play disconnect did not close socket")
            return body
        require(placed, f"unexpected play packet before disconnect: {body[:80]!r}")
    raise ValueError("no duplicate disconnect")


def capture(binary):
    rows = {}
    print("player bans, whitelist, capacity and configuration recheck", file=sys.stderr)
    users = [
        {**profile("RivetBanned"), "expires": "forever"},
        {**profile("RivetTemp"), "reason": "Test <&> snowman \u2603",
         "expires": "2099-02-03 04:05:06 +0100"},
        {**profile("RivetProbe"), "reason": "expired", "expires": "2001-01-01 00:00:00 +0000"},
    ]
    files = {
        "banned-players.json": json.dumps(users),
        "whitelist.json": json.dumps([profile("RivetProbe"), profile("RivetOther")]),
        "ops.json": json.dumps([{**profile("RivetOp"), "level": 1, "bypassesPlayerLimit": False}]),
    }
    with server(binary, {"max-players": 1, "white-list": "true"}, files=files) as port:
        rows["banned.default"] = denied(port, "RivetBanned")
        rows["banned.expiration"] = denied(port, "RivetTemp")
        rows["whitelist.default"] = denied(port, "RivetVisitor")
        with connect(port) as first, connect(port) as second:
            rows["expired.login"], _ = login(first, port, "RivetProbe")
            rows["whitelist.login"], _ = login(second, port, "RivetOther")
            join(first, listed=True)
            configure(second, listed=True)
            rows["full.configuration"] = play_disconnect(second, placed=False)
            rows["full.login"] = denied(port, "RivetOther")
            rows["full.operator"] = denied(port, "RivetOp")
            rows["full.before_duplicate"] = denied(port, "RivetProbe")
            rows["full.original"] = status(port)

    print("whitelist and IP ban precedence", file=sys.stderr)
    files = {
        "whitelist.json": json.dumps([profile("RivetProbe")]),
        "banned-ips.json": json.dumps([{"ip": HOST, "reason": "Loopback only",
                                        "expires": "2099-02-03 04:05:06 +0000"}]),
        "spigot.yml": "messages:\n  whitelist: '&cListed players only'\n",
    }
    with server(binary, {"max-players": 0, "white-list": "true"}, files=files) as port:
        rows["whitelist.before_ip"] = denied(port, "RivetVisitor")
        rows["ip.before_full"] = denied(port, "RivetProbe")

    print("duplicate configuration race and replacement of a live player", file=sys.stderr)
    with server(binary, {}) as port:
        with connect(port) as first, connect(port) as raced:
            rows["first.login"], session = login(first, port, "RivetProbe")
            rows["raced.login"], _ = login(raced, port, "RivetProbe")
            join(first, listed=True)
            configure(raced, listed=True)
            rows["duplicate.configuration"] = play_disconnect(raced, placed=False)
            rows["duplicate.original"] = status(port)
            with connect(port) as replacement:
                hello(replacement, port, "RivetProbe")
                compression = read_exact(replacement, read_length(replacement))
                require(compression == b"\x03" + varint(256), "replacement missed compression")
                rows["duplicate.compression"] = compression
                rows["duplicate.play"] = play_disconnect(first, placed=True)
                rows["replacement.login"], next_session = login_finished(replacement, "RivetProbe")
                require(session == next_session, "replacement lost shared server session")
                join(replacement, listed=True)
                rows["replacement.listed"] = status(port)
    require(len(rows) == 20, f"incomplete capture: {list(rows)}")
    return rows


if __name__ == "__main__":
    transcript(__doc__, "run_player_admission_probe.sh", FIXTURES / "player-admission",
               "admission.jsonl", capture)
