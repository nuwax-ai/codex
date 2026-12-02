#!/usr/bin/env python3
"""在隔离网络里跑 nuwax-harness，记录每一次 DNS 查询与连接尝试。

用法（Linux，需要 root 以 unshare 网络 + 挂载命名空间）：

    printf 'nameserver 127.0.0.1\\noptions timeout:1 attempts:1\\n' > /tmp/resolv.audit
    sudo unshare -n -m bash -c '
      ip link set lo up
      mount --bind /tmp/resolv.audit /etc/resolv.conf
      python3 harness-egress.py --binary /path/to/nuwax-harness --out /tmp/evidence
    '

为什么这样能抓到"意图"：命名空间里只有 lo，任何外网目标都会立刻 ENETUNREACH。
但 DNS 查询与 connect() 系统调用照样发生——假 DNS 与 strace 分别记下它们。
连接失败不等于没尝试，这正是审计要看的东西。

必须有的阳性对照（脚本自带两个）：把 base_url 指向 https://api.openai.com 时
DNS 日志必须出现该域名；指向 https://1.1.1.1 时 strace 必须出现 connect。
两个对照都过，"零外网"才可信，否则只说明探针失效。
"""
import argparse, json, os, socketserver, struct, subprocess, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

MODEL_HOST = "gateway.audit.test"
GATEWAY_PORT = 18080
dns_seen, gw_seen = [], []


class Resolver(socketserver.BaseRequestHandler):
    """把 MODEL_HOST 解析到 127.0.0.1，其余一律 NXDOMAIN，并记录每个查询。"""

    def handle(self):
        packet, sock = self.request
        try:
            off, labels = 12, []
            while packet[off]:
                n = packet[off]
                labels.append(packet[off + 1:off + 1 + n].decode("ascii", "replace"))
                off += n + 1
            name = ".".join(labels).lower()
            qtype, _ = struct.unpack_from("!HH", packet, off + 1)
            qtail = packet[12:off + 5]
        except Exception:
            return
        dns_seen.append(name)
        known = name == MODEL_HOST
        answer = known and qtype == 1
        resp = packet[:2] + struct.pack("!HHHHH", 0x8180 if known else 0x8183, 1, answer, 0, 0) + qtail
        if answer:
            resp += bytes.fromhex("c00c000100010000000000047f000001")
        sock.sendto(resp, self.client_address)


class Gateway(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _sse(self):
        body = (
            'data: {"id":"x","object":"chat.completion.chunk","created":0,"model":"audit-model",'
            '"choices":[{"index":0,"delta":{"role":"assistant","content":"AUDIT_OK"},"finish_reason":null}]}\n\n'
            'data: {"id":"x","object":"chat.completion.chunk","created":0,"model":"audit-model",'
            '"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],'
            '"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}\n\n'
            "data: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        gw_seen.append(("POST", self.path))
        self._sse()

    def do_HEAD(self):
        gw_seen.append(("HEAD", self.path))
        self.send_response(204)
        self.end_headers()


def start_services():
    dns = socketserver.ThreadingUDPServer(("127.0.0.1", 53), Resolver)
    threading.Thread(target=dns.serve_forever, daemon=True).start()
    gw = HTTPServer(("127.0.0.1", GATEWAY_PORT), Gateway)
    threading.Thread(target=gw.serve_forever, daemon=True).start()


GATEWAY_CONFIG = f'''model_provider = "gw"
[model_providers.gw]
name = "GW"
base_url = "http://{MODEL_HOST}:{GATEWAY_PORT}/v1"
env_key = "GW_KEY"
wire_api = "chat"
request_max_retries = 0
stream_max_retries = 0
'''

PUBLIC_DNS_CONFIG = '''model = "gpt-5.5"
model_provider = "public"
[model_providers.public]
name = "Public"
base_url = "https://api.openai.com/v1"
env_key = "GW_KEY"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
'''

PUBLIC_IP_CONFIG = '''model = "gpt-5.5"
model_provider = "public-ip"
[model_providers.public-ip]
name = "Public IP"
base_url = "https://1.1.1.1/v1"
env_key = "GW_KEY"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
'''

FAKE_LOGIN = {
    "OPENAI_API_KEY": None,
    "tokens": {
        "id_token": "synthetic", "access_token": "synthetic",
        "refresh_token": "synthetic", "account_id": "audit-org",
    },
    "last_refresh": "2026-12-01T00:00:00Z",
}


def run_case(binary, out_dir, label, argv, home, extra_env=None, timeout=90):
    dns_seen.clear()
    gw_seen.clear()
    case_dir = os.path.join(out_dir, label)
    os.makedirs(case_dir, exist_ok=True)
    trace = os.path.join(case_dir, "strace.log")
    env = dict(os.environ)
    env.update({"CODEX_HOME": home, "GW_KEY": "audit-key"})
    if extra_env:
        env.update(extra_env)
    with open(os.path.join(case_dir, "stdout.log"), "wb") as out:
        try:
            subprocess.run(
                ["strace", "-f", "-qq", "-e", "trace=connect,sendto,sendmsg", "-o", trace, binary] + argv,
                env=env, cwd=home, stdin=subprocess.DEVNULL,
                stdout=out, stderr=subprocess.STDOUT, timeout=timeout,
            )
        except subprocess.TimeoutExpired:
            out.write(b"\n[probe] timeout\n")

    connects = []
    for line in open(trace, errors="replace"):
        if "connect(" in line and "sin_port" in line:
            try:
                ip = line.split('sin_addr=inet_addr("')[1].split('"')[0]
                port = line.split("sin_port=htons(")[1].split(")")[0]
                connects.append(f"{ip}:{port}")
            except Exception:
                pass
    external = sorted({c for c in connects if not c.startswith("127.0.0.1")})
    hosts = sorted(set(dns_seen))
    result = {
        "case": label,
        "dns_queries": hosts,
        "gateway_requests": len(gw_seen),
        "external_connects": external,
    }
    with open(os.path.join(case_dir, "dns.log"), "w") as f:
        f.write("\n".join(hosts) + "\n")
    with open(os.path.join(case_dir, "result.json"), "w") as f:
        json.dump(result, f, indent=2)
    print(f"CASE {label}: dns={hosts} gateway_hits={len(gw_seen)} external={external}", flush=True)
    return result


def write(home, config, login=False):
    os.makedirs(home, exist_ok=True)
    with open(os.path.join(home, "config.toml"), "w") as f:
        f.write(config)
    if login:
        with open(os.path.join(home, "auth.json"), "w") as f:
            json.dump(FAKE_LOGIN, f)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", required=True, help="nuwax-harness 可执行文件")
    ap.add_argument("--out", default="/tmp/egress-evidence")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    start_services()
    time.sleep(0.3)

    def fresh():
        return tempfile.mkdtemp(prefix="audit-home-")

    exec_argv = lambda h: ["exec", "--skip-git-repo-check", "-s", "read-only", "-C", h, "hi"]

    # 1) 正常 exec：应只有配置的网关
    h = fresh(); write(h, GATEWAY_CONFIG)
    run_case(args.binary, args.out, "exec-gateway", exec_argv(h), h)

    # 2) 默认 doctor：应零外联
    h = fresh(); write(h, GATEWAY_CONFIG)
    run_case(args.binary, args.out, "doctor-local", ["doctor", "--json"], h)

    # 3) 遗留企业登录态 + 自定义网关：不应连 chatgpt.com / auth.openai.com
    h = fresh(); write(h, GATEWAY_CONFIG, login=True)
    run_case(args.binary, args.out, "exec-with-stale-login", exec_argv(h), h)

    h = fresh(); write(h, GATEWAY_CONFIG, login=True)
    run_case(args.binary, args.out, "doctor-with-stale-login", ["doctor", "--json"], h)

    # 4) 阳性对照：证明探针本身有效
    h = fresh(); write(h, PUBLIC_DNS_CONFIG)
    run_case(args.binary, args.out, "positive-control-dns", exec_argv(h), h)
    h = fresh(); write(h, PUBLIC_IP_CONFIG)
    run_case(args.binary, args.out, "positive-control-connect", exec_argv(h), h)

    print("DONE", flush=True)


if __name__ == "__main__":
    main()
