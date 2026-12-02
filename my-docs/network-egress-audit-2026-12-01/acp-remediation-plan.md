# ACP 出站修复方案

2026-12-02。供 Kimi Code 开发与自验。复审基线为 Harness `test@5a7ff79fe6` 和 ACP `dev@cabb4cf4`，已用 ACP 当前锁定的 macOS Harness `0.18.82` 复现问题。本轮基于既有外联审计规范，仅补 ACP 链路及对应的手动诊断。

## 行为要求

| 场景 | 预期 |
| --- | --- |
| 自定义网关，默认关闭 `NUWAX_OPENAI_EGRESS` | ACP 进程启动、初始化、建会话、首轮、恢复、重启均不因遗留 OpenAI 凭据连接第一方服务。模型使用配置的网关，用户显式调用的工具按各自权限执行。 |
| ACP 启动时网关尚未确定 | 等待客户端选定路由。默认 provider 和磁盘旧登录态不能触发隐式托管加载或刷新。 |
| 政企显式设置可信 `requirements.config_server` 或系统 requirements | 加载有效策略并执行。配置服务器故障遵循现有严格/恢复模式及策略可用性语义，禁用隐式公网回退。 |
| 显式 OpenAI 登录或选用 OpenAI 模型 | 保留对应认证和模型请求。需要自动使用 OpenAI 托管或其他第一方后台能力时，复用已有开关，在文档中写明适用范围。 |
| 自定义网关和模型发现 | Harness 和 ACP 都执行同一有效应用网络策略。目标被拒绝时，在 DNS 或建连前失败。 |
| 网关返回 3xx | 模型请求允许有限的同源跳转，跨 scheme、host 或端口均拒绝。ACP 的 `/models` 维持拒绝所有 3xx。 |

## P1-A 关闭 ACP 中隐式第一方请求

**Harness**。从 `app-server/src/config_manager.rs` 的 `load_managed_startup_config` 和 `update_managed_config_loader` 入手。先处理可信的显式 `config_server`，再根据有效路由和第一方后台访问授权决定是否构建 ChatGPT 托管 loader。引导配置中的 `requires_openai_auth` 默认值只描述认证能力，不能作为 ACP 启动时的联网授权。显式企业服务与 OpenAI 登录后的托管路径均保留正向验收。缓存和刷新任务继续绑定其原有策略来源与认证所有者。

**ACP**。检查 `src/index.ts`、`src/CodexEnvConfig.ts`、`src/app-server-recovery/CodexAppServerSupervisor.ts`。ACP 已消费 `NUWAX_BASE_URL` 等变量，转入会话路由的时间晚于子进程启动。建议让 ACP 以明确的启动模式启动 app-server，区分网关尚未选定的 ACP 引导状态。此模式属于进程启动配置，首次 spawn 与 supervisor 重启必须一致。将网关来源通过已有配置机制传递即可，避免为解决启动判断而把 API key 放进 argv 或日志。环境网关、磁盘自定义 provider、初始化后 `providers/set` 都要覆盖。显式登录仍可操作，网关会话继续使用自己的 provider 和凭据。

**会话内**。通过现有第一方出站开关和会话路由，在发起请求、获取可能刷新认证的凭据之前，约束隐式 Apps MCP 注册、插件建议/同步与 Git 归因设置读取。已定位 `core/src/mcp.rs`、`core-plugins/src/remote.rs`、`ext/git-attribution/src/policy.rs`。保留用户显式配置的 MCP、插件镜像和可信托管服务。验证环境变量缺省时的实际行为，并修正 `NUWAX-HARNESS.md` 中看到 `chatgpt.com` 就认定开关已打开的表述。

## P1-B 由 app-server 执行 ACP 模型发现

复用 Harness 现有模型目录请求或 app-server 接口，前提是它能在提交路由前接受候选 provider、使用实际凭据，并获得权威的应用网络策略。若现有接口不满足，新增专用的 app-server JSON-RPC 方法，仅执行候选网关的 `GET /models`，复用现有 provider 解析、`HttpClientFactory`、重定向禁用和超时。保持 ACP 对外的 `providers/set` 请求与应答结构，使用候选引擎重新生成 ACP 的 app-server 类型。

- 在 app-server 取得已安装的有效策略和认证快照后，通过有策略的 HTTP 客户端同时授权和发送。禁止 ACP 先查一次权限、再由 Node 另行发送。
- 结构化追加 `/models` 并保留 base URL 原有查询参数，拒绝非 HTTP(S) 或带 userinfo 的端点。继续允许当前契约中的 4xx 表示没有可用目录过滤，策略拒绝则返回明确错误。失败保持此前已生效的 provider，也不缓存失败结果。
- 首次提交、凭据轮换、策略更新和 supervisor 重启要覆盖。目录缓存只用于仍有效的 provider 和策略上下文。进程断线或旧引擎缺少 RPC 时，给出可操作的失败信息。禁止回退到 Node 直连或在运行时下载引擎。

## P1-C 与 P2 统一模型传输的重定向和许可生命周期

Native 从 `core/src/client.rs` 的 `CurrentClientSetup::build_api_transport` 入手，复用 `ClientRedirectPolicy`、`RouteAwareClientPool` 和 `DestinationGuard`。约束放在模型传输边界，以实际首跳请求的 scheme、规范化 host、有效端口为基准。可优先接入现有更严格的策略，且保留本来禁止重定向的路由设置。检查模型重试、原生流式请求，以及复用该传输的模型压缩和 Responses WebSocket 握手。

Rig 和 genai 通过 SDK 自带 HTTP 客户端发请求，需要显式接上相同的规则。在解析并构造实际 URL 后检查初始请求、每次重发和重定向跳转。恢复同源上限，建议与 reqwest 原默认一致，最多 10 次跳转。对于 SDK 无法接入逐跳校验的路径，对该路径关闭自动重定向。跨源与超限是明确的终止错误，防止进入模型重试循环。

许可由每个实际请求持有，覆盖等待响应和读取 SSE 的全过程。复用 `NetworkPermit::run`、`revoked` 和现有响应体的取消机制，策略变为拒绝或认证所有者切换时取消旧请求。Rig 的 TLS 客户端有复用，避免把某个会话的策略闭包固化在跨会话复用的客户端里。保留代理、CA、超时和取消语义，错误信息使用清理过的目标摘要。

## P2 手动 doctor 独立提交

`doctor --network-only` 加载并激活与正常运行相同的有效应用网络策略，默认与 seatbelt 均在策略拒绝时停止。用实际运行的 OSS provider 选择规则解析 Ollama 等端点。协议路径以 URL 组件构造，保留 base URL 的查询参数，并继续拒绝跟随诊断重定向。用户显式 `doctor --probe <url>` 仍可在配置损坏时探测指定 URL。隐藏的 `doctor --feedback --json` 继续只执行本地诊断。

## 开发顺序与验收

| 顺序 | 提交内容 | 验收条件 |
| --- | --- | --- |
| 1 | Harness 启动与会话后台出站控制，ACP 初次启动和重启接线 | 实跑 ACP v1/v2，覆盖遗留企业登录、过期令牌、环境网关、磁盘网关、仅 `providers/set`。初始化阶段无第一方出站尝试，首轮和恢复只访问允许目标。显式 OpenAI 登录及可信公司配置服务器分别有正对照。 |
| 2 | Harness 模型发现 RPC，ACP 调用与版本配套 | 同一份托管 deny 规则下，`/models` 与 Native、Rig、genai 都无 DNS 或连接尝试。允许时正确传自定义认证头和 query。覆盖 4xx、3xx、旧引擎、规则变更、重复配置与失败回滚。 |
| 3 | Native、Rig、genai 模型传输 | 双目标模拟网关分别返回 307/308，第二源收到零连接和零字节。有效同源跳转成功，循环在有限跳数内失败。打开 SSE 后撤销策略或切换账号，旧流结束且不再发请求。至少覆盖 Native Responses、Rig Responses/Chat/Anthropic、genai Chat/Anthropic 的有效路由。 |
| 4 | Doctor 与文档 | 复测普通/seatbelt 拒绝、Ollama、query 保留、坏配置显式 probe、纯本地 feedback。更新两仓对应文档，并同步 Harness 的 `FORK.md`、`NUWAX-HARNESS.md`。 |
| 5 | 制品实跑 | 用同一组源码提交构建 Linux Harness 和 ACP 候选包。分别记录版本、SHA、制品摘要以及实际启动 argv 中无凭据。使用真实 npm 包装入口及本地显式二进制路径测试，核对实际选中的引擎。 |

先用合成凭据、本地模拟网关和拒绝代理留存 RED，再用候选版本跑 GREEN。Rust 使用定向 `cargo nextest`，随后执行 `cargo check --workspace --all-targets`。ACP 执行类型检查、目录测试和包含真实引擎的 ACP v1/v2 回归。报告全量套件的环境失败和对应的独立复验。

制品验收在隔离容器或虚拟机中完成，安装提前结束，运行期记录 DNS、连接系统调用、IPv4/IPv6 pcap、模拟网关命中和代理 CONNECT。查询失败、被防火墙拦截和连接失败依然计入出站尝试。至少覆盖冷缓存、热缓存、旧登录态、空闲、首轮、恢复、子进程重启和退出。真实模型可用于补充连通性验证，凭据仅在运行时注入。

## 复现证据

本机临时日志位于 `/tmp/nuwax-acp-rereview-01882.log`、`/tmp/nuwax-acp-rereview-managed-01882.log`、`/tmp/nuwax-acp-rereview-phases-01882.log` 和 `/tmp/nuwax-harness-rereview-doctor-01882.log`。日志中的目标和凭据来自隔离测试。仓库内保留可在其他机器独立运行的最小回归用例，不依赖这些临时文件。
