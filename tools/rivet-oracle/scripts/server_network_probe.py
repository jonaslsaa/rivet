#!/usr/bin/env python3
"""Paper 26.2 loopback TCP oracle for the server-list and login session.

Run via run_server_network_probe.sh DIR to regenerate, --live RIVET_BIN
for Paper twins + live differential, or --replay RIVET_BIN for offline replay.
The server config is the oracle's offline superflat fixture. Only the listener
address, port and each case's properties vary. No accounts or plugins.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import uuid
import zipfile
import zlib

ORACLE = Path(__file__).resolve().parents[1]
FIXTURES = ORACLE / "fixtures"
GOLDEN = FIXTURES / "server-network"
PAPER = "0a993450f129c4942c2a9ed45ba047412b4667cf"
HOST = "127.0.0.1"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def paper_classpath():
    run = ORACLE / "work/run"
    jar = Path(os.getenv("RIVET_PAPER_RUNTIME_JAR", run / "versions/26.2/paper-26.2.jar"))
    libraries = Path(os.getenv("RIVET_PAPER_LIBRARIES", run / "libraries"))
    with zipfile.ZipFile(jar) as archive:
        manifest = archive.read("META-INF/MANIFEST.MF").decode().splitlines()
    require("Git-Commit: " + PAPER[:7] in manifest and "Brand-Name: Paper" in manifest,
            f"{jar} is not pinned Paper {PAPER}")
    libs = sorted(libraries.rglob("*.jar"))
    require(libs, f"missing Paper libraries in {libraries}")
    return os.pathsep.join(str(path.resolve()) for path in [jar, *libs])


def paper_command():
    return ["java", "-Xms512M", "-Xmx2G", "-cp", paper_classpath(),
            "org.bukkit.craftbukkit.Main", "nogui"]


def icon(width):
    # Input only. A solid 8-bit grayscale PNG, constructed without assets.
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    header = struct.pack(">IIBBBBB", width, 64, 8, 0, 0, 0, 0)
    pixels = (b"\0" + bytes([128]) * width) * 64
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


@contextlib.contextmanager
def server(binary, properties, icon_width=None, *, files=None, prepare_paper=None):
    with tempfile.TemporaryDirectory(prefix="server-network-") as tmp:
        root = Path(tmp)
        with socket.socket() as reservation:
            reservation.bind((HOST, 0))
            port = reservation.getsockname()[1]
            settings = dict(line.split("=", 1) for line in
                            (FIXTURES / "server.properties").read_text().splitlines()
                            if line and not line.startswith("#"))
            for name in ("enable-status", "motd", "max-players", "hide-online-players"):
                settings.pop(name)
            settings.update({"server-ip": HOST, "server-port": port, **properties})
            (root / "server.properties").write_text(
                "".join(f"{k}={v}\n" for k, v in settings.items()), encoding="utf-8")
            if icon_width is not None:
                (root / "server-icon.png").write_bytes(icon(icon_width))
            for name, content in (files or {}).items():
                (root / name).write_text(content, encoding="utf-8")
            if binary:
                command = [str(binary.resolve()), "--host", HOST, "--port", str(port)]
                ready = "RIVET_READY"
            else:
                (root / "eula.txt").write_text("eula=true\n")
                (root / "config").mkdir()
                for name in ("paper-global.yml", "paper-world-defaults.yml"):
                    shutil.copyfile(FIXTURES / name, root / "config" / name)
                if prepare_paper is not None:
                    prepare_paper(root)
                command = paper_command()
                ready = "Done ("
        log = root / "boot.log"
        with log.open("wb") as output:
            proc = subprocess.Popen(command, cwd=root, env={**os.environ, "TZ": "UTC"},
                                    stdin=subprocess.PIPE,
                                    stdout=output, stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic() + 120
                while ready not in log.read_text(errors="replace"):
                    require(proc.poll() is None and time.monotonic() < deadline,
                            "server exited early or timed out at startup")
                    time.sleep(0.1)
                if not binary:
                    require(PAPER[:7] in log.read_text(), "wrong Paper boot version")
                yield port
                if binary:
                    proc.terminate()
                    proc.wait(timeout=30)
                else:
                    proc.communicate(b"stop\n", timeout=60)
                    require("All dimensions are saved" in log.read_text(),
                            "Paper did not save cleanly")
                require(proc.returncode == 0, f"server exited {proc.returncode}")
            except BaseException:
                print(log.read_text(errors="replace")[-3000:], file=sys.stderr)
                raise
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                proc.stdin.close()


def varint(n):
    data = bytearray()
    while n > 127:
        data.append(128 | (n & 127))
        n >>= 7
    data.append(n)
    return bytes(data)


def sized(payload):
    return varint(len(payload)) + payload


def read_exact(sock, n):
    data = bytearray()
    while len(data) < n:
        part = sock.recv(n - len(data))
        require(part, f"EOF after {len(data)}/{n} bytes")
        data.extend(part)
    return bytes(data)


def read_length(sock):
    length = 0
    for shift in range(0, 21, 7):
        byte = read_exact(sock, 1)[0]
        length |= (byte & 127) << shift
        if byte < 128:
            return length
    raise ValueError("invalid frame length")


def connect(port):
    return socket.create_connection((HOST, port), timeout=15)


def handshake(port, intention):
    return sized(b"\x00" + varint(776) + sized(HOST.encode()) + struct.pack(">HB", port, intention))


def status(port, disabled=False):
    with connect(port) as sock:
        sock.sendall(handshake(port, 1) + sized(b"\0"))
        if disabled:
            require(sock.recv(1) == b"", "disabled status did not close")
            return b""
        response = read_exact(sock, read_length(sock))
        require(response.startswith(b"\0") and len(response) > 2, "missing status_response")
        return response


def legacy(port, version):
    request = b"\xfe"
    if version > 0:
        request += b"\x01"
    if version == 2:
        host = struct.pack(">H", len(HOST)) + HOST.encode("utf-16-be")
        payload = b"\x4e" + host + struct.pack(">I", port)
        request += b"\xfa\0\x0b" + "MC|PingHost".encode("utf-16-be")
        request += struct.pack(">H", len(payload)) + payload
    with connect(port) as sock:
        sock.sendall(request)
        header = read_exact(sock, 3)
        require(header[0] == 255, "missing legacy disconnect")
        response = header + read_exact(sock, 2 * int.from_bytes(header[1:], "big"))
        require(sock.recv(1) == b"", "legacy ping did not close")
        return response


def hello(sock, port, name):
    sock.sendall(handshake(port, 2) + sized(b"\0" + sized(name.encode()) + bytes(16)))


def login(sock, port, name):
    hello(sock, port, name)
    compression = read_exact(sock, read_length(sock))
    require(compression == b"\x03" + varint(256), f"login compression: {compression!r}")
    return login_finished(sock, name)


def login_finished(sock, name):
    frame = read_exact(sock, read_length(sock))
    # Under threshold: declaredLength=0, id, profile id/name/properties, session id.
    require(frame[:2] == b"\0\x02" and len(frame) == 36 + len(name),
            f"unexpected login_finished: {frame!r}")
    session = uuid.UUID(bytes=frame[-16:])
    require(session.version == 4, f"invalid session UUID {session}")
    return frame[:-16] + bytes(16), session


def packet(sock):
    frame = read_exact(sock, read_length(sock))
    if frame[0] == 0:
        return frame[1:]
    length = 0
    for i, byte in enumerate(frame[:5]):
        length |= (byte & 127) << (7 * i)
        if byte < 128:
            body = zlib.decompress(frame[i+1:])
            require(len(body) == length, "wrong uncompressed packet length")
            return body
    raise ValueError("invalid compression header")


def send(sock, packet_id, body=b""):
    sock.sendall(sized(b"\0" + varint(packet_id) + body))


def information(listed):
    return sized(b"en_us") + bytes([4, 0, 1, 0, 1, 0, listed, 0])


def configure(sock, listed):
    send(sock, 3)  # login_acknowledged
    send(sock, 0, information(listed))
    while True:
        body = packet(sock)
        if body[0] == 14:  # select_known_packs
            send(sock, 7, body[1:])
        elif body[0] == 4:  # keep_alive
            send(sock, 4, body[1:])
        elif body[0] == 3:  # finish_configuration
            send(sock, 3)
            break
        elif body[0] == 2:
            raise ValueError(f"configuration disconnect: {body!r}")


def join(sock, listed):
    configure(sock, listed)
    body = packet(sock)
    require(body[0] == 49, f"missing play login: {body[:100]!r}")
    # Wait for play placement including invalidateStatus and the next tick.
    time.sleep(0.4)


def capture(binary):
    rows = {}
    print("status and legacy defaults", file=sys.stderr)
    with server(binary, {}) as port:
        rows["default"] = status(port)
        for v in range(3):
            rows[f"default.legacy.{v}"] = legacy(port, v)
    print("MOTD, server icon, player listing, cache, session lifetime", file=sys.stderr)
    properties = {"max-players": 7, "motd": r"\u00a7aRivet <&> \u2603\nSecond line"}
    with server(binary, properties, icon_width=64) as port:
        rows["configured"] = status(port)
        for v in range(3):
            rows[f"configured.legacy.{v}"] = legacy(port, v)
        with connect(port) as client:
            rows["login"], first = login(client, port, "RivetProbe")
            with connect(port) as other:
                rows["overlap"], second = login(other, port, "RivetOther")
                require(first == second, "concurrent logins got different session ids")
            join(client, listed=True)
            rows["listed"] = status(port)
            rows["listed.legacy"] = legacy(port, 0)
            send(client, 14, information(False))  # play client_information
            time.sleep(0.4)
            rows["cached"] = status(port)
            time.sleep(5.2)
            rows["anonymous"] = status(port)
        time.sleep(0.5)
        rows["departed"] = status(port)
        time.sleep(5.2)
        rows["expired"] = status(port)
        time.sleep(0.5)
        with connect(port) as client:
            rows["after_idle"], third = login(client, port, "RivetProbe")
            require(first != third, "session id survived an idle tick")
    print("hidden player sample, wrong-sized icon", file=sys.stderr)
    with server(binary, {"hide-online-players": "true"}, icon_width=32) as port:
        with connect(port) as client:
            rows["hidden.login"], _ = login(client, port, "RivetProbe")
            join(client, listed=True)
            rows["hidden"] = status(port)
    print("status disabled", file=sys.stderr)
    with server(binary, {"enable-status": "false"}) as port:
        rows["disabled"] = status(port, disabled=True)
        # Without LegacyQueryHandler these two bytes start a modern frame.
        # Signal end of input, then require EOF without a legacy response.
        with connect(port) as sock:
            sock.sendall(b"\xfe\x01")
            sock.shutdown(socket.SHUT_WR)
            reply = sock.recv(1)
            require(not reply, "disabled legacy ping sent a reply")
            rows["disabled.legacy"] = reply
    require(len(rows) == 21, f"incomplete capture: {list(rows)}")
    return rows


def serialize(rows):
    return "".join(json.dumps({"case": name, "payload": payload.hex()}) + "\n"
                   for name, payload in rows.items()).encode()


def manifest(data, producer):
    return {"paper": PAPER, "producer": producer,
            "rows": len(data.splitlines()), "sha256": hashlib.sha256(data).hexdigest()}


def compare(expected, actual):
    if expected != actual:
        for index, (a, b) in enumerate(zip(expected.splitlines(), actual.splitlines())):
            if a != b:
                raise ValueError(f"row {index}: expected {a!r}, got {b!r}")
        raise ValueError("transcript length or framing mismatch")


def transcript(description, producer, golden, filename, capture):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("out", nargs="?", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--live", type=Path)
    mode.add_argument("--replay", type=Path)
    args = parser.parse_args()
    require((args.out is not None) != bool(args.live or args.replay), "select one mode")
    if args.out:
        data = serialize(capture(None))
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / filename).write_bytes(data)
        (args.out / "manifest.json").write_text(json.dumps(manifest(data, producer), indent=2) + "\n")
        return
    data = (golden / filename).read_bytes()
    require(manifest(data, producer) == json.loads((golden / "manifest.json").read_text()),
            "network fixture provenance mismatch")
    if args.live:
        first = serialize(capture(None))
        compare(first, serialize(capture(None)))
        compare(first, data)
        print("Paper twins and recorded capture match")
    actual = serialize(capture(args.live or args.replay))
    compare(data, actual)
    tamper = bytearray(actual)
    tamper[actual.index(b'"payload": "') + len(b'"payload": "')] ^= 1
    try:
        compare(data, bytes(tamper))
    except ValueError:
        print(f"{len(data.splitlines())} rows matched, tamper detected")
    else:
        raise ValueError("tamper negative was not detected")


if __name__ == "__main__":
    transcript(__doc__, "run_server_network_probe.sh", GOLDEN, "status.jsonl", capture)
