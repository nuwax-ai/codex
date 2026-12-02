# 外联复验脚本（2026-12-02）

三个自包含脚本，用来回答"这段时间的正常使用到底有没有碰外网"。
原始审计脚本在上一级目录（`probe.py` 等）；这里的是复验时修正过的版本。

| 脚本 | 作用 | 环境 |
|---|---|---|
| `harness-egress.py` | 隔离网络里跑引擎，记录每次 DNS 查询与 `connect()` | Linux，需 root |
| `acp-egress.py` | 用真实 ACP 入口跑启动/切 provider/模型列表重定向 | 任意（需 node + npm） |
| `proxy-attribution.py` | 记录 CONNECT 目标，并把来源映射到进程名 | 任意（需 lsof） |

## 为什么这样能抓到"意图"

连接失败 ≠ 没尝试。三份证据互补：

- **假 DNS**：对白名单外域名返回 NXDOMAIN，但查询本身已记下
- **strace**：`connect()` 调用记录，即使返回 `ENETUNREACH`
- **代理 + `lsof`**：CONNECT 的目标，以及发起它的进程名

**每个复验都必须带阳性对照**，否则"零外网"可能只是探针失效。
`harness-egress.py` 自带两个：DNS 对照（指向 `api.openai.com`）与 connect 对照
（指向 `1.1.1.1`）。两个对照都过，结论才成立。

## 引擎侧

```bash
printf 'nameserver 127.0.0.1\noptions timeout:1 attempts:1\n' > /tmp/resolv.audit
sudo unshare -n -m bash -c '
  ip link set lo up
  mount --bind /tmp/resolv.audit /etc/resolv.conf
  python3 harness-egress.py --binary /path/to/nuwax-harness --out /tmp/evidence
'
```

命名空间里只有 `lo`，所以外网一律 `ENETUNREACH`。四个用例：正常 exec、默认 doctor、
遗留企业登录态的 exec 与 doctor，外加两个阳性对照。

## ACP 侧

```bash
python3 acp-egress.py --version 1.2.68 --ledger 0.18.82 \
  --ledger-bin ~/.nuwax-harness-cache/0.18.82/aarch64-apple-darwin/nuwax-harness
```

三个用例：干净目录、遗留企业登录态、模型列表 307。判定标准：

- 前两个：`connect_targets` 里不出现 `chatgpt.com:443` / `auth.openai.com:443`
- 重定向用例：`cross_origin_models` 必须为 **0**（第二个监听器收到请求即泄漏）

## 相对原审计脚本修正的三处

1. **二进制路径变量**：原脚本用 `NUWAX_PATH`，ACP 只认 `CODEX_PATH`，
   否则报 `binary is not installed`。
2. **两个协议层的 initialize 字段不同**：ACP 的 v2 用 `info` + `capabilities`；
   直接对 app-server 发时才用 `clientInfo`。写反会得到
   `Invalid request: missing field clientInfo`（-32600）或 `Invalid params`（-32602），
   v2 用例会全部假失败。`providers/set` 用扁平参数
   （`providerId` / `apiType` / `baseUrl` / `headers`），不是嵌套 `provider` 对象。
3. **入口用已发布的 `dist/index.js`**，不是 `src/index.ts`。源码分支可能已引入
   引擎尚未发布的启动参数（如 `--acp-provider-selection-deferred`），
   那测的就不是用户实际拿到的东西。

## 已知结论（2026-12-02）

- 引擎侧：遗留企业登录态 + 自定义网关下，单独启动 `app-server` 的 CONNECT 为 0
  （`workspace_routing` 已加 `requires_openai_auth` 判断）。
- ACP 侧：经适配器启动时仍有 CONNECT，来源经 `lsof` 确认为 **harness 进程**；
  手动复刻环境无法复现，差异在于 ACP 的 `initialize` 会失败并让 supervisor
  **重启 app-server 4 次**，每次重启触发启动阶段的组件联网。
  相关组件（隐式 Apps MCP / 远程插件 / Git attribution）的门控由并行改动覆盖，
  复验时等那批改动落地后再跑本脚本。
