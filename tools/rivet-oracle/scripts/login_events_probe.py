#!/usr/bin/env python3
"""Observe the pinned server's synchronous login callbacks, without changing admission."""
import json
import subprocess
import sys
import zipfile

from player_admission_probe import denied, profile
from server_network_probe import ORACLE, connect, join, login, paper_classpath, require, server


def install(root):
    classes = root / "classes"
    source = ORACLE / "src/java/LoginEventsProbe.java"
    subprocess.run(["javac", "-proc:none", "-cp", paper_classpath(), "-d", classes, source],
                   check=True)
    plugins = root / "plugins"
    plugins.mkdir()
    with zipfile.ZipFile(plugins / "LoginEventsProbe.jar", "w") as jar:
        jar.writestr("plugin.yml", "name: LoginEventsProbe\nversion: '1'\n"
                     "api-version: '26.2'\nmain: rivet.oracle.LoginEventsProbe\n")
        for path in classes.rglob("*.class"):
            jar.write(path, path.relative_to(classes))


def capture():
    output = None

    def prepare(root):
        nonlocal output
        install(root)
        output = root / "login-events.tsv"

    files = {
        "banned-players.json": json.dumps([profile("RivetBanned")]),
        "whitelist.json": json.dumps([profile("RivetProbe")]),
        "ops.json": json.dumps([{**profile("RivetOp"), "level": 1, "bypassesPlayerLimit": False}]),
    }
    with server(None, {"max-players": 1, "white-list": "true"},
                files=files, prepare_paper=prepare) as port:
        denied(port, "RivetBanned")
        denied(port, "RivetVisitor")
        with connect(port) as player:
            login(player, port, "RivetProbe")
            join(player, listed=True)
            denied(port, "RivetOp")
        data = output.read_bytes()
    require(len(data.splitlines()) == 17, f"incomplete callback trace: {data!r}")
    sys.stdout.buffer.write(data)


if __name__ == "__main__":
    capture()
