# ACP 出站修复实施记录

2026-12-02。实施基线：Harness `test@5a7ff79fe6d5c608c7e1af160dfd9b0da279b356`，
ACP `dev@cabb4cf4fcd54d5bc7cdf7f3bfe7f106475154c7`。设计与验收目标见
[acp-remediation-plan.md](acp-remediation-plan.md)。

## 已实现

### P1-A：隐式第一方出站

- ACP 首次启动和 supervisor 重启统一使用隐藏参数
  `app-server --acp-provider-selection-deferred`。
- 延迟引导时，没有显式可信 `requirements.config_server` 就不注册默认 ChatGPT managed loader；
  显式 OpenAI 登录后续仍通过原 `update_managed_config_loader` 恢复路径。
- 会话创建前跳过后台 ChatGPT workspace routing 查询，避免遗留企业登录触发
  `chatgpt.com` / `auth.openai.com`。
- 隐式 Apps MCP、远程插件目录/已装态同步、Git attribution 同时要求当前 provider
  走第一方认证路径且 `NUWAX_OPENAI_EGRESS` 显式开启。Git attribution 在读取或刷新
  认证前停止。
- 自定义路由不禁用用户配置的内网 marketplace 升级；只关闭 OpenAI 运营的目录与同步。

### P1-B：策略化模型发现

- 新增 JSON-RPC：
  - `modelProvider/models/context`：返回本地有效策略指纹。
  - `modelProvider/models/list`：用有效 `HttpClientFactory` 和禁用重定向客户端请求候选网关。
- 保留 base URL 查询参数，结构化追加 `/models`，拒绝 userinfo、fragment 和非 HTTP(S)。
- 4xx 返回 `models: null`；3xx、5xx、坏 JSON、空模型 id、策略拒绝与请求期间策略变化均明确失败。
- ACP 不再用 Node `fetch`；旧引擎缺 RPC 时要求升级 Harness。缓存键同时包含 provider 配置与
  `policyContext`；凭据轮换、策略更新、supervisor 重启都会重新校验。
- 旧连接已断开时延后目录读取，先走 supervisor 重启，再由新连接执行 RPC；不跳过校验，
  也不回退 Node 直连。

### P1-C / P2：模型传输

- Native 模型 route 使用 `ClientRedirectPolicy::SameOrigin`；原显式 `Reject` 路由保持拒绝。
- Rig/genai 的 SDK redirect policy 统一为同源、最多 10 跳；跨源在连接第二目标前终止。
- Rig 的实际 HTTP 请求和 SSE body 全程持有 `NetworkPermit`。
- genai 在请求执行与 SSE 读取期间响应 permit 撤销；策略撤销或认证所有者切换会终止旧流。
- 测试覆盖 Native、Rig、genai 的 307/308 零第二连接，Rig 同源 10 跳，以及 Rig/genai SSE 撤销。

### 手动 doctor

- `doctor --network-only` 激活已加载配置的有效应用网络策略；普通与 seatbelt 使用同一策略 client。
- 策略不可用或目标被拒绝时停止，错误明确说明 application network policy。
- `--oss` 默认使用实际生效的 `ollama` provider。
- 探测 URL 通过 URL 组件构造，保留 base query 并编码配置参数；仍不跟随重定向。
- 显式 `doctor --probe` 保持配置无关；反馈内部诊断保持本地。

## 回归结果

| 范围 | 结果 |
| --- | --- |
| Harness app-server 模型发现 + 延迟启动 | 18/18 |
| Native/Rig/genai 重定向、10 跳、撤销、策略指纹 | 15/15 |
| core-plugins 自定义路由远程插件门禁 | 1/1 |
| core Apps 隐式门禁 | 2/2 |
| doctor provider/policy/query | 11/11 |
| app-server protocol stable + experimental fixtures | 323/323 |
| Git attribution | 3/3 |
| ACP 类型检查 | 通过 |
| ACP 受影响 provider/auth/system-prompt/env/recovery 文件 | 232/232 |
| ACP 真实 dist v1/v2 进程 | 2/2 |
| ACP 默认全量（`npm test`） | 2631 passed / 39 skipped / 0 failed（169 passed + 7 skipped files） |

`providers-v2.test.ts` 的统一 RPC mock 已补上模型发现方法与策略上下文响应；此前该文件的 4 项
失败在补齐 mock 后随默认全量一起转绿。

真实进程测试使用隔离 `CODEX_HOME`、合成过期 ChatGPT 登录、回环模型/目录 mock，并通过计数代理
断言启动、首轮、resume 期间第一方出站尝试为零。`/models` 请求命中
`/v1/models?tenant=synthetic`，首轮与 resume 均成功。上述 v1/v2 用例随后又以
npm tarball 解包后的 `package/dist/index.js` 作为真实入口重跑，2/2 通过，证明发布包本身
而非仓库内 `dist/` 满足同一约束。

Linux 制品在 `python:3.13-slim`（aarch64）容器内用同一套合成凭据与回环 mock 再跑了一次：
`codex-acp-arm64-linux` + `nuwax-harness-linux-arm64`，v1 与 v2 各得到
`/v1/models?tenant=synthetic`、1 次 `/responses`、0 次计数代理尝试，v1 `stopReason=end_turn`，
v2 收到 idle 状态。复现脚本见 [linux-smoke.py](linux-smoke.py)。

## 真实 MiMo 补充验收（2026-12-02）

使用账号实际可用的 `mimo-v2.6-flash` 与 `mimo-v2.6-pro`，密钥仅经进程环境变量/
`providers/set` 请求头注入，未写入仓库、配置或日志。

- API 实际 `/v1/models` 返回 `mimo-v2.6-flash`、`mimo-v2.6-pro`、
  `mimo-v2.6-pro-ultraspeed` 等；文档中的 `mimo-v2.6` 在当前账号返回
  `Unsupported model`，`mimo-v2.6-pro-ultraspeed` 在 Chat 线同样返回不支持。
- `codex exec` 经 rig：Chat、Responses、Anthropic 三线 × flash/pro 均正常回复“收到”。
- 工具往返：Chat、Responses、Anthropic 三线均执行 `printf mimo-tool-ok` 并把输出回传。
- 多轮恢复：三线 `exec resume` 后均正确回答首轮记住的数字 `42`。
- genai Chat 正常；genai Anthropic 需把 base 填到 `.../anthropic/v1`（rig 填
  `.../anthropic`），已在 `NUWAX-HARNESS.md` 说明。
- Native Responses 对 MiMo 返回
  `responses_feature_not_supported / custom tools require MiMo freeform Responses lite mode`，
  与 `FORK.md` 已记录的厂商限制一致；默认 rig Responses 正常。
- ACP 真进程 v1/v2 以 `mimo-v2.6-pro` 跑 `openai`（Chat）、`openai-responses`、
  `anthropic` 三种 `providers/set`，6/6 回复“收到”，覆盖新的策略化 `/models` RPC。

## 制品

| 制品 | SHA-256 |
| --- | --- |
| ACP Linux x64 `dist/bin/codex-acp-x64-linux` | `663631fa0551868ef9364ff43e1b9dc0a423de870c6c5ad30b53b7d5f8f2f713` |
| ACP Linux x64 zip | `cd7c96324f95014707793899879b49d3ce265d7687850c5743aba913a133173c` |
| ACP Linux arm64 `dist/bin/codex-acp-arm64-linux` | `dbdf13abfcbd5f015e7ceb25895ef363c5b398d89ad65e9ab9901ab8d7d4eca2` |
| ACP Linux arm64 zip | `08634bd3460b7247908e33f28c45529510d83738702873b9d8c01a432f36f2e2` |
| npm tarball `nuwax-ai-nuwax-harness-acp-ts-1.2.68.tgz` | `780b32cefcc86e57db8aad1cccbc844704b17d15b2e8bf6ff976e49c7adf97e8` |
| Harness Linux arm64 `nuwax-harness-linux-arm64`（405 MB，`--version` 输出 `0.0.0`） | `165ea964c2c5363cac637f0ee2199d2762af5ff819ea5a9f11b2b5140cf6f7c7` |
| Harness Linux arm64 tar.gz（136 MB） | `bf29417004a5dbb6ead2783273797cbecb403d85372a5f53ef76f6931ca71e85` |

npm 打包自身打印的 shasum 为 `5ac2bfc5eb4e7ad68afb8fd6fa580636a3d81fdc`（SHA-1），
上表为对 tarball 计算的 SHA-256。Harness Linux 候选使用容器内 `rust:1.99.1`（aarch64）
与预取受信任的 `rusty-v8-v152.2.0` 制品构建，release 首次编译耗时 25m09s，复核修复后增量重建耗时 15m02s；下表为最终制品。

## 验收边界

- 本轮的真进程证据采集于应用层：隔离 `CODEX_HOME` + 合成旧登录 + 回环 mock + 计数代理，
  统计的是进程实际发出的 HTTP/HTTPS 代理尝试；没有在宿主机上做 system-wide DNS 抓包、
  `connect()` 系统调用跟踪或 IPv4/IPv6 pcap。因此“零出站”指计数代理观测到的零次应用层
  尝试，而不是内核层抓包结论。
- 真进程矩阵覆盖冷启动、遗留企业登录、首轮、`session/close` + `session/resume` 与退出；
  环境变量网关、磁盘自定义 provider、显式 OpenAI 登录/企业 `config_server` 正对照和
  supervisor 强制重启没有全部纳入同一真进程矩阵。其中 supervisor 重启参数由恢复测试覆盖，
  显式 OpenAI 与企业配置路径由代码路径和既有测试保证，本轮未新增真进程正对照。
- 制品验收同时覆盖 macOS arm64（npm tarball 真实入口 + 本机源码 Harness）和 Linux arm64
  容器（ACP arm64 单文件包 + Harness arm64 候选）。Linux x64 单文件包只做了构建与摘要记录，
  未在 x64 容器内跑运行期用例。
- 默认 ACP 套件排除了 `src/__tests__/integration/**` 与 e2e 目录；本轮的
  `acp-egress.test.ts` 是单独执行的 2 项真进程用例。
