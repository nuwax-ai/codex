import hashlib
import http.client
import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time

spec = importlib.util.spec_from_file_location(
    "smoke",
    os.environ.get(
        "SMOKE_SCRIPT",
        os.path.join(os.path.dirname(__file__), "linux-smoke.py"),
    ),
)
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)
smoke.ACP_BIN = os.environ.get("ACP_BIN", smoke.ACP_BIN)
smoke.HARNESS_BIN = os.environ.get("HARNESS_BIN", smoke.HARNESS_BIN)

redirect_status = None
source_requests = 0
target_requests = 0
body_hashes = []
source_paths = []
source_body_shapes = []


def request_shape(body):
    try:
        document = json.loads(body)
    except ValueError:
        return {"bytes": len(body), "json": False}
    messages = document.get("input", document.get("messages", []))
    return {
        "bytes": len(body),
        "keys": sorted(document),
        "messageCount": len(messages),
        "toolCount": len(document.get("tools", [])),
        "lastMessage": json.dumps(messages[-1] if messages else None)[:500],
    }


class RedirectHandler(smoke.MockHandler):
    def do_POST(self):
        global source_requests
        body = self.rfile.read(int(self.headers.get("content-length", "0")))
        source_requests += 1
        source_paths.append(self.path)
        source_body_shapes.append(request_shape(body))
        body_hashes.append(hashlib.sha256(body).hexdigest())
        self.send_response(redirect_status)
        self.send_header("Location", f"http://127.0.0.1:{target_port}/landing")
        self.send_header("Content-Length", "0")
        self.end_headers()


class LandingHandler(smoke.MockHandler):
    def do_POST(self):
        global target_requests
        self.rfile.read(int(self.headers.get("content-length", "0")))
        target_requests += 1
        self._reply(400, "unexpected landing request")

    def do_GET(self):
        self.do_POST()


def run_redirect_case(bridge, status, proxy_port):
    global redirect_status, source_requests, target_requests, body_hashes, source_paths
    global source_body_shapes
    redirect_status = status
    source_requests = 0
    target_requests = 0
    body_hashes = []
    source_paths = []
    source_body_shapes = []
    smoke.proxy_attempts = 0
    root = tempfile.mkdtemp(prefix="acp-redirect-linux-")
    workspace = os.path.join(root, "workspace")
    codex_home = os.path.join(root, "codex-home")
    logs = os.path.join(root, "logs")
    os.makedirs(workspace)
    os.makedirs(codex_home)
    os.makedirs(logs)
    with open(os.path.join(codex_home, "config.toml"), "w", encoding="utf-8") as handle:
        handle.write('model = "gpt-5.5"\nweb_search = "disabled"\n')
    with open(os.path.join(codex_home, "auth.json"), "w", encoding="utf-8") as handle:
        json.dump({
            "auth_mode": "chatgptAuthTokens",
            "OPENAI_API_KEY": None,
            "tokens": {
                "access_token": "synthetic-access",
                "refresh_token": "synthetic-refresh",
                "account_id": "synthetic-workspace",
            },
            "last_refresh": "2020-01-01T00:00:00Z",
        }, handle)
    wire = "responses" if bridge in ("native", "rig") else "chat"
    env = {
        **os.environ,
        "CODEX_HOME": codex_home,
        "APP_SERVER_LOGS": logs,
        "CODEX_PATH": smoke.HARNESS_BIN,
        "NUWAX_BASE_URL": f"http://127.0.0.1:{source_port}/v1",
        "NUWAX_WIRE_API": wire,
        "NUWAX_API_KEY": "synthetic-key",
        "NUWAX_MODEL": "gpt-5.5",
        "NUWAX_BRIDGE": bridge,
        "HTTP_PROXY": f"http://127.0.0.1:{proxy_port}",
        "HTTPS_PROXY": f"http://127.0.0.1:{proxy_port}",
        "ALL_PROXY": f"http://127.0.0.1:{proxy_port}",
        "NO_PROXY": "127.0.0.1,localhost",
    }
    proc = subprocess.Popen([smoke.ACP_BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, cwd=workspace)
    stderr_chunks = []
    threading.Thread(target=lambda: stderr_chunks.append(proc.stderr.read()), daemon=True).start()
    prompt_error = None
    try:
        smoke.request(proc, 1, "initialize", {
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": True, "writeTextFile": True}, "terminal": True},
            "clientInfo": {"name": "linux-redirect", "version": "1"},
        })
        session = smoke.request(proc, 2, "session/new", {"cwd": workspace, "mcpServers": []})
        smoke.request(proc, 3, "session/prompt", {
            "sessionId": session["sessionId"],
            "prompt": [{"type": "text", "text": "/rename Redirect Test"}],
        })
        try:
            smoke.request(proc, 4, "session/prompt", {
                "sessionId": session["sessionId"],
                "prompt": [{"type": "text", "text": "Reply with redirect-test"}],
            }, timeout=45)
        except Exception as error:
            prompt_error = str(error)
        smoke.request(proc, 5, "session/close", {"sessionId": session["sessionId"]})
    finally:
        if source_requests != 1 or target_requests != 0:
            for directory, _, filenames in os.walk(logs):
                for filename in filenames:
                    path = os.path.join(directory, filename)
                    with open(path, encoding="utf-8", errors="replace") as handle:
                        stderr_chunks.append(handle.read())
        try:
            proc.stdin.close()
        except Exception:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        shutil.rmtree(root, ignore_errors=True)
    diagnostics = "\n".join(
        chunk.decode(errors="replace") if isinstance(chunk, bytes) else chunk
        for chunk in stderr_chunks
    )
    result = {
        "bridge": bridge,
        "status": status,
        "sourceRequests": source_requests,
        "targetRequests": target_requests,
        "proxyAttempts": smoke.proxy_attempts,
        "bodyHashes": body_hashes,
        "sourcePaths": source_paths,
        "sourceBodyShapes": source_body_shapes,
        "errorNotifications": [
            notification for notification in smoke.notifications
            if "error" in json.dumps(notification).lower()
        ][-10:],
        "promptError": prompt_error is not None,
        "errorMessage": prompt_error,
        "stderrTail": "\n".join(
            line for line in diagnostics.splitlines() if line.strip()
        )[-12000:],
    }
    print(json.dumps(result), flush=True)
    if source_requests != 1 or target_requests != 0 or smoke.proxy_attempts != 0:
        raise AssertionError(result)


source_server, source_port = smoke.start(RedirectHandler)
target_server, target_port = smoke.start(LandingHandler)
model_server, model_port = smoke.start(smoke.MockHandler)
proxy_server, proxy_port = smoke.start(smoke.ProxyHandler)
try:
    if os.environ.get("SKIP_WORKLOAD") != "1":
        for version in (1, 2):
            if smoke.run_protocol(version, model_port, proxy_port, workload_identity=True) != 0:
                raise AssertionError(f"v{version} workload-identity startup failed")
    for bridge in os.environ.get("ONLY_BRIDGE", "native,rig,genai").split(","):
        for status in map(int, os.environ.get("ONLY_STATUS", "307,308").split(",")):
            run_redirect_case(bridge, status, proxy_port)
    connection = http.client.HTTPConnection("127.0.0.1", proxy_port, timeout=5)
    connection.request("GET", "http://positive-control.invalid/")
    response = connection.getresponse()
    response.read()
    connection.close()
    print(json.dumps({"proxyPositiveControlAttempts": smoke.proxy_attempts}), flush=True)
    if smoke.proxy_attempts != 1:
        raise AssertionError("proxy positive control did not record exactly one attempt")
finally:
    for server in (source_server, target_server, model_server, proxy_server):
        server.shutdown()
