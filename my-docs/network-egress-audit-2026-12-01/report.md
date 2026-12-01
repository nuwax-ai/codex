# Nuwax Harness 外联审计

日期为 2026-12-01。源码以本地 `test@e3b7e95669` 及当时工作树的 7 处已有修改为准。动态测试使用发布的 Linux ARM64 musl `0.18.79`，npm 元数据对应提交 `7a36109026258c3bb96b735e2e77199490ea7b4f`。制品与被审工作树是两个版本。此次未提交代码或修改产品配置。

## 源码核查

**使用自定义网关的普通会话中，未找到每轮另发到 OpenAI 的独立 moderation 请求。** 有模型返回的 moderation 元数据解析、命令及工具的本地审批，以及可选择的 Guardian 自动审核。非第一方 provider 的 Guardian 默认审核选活跃模型，另有显式模型覆盖与管理策略。Guardian v2 异步评分连接入口要求 Codex 后端认证。终端里出现安全提示、或会话向内网模型发起第二个推理请求，都需要结合具体调用判断。实测 TUI 的两次模型请求分别对应用户对话和 TUI 生成会话标题，后者请求里有 `thread_title` 标识。［[模型返回解析](../../codex-rs/codex-api/src/sse/responses.rs#L322) · [审核模型选择](../../codex-rs/core/src/guardian/reviewer_config.rs#L194) · [异步评分认证门](../../codex-rs/ext/guardian-v2/src/async_scorer/sampler/connection_pool.rs#L446) · [TUI 标题](../../codex-rs/tui/src/app/thread_title.rs#L68)］

| 目标 | 用途和触发条件 |
| --- | --- |
| 自定义 `base_url`、可选 `model_catalog_url` | 推理、模型发现、显式启用的网关辅助功能。网关模型发现按 provider 能力、认证、开关和缓存决定是否发请求。内嵌厂商模型目录不需要在线访问 models.dev。诊断也可主动探测推理端点和 `/models`。 |
| `registry.npmjs.org` | **默认 npm 形态 TUI 自动查版本。** Release 构建、识别为 Nuwax npm 安装且缓存缺失或超过 20 小时时，从后台读取包元数据。更新弹窗已经禁用，后台版本刷新仍可达。设顶层 `check_for_update_on_startup = false` 可停止 TUI 请求。完整 `doctor` 单独查询 npm dist-tags，该配置仅展示在诊断里，无法关闭其 npm 请求。`update` 及 npm 安装也会触发包管理器网络。 |
| `chatgpt.com`、`api.openai.com`、`auth.openai.com`，以及配置选择的 OpenAI 地域或 FedRAMP 端点 | 内置 OpenAI provider、ChatGPT 登录和刷新、账号/空间相关功能等保留。完整 `doctor` 在坏配置时还会主动回退到 ChatGPT 可达性探测。仅用 `NUWAX_*` 的测试也走到了该默认探测。当前 `doctor` 的 `load_config` 接收 NUWAX 环境输入，但未把它送进调用的 config builder。默认 provider 为 `openai`，企业部署须显式选择自定义 provider。 |
| `chatgpt.com/backend-api/plugins/*`、`api.github.com`、`github.com/openai/plugins.git` | 插件目录、featured 及 curated 同步默认关闭。设置 `NUWAX_OPENAI_EGRESS=1` 可重新启用相关路径。插件 HTTP 客户端和启动任务有各自的门。用户配置的 marketplace、MCP 和脚本可访问各自地址。TUI 配置 `pull-request-number` 或 `branch-changes` 时也有独立的 GitHub CLI 查询路径。 |
| `chatgpt.com` 的 WebSocket、`auth.openai.com`、配置的实时端点 | 远程控制、Runtime Agent 实例注册、显式开启的实时会话等。默认政企模型会话不依赖这些功能。显式远程控制参数能启动该功能，企业配置可由托管 requirements 禁用。 |
| `chatgpt.com/backend-api/codex/analytics-events/events` | 产品分析的默认后端。解析配置时 `[analytics] enabled` 缺省为 false。开启后还有认证和事件筛选条件。独立于 `NUWAX_OPENAI_EGRESS`。 |
| OTLP 自定义地址；Statsig | 明确配置 OTLP 的日志、指标或 trace 导出器才有相应的收集器目的地。内置 Statsig 在 exporter 解析阶段直接变成 `None`。本地日志和埋点名称可以继续存在。 |
| `o33249.ingest.us.sentry.io` | 反馈上报的内置目标。`[feedback] enabled` **默认 true**。TUI 用户主动提交反馈或客户端显式调用 `feedback/upload` 时可发；选择带日志时可能附带日志、会话记录和诊断等。设置 `enabled = false` 后上传 RPC 被拒绝。独立于分析和 OpenAI 出站开关。 |
| `nuwa-packages.oss-rg-china-mainland.aliyuncs.com` | npm `postinstall` 下载平台二进制，命令启动时若平台缓存缺失或不完整也会重新下载。缓存完整时 JS 包装器直接启动二进制。部署建议连同辅助程序预置。 |
| `raw.githubusercontent.com`、`persistent.oaistatic.com`、`developers.openai.com` | TUI 内置公告预热和 pets 下载在 fork 中禁用。源码的报错、文档链接也会出现这些字符串。显式启动的桌面应用下载可使用 `persistent.oaistatic.com`，仓库仍保留独立的上游 daemon 安装脚本地址。 |
| 其他供应商、Git、MCP、代理与 OAuth、内网配置服务 | 按选用的 provider、配置及启动入口而定。例如 GCP 走 Vertex，AWS Bedrock 走选定 region，项目 skills、hooks、MCP 与工具可以启动子进程。代理连线的实际目的 IP 可能是代理本身，须结合目标域名、SNI 或 CONNECT 日志判断。 |
| `127.0.0.1`、`::1`、`0.0.0.0`、`::` | 回环通信或监听含义，例如本地 app-server、OAuth 回调、内置网络代理及本机模型。通配地址监听的暴露面需按使用方式另行判断。 |
| `8.8.8.8`、`1.1.1.1`、`100.68.58.50`、`169.254.169.254`、`192.0.2.0/24` 示例地址 | 核看的引用在网络策略和夹具测试、文档或基础设施脚本中。Gitea 脚本的 `ip route get 1.1.1.1` 用于取得选路地址。未发现普通 Harness 路径把这些地址作为固定联网目标。 |

主要实现入口。［[TUI 版本刷新](../../codex-rs/tui/src/updates.rs#L27) · [Doctor 版本检查](../../codex-rs/cli/src/doctor/updates.rs#L29) · [Doctor 坏配置分支](../../codex-rs/cli/src/doctor.rs#L562) · [Doctor 配置加载](../../codex-rs/cli/src/doctor.rs#L737) · [OpenAI 出站门](../../codex-rs/http-client/src/openai_egress.rs#L1) · [插件启动闸](../../codex-rs/core-plugins/src/manager.rs#L2910) · [反馈上传](../../codex-rs/app-server/src/request_processors/feedback_processor.rs#L55) · [Sentry 目的地](../../codex-rs/feedback/src/lib.rs#L62) · [分析与反馈默认值](../../codex-rs/core/src/config/mod.rs#L5083) · [Statsig](../../codex-rs/otel/src/config.rs#L16) · [npm 包装器](../../npm/bin/runtime.js#L164) · [模型发现](../../codex-rs/model-provider/src/models_endpoint.rs#L183)］

[endpoints.tsv](endpoints.tsv) 是文本盘点。扫描 10,492 份 Git 跟踪的文本文件，得到 719 个域名候选和 94 个 IP 候选。按 Git 跟踪路径读工作树，提取 URL authority、常见后缀的域名字面值、IP 格式字面值。数字版本、内联测试、文档、构建脚本、校验名单、监听地址均可能命中。分类以文件路径为依据，`source_or_config` 里也会出现内联测试。运行时拼接的域名、三方依赖代码和配置注入的任意地址需结合调用路径和网络证据。可用 [inventory.py](inventory.py) 重建。

## 容器实测

使用本机 OrbStack，容器仅有 `lo`，假 DNS 将 `gateway.audit.test` 解析到 `127.0.0.1`，其他域名返回 NXDOMAIN。用假 Key 与确定性的 Chat SSE，无工具调用。原生发布二进制设置与 npm 包装器相同的 `CODEX_INSTALL_SOURCE=npm_nuwax`。用回环 pcap、DNS 日志、假网关 HTTP 日志及 `strace -f` 同时取证。对照场景故意连接文档示例 IP `192.0.2.1:443`，系统调用显示 `ENETUNREACH`，验证即使没形成数据包也能观察到直接连接尝试。

| 场景 | 观察 |
| --- | --- |
| 发布二进制 `--version` | 无 DNS 查询或 IP 连接。 |
| TOML 网关，`exec` | 返回 `AUDIT_OK`。仅查询假网关，发 `POST /v1/chat/completions`。 |
| TOML 网关，TUI 冷启动空闲 | 尝试查询 `registry.npmjs.org` 的 A/AAAA，无模型请求。另见本机回环连接。 |
| TOML 网关，TUI 一轮 | 同时查询 npm 与假网关，向网关发两个模型请求，完成对话。 |
| TOML 网关，TUI 一轮，关闭启动更新 | 完成对话和本地实验中的标题请求，DNS 只见假网关，网关连接及同命名空间回环连接。 |
| TOML 网关，独立 app-server，stdio 初始化、建线程和一轮对话 | 返回 `AUDIT_OK`，仅假网关。 |
| TOML 网关，完整 `doctor --json`，关闭启动更新 | 查询假网关和 `registry.npmjs.org`，诊断 JSON 将 npm 探测失败记为 warning，进程仍退出 0。 |
| TOML 网关，`doctor --network-only --json` | 只查询及探测假网关，成功退出。 |
| 破损 TOML，完整 `doctor --json` | 启动时发现配置错误，仍查询 `chatgpt.com`，进程退出 1。 |
| 只用 `NUWAX_*`、干净用户配置 | `exec` 走假网关。完整 `doctor` 查询 npm 和 `chatgpt.com`；TUI 进入 OpenAI 登录引导；独立 app-server 建出的线程为 `openai`，缺凭据，模型轮失败。将用户目录移出临时路径复测，四个入口结果一致。 |
| TOML 网关，显式调用 `feedback/upload` | 默认配置查询 `o33249.ingest.us.sentry.io`。禁用 feedback 后 RPC 直接拒绝，DNS 无该域名。两次都没有把反馈发送到外网。 |

源归档 SHA-256 为 `890e68168f1be49030e281e55b0a661a8dcfefafa5fdbad02dfecaf09f91d1f3`，归档内三项 `SHA256SUMS` 均通过。本轮覆盖 Linux ARM64 的短时正常会话和表中诊断路径。macOS、Windows、其他架构、真实认证、真实网关后端、长时间会话、第三方扩展和端点返回重定向均未做动态验收。外部域名在本地解析阶段被拒，证据证明发起查询的意图，未产生公网 HTTPS 连接。

[capture-evidence.tar.gz](capture-evidence.tar.gz) 包含原始 pcap、DNS 和连接日志以及合成测试的进程输出。解压后，使用 `tcpdump -nn -r evidence/tui-idle/loopback.pcap 'port 53'` 查看 npm 正例，用 `evidence/tui-updates-off/loopback.pcap` 对照。网络调用记录在各场景的 `syscalls.log`。

## 政企部署和复验

生产环境建议同时在应用配置和外部出口管控落地。用只读的部署配置固定网关，预置发布包与配套文件，专用用户目录不要复用登录态，禁止或限定额外的插件、MCP、hook 和代理。网络层从容器、Pod 或 VM 阻断公网，只允许内网模型网关与企业内部 DNS，按需添加明确批准的服务。要求内部 DNS 同时记录或拒绝未批准的公网域名查询。从客户边界观测 DNS、IPv4/IPv6、TCP/UDP、代理 CONNECT 及被拒记录。对普通 K8s NetworkPolicy，通过 Pod、命名空间选择器或 IP 段描述放行目标，按实际 CNI 验证服务地址的 NAT 顺序。若要通过域名治理，使用企业出口代理、网关或已支持域名策略的网络插件。［[Kubernetes NetworkPolicy](https://kubernetes.io/docs/concepts/services-networking/network-policies/)］

以下配置中的网关 URL、协议、模型和密钥应由部署环境提供。进程环境可显式设 `NUWAX_OPENAI_EGRESS=0`，以覆盖旧别名可能带来的开启值。在托管 requirements 支持的平台，可进一步锁定 `check_for_update_on_startup = false`、`allow_remote_control = false` 和 `[feedback] enabled = false`。

```toml
model = "internal-model"
model_provider = "enterprise"
check_for_update_on_startup = false
web_search = "disabled"

[model_providers.enterprise]
name = "Enterprise Gateway"
base_url = "https://models.corp.example/v1"
wire_api = "chat"
env_key = "ENTERPRISE_LLM_API_KEY"

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
trace_exporter = "none"
metrics_exporter = "none"
```

使用上述持久化配置时，可把 `doctor --network-only --json` 用于企业诊断网关连通性。**完整 `doctor` 无法用这个启动更新配置关闭它自己的 npm 查询**。对 bad config，仍要依靠出口策略防止回退探测流出。建议产品侧增加纯本地诊断模式，将公网版本查询改为显式启用，接回 `NUWAX_*` 配置并移除诊断失败时的公网回退。政企发行配置可把更新与反馈上传设为默认关闭，避免把文档里的隐私默认理解成全进程的出站许可。

复现本次实验时，在专用目录预置 `probe.py`、解压后的 `bundle/` 和与基础镜像架构匹配的 `tools/usr/bin/strace`。测试用的是已有 `python:3.13-slim` ARM64 镜像（`sha256:70729b46c69b4f1e97c4822c1af3df53a1476cf5ddc6c087c0c10bc3a5678c2f`）及 Debian 13 ARM64 的 strace 6.13，可提前用已验签的 Debian 源下载 `strace` 包，再用 `dpkg-deb -x` 解到 `tools/`。下载安装准备在独立环境完成。运行记录写入该目录下的 `evidence/`。用于重复执行时用 `AUDIT_OUTPUT` 选一个新的输出目录。可用 `AUDIT_CASES` 传逗号分隔的场景名，环境变量模式使用 `AUDIT_PROVIDER_SOURCE=env`。

```bash
docker run --pull=never --rm --network none \
  --cap-drop ALL --cap-add NET_RAW --cap-add NET_BIND_SERVICE --cap-add SYS_PTRACE \
  --mount "type=bind,src=$PWD,dst=/audit" \
  python:3.13-slim python /audit/probe.py
```

上面的 capabilities 只给临时测试容器。生产验收可在独立 VM 或部署平台边界抓包。按交付制品摘要跑干净启动、首次对话、退出、恢复会话、模型列表、更新诊断及配置异常。再跑一轮真实内网网关对话，代理或网关流量单独观测。若要同时测试几个服务，可以把假 DNS/假模型和 Harness 放进 Docker 内部网络，或给 VM 单独配置防火墙。除数据包外应保留防火墙拒绝日志或进程连接记录。［[Docker 网络隔离](https://docs.docker.com/reference/cli/docker/network/create/#network-internal-mode---internal) · [Docker DNS](https://docs.docker.com/engine/network/#dns-services)］
