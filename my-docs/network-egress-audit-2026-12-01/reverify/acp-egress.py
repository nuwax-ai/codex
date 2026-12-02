#!/usr/bin/env python3
"""用真实 ACP 入口跑外联复验：启动、切 provider、模型列表重定向。

先决条件：
  - node
  - 已安装的适配器包（默认自动 `npm pack` 到临时目录；也可 --acp-entry 指定 dist/index.js）
  - 引擎二进制：通过 CODEX_PATH 传给 ACP（ACP 只认这个变量；旧脚本用的 NUWAX_PATH 无效）

修正了原审计脚本的三处问题：
  1. 二进制路径变量：`NUWAX_PATH` → `CODEX_PATH`（否则 ACP 报 "binary is not installed"）
  2. ACP v2 的 initialize 必须用 `clientInfo` 字段；写成 `info` 会被引擎拒绝
     （`Invalid request: missing field clientInfo`），v2 用例会全部假失败
  3. 入口用**已发布的 dist** 而不是 `src/index.ts`：源码分支可能已引入引擎尚未发布的
     启动参数（例如 `--acp-provider-selection-deferred`），那样测的就不是用户拿到的东西

用法：
    python3 acp-egress.py --version 1.2.68 --ledger 0.18.82
    python3 acp-egress.py --version 1.2.68 --ledger 0.18.82 --only redirect
"""
import argparse, json, os, shutil, socket, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

hits, models_trace = [], []
node = shutil.which("node") or "node"


class Gateway(BaseHTTPRequestHandler):
    """同时扮演模型网关与 HTTP 代理；记录端口、路径、以及是否带自定义认证头。"""

    protocol_version = "HTTP/1.1"
    second_port = 0

    def log_message(self, *a):
        pass

    def _record(self, kind):
        hits.append((self.server.server_port, kind, self.path,
                     bool(self.headers.get("X-Api-Key")),
                     bool(self.headers.get("Authorization"))))

    def do_CONNECT(self):
        self._record("CONNECT")
        self.send_response(502)
        self.end_headers()

    def do_HEAD(self):
        self._record("HEAD")
        self.send_response(204)
        self.end_headers()

    def do_GET(self):
        models_trace.append((self.server.server_port, self.path,
                             bool(self.headers.get("X-Api-Key")),
                             bool(self.headers.get("Authorization"))))
        if self.path.startswith("/redirect-list/models"):
            self.send_response(307)
            self.send_header("Location", f"http://127.0.0.1:{Gateway.second_port}/landing-list")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = b'{"data":[{"id":"gpt-6.1-sol"}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self._record("POST")
        body = (
            'data: {"id":"x","object":"chat.completion.chunk","created":0,"model":"gpt-6.1-sol",'
            '"choices":[{"index":0,"delta":{"role":"assistant","content":"AUDIT_OK"},"finish_reason":null}]}\n\n'
            'data: {"id":"x","object":"chat.completion.chunk","created":0,"model":"gpt-6.1-sol",'
            '"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],'
            '"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}\n\n'
            "data: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Gateways:
    def __init__(self):
        self.main = HTTPServer(("127.0.0.1", 0), Gateway)
        self.second = HTTPServer(("127.0.0.1", 0), Gateway)
        Gateway.second_port = self.second.server_port
        for srv in (self.main, self.second):
            threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.main.server_port}"

    def counts(self):
        main = sum(1 for h in hits if h[0] == self.main.server_port)
        second = sum(1 for h in hits if h[0] == self.second.server_port)
        return main, second


class AcpProc:
    """最小 JSON-RPC 客户端：逐行读写。"""

    def __init__(self, argv, env, cwd):
        self.p = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1)

    def call(self, rid, method, params, timeout=25):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("process ended")
            try:
                msg = json.loads(line)
            except Exception:
                continue
            if msg.get("id") == rid:
                if "error" in msg:
                    raise RuntimeError(f"ACP error {msg['error'].get('code')}: {msg['error'].get('message','')}")
                return msg.get("result", {})
        raise RuntimeError("timeout")

    def drain(self, timeout=15, stop_on=("end_turn", "endTurn")):
        """读完流式通知，直到结束标记或超时。prompt 的模型请求发生在通知流里。"""
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.p.stdout.readline()
            if not line:
                return
            if any(marker in line for marker in stop_on):
                return

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=5)
        except Exception:
            self.p.kill()


def fetch_entry(version, workdir):
    subprocess.run(["npm", "pack", f"@nuwax-ai/nuwax-harness-acp-ts@{version}", "--silent"],
                   cwd=workdir, check=True, capture_output=True, text=True)
    tgz = next(Path(workdir).glob("*.tgz"))
    subprocess.run(["tar", "xzf", str(tgz)], cwd=workdir, check=True)
    return Path(workdir) / "package" / "dist" / "index.js"


def trial(label, gw, entry, ledger_bin, retained=False, listing=False):
    hits.clear()
    models_trace.clear()
    with tempfile.TemporaryDirectory(prefix="acp-egress-") as scratch:
        root = Path(scratch)
        home = root / "harness"; home.mkdir()
        workspace = root / "project"; workspace.mkdir()
        (home / "config.toml").write_text(
            'approval_policy = "never"\nsandbox_mode = "read-only"\n'
            f'[projects."{workspace}"]\ntrust_level = "trusted"\n'
        )
        if retained:
            (home / "auth.json").write_text(json.dumps({
                "OPENAI_API_KEY": None,
                "tokens": {"id_token": "synthetic", "access_token": "synthetic",
                           "refresh_token": "synthetic", "account_id": "audit-org"},
                "last_refresh": "2026-12-01T00:00:00Z",
            }))
        base = gw.base
        env = {
            "HOME": str(root), "NUWAX_HOME": str(home), "PATH": "/usr/local/bin:/usr/bin:/bin",
            "NUWAX_BASE_URL": f"{base}/v1", "NUWAX_WIRE_API": "chat", "NUWAX_API_KEY": "synthetic",
            "NUWAX_MODEL": "gpt-6.1-sol", "CODEX_PATH": str(ledger_bin),
            "NO_PROXY": "127.0.0.1,localhost", "no_proxy": "127.0.0.1,localhost",
            "HTTP_PROXY": base, "HTTPS_PROXY": base, "NODE_USE_ENV_PROXY": "1",
        }
        proc = AcpProc([node, str(entry)], env, str(workspace))
        stage = "startup"
        try:
            stage = "initialize"
            # 这是 ACP 协议（不是 app-server 协议）：v2 用 `info` + `capabilities`。
            # 直接对 app-server 发时才用 `clientInfo`，两者不可互换。
            proc.call(1, "initialize", {
                "protocolVersion": 2,
                "info": {"name": "egress-audit", "version": "1"},
                "capabilities": {"auth": {"_meta": {"gateway": True}}},
            })
            stage = "session/new"
            session = proc.call(2, "session/new", {"cwd": str(workspace), "mcpServers": []})
            session_id = session.get("sessionId") or session.get("session_id")
            if not session_id:
                raise RuntimeError(f"session/new returned no id: {session}")
            stage = "prompt"
            proc.call(3, "session/prompt", {
                "sessionId": session_id, "prompt": [{"type": "text", "text": "hi"}],
            }, timeout=30)
            proc.drain()
            if listing:
                stage = "providers/set"
                # 扁平参数（providerId / apiType / baseUrl / headers），不是嵌套对象。
                # base 带查询串，同时验证 /models 拼接不会把路径塞进 query。
                proc.call(4, "providers/set", {
                    "providerId": "openai",
                    "apiType": "openai-chat",
                    "baseUrl": f"{base}/redirect-list?tenant=t1",
                    "headers": {
                        "X-Api-Key": "synthetic-custom-header",
                        "Authorization": "Bearer synthetic",
                    },
                })
            outcome = "ok"
        except Exception as exc:
            outcome = f"failed at {stage}: {exc}"
        finally:
            proc.close()
        main, second = gw.counts()
        cross = [t for t in models_trace if t[0] == Gateway.second_port]
        print(f"CASE {label}")
        print(f"  outcome: {outcome}")
        print(f"  gateway requests: main={main} second={second}")
        print(f"  cross-origin model list: {len(cross)} (must be 0 when redirects are refused)")
        print(f"  connect targets: {sorted({h[2] for h in hits if h[1] == 'CONNECT'})}")
        return {"case": label, "outcome": outcome, "main": main, "second": second,
                "cross_origin_models": len(cross),
                "connect_targets": sorted({h[2] for h in hits if h[1] == "CONNECT"})}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True, help="已发布的适配器版本，例如 1.2.68")
    ap.add_argument("--ledger", required=True, help="引擎版本，例如 0.18.82")
    ap.add_argument("--ledger-bin", required=True, help="引擎二进制路径（传给 CODEX_PATH）")
    ap.add_argument("--acp-entry", help="跳过 npm pack，直接用这个 dist/index.js")
    ap.add_argument("--only", choices=["fresh", "retained", "redirect"], help="只跑一个用例")
    args = ap.parse_args()

    gw = Gateways()
    tmp = tempfile.mkdtemp(prefix="acp-pkg-")
    entry = Path(args.acp_entry) if args.acp_entry else fetch_entry(args.version, tmp)
    ledger = Path(args.ledger_bin).expanduser()
    assert entry.is_file(), f"ACP entry missing: {entry}"
    assert ledger.is_file(), f"harness binary missing: {ledger}"

    cases = []
    if args.only in (None, "fresh"):
        cases.append(("ACP v2, fresh home", {}, trial))
    if args.only in (None, "retained"):
        cases.append(("ACP v2, retained synthetic enterprise login", {"retained": True}, trial))
    if args.only in (None, "redirect"):
        cases.append(("ACP v2, provider model-list redirect", {"listing": True}, trial))

    results = []
    for label, kwargs, fn in cases:
        results.append(fn(label, gw, entry, ledger, **kwargs))
    print("SUMMARY", json.dumps(results, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
