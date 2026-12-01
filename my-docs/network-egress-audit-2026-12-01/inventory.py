import collections
import csv
import ipaddress
from pathlib import Path
import re
import subprocess
from urllib.parse import urlsplit

url = re.compile(r"(?i)\b(?:https?|wss?|ssh|socks5h?|git)://[^\s<>\"'`\\{}]+")
ip4 = re.compile(r"(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.])")
ip6 = re.compile(r"(?<![\w:])(?=[a-fA-F0-9]*:)[a-fA-F0-9:]{2,}(?:[0-9]+(?:\.[0-9]+){3})?(?![\w:.])")
host_only = re.compile(r'["\'](?:\*\.)?([a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*\.(?:com|net|org|io|cn|aws|dev|test|internal|localhost|invalid|example|local))["\']')
host_label = re.compile(r'(?i)(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]*[a-z0-9])?')
extensions = {".rs",".toml",".lock",".md",".json",".js",".cjs",".mjs",".jsx",".ts",".tsx",
              ".py",".sh",".ps1",".yml",".yaml",".bzl",".bazel",".snap",".txt",".html",".css",
              ".xml",".svg",".go",".c",".cpp",".h",".proto",".svelte",".sql",".example"}
results = collections.defaultdict(lambda: collections.defaultdict(lambda: [0, []]))

def category(path):
    parts = path.parts
    if set(parts) & {"tests", "test", "fixtures", "snapshots", "testdata", "test_data"} or path.suffix == ".snap" or re.search(r"_tests?\.", path.name) or ".test." in path.name:
        return "tests"
    if path.name in {"Cargo.lock","pnpm-lock.yaml","package-lock.json","Cargo.toml","deny.toml","MODULE.bazel.lock"} or path.suffix in {".bzl",".bazel"} or parts[0] in {".github", ".gitea", "scripts", "gitea-ops"}:
        return "build_ci"
    if path.suffix in {".md",".example"} or parts[0] in {"docs","my-docs"}:
        return "docs"
    return "source_or_config"

def add(kind, value, group, path, line):
    entry = results[(kind, value)][group]
    entry[0] += 1
    if len(entry[1]) < 3 and (not entry[1] or entry[1][-1].split(":")[0] != str(path)):
        entry[1].append(f"{path}:{line}")

files = subprocess.check_output(["git","ls-files","-z"]).decode().strip("\0").split("\0")
count = 0
for name in files:
    path = Path(name)
    if path.suffix.lower() not in extensions and path.name not in {"Dockerfile", "Makefile", "Caddyfile"}:
        continue
    try:
        source = path.read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        continue
    count += 1
    group = category(path)
    for line_no, line in enumerate(source.splitlines(), 1):
        found = set()
        for link in url.findall(line):
            try:
                authority = urlsplit(link).hostname
            except ValueError:
                continue
            if authority:
                authority = authority.rstrip(".").lower()
                if host_label.fullmatch(authority) or authority == "localhost":
                    found.add(("host", authority))
                elif ":" in authority:
                    try:
                        found.add(("ip", str(ipaddress.ip_address(authority))))
                    except ValueError:
                        pass
        for literal in host_only.findall(line):
            found.add(("host", literal.lower()))
        for match in (*ip4.findall(line), *ip6.findall(line)):
            try:
                found.add(("ip", str(ipaddress.ip_address(match))))
            except ValueError:
                continue
        # IPv4 URLs are covered by literal extraction.
        for kind, value in found:
            if kind == "host" and value[0].isdigit():
                try:
                    ipaddress.ip_address(value)
                except ValueError:
                    pass
                else:
                    continue
            add(kind, value, group, path, line_no)

groups = ("source_or_config", "tests", "docs", "build_ci")
out = Path("my-docs/network-egress-audit-2026-12-01/endpoints.tsv")
with out.open("w", encoding="utf-8", newline="") as stream:
    writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
    writer.writerow(["type","endpoint",*groups,*[f"{g}_examples" for g in groups]])
    for (kind,value), observations in sorted(results.items()):
        writer.writerow([kind,value,*[observations[g][0] for g in groups],*["; ".join(observations[g][1]) for g in groups]])
print(count, "files", collections.Counter(kind for kind,_ in results))
