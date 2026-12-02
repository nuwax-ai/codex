#!/usr/bin/env python3
"""记录 HTTP CONNECT 的目标，并把来源映射到进程名。

用途：判断"谁在连外网"——Node（ACP）还是 Rust（harness）。

- `lsof` 把源端口映射到进程名；ACP 与 harness 各自的进程名不同，一眼可分。
- User-Agent 不可靠：reqwest 与 undici 默认都不发，实测两边都是空。

用法：
    python3 proxy-attribution.py --port 18998 --log /tmp/proxy.log &
    HTTP_PROXY=http://127.0.0.1:18998 HTTPS_PROXY=http://127.0.0.1:18998 <被测进程>
"""
import argparse, socket, subprocess, threading


def owner_of(port: int) -> str:
    try:
        out = subprocess.run(
            ["lsof", "-nP", "-iTCP", "-sTCP:ESTABLISHED"],
            capture_output=True, text=True, timeout=5,
        ).stdout
        for line in out.splitlines():
            if f":{port}->" in line:
                return line.split()[0]
    except Exception:
        pass
    return "?"


def handle(conn, addr, log_path):
    try:
        data = conn.recv(4096)
        line = data.split(b"\r\n")[0].decode("ascii", "replace")
        if line.startswith("CONNECT"):
            proc = owner_of(addr[1])
            record = f"CONNECT {line.split()[1]} srcport={addr[1]} proc={proc}\n"
            print(record, end="", flush=True)
            with open(log_path, "a") as f:
                f.write(record)
        conn.close()
    except Exception:
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18998)
    ap.add_argument("--log", default="/tmp/proxy-attribution.log")
    args = ap.parse_args()
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", args.port))
    srv.listen(64)
    print(f"PROXY_READY port={args.port}", flush=True)
    while True:
        conn, addr = srv.accept()
        threading.Thread(target=handle, args=(conn, addr, args.log), daemon=True).start()


if __name__ == "__main__":
    main()
