"""Run inside a disposable Linux container with --network none and NET_RAW."""
import errno
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import socket
import socketserver
import struct
import subprocess
import threading
import time

ROOT = Path("/audit")
BINARY = ROOT / "bundle/nuwax-harness"
STRACE = ROOT / "tools/usr/bin/strace"
ROOT_OUT = ROOT / os.environ.get("AUDIT_OUTPUT", "evidence")
MODEL = "audit-model"
TCP_PORT = 18080
MODEL_HOST = "gateway.audit.test"


class Resolver(socketserver.BaseRequestHandler):
    def handle(self):
        packet, sock = self.request
        offset = 12
        labels = []
        while packet[offset]:
            length = packet[offset]
            labels.append(packet[offset + 1:offset + 1 + length].decode("ascii"))
            offset += length + 1
        name = ".".join(labels).lower()
        query_type, _ = struct.unpack_from("!HH", packet, offset + 1)
        record("dns", f"{name} type={query_type}")
        known = name == MODEL_HOST
        answer = known and query_type == 1
        response = packet[:2] + struct.pack("!HHHHH", 0x8180 if known else 0x8183, 1, answer, 0, 0)
        response += packet[12:offset + 5]
        if answer:
            response += bytes.fromhex("c00c000100010000000000047f000001")
        sock.sendto(response, self.client_address)


class Gateway(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, content_type, body):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        record("gateway", "GET " + self.path)
        self.respond("application/json", json.dumps({"object": "list", "data": [{"id": MODEL}]}).encode())

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        record("gateway", "POST " + self.path)
        if self.path != "/v1/chat/completions":
            self.send_error(404)
            return
        base = {"id": "audit", "object": "chat.completion.chunk", "created": 1, "model": MODEL}
        frames = [
            dict(base, choices=[{"index": 0, "delta": {"role": "assistant", "content": "AUDIT_OK"}, "finish_reason": None}]),
            dict(base, choices=[{"index": 0, "delta": {}, "finish_reason": "stop"}],
                 usage={"prompt_tokens": 4, "completion_tokens": 1, "total_tokens": 5}),
        ]
        body = "".join("data: " + json.dumps(frame) + "\n\n" for frame in frames) + "data: [DONE]\n\n"
        self.respond("text/event-stream", body.encode())


def record(kind, message):
    with (current / f"{kind}.log").open("a") as file:
        file.write(message + "\n")


def capture(raw, file, stop):
    file.write(struct.pack("<IHHIIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1))
    while not stop.is_set():
        try:
            packet, address = raw.recvfrom(65535)
        except TimeoutError:
            continue
        if address[2] == socket.PACKET_OUTGOING:
            continue
        ts = time.time_ns() // 1000
        file.write(struct.pack("<IIII", ts // 1000000, ts % 1000000, len(packet), len(packet)))
        file.write(packet)


def tui(command, env, with_prompt):
    master, slave = pty.openpty()
    # Set a real terminal size for the initial redraw.
    import fcntl
    import termios
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    if with_prompt:
        command.append("Return the requested marker without tools.")
    process = subprocess.Popen(command, cwd=work, env=env, stdin=slave, stdout=slave, stderr=slave,
                               start_new_session=True)
    os.close(slave)
    output = bytearray()
    started = time.monotonic()
    quit_sent = False
    while time.monotonic() < started + 16:
        if not quit_sent and time.monotonic() > started + 8:
            os.write(master, b"\x03")
            quit_sent = True
        if not select.select([master], [], [], .1)[0]:
            continue
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                break
            raise
        output.extend(chunk)
    os.close(master)
    if process.poll() is None:
        process.terminate()
    process.wait(timeout=5)
    return process.returncode, bytes(output)


def app_server(command, env, feedback=False):
    process = subprocess.Popen(command, cwd=work, env=env, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    requests = [
        {"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "egress_audit", "version": "0.1.0"}}},
        {"method": "initialized"},
        {"id": 2, "method": "thread/start", "params": {}},
    ]
    if feedback:
        requests[2] = {"id": 2, "method": "feedback/upload",
                       "params": {"classification": "audit_synthetic", "includeLogs": False}}
    for request in requests:
        process.stdin.write(json.dumps(request).encode() + b"\n")
    process.stdin.flush()
    output = bytearray()
    deadline = time.monotonic() + 15
    sent_turn = False
    pending = b""
    while time.monotonic() < deadline:
        if not select.select([process.stdout], [], [], .2)[0]:
            continue
        chunk = os.read(process.stdout.fileno(), 65536)
        if not chunk:
            break
        output.extend(chunk)
        lines = (pending + chunk).split(b"\n")
        pending = lines.pop()
        for line in lines:
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if feedback and msg.get("id") == 2:
                deadline = min(deadline, time.monotonic() + 1)
            if not feedback and msg.get("id") == 2 and "result" in msg and not sent_turn:
                thread_id = msg["result"]["thread"]["id"]
                turn = {
                    "id": 3, "method": "turn/start", "params": {"threadId": thread_id,
                        "input": [{"type": "text", "text": "Return marker without tools.", "text_elements": []}]},
                }
                process.stdin.write(json.dumps(turn).encode() + b"\n")
                process.stdin.flush()
                sent_turn = True
            if msg.get("method") == "turn/completed":
                deadline = min(deadline, time.monotonic() + 2)
    tail, _ = process.communicate(timeout=10)
    return process.returncode, bytes(output) + tail


def run(case, args, disable_updates=False):
    global current, work
    current = ROOT_OUT / case
    current.mkdir()
    home = Path("/home") / f"home-{case}"
    work = home / "work"
    harness_home = home / "harness"
    work.mkdir(parents=True)
    harness_home.mkdir()
    settings = ['approval_policy = "never"', 'sandbox_mode = "read-only"']
    source = os.environ.get("AUDIT_PROVIDER_SOURCE", "config")
    if source == "config":
        settings += [f'model = "{MODEL}"', 'model_provider = "audit_gateway"']
    if disable_updates:
        settings.append("check_for_update_on_startup = false")
    if case == "feedback-disabled":
        settings += ['[feedback]', 'enabled = false']
    if case == "doctor-invalid-config":
        settings.append('model = [')
    if source == "config":
        settings += [
            '[model_providers.audit_gateway]', 'name = "Audit Gateway"',
            f'base_url = "http://{MODEL_HOST}:{TCP_PORT}/v1"', 'wire_api = "chat"',
            'api_key = "synthetic-key"', 'request_max_retries = 0', 'stream_max_retries = 0',
        ]
    settings += [f'[projects."{work}"]', 'trust_level = "trusted"']
    (harness_home / "config.toml").write_text("\n".join(settings) + "\n")
    env = {
        "HOME": str(home), "NUWAX_HOME": str(harness_home), "PATH": "/usr/bin:/bin:/usr/local/bin",
        "TERM": "xterm-256color", "LANG": "C.UTF-8", "CODEX_INSTALL_SOURCE": "npm_nuwax",
        "NUWAX_BASE_URL": f"http://{MODEL_HOST}:{TCP_PORT}/v1", "NUWAX_WIRE_API": "chat",
        "NUWAX_API_KEY": "synthetic-key", "NUWAX_MODEL": MODEL,
        "NUWAX_REQUEST_MAX_RETRIES": "0", "NUWAX_STREAM_MAX_RETRIES": "0",
    }
    if source == "config":
        env = {key: value for key, value in env.items() if not key.startswith("NUWAX_") or key == "NUWAX_HOME"}
    command = [str(BINARY), *args]
    if case == "sensor-control":
        command = [
            "/usr/local/bin/python", "-c",
            "import socket; socket.getaddrinfo('gateway.audit.test', 18080); "
            "s=socket.socket(); print(s.connect_ex(('192.0.2.1',443)))",
        ]
    if STRACE.is_file():
        command = [str(STRACE), "-f", "-qq", "-e", "trace=connect,sendto,sendmsg,sendmmsg", "-s", "0",
                   "-o", str(current / "syscalls.log"), *command]
    raw = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3))
    raw.bind(("lo", 0))
    raw.settimeout(.1)
    stop = threading.Event()
    try:
        with (current / "loopback.pcap").open("wb") as file:
            collector = threading.Thread(target=capture, args=(raw, file, stop))
            collector.start()
            try:
                if case.startswith("tui"):
                    code, output = tui(command, env, with_prompt=case != "tui-idle")
                elif case == "app-server" or case.startswith("feedback-"):
                    code, output = app_server(command, env, feedback=case.startswith("feedback-"))
                else:
                    process = subprocess.run(command, cwd=work, env=env, stdout=subprocess.PIPE,
                                             stderr=subprocess.STDOUT, timeout=20)
                    code, output = process.returncode, process.stdout
            finally:
                stop.set()
                collector.join()
    finally:
        raw.close()
    (current / "output.log").write_bytes(output)
    summary = f"exit={code} marker={'AUDIT_OK' in output.decode(errors='replace')}"
    (current / "status.txt").write_text(summary + "\n")
    print(case, summary, flush=True)


if __name__ == "__main__":
    assert STRACE.is_file(), "Install strace into /audit/tools first"
    assert socket.if_nameindex() == [(1, "lo")], "Container must have only a loopback interface"
    Path("/etc/resolv.conf").write_text("nameserver 127.0.0.1\noptions timeout:1 attempts:1\n")
    for server in [socketserver.ThreadingUDPServer(("127.0.0.1", 53), Resolver),
                   ThreadingHTTPServer(("127.0.0.1", TCP_PORT), Gateway)]:
        threading.Thread(target=server.serve_forever, daemon=True).start()
    ROOT_OUT.mkdir()
    for scenario, args, updates_off in [
        ("sensor-control", [], False),
        ("version", ["--version"], False),
        ("exec", ["exec", "--skip-git-repo-check", "--json", "Return marker without tools."], False),
        ("tui-idle", ["--no-alt-screen"], False),
        ("tui-turn", ["--no-alt-screen"], False),
        ("tui-updates-off", ["--no-alt-screen"], True),
        ("doctor-updates-off", ["doctor", "--json"], True),
        ("app-server", ["app-server", "--stdio"], False),
        ("doctor-network-only", ["doctor", "--network-only", "--json"], True),
        ("doctor-invalid-config", ["doctor", "--json"], True),
        ("feedback-default", ["app-server", "--stdio"], False),
        ("feedback-disabled", ["app-server", "--stdio"], False),
    ]:
        selected = os.environ.get("AUDIT_CASES", "").split(",")
        if selected == [""] or scenario in selected:
            run(scenario, args, updates_off)
