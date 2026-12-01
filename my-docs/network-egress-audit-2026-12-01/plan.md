# Nuwax Harness 外联修复实施方案

待评审。需求和执行顺序见 [Spec](spec.md) 与 [Tasks](tasks.md)。

## 1. 补齐 NUWAX 环境配置

- **Doctor**。复用现有 `model_cli_overrides` 生成 `LaunchOverrides`。当前 `load_config` 收到 `NuwaxEnvInput` 后走了只传 CLI 的 builder。让本地诊断与显式网络诊断共用已解析的覆盖项。继续遵循 `-m`、`-c`、`--oss` 和配置文件的既有优先级。［[Doctor 配置入口](../../codex-rs/cli/src/doctor.rs#L737) · [支持两层的配置入口](../../codex-rs/cli/src/cloud_config.rs#L52)］
- **独立 app-server**。`--print-startup-config` 已计算环境层，实际启动构造 `ConfigManager` 时只传 `LaunchOverrides::from_cli`。让两个可执行入口的真实启动与展示路径共享覆盖项解析。先解析选用的环境组，再初始化认证、监听和后台任务。宿主嵌入 API 继续使用调用方明确传入的配置。［[启动配置展示](../../codex-rs/app-server/src/startup_config.rs#L112) · [实际启动](../../codex-rs/app-server/src/lib.rs#L555)］
- **TUI 内嵌 app-server**。环境层已传到 server，启动时的 `account/read` 调用 `load_latest_config(None)`，它转到 `load_non_project_config`，该 builder 漏了 `env_seed_overrides`。在无项目配置加载处补齐。验证账号判断、无项目 `config/read`、初始线程和恢复路径。保留无项目上下文，避免把 cwd 的项目配置带进全局配置。［[账号读取](../../codex-rs/app-server/src/request_processors/account_processor/workspace_routing.rs#L296) · [无项目配置加载](../../codex-rs/app-server/src/config_manager.rs#L278)］

继续使用现有解析器、`EnvSeed` 层及保留 provider ID 的校验。选用的环境组不完整时尽早报错。测试合成密钥在 JSON 和错误输出里不可见。远端 app-server 仍在远端进程配置，TUI 无需增加凭据传递路径。［[环境变量优先级](../../codex-rs/utils/cli/src/nuwax_env.rs#L97) · [TUI 远端入口](../../codex-rs/tui/src/lib.rs#L1108)］

## 2. 主动诊断改为显式操作

| 命令 | 行为 |
| --- | --- |
| `doctor [--json]`、内部 `doctor --feedback --json` | 检查本地配置、安装、磁盘、现有认证状态、数据库和版本缓存。远端 HTTP、WebSocket、MCP 探测与身份刷新全部跳过。 |
| `doctor --network-only [--json]` | 保留现有显式入口。探测有效 provider 的协议端点、适用的模型目录和明确支持的 Responses WebSocket。无法确定去向时说明原因。 |
| `doctor --check-updates [--json]` | 本地诊断加一次 npm 版本查询，保留已有超时和响应体上限。与 `--network-only` 和内部 `--feedback` 互斥。 |

- 默认模式复用 `ConfigBuilder`，使用空 cloud loader 读取本地配置层和本机托管文件。即使旧登录态或配置服务已存在，也不初始化远端配置获取或认证刷新。报告明确远端策略未获取。显式网络模式也先使用本地可验证的托管策略。若必须获取远端策略才能授权该探测，或者认证凭据需要去其他站点刷新，报告条件不足并跳过相关探测。仅在选定的目标允许时建立连接。［[现有 cloud builder](../../codex-rs/cli/src/cloud_config.rs#L52) · [配置加载请求 snapshot](../../codex-rs/config/src/loader/mod.rs#L254)］
- 删除错误分支的 `default_reachability_plan`。坏配置时保留错误报告，所有探测跳过。显式网络检测基于有效路由，避免只因默认 provider ID 是 `openai` 而猜测公网目标。按 Chat、Anthropic、Responses 的实际协议选择探测路径。目前所有 provider 都被探测 `/responses`。使用轻量探测，区分主机可达、权限拒绝和方法限制。阻止诊断请求跳转到计划外的目标。［[现有诊断目标构造](../../codex-rs/cli/src/doctor.rs#L2753) · [网络诊断入口](../../codex-rs/cli/src/doctor/network.rs#L28)］
- 拆开本地版本诊断与 npm 请求，显式分支才构建版本查询客户端，并检查现有应用出站策略，拒绝跨目标跳转。保留现有检查 ID、报告字段和退出码语义，在检查明细体现探测被跳过，兼容只识别 `ok/warning/fail` 的 JSON 消费者。原来依赖完整 doctor 判断网络的脚本需要显式选用相应参数。［[版本诊断](../../codex-rs/cli/src/doctor/updates.rs#L29)］
- 逐项检查本地模式的 MCP、系统代理和认证分支。反馈上传和本地保存共用附件代码，带日志时会启动 `doctor --json --feedback`。该内部入口只能执行本地诊断，并测本地保存带日志时的进程行为。［[MCP 探测](../../codex-rs/cli/src/doctor.rs#L1671) · [反馈附件子进程](../../codex-rs/app-server/src/request_processors/feedback_doctor_report.rs#L103)］

## 3. 版本检查与反馈的默认值

- 将有效配置中的 `check_for_update_on_startup` 缺省设为 false，TUI 仍读取原有字段。显式 true、缓存逻辑与托管要求继续生效。正常 TUI 即使无缓存也不自动查询 npm。保留显式 `nuwax-harness update`。［[TUI 更新条件](../../codex-rs/tui/src/updates.rs#L27) · [配置默认值](../../codex-rs/core/src/config/mod.rs#L4593)］
- 将 `[feedback] enabled` 缺省设为 false，继续在服务端上传入口先检查再准备附件。显式开启恢复上传，TUI 遵循配置显示提示。`feedback/save` 仍走本地文件分支。沿用托管反馈设置，说明当前运行中的 app-server 何时重新读取设置。［[反馈默认值](../../codex-rs/core/src/config/mod.rs#L5094) · [反馈上传和保存](../../codex-rs/app-server/src/request_processors/feedback_processor.rs#L55)］

## 4. npm 下载留在安装阶段

基于现有必需文件判定，把缓存查找和网络获取拆开。正常命令和兼容命令 `nuwax-codex` 只查对应版本和平台的本地缓存，再启动原生程序。缺主文件或辅助程序时退出非零，点名缺件与修复方式。安装脚本继续用现有 staging 目录和并发发布锁。

这是独立的打包兼容性变化。原来跳过 npm 安装脚本或依赖启动自动修复缓存的用户，需要先准备 bundle。联网修复方式可验证 `npm rebuild -g @nuwax-ai/nuwax-harness` 或显式重装，离线交付在内部制品渠道预置同版本及平台的完整原生归档。建议将这一变更单独提交，并先在隔离 npm 环境验证修复指引。［[共享包装器](../../npm/bin/runtime.js#L161) · [现有打包契约测试](../../scripts/test_nuwax_npm_package.mjs#L154)］

## 5. 文档与候选制品验收

实施时同步更新 `FORK.md` 与 `NUWAX-HARNESS.md`。说明新增诊断参数、默认值、显式联网、npm 安装和运行行为，以及 `NUWAX_OPENAI_EGRESS` 的实际覆盖范围。政企部署通过现有 requirements 锁定更新、反馈与远程控制，出口只放行批准的模型网关和 DNS。

复用 [容器探针](probe.py)。分别用单元与集成测试、原生 release 和真实 npm 包装入口验证。`cargo nextest` 钉住配置与诊断回归，npm 契约钉住下载边界。抓包记录 DNS、IPv4/IPv6 连接尝试和出站拒绝日志。TUI 更新场景必须用 release 包，源码版本和 debug 构建可能本来就跳过更新。先复跑已复现的 Linux ARM64，再按交付平台验收。保留旧版正对照、候选制品摘要与测试记录。
