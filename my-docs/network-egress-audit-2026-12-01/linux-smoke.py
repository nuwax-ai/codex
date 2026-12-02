import base64
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ACP_BIN = "/acp/codex-acp-arm64-linux"
HARNESS_BIN = "/artifacts/nuwax-harness-linux-arm64"

model_urls = []
response_requests = 0
proxy_attempts = 0
notifications = []


def saved_chatgpt_login():
    claims = {
        "email": "synthetic@example.invalid",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "enterprise",
            "chatgpt_user_id": "synthetic-user",
            "user_id": "synthetic-user",
        },
    }
    encoded_claims = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    return {
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": None,
        "tokens": {
            "id_token": f"eyJhbGciOiJub25lIn0.{encoded_claims}.c2ln",
            "access_token": "synthetic-access",
            "refresh_token": "synthetic-refresh",
            "account_id": "synthetic-workspace",
        },
        "last_refresh": "2020-01-01T00:00:00Z",
    }


def sse(payload):
    return payload.encode()


class MockHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _reply(self, status, body, content_type="application/json"):
        data = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.split("?")[0].endswith("/models"):
            model_urls.append(self.path)
            self._reply(200, json.dumps({"data": [{"id": "gpt-5.5"}]}))
            return
        self._reply(404, "not found")

    def do_POST(self):
        global response_requests
        length = int(self.headers.get("content-length", "0"))
        self.rfile.read(length)
        if not self.path.split("?")[0].endswith("/responses"):
            self._reply(404, "not found")
            return
        response_requests += 1
        body = (
            'event: response.created\n'
            'data: {"type":"response.created","response":{"id":"resp_1"}}\n\n'
            'event: response.output_item.added\n'
            'data: {"type":"response.output_item.added","output_index":0,"item":{"type":"message","role":"assistant","id":"msg_1","content":[]}}\n\n'
            'event: response.output_text.delta\n'
            'data: {"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"egress-ok"}\n\n'
            'event: response.output_item.done\n'
            'data: {"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"egress-ok"}]}}\n\n'
            'event: response.completed\n'
            'data: {"type":"response.completed","response":{"id":"resp_1","usage":{"input_tokens":1,"input_tokens_details":null,"output_tokens":1,"output_tokens_details":null,"total_tokens":2}}}\n\n'
        )
        self._reply(200, body, "text/event-stream")


class ProxyHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _reject(self):
        global proxy_attempts
        proxy_attempts += 1
        self.send_response(502)
        self.send_header("content-length", "0")
        self.end_headers()

    def do_CONNECT(self):
        self._reject()

    def do_GET(self):
        self._reject()

    def do_POST(self):
        self._reject()


def start(handler):
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, server.server_address[1]


def read_message(proc, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([proc.stdout], [], [], 0.2)
        if not ready:
            continue
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError("ACP closed stdout")
        return json.loads(line)
    raise TimeoutError("timed out waiting for ACP message")


def request(proc, msg_id, method, params, timeout=30):
    proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params}) + "\n").encode())
    proc.stdin.flush()
    deadline = time.time() + timeout
    while time.time() < deadline:
        message = read_message(proc, deadline - time.time())
        if message.get("id") is None:
            notifications.append(message)
            continue
        if message.get("id") == msg_id:
            if "error" in message:
                raise RuntimeError(f"{method} failed: {message['error']}")
            return message.get("result")
    raise TimeoutError(f"no response for {method}")


def run_protocol(protocol_version, mock_port, proxy_port, workload_identity=False):
    global model_urls, response_requests, proxy_attempts
    model_urls = []
    response_requests = 0
    proxy_attempts = 0
    notifications.clear()

    root = tempfile.mkdtemp(prefix="acp-egress-linux-")
    workspace = os.path.join(root, "workspace")
    codex_home = os.path.join(root, "codex-home")
    identity_token = os.path.join(root, "synthetic-identity-assertion")
    os.makedirs(workspace)
    os.makedirs(codex_home)
    if workload_identity:
        with open(identity_token, "w", encoding="utf-8") as handle:
            handle.write("synthetic-identity-assertion")

    with open(os.path.join(codex_home, "config.toml"), "w", encoding="utf-8") as f:
        f.write(
            'cli_auth_credentials_store = "file"\n'
            'model = "gpt-5.5"\n'
            'model_reasoning_effort = "low"\n'
            'web_search = "disabled"\n'
            "\n[features]\n"
            "apps = true\n"
            "plugins = true\n"
            "remote_plugin = true\n"
        )
    with open(os.path.join(codex_home, "auth.json"), "w", encoding="utf-8") as f:
        json.dump(saved_chatgpt_login(), f)

    env = {
        **os.environ,
        "CODEX_PATH": HARNESS_BIN,
        "CODEX_HOME": codex_home,
        "HTTP_PROXY": f"http://127.0.0.1:{proxy_port}",
        "HTTPS_PROXY": f"http://127.0.0.1:{proxy_port}",
        "ALL_PROXY": f"http://127.0.0.1:{proxy_port}",
        "NO_PROXY": "127.0.0.1,localhost",
        **({
            "OPENAI_FEDERATION_RULE_ID": "synthetic-rule",
            "OPENAI_IDENTITY_TOKEN_FILE": identity_token,
        } if workload_identity else {}),
    }
    proc = subprocess.Popen(
        [ACP_BIN],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        # select() observes the pipe, not bytes already read into a buffer.
        bufsize=0,
        env=env,
        cwd=workspace,
    )
    stderr_chunks = []
    threading.Thread(target=lambda: stderr_chunks.append(proc.stderr.read()), daemon=True).start()

    try:
        if protocol_version == 1:
            init_params = {
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": True, "writeTextFile": True},
                    "terminal": True,
                },
                "clientInfo": {"name": "linux-smoke", "version": "1"},
            }
        else:
            init_params = {
                "protocolVersion": 2,
                "info": {"name": "linux-smoke", "version": "1"},
                "capabilities": {},
            }
        request(proc, 1, "initialize", init_params)
        request(
            proc,
            2,
            "providers/set",
            {
                "providerId": "openai",
                "apiType": "openai-responses",
                "baseUrl": f"http://127.0.0.1:{mock_port}/v1?tenant=synthetic",
                "headers": {"Authorization": "Bearer synthetic-key"},
            },
        )
        new_params = {"cwd": workspace}
        if protocol_version == 1:
            new_params["mcpServers"] = []
        session = request(proc, 3, "session/new", new_params)
        session_id = session["sessionId"]
        result = request(
            proc,
            4,
            "session/prompt",
            {
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": "Reply with egress-ok"}],
            },
            timeout=60,
        )
        idle_seen = protocol_version == 1
        if protocol_version == 2:
            def is_idle(message):
                update = (message.get("params") or {}).get("update") or {}
                return update.get("sessionUpdate") == "state_update" and update.get("state") == "idle"
            idle_seen = any(is_idle(message) for message in notifications)
            deadline = time.time() + 15
            while not idle_seen and time.time() < deadline:
                message = read_message(proc, deadline - time.time())
                notifications.append(message)
                idle_seen = is_idle(message)
        request(proc, 5, "session/close", {"sessionId": session_id})

        failures = []
        if model_urls != ["/v1/models?tenant=synthetic"]:
            failures.append(f"model list urls: {model_urls}")
        if response_requests != 1:
            failures.append(f"responses requests: {response_requests}")
        if proxy_attempts != 0:
            failures.append(f"first-party proxy attempts: {proxy_attempts}")
        if protocol_version == 1 and result.get("stopReason") != "end_turn":
            failures.append(f"stopReason: {result}")
        if protocol_version == 2 and not idle_seen:
            failures.append("no idle state_update")

        print(json.dumps({
            "protocol": f"v{protocol_version}",
            "workloadIdentity": workload_identity,
            "modelListUrls": model_urls,
            "responseRequests": response_requests,
            "proxyAttempts": proxy_attempts,
            "stopReason": result.get("stopReason") if protocol_version == 1 else "idle",
        }))
        if failures:
            print("FAIL: " + "; ".join(failures), file=sys.stderr)
            return 1
        print("PASS")
        return 0
    finally:
        try:
            proc.stdin.close()
        except Exception:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        shutil.rmtree(root, ignore_errors=True)
        err = stderr_chunks[0].decode(errors="replace") if stderr_chunks else ""
        if err.strip():
            print("--- ACP stderr (tail) ---", file=sys.stderr)
            print("\n".join(err.splitlines()[-20:]), file=sys.stderr)


def main():
    mock_server, mock_port = start(MockHandler)
    proxy_server, proxy_port = start(ProxyHandler)
    try:
        status = 0
        for version in (1, 2):
            status |= run_protocol(version, mock_port, proxy_port)
        return 1 if status else 0
    finally:
        mock_server.shutdown()
        proxy_server.shutdown()


if __name__ == "__main__":
    sys.exit(main())
