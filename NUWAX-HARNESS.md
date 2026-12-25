# Nuwax Harness：配置与启动指南

本文是 fork 的**使用侧权威文档**：装什么、怎么配自定义模型(临时环境变量或持久
`config.toml`)、`NUWAX_*` 与 `CODEX_*` 两套环境变量怎么用，以及启动命令行、
App Server 或 ACP agent。兼容 OpenAI Chat Completions、OpenAI Responses 和
Anthropic Messages;默认通过 rig。原生 Responses 是可选通路，适合需要上游传输
的 GPT 或兼容中转站。模型仍需具备相应的工具调用或视觉能力，选择协议不会补足
模型自身缺失的能力。

**fork 的行为差异**(协议路由、窗口语义、压缩、品牌)见 [FORK.md](FORK.md);
无凭据环境变量模板见 [nuwax.env.example](nuwax.env.example)(harness CLI)与
[acp.env.example](acp.env.example)(ACP agent)。

## 1. 安装与名称

```bash
npm install -g @nuwax-ai/nuwax-harness@latest
command -v nuwax-harness
nuwax-harness --version
```

**发布包自带 ripgrep（2026-11-24 起）**：归档里有 `codex-path/rg` 与
`codex-package.json`，引擎认出包布局后把它前置到 PATH，`doctor` 的
`search` 行会显示 `file exists (bundled, …/codex-path/rg)`，不再依赖系统装
ripgrep。aarch64 Linux musl 例外（上游没有该目标的 musl rg），该平台回退到系统 rg。

**精简系统缺 CA 证书时（2026-11-24 起）**：引擎会在平台信任根不可用时回退到
编译进二进制的 Mozilla 根，所以大多数情况无需额外安装；如果两条路径都失败，会直接报
`HTTP client could not be built: …` 并给出修复命令（`apt install ca-certificates` /
`apk add ca-certificates` / `dnf install ca-certificates`，或设 `SSL_CERT_FILE`
指向可读的 PEM 包），不会再重试几次后静默结束。

**Linux 一律装 musl 版（2026-11-24 起）**。musl 是静态链接，Ubuntu 18/20/22/24、
Debian、麒麟、UOS 都能直接跑；gnu 版链接的是构建机的 glibc（当前 CI 是 2.39/2.43），
在 Ubuntu 22.04（2.35）上会报 `GLIBC_2.39 not found`。需要 glibc 的 NSS（加域机器
用 AD/LDAP/sssd 解析账号与主机名，musl 不实现）时显式回退：

```bash
NUWAX_LIBC=gnu npm install -g @nuwax-ai/nuwax-harness@latest
```

在 musl 主机（Alpine）上写 `NUWAX_LIBC=gnu` 会直接报错——那个二进制在那里跑不起来。

### 源码安装(开发与日常 dogfood)

改完代码一条命令更新本地 `nuwax-harness`,不必等 npm 发布:

```bash
cd <仓库>/codex-rs && set -a && source <V8 env 文件> && set +a && \
  CARGO_TARGET_DIR="$PWD/target" \
  cargo install --path cli --bin codex --root ~/.nuwax-cargo --locked --force
ln -sf ~/.nuwax-cargo/bin/codex ~/.cargo/bin/nuwax-harness
```

- 源码构建版本号恒为 `0.0.0`,可用来区分 npm 版;workspace 版本恒占位,
  因此每次重装都需要 `--force`。`CARGO_TARGET_DIR` 固定后后续重装走增量编译。
  **建议指向项目目录下的 `codex-rs/target`**:缓存会跟仓库一起留在同一块盘上;
  旧的 `~/.nuwax-cargo-target` 写法会把 10G+ 缓存堆到系统盘。
- 不要用 `cp` 原地覆盖已安装的二进制:macOS 会因签名缓存失效直接 SIGKILL
  (`Killed: 9`);`cargo install --force` 走临时文件 + rename,不会踩到。
- V8 env 文件由 `scripts/prefetch_rusty_v8.sh` 生成;不 source 它构建会失败。
- 安装到独立 root 再软链,**不要**把 fork 的 `codex` 装进 `~/.cargo/bin`,
  避免与官方 codex(如 homebrew 的 `/opt/homebrew/bin/codex`)冲突。
- 源码二进制运行 TUI 前需设 `CODEX_INSTALL_SOURCE=npm_nuwax`(可放进下文的
  环境变量文件),否则会尝试自启共享 daemon(需要完整 npm 包布局,必失败);
  设置后走内嵌 app-server,与 npm 制品行为一致。


npm 组织包名是 **`@nuwax-ai/nuwax-harness`**，主命令和发布归档内的主二进制叫
**`nuwax-harness`**（Windows 为 `nuwax-harness.exe`）。该组织包只导出新主命令。
兼容命令 `nuwax-codex` 由 npm 层的 JS 转发（`bin/nuwax-codex.js`）提供，
**发布归档与平台分包内不再附带 `nuwax-codex` 二进制别名**——请勿在安装脚本中
按该文件名解析二进制路径（2026-11-06 起；ACP 的 `NUWAX_PATH` 使用
`command -v nuwax-harness` 返回的绝对路径）。
Rust crate、源码构建目标和 `codex-code-mode-host` 等辅助程序保持内部名称；
发布包会处理主程序改名，请完整安装同一版本，保留其配套辅助程序。

默认数据目录是 **`~/.nuwax-harness`**，保存配置、会话与本地状态；显式
`NUWAX_HOME`（同义别名 `CODEX_HOME`）优先；显式设置的路径须预先 `mkdir -p`
创建，可将它设到外接盘。两者同时设置且值不同会在启动时报错并点名两个变量。
此版本不读取、迁移或删除旧用户级 `.codex-nuwax`、`.nuwax-codex` 或 `.codex` 默认目录。
项目中的 `.codex/` 属于项目级配置/资源入口，仍按既有规则加载，与上述用户级默认目录改名分开。
npm 下载缓存是 **`~/.nuwax-harness-cache`**，用于保存
对应版本和平台的主程序及辅助程序，与会话数据目录分开。
容器等运行期 `HOME` 与安装期不一致时，用绝对路径 `NUWAX_HARNESS_CACHE_DIR`
指定缓存根目录；ACP 适配器与 npm 包读同一个变量。**安装期（postinstall 下载）
就要设同一个值**，只在运行期设置会让缓存仍落在构建期的 `HOME` 下，运行期依然
找不到。

## 2. 直接运行：`NUWAX_*`

这是 CLI、`exec` 和独立 `app-server` 共用的入口。以下以 OpenAI Chat 为例，
把 Base URL 和模型名换成平台实际提供的值：

```bash
export NUWAX_BASE_URL='https://your-provider.example/v1'
export NUWAX_WIRE_API='chat'
export NUWAX_MODEL='your-model-id'
export NUWAX_BRIDGE='rig'
# 从受保护的环境注入 NUWAX_API_KEY；也可在 Bash 中临时输入：
read -r -s -p 'API Key: ' NUWAX_API_KEY
printf '\n'
export NUWAX_API_KEY

# 交互式命令行
nuwax-harness

# 单次执行；在现有 Git 项目中运行
nuwax-harness exec '请只回复 OK'

# 独立 App Server，默认通过 stdio 传输 JSON-RPC
nuwax-harness app-server --stdio
```

`app-server` 需要由客户端完成初始化与会话调用，启动本身不会发送一条模型对话。
若确实需要本机 WebSocket 接入，可用
`nuwax-harness app-server --listen ws://127.0.0.1:4500`。

fork 增加的 app-server 通知（2026-12-14/17，均**瞬态、不落盘、恢复会话不重放**）：

| 方法 | 含义 |
| --- | --- |
| `turn/toolCall/started` | 模型开始输出某个工具调用（只有工具名，参数尚未生成）。`startId` 是适配器早建卡片的键 |
| `turn/toolCall/resolved` | 开始态的结局：`linked`（`callId` 是之后所有条目事件的 id）/ `unconfirmed`（输出在调用写完前断了）/ `not_executed`（调用处理完但无可见执行步骤）/ `interrupted` |
| `reasoningControl` | 请求"关闭思考"但路由无已知关闭写法，按厂商默认发出（信息性） |

可复制 [nuwax.env.example](nuwax.env.example) 到仓库外的受保护目录，改好地址与模型后加载：

```bash
mkdir -p "$HOME/.config/nuwax-harness"
cp nuwax.env.example "$HOME/.config/nuwax-harness/agent.env"
chmod 600 "$HOME/.config/nuwax-harness/agent.env"
# 先通过你的密钥管理方式导出 NUWAX_API_KEY，再加载；模板不会保存真实 Key。
. "$HOME/.config/nuwax-harness/agent.env"
mkdir -p "${NUWAX_HOME:-$HOME/.nuwax-harness}"
nuwax-harness doctor --json
nuwax-harness exec '请只回复 OK'
```

环境模板是可信的 **Shell 配置**，不会被程序自动读取，也不是 Docker 或 systemd 的
原始 env-file 格式。只加载自己维护的文件。`$NUWAX_HOME/.env` 不能激活 `NUWAX_*`
启动组，变量必须进入启动进程的真实环境。

### 协议与桥选择

| 目标 | `NUWAX_WIRE_API` | `NUWAX_BRIDGE` | Base URL 的含义 |
| --- | --- | --- | --- |
| OpenAI Chat Completions | `chat` | `rig`，或不设 | 平台的 Chat API 基址 |
| OpenAI Responses，经 rig | `responses` | `rig`，或不设 | 平台的 Responses API 基址 |
| Anthropic Messages | `anthropic` | `rig`，或不设 | 平台的 Messages API 基址 |
| 原生 OpenAI Responses | `responses` | `native` | 官方或中转站的 Responses API 基址 |

`genai` 备用桥已于 2026-12-15 删除，取值只剩 `rig`、`native`。再写 `NUWAX_BRIDGE=genai` 或在
provider 里写 `experimental_bridge = "genai"`，启动即报错点名，不会静默换成别的桥。

使用平台提供的**协议基址**，不要自行附加 `/chat/completions`、`/responses` 或
`/messages`。协议由变量决定，不会从 URL 自动推断。不同协议可能使用完全不同的基址。
例如本项目验收时 GLM 的 Chat 基址为 `https://open.bigmodel.cn/api/coding/paas/v4`，
Responses 为 `https://open.bigmodel.cn/api/v1`，Anthropic 为
`https://open.bigmodel.cn/api/anthropic`；实际以你账号所属套餐提供的地址和模型为准。

切换到原生 Responses：

```bash
export NUWAX_BASE_URL='https://your-responses-provider.example/v1'
export NUWAX_WIRE_API='responses'
export NUWAX_BRIDGE='native'
export NUWAX_MODEL='your-model-id'
# NUWAX_API_KEY 同时换为该端点的 Key。
nuwax-harness doctor --json
```

原生时 doctor 路由会显示 `bridge: native transport`；rig 显示
`bridge: rig (model bridge)`。切回 Chat 或 Anthropic 时，必须将 `NUWAX_BRIDGE`
改回 `rig` 或 `unset NUWAX_BRIDGE`。`native` 与这两种协议组合会报错。
本轮实网原生验收使用 GLM；不能据此宣称每个官方 GPT 或中转站都已逐一实测。

### 直接入口变量表

| 变量 | 用途与约束 |
| --- | --- |
| `NUWAX_BASE_URL` | 完整 HTTP(S) 基址，不能在 URL 用户信息中夹带凭据 |
| `NUWAX_WIRE_API` | `chat`、`responses`、`anthropic`；必须显式设置 |
| `NUWAX_API_KEY` | 该协议端点的 Key，与上述两项成组设置，不允许空值 |
| `NUWAX_MODEL` | 平台实际模型 ID；完整启动组需要它，或用显式 `--model` / `-m` 提供模型 |
| `NUWAX_BRIDGE` | 可选：`rig`、`native`；不设时保持本 fork 的 rig 默认值 |
| `NUWAX_MAX_OUTPUT_TOKENS` | 可选正整数，每次生成的输出上限（同义 `CODEX_MAX_OUTPUT_TOKENS`）。**不只属于本组**：对 config.toml 里选中的 provider 也生效（填到它没声明的 `max_output_tokens`）；不是上下文窗口大小 |
| `NUWAX_OUTPUT_CONTINUATION` | `true` / `false`，纯正文被输出上限截断时是否在同一 turn 自动续写（见 §4"输出被上限截断时的行为"）。**默认关闭**：每次续写都是一次付费采样，每 turn 最多 2 次。等价于 `[features] output_continuation`，显式 `-c features.output_continuation=...` 优先。值不是 true/false 时启动即报错并点名变量 |
| `NUWAX_UPDATE_PLAN` | `true` / `false`，控制模型的 `update_plan`（待办清单）工具。**默认关闭**，跟随上游 0.152.0 的 opt-in 决定（openai/codex#41744）。等价于 `[tools.update_plan] enabled = <值>`，但显式 `-c tools.update_plan.enabled=...` 优先于本变量。清单只影响"给人看的进度"，压缩后可能丢失，不承担长任务的防漂移职责（那是 goal 的事）。值不是 true/false 时启动即报错并点名变量 |
| `NUWAX_REQUEST_MAX_RETRIES` | 可选非负整数，HTTP 请求重试次数，`0` 表示本层仅发一次 |
| `NUWAX_STREAM_MAX_RETRIES` | 可选非负整数，流恢复/采样重试预算，`0` 禁用本层重试 |
| `NUWAX_STREAM_IDLE_TIMEOUT_MS` | 可选正整数，流空闲超时，单位毫秒；不是整轮总时限。rig 0.47 起（引擎 0.18.59 之后）Chat/Anthropic 线上大于 300000（5 分钟）的值完整生效——更早的引擎在完全没有字节的静默段里最多只等 5 分钟 |
| `NUWAX_DISABLE_THINKING` | 可选，别名 `CODEX_DISABLE_THINKING`，不需要随启动组。`true`/`1`/`yes`/`on`（不分大小写）= 把整轮运行的思考钉在关闭（等价于 `NUWAX_THINKING_CONFIG` 的 `force_off = true`），`/model`、Plan 模式、轮内设置更新、子代理都打不开；`false`/`0`/`no`/`off` 不起作用，其他取值启动报错并点名变量。与显式 `-c model_reasoning_effort=…` 同时给时 `-c` 胜出；与正档位的 `NUWAX_MODEL_REASONING_EFFORT` 冲突时启动报错并点名两边（完整合并表见 §5 的同名行）。发出什么由 provider 的声明决定：Chat 线有 `thinking_off` 条目按声明发；没声明的**不传思考参数**，TUI 与 `codex exec` 会提示本轮使用模型默认；只有显式 `reasoning_can_disable = false` 才在发请求前拒绝 |
| `NUWAX_HOME` | 会话、配置、状态目录；不设时为 `~/.nuwax-harness`，可覆盖为外接盘或持久化卷绝对路径。旧拼写 `CODEX_HOME` 永久兼容（同时设置且值相同视为迁移期写法；值不同则启动报错，两个变量名都会出现在错误里） |

`NUWAX_BRIDGE`、输出上限和重试变量必须随完整启动组使用，孤立设置会报错。
仅单独设置 `NUWAX_MODEL` 可以选择既有 provider 的模型，并不会自动切换端点。
未覆盖时，provider 默认请求重试为 4、流重试为 5、流空闲超时为 300000 毫秒；
请求与流重试是不同层，两者不构成单一总请求上限。重试次数的有效值最多为 100。

配置优先级为：显式 CLI 模型/provider 选择 > 显式 `-c` 对应键 > 本组环境变量 >
配置文件。显式选择其他 provider 时，整组 `NUWAX_*` 不参与该次运行。
临时 provider ID `nuwax_env` 是保留名称，不要在配置文件里手工定义同名 provider。

## 3. 持久配置：config.toml（日常推荐）

> 本目录同时承载 skills、agent 角色、模型覆盖等扩展配置，完整布局见 §8。

环境变量组适合一次性对比；日常长期使用建议把 provider 写进
`~/.nuwax-harness/config.toml`（目录用 `NUWAX_HOME` 改）。
**API Key 有两种写法**（2026-11-05 起，见 [FORK.md §7.6](FORK.md)）：

- `api_key = "<key>"`——直接把 key 存进**用户级** config.toml（TUI 向导的默认方式；
  输入框隐藏，写入文件权限 0600，保存即生效、无需 export 或重启）。这是约定而非
  强制：项目级 `.codex/` 与托管配置通常进版本库或分发给他人，请在那里改用
  `env_key`，不要把明文 key 写进去。
- `env_key = "GLM_API_KEY"`——只记变量名，key 留在环境变量里（高级选项，适合
  CI/容器与不希望 key 落盘的场景）。

两种来源与 `experimental_bearer_token`、`auth`、`aws` **互斥**：同一 provider 同时
配置多个会在启动时报错并点名字段（不静默选一个）。

以 GLM Coding Plan（Anthropic 线，本项目实网验证最充分的线）为例：

```toml
# ~/.nuwax-harness/config.toml
model = "GLM-5.3-Flash"
model_provider = "glm"

# 按平台规格填真实窗口；自定义模型的显式覆盖全额生效（见 §4）
model_context_window = 1000000

[model_providers.glm]
name = "GLM Coding Plan (Anthropic)"
base_url = "https://open.bigmodel.cn/api/anthropic"
env_key = "GLM_API_KEY"          # 方式二：Key 从该环境变量读取，不落盘
# api_key = "<你的key>"          # 方式一（默认）：直接存本文件，0600；与 env_key 互斥
wire_api = "anthropic"           # responses | chat | anthropic
anthropic_prompt_caching = true  # 可选：Anthropic 线 prompt 缓存（opt-in，5 分钟 TTL）
# models = ["GLM-5.3-Flash", "GLM-5.3"]  # 可选：固定 /model 列表（见下表）
# max_output_tokens = 8192       # 可选：输出上限；Anthropic 线不设时默认 16384
```

产品分析和内置 Statsig 遥测默认关闭。产品分析可通过 `[analytics] enabled = true`
开启。已配置的模型目录、远程 MCP、企业配置服务和自定义 OTLP 收集器仍可按各自设置连接。

选 `env_key` 方式时，Key 放进受保护环境文件（沿用 §2 的 agent.env 模式，`chmod 600`）：

```bash
echo "export GLM_API_KEY='<你的key>'" >> "$HOME/.config/nuwax-harness/agent.env"
```

想对比多条协议线，用 profile 追加 provider：

```toml
[profiles.glm-chat]
model = "GLM-5.3-Flash"
model_provider = "glm-chat"

[model_providers.glm-chat]
name = "GLM Coding Plan (OpenAI Chat)"
base_url = "https://open.bigmodel.cn/api/coding/paas/v4"
env_key = "GLM_API_KEY"
wire_api = "chat"
```

启动：`nuwax-harness --profile glm-chat`，或临时 `nuwax-harness -c model_provider=glm-chat`。
三条线都经 rig 桥（Responses 线为同协议透传）。

provider 常用字段：

| 字段 | 说明 |
| --- | --- |
| `base_url` | 平台**协议基址**，不要自行拼接 `/chat/completions` 等路径 |
| `env_key` | **方式二**：存 Key 的环境变量名，Key 不落盘；与 `api_key` 互斥 |
| `wire_api` | `responses` / `chat` / `anthropic`（后两者为 fork 扩展） |
| `anthropic_prompt_caching` | 可选；Anthropic 线 `cache_control` 断点，默认关 |
| `responses_trailing_tool_result_user_turn` | 可选；Responses 线网关兼容三件套（图片 `detail:"original"`→`auto`、工具结果图片数组挪进紧随 user turn、fco 结尾补占位 user turn），**默认开**；官方 OpenAI 等规格忠实网关可设 `false` 恢复逐字透传（2026-11-14 起） |
| `max_output_tokens` | 可选；每次生成的输出上限 |
| `request_max_retries` / `stream_max_retries` / `stream_idle_timeout_ms` | 可选；重试与流空闲超时 |
| `reasoning_effort_levels` | 可选；该网关的模型真实接受的 effort 档位(如 `["low","high","max"]`)，见 §4 |
| `thinking_off` | 可选；Chat 线上"关闭思考"的显式机制，**按精确模型 id** 配置，如 `thinking_off = { "qwen4-35b-a3b" = "chat_template_kwargs", "qwen3.8-27b" = "none" }`。机制取值：`chat_template_kwargs`（vLLM/sglang/Qwen 模板开关）→ 发 `chat_template_kwargs = { enable_thinking = false }` 并省略 `reasoning_effort`；`none`（OpenAI 写法）→ 只发 `reasoning_effort = "none"`。命中条目时按声明编码；**未配置时引擎不推断任何端点或模型名**，走"省略 + 提示本轮使用厂商默认"（见下面 `reasoning_can_disable` 行的决策顺序）。写哪种取决于你的部署（模板/启动参数），请用抓包或 `/tokenize` 确认后显式声明。仅 **chat wire + rig 桥**（其它 wire/桥在配置加载期拒绝，避免"配置了却没生效"）；未知机制值同样在加载期报错（2026-12-04 起，`none` 于 2026-12-05 加入） |
| `reasoning_can_disable` | 可选，三态：`true` = 显式关闭合法，按当前协议的标准写法关（Anthropic 发 `thinking: {"type":"disabled"}`，Responses 原样发 `effort: "none"`；Chat 没有标准写法，落到下面的"不传参数"）；`false` = 关闭在发请求前拒绝，三条线都是，可以单独设置，不需要同时声明 `reasoning_effort_levels`；但不得与非空 `thinking_off` 并存，否则加载期报错）；不设 = 不声明任何事，显式关闭请求**不传参数**。**provider 级**：对同一 provider 的所有模型生效，只在单模型家族的 provider 上声明。与 `reasoning_effort_levels`（允许档位）、`thinking_off`（怎么编码关闭）三轴独立。**显式关闭的决策顺序（三条线共用，2026-12-14）**：`false` → 发请求前拒绝，文案点名 `NUWAX_DISABLE_THINKING`；Chat 线精确模型有 `thinking_off` 条目 → 按声明编码；Anthropic / Responses 线 `true` → 标准写法；其余 → **不传参数**，由部署默认决定，并提示"本轮使用模型默认"——模型在厂商目录里明确记着不思考、且模型名只属于一家时不提示。目录只决定发不发提示，不决定发什么；引擎不内置任何按端点/模型名的表 |
| `thinking_effort_style` | 可选（2026-12-06）：**Anthropic 线**上"正档位"的写法。`adaptive` = `thinking: {"type":"adaptive"}` 与 `output_config.effort` 并发（MiMo Token Plan、MiniMax M3 / M3.1-Flash 实测只认这种）；`output_config` = 只发 `output_config.effort`（GLM-5.3-Flash Coding Plan 实测只认这种；也是不设时的默认形状）。网关对两种写法都回 200 却只执行一种，所以写错不会报错、只是不生效——请用抓包或思考长度对照确认后声明。仅 **anthropic wire + rig 桥**读取；配在 chat/responses 或 native 上在加载期报错点名；值不在词表同样加载期报错。不影响显式 Off（它走 `reasoning_can_disable` 的决策顺序，见上） |
| `thinking_inline` | 可选，**覆盖**（2026-12-12 起默认自动）：`true` 强制从首个响应起把开头到 `</think>` 的内容拆成 thinking；`false` 是总开关——预填拆分、显式 `<think>` 拆分、学习全部关闭，回到 12-11 之前的行为。**不填=自动**——引擎从同一部署+模型+思考设置的流里学习：首个响应原样显示，之后的响应自动把思考放进 thinking 块。无需用户配置；只有首个响应不符合预期或部署行为不稳定时才需要声明。仅 chat wire + rig 桥，其它线不受影响。**`true` 的作用域跟随本次实际发出的参数**（2026-12-14 起）：① 本次请求带了正档位 → 从首个响应起拆分；② 没选档位，或想关思考但写法未知、回退厂商默认 → 进入自动学习模式（通常一个有效响应后即可识别预填行为，学习状态在当前引擎进程内有效），与不填共用学习状态；③ 请求已把关闭编码发出（`thinking_off` 命中或 `none` 词）→ 不假设预填、不学习，网关遵守开关直接给出的答案保持为正文，显式 `<think>` 仍拆分。此前 `true` 对所有请求无条件拆分：关闭时或默认档位不预填的部署上，整段答案被当成思考、正文为空。排查：若拆分正确但正文仍为空、stderr 出现 `inline <think> span closed with no answer after it`，是网关只返回了思考没有正文（m10092 在 low/high/xhigh 下偶发），引擎不会把思考回填成答案。 |
| `api_key` | **方式一（默认）**：直接保存的 API key（TUI 向导默认方式，输入框隐藏、配置文件 0600）。与 `env_key`/`experimental_bearer_token`/`auth`/`aws` 互斥，冲突启动即报错；错误、日志与 `config/read` 层视图均不回显该值 |
| `models` | 可选；该 provider 服务的模型 slug 列表。声明后 `/model` 恰好列出这些模型（不再显示与本 provider 无关的内置 GPT 种子）；每个 slug 的窗口/档位元数据仍从内置厂商目录按 slug 解析，未知 slug 用占位元数据（272k 窗口）并告警。空列表、空串、重复 slug（不分大小写）启动即报错。`-m`/`NUWAX_MODEL` 选声明外的模型不受限制 |

**在 TUI 里看到思考**：Chat 线上拆出来的思考（模板预填 `<think>` 的自动拆分、开头的显式 `<think>`）与服务端的
`reasoning_content` 走同一条路，属于 reasoning 的**原始内容**。交互式 TUI 默认只显示 reasoning 摘要，原始内容要在
config.toml 顶层设 `show_raw_agent_reasoning = true` 才显示；不设时看到的是干净的答案，思考没有丢，只是不展示。
一个例外：`--oss` 启动且没有显式配置该键时，默认显示原始思考。
ACP 客户端不受此开关影响（思考走 `agent_thought_chunk`）；`codex exec --json` 只输出带摘要的 reasoning。

其他常用顶层键：`model_auto_compact_ratio` / `model_auto_compact_token_limit`（见 §4）、
`[tools] tool_search = false`（MCP 工具全量直出，见 FORK.md §7.1）。

**跨模型窗口迁移**（大窗口会话切到小模型时自动压缩，见 FORK.md §5.3）也可调参，
缺省即下表值，越界启动即报错并点名键：

```toml
migration_compact_ratio = 0.8            # 历史+固定前缀可占窗口的比例
migration_compact_retain_ratio = 0.16    # 原样保留的尾部占比
migration_compact_max_span_ratio = 0.5   # 单次摘要请求占窗口上限
migration_compact_max_ranges = 8         # 每个 pass 最多摘要段数（1–64）
```

`migration_compact_max_ranges` 是**每个 pass** 的摘要段数：一个 turn 内引擎会重复
执行 pass 直到历史入预算（每轮硬上限 32 个 pass）。仍无法收敛时（pass 触顶、无
合法切点或摘要失败），引擎会按目标窗口**裁剪较老上下文**（不摘要、一次性提示），
用目标模型继续本轮——原始会话记录始终保留；若指令+工具+当前输入本身超窗则明确
报错。摘要请求都由目标模型发出，2048 输出上限；预算是估算口径，最终以网关真实
限制为准。

窗口偏小的本地模型（如 16K）建议把 `migration_compact_ratio` 降到 `0.7`：固定
前缀（指令+工具）本身要占 4–5K，留给历史的余量比比例看起来更紧。

要点：自定义 provider 不弹官方登录界面，凭据用 `api_key`（默认）或 `env_key`
二选一即可直接进 TUI/exec；
优先级为显式 CLI（`-m`/`-c`）> 环境种子（`NUWAX_*`/`CODEX_*`）> config.toml；
`nuwax_env` 是保留 provider ID，不要在配置文件里手工定义。验证配置：
`nuwax-harness doctor --json`，看 `config.model_routing` 的 provider/wire/bridge/
effective context window 是否符合预期。

多厂商切换提示：同一会话跨厂商续接/切换的协议原语（`thread/resume` 带显式
`model`+`model_provider` 覆盖）已内建；给每个 provider 配上 `models` 后，
`/model` 的列表就是各厂商自己的模型，且 **All-models 列表会追加"其他厂商"
的模型行**——空闲时选中即可切换当前会话；执行中选中则提示等待，当前轮正常
结束或停止完成后自动切换，期间多次选择只保留最后一次。切换前暂停后续输入
的自动发送，避免发到旧模型；离开当前会话会取消待切换选择。历史保留，会话级
切换，不改 config.toml；旧模型的 thinking 不跨厂商携带；key 未配置的厂商行会置灰。
切换了 provider 后再打开旧会话**不会变成只读**：会话保留自己创建时的 provider
（2026-11-05 起），默认 provider 不同只在日志里记一笔，直接接着对话即可。只有该
provider **已被删除/不再配置**（或组织策略强制指定其它 provider）时才会拦，这时
提示条里的 **`r`** 可以用当前配置的模型把会话接过来。CLI 等价：
`nuwax-harness resume <会话id> -c model=<模型> -c model_provider=<provider>`。
分级 UX 的剩余部分（窗口缩减警告）见
[多厂商模型切换方案](my-docs/multi-vendor-model-switch-plan-2026-11-04.md)。

不想手编 config.toml 时，用向导新增/更新厂商：`/model` → All models 列表底部
**Manage providers…**。预置 8 家厂商模板（GLM/MiMo/DeepSeek/Kimi/StepFun/
MiniMax 等，模板只是预填、各步可改）；自定义走 id/显示名/base URL/协议/
凭据方式/模型列表各步；预览将写入的 TOML 块并二次确认后落盘 config.toml。
**凭据三选一**：直接粘贴 API key（默认，输入框隐藏，落盘 0600，预览只显示圆点
状态行）、环境变量名、或不鉴权。直接键保存后刷新本会话配置，该厂商的模型立即
出现在 `/model`，**无需 export、无需重启**；选环境变量方式时才需要
`export $KEY` 并重启 TUI。无论哪种方式，key 值都不会出现在提示、错误或日志里
（见 FORK.md §7.6）。

## 4. 上下文、输出与压缩

自定义模型的真实上下文窗口不能靠名称自动可靠推断，应按平台规格设置。
以下数字只展示写法，不能直接当作所有模型的能力：

```bash
export NUWAX_MODEL_CONTEXT_WINDOW='128000'   # 同义 CODEX_MODEL_CONTEXT_WINDOW 永久兼容
export NUWAX_MAX_OUTPUT_TOKENS='4096'
export NUWAX_AUTO_COMPACT_RATIO='0.8'
```

| 变量（`NUWAX_*` 别名同名去前缀） | 用途 |
| --- | --- |
| `NUWAX_MODEL_CONTEXT_WINDOW`（同义 `CODEX_MODEL_CONTEXT_WINDOW`） | 正整数 token 数，告诉本地预算和压缩逻辑模型窗口大小 |
| `NUWAX_AUTO_COMPACT_TOKEN_LIMIT`（同义 `CODEX_AUTO_COMPACT_TOKEN_LIMIT`） | 可选正整数，指定触发自动压缩的 token 阈值 |
| `NUWAX_AUTO_COMPACT_RATIO`（同义 `CODEX_AUTO_COMPACT_RATIO`） | 可选 `(0, 1]` 小数，未设置显式 token 阈值时按有效窗口比例触发压缩 |
| `NUWAX_MODEL_REASONING_EFFORT`（同义 `CODEX_MODEL_REASONING_EFFORT`） | 可选：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`、`ultra`、`persistent`；具体模型/协议须支持该值 |
| `NUWAX_MAX_OUTPUT_TOKENS`（同义 `CODEX_MAX_OUTPUT_TOKENS`） | 可选正整数，全局输出上限。优先级：`-c model_providers.<id>.max_output_tokens` > 本变量 > provider 在 config.toml 声明的 `max_output_tokens`（声明了就不覆盖）> 模型目录的 `limit.output` > 窗口一半。未设置时自动用目录值，例如 MiMo 会得到 131072 而不是窗口一半。**经 ACP 适配器启动时**：适配器自己消费 `NUWAX_MAX_OUTPUT_TOKENS` 写进网关 provider 并从子进程环境剥离，所以引擎侧收不到它；两条路径结果一致（同一个上限），不会互相覆盖 |

`NUWAX_*` 与 `CODEX_*` 同时设置且取值不一致时启动即报错并点名两个变量；
只设其一时按上表生效（`NUWAX_*` 优先）。

输出被上限截断时的行为（2026-12-17，未发版）：

- **工具调用参数被截断**（模型正在生成工具参数时撞上 `max_tokens`）：半截调用
  **绝不执行**；引擎把一条模型可见的 invalid tool error 写入历史并在**同一 turn**
  让模型拆小重试，默认最多 2 次；用户界面不显示任何英文错误。
- **最终失败是结构化错误**：恢复耗尽或纯文本截断时，app-server 错误码为
  `outputLimitExceeded`（不再是 `other`），适配器映射为 `output_limit` 会话失败，
  客户端按 `SYS_USER_LANG` 显示中/英业务文案，不再显示绿勾。
- **纯文本截断自动续写**默认**关闭**（与 nuwaxcode 对齐：它的正文截断也是就地结束；
  且每次续写都是一次付费采样）。需要时按部署/智能体开启：
  ```bash
  NUWAX_OUTPUT_CONTINUATION=true
  ```
  等价于 config.toml 的 `[features] output_continuation = true`；显式
  `-c features.output_continuation=...` 优先于变量，变量值不是 `true`/`false` 时启动即
  报错并点名变量。经 ACP 适配器使用时原样透传给引擎，不需要改适配器或客户端。
  开启后纯文本被截断时，已输出正文保留，同一 turn 内自动带着不可见的续写指令再采样
  （不新增用户消息、不重复已输出内容、指令不写入历史），与工具截断共享每 turn
  2 次的恢复预算；超出预算同样以 `outputLimitExceeded` 结束。
- **压缩摘要不会接受半截输出**：压缩（含迁移压缩）没有续写语义；摘要生成撞上输出
  上限时直接以 `outputLimitExceeded` 失败并按已报用量记账，不会写入或替换 checkpoint。
  收到标记为未完成的 `output_item.done` 也不会提前执行工具。

窗口与压缩种子的行为（2026-10-28 起；压缩默认 2026-11-02 调整为 80%）：

- **未显式配置压缩阈值时，按有效窗口的 80% 触发自动压缩**（2026-11-02 起，
  原 90%）。原因：三方网关普遍为输出留预留（实测 GLM 1M 窗口在 ~95-98 万
  拒绝），且压缩请求自身携带全量历史，90% 触发线余量不足。显式阈值
  （`NUWAX_AUTO_COMPACT_TOKEN_LIMIT` / config 同名键）**直接生效、不再被
  90% 封顶**——配置 95 万就是 95 万（以前会被静默钳到 90 万）；越过窗口
  满载线（窗口×有效百分比）时启动告警提示。`NUWAX_AUTO_COMPACT_RATIO`
  语义不变（未设显式阈值时按比例派生）。
- 不在模型目录中的**自定义模型**，`model_context_window` 显式覆盖**全额
  生效**（不再被未知模型 272k 占位上限钳制）：大窗口厂商（如 GLM-5.3-Flash
  的 1M）按真实窗口使用，压缩阈值随真实窗口派生。
- **中途压缩检查点（2026-11-09 起）**：`config.toml` 的
  `model_mid_turn_compact_threshold_percent`（默认 `90`，`0` 关闭，越界 fail-fast）
  控制"一轮还没结束时、每步工具调用之后"是否前台压缩。托管异步压缩只在官方网关
  可用，三方网关此前在工具循环中途没有任何压缩点，只能等请求被拒后补救。
- **图片字节预算（2026-11-10 起）**：`NUWAX_IMAGE_MAX_BYTES`（同义
  `CODEX_IMAGE_MAX_BYTES`，config 键 `image_byte_budget_bytes`）限制单张图片进入
  会话历史时的编码体积。不设置时**按线路决定**：Chat 桥把 `detail: original` 改写成
  `high`、Anthropic 线没有 detail 字段，这两条线默认 **2 MiB**；只有 Responses 线且
  模型声明支持 `detail: original` 才不设预算。设 `0` 是显式关闭。超限图片**无损优先**
  处理：已达标直通；
  alpha 全不透明（含截图工具默认 RGBA）打平走 JPEG 阶梯 85→75→65；真半透明
  保 PNG 走尺寸阶梯。token 计数不变。chat 协议每轮重发历史，截图密集的网页
  开发任务靠它把请求体压回网关限制内。
- **没配 provider 时fail-fast，不再静默打官方域名（2026-11-10 起）**：既没配
  `model_provider`（于是用内置默认）、也没有任何凭据（provider 里没 key、headers
  里没 Authorization、环境里没 `OPENAI_API_KEY`/`CODEX_API_KEY`、没登录）时，引擎
  **在请求发出前**就报错点名该配什么，不会再发出一个必然 401 的请求、也不会让
  `api.openai.com` 出现在错误里。显式配了 `model_provider`、配了 key、或用
  ChatGPT 登录的用户完全不受影响；AWS / `auth.command` / `gateway_oauth` 等凭据
  在别处的 provider 也不受影响。
- **thinking/effort 默认不传（2026-11-10 起）**：用户、环境变量、后端都没设置
  effort 时，引擎在 chat 与 anthropic 两个 wire 上都**省略**该字段，模型厂商按自己
  的默认执行（GLM-5.3 官方默认 `max`、现代 Claude 默认开思考、OpenAI GPT-5.x
  默认 `medium`）——不再由 harness 猜一个档位。要显式控制就用
  `NUWAX_MODEL_REASONING_EFFORT`（别名 `CODEX_MODEL_REASONING_EFFORT`，取值
  `low/medium/high/max` 等，非法值 fail-fast 点名）；关闭思考用
  `NUWAX_DISABLE_THINKING=1`（**2026-12-14 起引擎原生读取**，等价于
  `NUWAX_THINKING_CONFIG` 的 `force_off = true`，整轮运行锁在关闭）：发什么由
  provider 的声明决定——Chat 线有 `thinking_off` 条目就按声明发；没声明的**不传任何
  思考参数**，并提示"本轮使用模型默认"（目录里明确不思考的模型连提示也不发）；只有
  provider 显式 `reasoning_can_disable = false` 才在发请求前拒绝并点名要关掉的开关。
  取值见 §2 的直接入口变量表，合并规则见 §5 的同名行。档位门（vendor 目录档位表）只校验 chat 线。
  ACP 客户端 UI 会显示 "Vendor default" 表示当前走厂商默认。
- **网关 413 自愈（2026-11-10 起）**：网关以 `413 Payload Too Large` 拒绝
  请求体时，引擎不再把它当未知失败——自动压缩摘要、按预算裁剪旧截图与工具
  输出后重试；仍被拒才终态。终态文案只说"请求被拒收、会话已保留"，不出现
  字节数等底层细节（排查看 `app-server.log` 的 `gateway rejected the request
  body size` warn）。
- **厂商模型目录（2026-11-02 起）**：GLM/MiMo/Step/DeepSeek/MiniMax 等主流厂商的
  模型元数据来自内置目录（models.dev 快照 + fork 实证 overlay），**零配置即得
  真实窗口与档位门**——如 GLM-5.3-Flash 自动 1M 窗口、`medium` 会在发送前被拒
  （真实档位 low/high/max）。显式配置仍然优先：窗口向上覆盖生效且告警；provider
  的 `reasoning_effort_levels` 覆盖目录档位；`model_providers.<id>.
  ignore_catalog_effort_levels = true` 可按 provider 关闭目录档位回退宽松。未收录
  模型走 fallback 占位（272k）并告警点名应设的配置项。`$NUWAX_HOME/models.d/
  *.toml` 可自行扩展（逐字段深合并，坏文件启动即报错点名；窗口/百分比生效，
  档位表暂不进请求期档位门——档位请用 provider 的 `reasoning_effort_levels`）。目录命中与否、来源
  与双侧数值，`doctor` 的 model_routing 一眼可见。
- 配大了自愈（2026-11-02 起两面齐备）：**事前**，轮前压缩判定把本轮待加入
  输入的估算计入阈值（单轮大输入不会再一步跨过阈值与网关真实上限）；**事后**，
  采样阶段收到超窗错误——网关拒绝体（如 GLM `1261 prompt is too long`）或本地
  预算闸门——自动"压缩一次、重试一次"恢复（有界：每步一次，压缩被禁用或
  无可压缩历史时才硬报错）；压缩请求自身被拒时按"删最旧条目重试"兜底。
  目录内官方模型（gpt-\*）仍按目录权威上限钳制。
- `model_context_window` 与 `model_auto_compact_token_limit` 为 0/负数时
  config 加载即报错（`must be a positive token count`），环境变量入口同样拒绝。
- 对应 config.toml 键与上述环境变量同名（`model_context_window`、
  `model_auto_compact_token_limit`、`model_auto_compact_ratio`），优先级为
  显式 `-c` > 环境变量 > config.toml。

这些 `CODEX_*` 也是 Rust 程序自身支持的通用变量，与下节 ACP 专有网关变量含义不同。

### reasoning effort 档位：选模型真实存在的档

`NUWAX_MODEL_REASONING_EFFORT` 接受 `none`/`minimal`/`low`/`medium`/`high`/
`xhigh`/`max`/`ultra`/`persistent`,但**目标模型支不支持是另一回事**。智谱官方文档
([concept-param#reasoning_effort](https://docs.bigmodel.cn/cn/guide/start/concept-param#reasoning_effort))：

| 模型 | 支持档位 | 非支持值的处理 |
|---|---|---|
| GLM-5.3 / GLM-5.3-FLASH / GLM-5.3-FLASHX | **仅 `max` / `high` / `low`** | 文档未说明 |
| GLM-5.2 | `max`/`xhigh`/`high`/`medium`/`low`/`minimal`/`none` | `low`/`medium` → 映射为 `high`;`xhigh` → `max`;`none`/`minimal` → 放弃思考 |

**重要：200 不代表档位被采纳。** 2026-10-29 在官方 Anthropic 端点实测,
`output_config.effort` 传 `low`/`medium`/`high`/`xhigh`/`max`/`minimal`/`ultra`/
`none` **全部返回 200**——包括任何 GLM 档位表里都没有的 `minimal` 和 `ultra`。
也就是说该端点**不校验 effort 取值**：请求被接受，但档位可能被映射、被忽略，
或落到默认档。我们桥把 Codex `medium` 映射为 Anthropic `medium`
(`codex-rust-rig-bridge/src/convert_request.rs:295`),对 GLM-5.3-Flash
**本就不是真实档位**。

因此：**用 GLM-5.3-Flash 时请显式设 `max`/`high`/`low`**,不要依赖默认映射;
换模型前先查它的档位表。这类跨网关差异由环境变量显式控制,引擎不在背后静默改写
(设计决定见 [FORK.md §10](FORK.md))。

### 声明模型真实档位：`NUWAX_REASONING_EFFORT_LEVELS`

上面那个"200 不代表被采纳"的坑，根源是引擎不校验档位。现在可以显式声明：

```bash
# GLM-5.3 / GLM-5.3-FLASH / GLM-5.3-FLASHX：官方文档仅 low / high / max
export NUWAX_REASONING_EFFORT_LEVELS='low,high,max'
```

- 取值是**逗号分隔的 rig 档位词**：`minimal`/`low`/`medium`/`high`/`xhigh`/`max`。
  词表由 rig 的 `Effort` 枚举定义，我们不再自己维护一份；写错的词会在启动后
  第一次请求前就报错，**点名该变量、出错的词、以及 rig 接受的全部档位**。
- **声明档位只是"允许选什么"，不会替你选**（2026-12-14 起）：没有设
  `NUWAX_MODEL_REASONING_EFFORT` / `default_effort`、也没选档位时，请求里**不带任何**档位字段，
  由厂商默认决定。此前会把表的首项当默认发出去——`["low","high"]` 发 `low`，`["medium","high"]`
  发 `medium`，而 m10092 的 Qwen4 对 `medium` 直接 400。唯一例外：模型自带目录默认（官方 gpt 系列
  经远程目录进来）且该默认被声明表剔除时，退到首个存活档位；厂商目录与未知模型没有自带默认，一律不发。
- 声明之后：选了模型没有的档位(如对 GLM-5.3-Flash 用 `medium`)，会在**请求发出前**
  失败，不会再出现"发了 medium、拿到 low 的输出"这种静默偏差。
- `none`(关闭思考)**不走档位门**(2026-12-14 起)：声明了档位不再意味着拒绝关闭，
  `NUWAX_MODEL_REASONING_EFFORT=none` 按上面 `reasoning_can_disable` 一行的决策顺序处理；
  只有 provider 显式 `reasoning_can_disable = false` 才在请求发出前拒绝。
- **不能写 `none`/`off`**：它们表示"能否关闭思考"，是另一个轴，不是档位；
  写进去会被拒绝并说明原因。
- 不设置时保持宽松——沿用 rig 对未收录模型的默认，不校验档位(即修复前的行为)。
- config.toml 的对应键是 `model_providers.<id>.reasoning_effort_levels`，
  与该环境变量同义；显式 `-c` 优先。空列表与"不设置"含义不同(空列表表示
  "不接受任何档位")，因此空值会被拒绝。
- **该变量必须能附着到一个 provider**：随完整 `NUWAX_` 启动组使用，或配合
  `-c model_provider=<id>`。两者都没有时(例如只靠 config.toml 的
  `model_provider` 选 provider)会在启动时报错并点名该变量——静默丢掉比报错
  更糟，那会让你以为档位在校查，其实没有。用 `--oss` 等显式 provider 选择时
  同理，请把 `reasoning_effort_levels` 直接写进那个 provider 表。

两条经 rig 的线(Chat 与 Anthropic)都受这道门约束，原生 Responses 透传不经过
rig，档位由上游自己校验。两条线的实现方式不同(Anthropic 交给 rig 的类型化通道，
Chat 由桥自己校验)，但对你是同一件事：**配了档位表，选了表里没有的档就在发出前
报错**；没配则保持宽松。原因见 [FORK.md §10](FORK.md)。

### GLM-5.3-Flash 的推荐配置

引擎在 Default 模式**并不发送 effort**：网关模型对内置模型目录是陌生 slug，
`default_reasoning_level` 为 `None`（`models-manager/src/model_info.rs#L234`：未知 slug 的
fallback `ModelInfo` 里 `default_reasoning_level: None`），effort 整个字段都不上线，
档位由网关自己定。真正固定发 `medium` 的是 **TUI 的 Plan
模式预设**（`collaboration_mode_presets.rs` 的 Plan mask 钉死 `medium`，且按上游设计
`model_reasoning_effort` 不影响 Plan 模式——见 `chatwidget/settings.rs` 的
"Plan reasoning is controlled exclusively by the Plan preset"）。

```bash
export NUWAX_REASONING_EFFORT_LEVELS='low,high,max'   # 选错档在发出前就报错
export NUWAX_MODEL_REASONING_EFFORT='high'            # 落在一个真实档位
```

这两个变量在 **ACP 路径**（§5）下已经覆盖 Default 与 Plan 两种模式：适配器的
`CollaborationModeConfig.ts` 自己拼 collaboration mode，effort 取自 `ModelId`，
而 `ModelId` 的 effort 优先取 `NUWAX_MODEL_REASONING_EFFORT`，不经过引擎的 Plan 预设。

**只有直接跑 TUI** 才需要第三处配置，否则一进 Plan 模式档位门就会按 `medium`
拒绝请求（这是 0.18.24 之后的预期行为，修复前它会静默把 `medium` 发出去）：

```toml
# config.toml；该键没有环境变量别名，且只有 TUI 会应用它
plan_mode_reasoning_effort = "high"
```

档位表见[智谱 concept-param#reasoning_effort](https://docs.bigmodel.cn/cn/guide/start/concept-param#reasoning_effort)：
GLM-5.3 全系仅 `max`/`high`/`low`，GLM-5.2 为七档（`low`/`medium` 均映射为 `high`）。

**默认值保持 `medium` 不动**（与上游一致）。改成 `high` 只是把不兼容从 `medium`
挪到另一个词上，还会盖掉上面那道事前警报；`high` 也并非对所有网关都安全
（DeepSeek/MiMo/StepFun/Ollama 的档位表各不相同，本仓库因此不随包内置任何档位
声明）。要对某个部署改默认，用上面的环境变量，不要改引擎。

显式 `-c model_context_window=...` 等对应配置覆盖这些环境种子。
每个 `CODEX_*` 种子都有同义 `NUWAX_*` 别名（如 `NUWAX_MODEL_CONTEXT_WINDOW`）：
仅设其一即生效，`NUWAX_*` 是推荐写法；两者同设且值相同视为迁移期写法，
值不同则启动报错并点名两个变量。
输出、文本和图片都占窗口；增大配置数字不会扩大服务端的实际能力。

## 5. 通过 ACP agent 使用：`NUWAX_*`

网关变量必须放进 **ACP agent 进程**的环境（不是只放在外层的交互终端）。本 fork 的
推荐拼写统一为 `NUWAX_*`：每个变量也接受旧拼写（前缀不同、变量名同义），只设其一即
生效、同值幂等、异值 ACP 启动报错并点名两个变量。`NUWAX_REASONING_EFFORT_LEVELS`
只有一种拼写（它不是上游 codex 变量，见 §4）。

适配器**自己消费**的网关变量（`NUWAX_BASE_URL`、`NUWAX_API_PROTOCOL`、
`NUWAX_WIRE_API`、`NUWAX_API_KEY`、`NUWAX_BRIDGE`、`NUWAX_MAX_OUTPUT_TOKENS`）
不会透传给 app-server 子进程，因此引擎侧不会看到孤儿启动组（`NUWAX_MODEL` 例外地
留在子进程环境里：单独设置它本来就合法，只换模型不换端点）。其余引擎开关
（`NUWAX_IMAGE_MAX_BYTES`、`NUWAX_REQUEST_IMAGE_MAX_BYTES`、`NUWAX_TOOL_SEARCH`、
`NUWAX_OPENAI_EGRESS`、`NUWAX_AUTO_COMPACT_*`、`NUWAX_UPDATE_PLAN`、`NUWAX_OUTPUT_CONTINUATION`、`NUWAX_HOME`）由
app-server 子进程读取，与 CLI 语义相同。无前缀的 `MODEL_PROVIDER`、
`INITIAL_AGENT_MODE`、`NO_BROWSER`、`APP_SERVER_LOGS` 不设别名。

ACP 等待选择认证路由期间只用本地默认模型目录，并在显式登录前跳过已保存的 Codex 后端凭据、
后台 OpenAI workspace 查询和令牌交换。
已配置的企业 `requirements.config_server` 独立加载。切换网关若触发 app-server 重启，适配器
在新进程核对出站策略，校验失败时用此前的网关恢复会话。
自动标题和 AIR 自动建议走会话的模型网关，分别产生额外模型调用。设置
`CODEX_ACP_PROMPT_SUGGESTIONS=false` 可关闭 AIR 自动建议。

直接运行 `exec`、TUI 或独立 app-server 时，自定义直连 provider 同样跳过通过旧登录
或环境 Workload Identity 触发的 OpenAI 托管加载。明确配置的企业配置服务器仍可连接。

**内网部署请用自定义 provider，不要用 `openai_base_url`（2026-12-04 起）**。把
`openai_base_url` 指向自建网关时，内置 openai provider 仍带 `requires_openai_auth`；现在
只有 `base_url` 缺省或指向受支持的 OpenAI 自营 HTTPS 源才算第一方认证路径。指向自建网关、
非 HTTPS、非 443 端口、带用户名密码或仿冒域名时，磁盘上残留的 ChatGPT 登录不会被加载，
也不会刷新 `auth.openai.com` 或轮询 `chatgpt.com` 托管配置。要接自建网关请写
`[model_providers.<id>]` 或用 `NUWAX_*` 环境变量。

daemon 定时更新和自动同步 OpenAI curated 插件均需要开启 `NUWAX_OPENAI_EGRESS`。
手动更新仍按显式命令执行。

其中 `NUWAX_UPDATE_PLAN`（`true`/`false`，见 §4 变量表）**不在**适配器消费清单里，
会原样透传给 app-server，所以在 pod / ACP 场景只要把变量放进 agent 进程环境即可，
不需要改适配器或客户端：

```bash
NUWAX_UPDATE_PLAN=true <启动 ACP agent 的那条命令>
```

本地 `make harness-local`（nuwax-client）默认也会带上 `NUWAX_UPDATE_PLAN=true`，
需要关闭时用 `NUWAX_UPDATE_PLAN=false make harness-local`。

```bash
export NUWAX_PATH='/absolute/path/to/nuwax-harness'
export NUWAX_BASE_URL='https://your-provider.example/v1'
export NUWAX_API_PROTOCOL='openai'
export NUWAX_WIRE_API='chat'
export NUWAX_BRIDGE='rig'
export NUWAX_MODEL='your-model-id'
# 从受保护环境注入 NUWAX_API_KEY。
export NUWAX_MODEL_CONTEXT_WINDOW='128000'  # 替换为该模型的真实窗口
export INITIAL_AGENT_MODE='workspace-write'

cd /absolute/path/to/fork-codex-acp-ts
node --import tsx src/index.ts
```

`NUWAX_PATH` 使用安装后 `command -v nuwax-harness` 返回的绝对路径，或正式归档解压后
主二进制的绝对路径。它指向 **CLI 主程序**，ACP 自己附加 `app-server` 子命令；
不要指向 `codex-exec`、`codex-app-server`，也不要把 `app-server` 写进路径。

ACP 是 stdio 协议服务，由 ACP 宿主配置上述命令、工作目录和环境，然后完成
`initialize`、`session/new` 与 prompt。直接在终端启动只会等待协议输入。
若宿主使用 npm 启动，应写 `npm --silent start`，避免启动横幅污染协议 stdout。

可复制 [acp.env.example](acp.env.example) 到仓库外，修改后用 `. /绝对路径/acp.env`
加载，再执行上述 Node 命令。若宿主独立管理进程，须将相同变量配置进宿主的 agent
环境；当前终端的 export 不会自动更改已运行的宿主。

| 变量 | ACP 网关用途与默认值 |
| --- | --- |
| `NUWAX_PATH` | 固定实际运行的 fork CLI，使用绝对路径；不能带子命令 |
| `NUWAX_BASE_URL` | 设置后启用 ACP 环境网关，默认 provider ID 为 `custom-gateway` |
| `NUWAX_API_KEY` | 网关 Key；未设置时可回退到 `OPENAI_API_KEY`，建议只设前者避免串用 |
| `NUWAX_API_PROTOCOL` | `openai`（默认）或 `anthropic` |
| `NUWAX_WIRE_API` | OpenAI 协议族下为 `chat`（默认）或 `responses`；`NUWAX_BRIDGE=native` 时默认 `responses`（native 仅支持 Responses）；Anthropic 时无需设置 |
| `NUWAX_BRIDGE` | `rig`、`native`；不设则保持 rig 默认 |
| `NUWAX_MODEL` | 活动网关使用的平台模型 ID |
| `NUWAX_MAX_OUTPUT_TOKENS` | 每次生成的输出上限，与 CLI 同一旋钮（不是上下文窗口） |
| `NUWAX_MODEL_CONTEXT_WINDOW` | 活动网关的真实上下文窗口，正整数 token 数 |
| `NUWAX_MODEL_REASONING_EFFORT` | 可选：Default 模式使用的 effort 档位；不设则请求里不带档位字段，由厂商默认决定（2026-12-14 起不再取档位表首项）。**不影响 Plan 模式**（见 §4） |
| `NUWAX_REASONING_EFFORT_LEVELS` | 可选：逗号分隔的 rig 档位词，声明后选表外档位在请求发出前报错。**只有这一种拼写**；适配器只做形状解析，实际校验由引擎执行 |
| `NUWAX_DISABLE_THINKING` | 可选，别名 `CODEX_DISABLE_THINKING`（2026-12-14 起引擎原生读取，不再需要写 JSON）。`true`/`1`/`yes`/`on`（不分大小写）= 把整轮运行的思考钉在关闭，等价于 `NUWAX_THINKING_CONFIG` 的 `force_off = true`：`/model`、Plan 模式、轮内设置更新、子代理都不能把思考打开。`false`/`0`/`no`/`off` 不起作用，也不取消 JSON 里的 `force_off`；其他取值启动失败并点名变量。**与其他来源的合并**（引擎与 ACP 适配器同一张表）：显式 `-c model_reasoning_effort=…` 胜出；与 `NUWAX_MODEL_REASONING_EFFORT=none`、JSON 的 `force_off=true` 幂等；与正档位的 `NUWAX_MODEL_REASONING_EFFORT`、JSON 的 `force_off=false`、正档位的 `default_effort`、`reasoning_can_disable=false` 冲突，启动报错并点名两边。**发出什么**由 provider 的声明决定（见 [FORK.md §5.6](FORK.md)）：Chat 线有 `thinking_off` 条目按声明发；其余情况三条线都**不传思考参数**，只有 provider 显式 `reasoning_can_disable = true` 时才按协议标准写法关（Anthropic 发 `thinking: disabled`，Responses 发 `effort: none`）；显式 `false` 在发请求前拒绝 |
| `NUWAX_THINKING_CONFIG` | **推荐（2026-12-06）**：一个 JSON 对象描述当前部署的思考行为。字段：`default_effort`（`"vendor_default"` 不设显式档位 / `"none"` / 档位词）、`force_off`（钉在关闭意图，用户不能改选）、`reasoning_effort_levels`（允许档位，只校验）、`reasoning_can_disable`、`thinking_off`（精确模型 → `chat_template_kwargs` / `none`，仅 Chat）、`thinking_effort_style`（`adaptive` / `output_config`，仅 Anthropic）、`thinking_inline`（`true` 强制从首个流起拆分 / `false` 关闭自动拆分与学习，仅 Chat + rig；2026-12-14 起引擎的 JSON 解析器接受它，此前只有 ACP 适配器映射、CLI 会报 unknown field）。与 `NUWAX_MODEL_REASONING_EFFORT`、`NUWAX_REASONING_EFFORT_LEVELS`、`NUWAX_THINKING_OFF_STYLE` 按字段合并：相同幂等，冲突点名两边。拒绝未知字段、`null`、类型错、空表、空白 id、非法词、跨字段冲突，启动期报错并点名变量与路径（如 `NUWAX_THINKING_CONFIG.thinking_off["m"]`）。provider 字段随完整启动组或 `-c model_provider=<自定义 id>` 附着；不推断端点或模型名。示例：`'{"default_effort":"none","thinking_off":{"qwen4-35b-a3b":"chat_template_kwargs"}}'`；`'{"default_effort":"high","thinking_effort_style":"adaptive"}'` |
| `NUWAX_THINKING_OFF_STYLE` | 可选（原名 `NUWAX_THINKING_OFF`，ACP 1.2.72 用旧名发版，适配器保留旧名为别名并按解析后的 JSON 判冲突；**引擎只认新名**）：JSON `{ "<精确模型 id>": "<机制>" }`，声明该模型在 Chat 线上"关闭思考"的写法。机制：`chat_template_kwargs`（vLLM/sglang/Qwen 自建，发模板开关、不发 effort）或 `none`（OpenAI 写法，发 `reasoning_effort:"none"`）。显式 Off 命中条目时按声明编码；**未设置时引擎不推断端点或模型名**：省略并提示"本轮使用厂商默认"（省略后模型是否仍思考取决于部署的模板默认）。写哪种由你用抓包或 `/tokenize` 确认后显式声明。可随完整启动组或附着到 `-c model_provider=<自定义 id>`；附着内置 provider（openai 等）报错；机制值不在词表内在启动时报错点名变量（2026-12-04 起，`none` 于 2026-12-05 加入） |
| `NUWAX_PROVIDER_ID` / `NUWAX_PROVIDER_NAME` | 可选 provider ID / 展示名，不需要时不设 |
| `NUWAX_CONFIG` | 可选 JSON 对象，传入会话配置；高级配置需核对网关覆盖优先级 |
| `MODEL_PROVIDER` | 无活动网关时可选的 provider 选择；不要用它与环境网关表达矛盾选择 |
| `INITIAL_AGENT_MODE` | `read-only`、`workspace-write`、`agent`、`agent-full-access`；按实际授权选择 |
| `NO_BROWSER` | 设置后隐藏 ChatGPT 浏览器登录入口，适合无浏览器部署 |
| `APP_SERVER_LOGS` / `NUWAX_LOG_DIR` | 可选日志目录，前者优先；日志也需按敏感数据管理 |

ACP 四种常用配置：

| 目标 | `NUWAX_API_PROTOCOL` | `NUWAX_WIRE_API` | `NUWAX_BRIDGE` |
| --- | --- | --- | --- |
| Chat 经 rig | `openai` | `chat` | `rig` |
| Anthropic 经 rig | `anthropic` | `unset` | `rig` |
| Responses 经 rig | `openai` | `responses` | `rig` |
| 原生 Responses | `openai` | `responses` | `native` |

同时替换对应基址、Key、模型。Anthropic 入口由 `NUWAX_API_PROTOCOL=anthropic` 选择，
**不能**写 `NUWAX_WIRE_API=anthropic`。`native` 仅支持 OpenAI Responses。
设置 `NUWAX_BRIDGE` 却未设置 `NUWAX_BASE_URL` 会报错。

环境网关本身已授权，**无需额外发送显式 `authenticate`**。ACP 宿主若发送
`providers/set` 或任何显式 `authenticate`（API-key、ChatGPT、gateway），会按既有优先级
替换或清除环境网关、桥选择与凭据。想继续使用部署环境时，不要再让宿主主动改登录方式。

同一次运行只选一套入口配置：上面这组变量就是 ACP 的环境网关本身，`NUWAX_BRIDGE`、
`NUWAX_MAX_OUTPUT_TOKENS` 等都由适配器消费并翻译成会话配置，不会再与"引擎侧启动组"
叠成第二套网关。若改用 CLI（§2），则那套启动组与这里的差异只在协议的表达方式。

## 6. Linux / 容器与 Windows

Linux 服务和容器同样要求变量进入实际 agent 进程。为独立服务实例设置各自的
`NUWAX_HOME`，放在可写的持久化目录；使用不同凭据的实例分别启动，不复用共享 daemon
来承载各自进程环境凭据。NUWAX 启动组激活时会排除共享 daemon 路径。

Docker 已有镜像可显式透传当前环境，例如主程序和配套文件安装在镜像 `/opt/nuwax/`：

```bash
docker run --rm -i \
  --env NUWAX_BASE_URL --env NUWAX_WIRE_API --env NUWAX_MODEL \
  --env NUWAX_API_KEY --env NUWAX_BRIDGE \
  --env NUWAX_HOME=/state \
  --mount type=volume,source=nuwax-harness-state,target=/state \
  --entrypoint /opt/nuwax/nuwax-harness \
  your-built-image:your-version app-server --stdio
```

镜像名和主程序位置是示意，替换为你的实际镜像；其他预算变量需要时同样显式透传。
上述 Shell 模板含 `export` 和变量展开，不能直接传给 `docker --env-file` 或 systemd
`EnvironmentFile=`；这两种机制使用各自的 `NAME=value` 文件格式。

Windows PowerShell 的同等写法（这里演示原生 Responses）：

```powershell
$env:NUWAX_BASE_URL = 'https://your-responses-provider.example/v1'
$env:NUWAX_WIRE_API = 'responses'
$env:NUWAX_BRIDGE = 'native'
$env:NUWAX_MODEL = 'your-model-id'
# 通过你的受保护环境提供 $env:NUWAX_API_KEY。
& 'C:\Tools\nuwax-harness\nuwax-harness.exe' exec '请只回复 OK'
```

Windows 的发布主程序名是 `nuwax-harness.exe`；ACP 的 `NUWAX_PATH` 相应填该绝对路径。
已接受的 Windows 沙箱/终端平台限制不等于模型接入未实现，验收边界见项目 ROADMAP。

**Windows 沙箱与非交互会话（v0.18.88 起）**：`[windows] sandbox = "unelevated"`（受限令牌，
无需一次性安装）时，引擎从 SSH、服务、计划任务或 CI runner 启动也能在沙箱内运行 PowerShell——此前这类
会话（窗口站不是 `WinSta0`）里，沙箱内的 PowerShell、whoami 会以 `0xC0000142` 退出，只有 cmd.exe 能用。
桌面会话（客户端、终端里直接启动）不受此影响，行为也不变。注意默认 `windows.sandbox` 是关闭的：不配置时
命令不在沙箱里运行，审批是唯一的闸门。`"elevated"` 模式在非交互会话下仍不可用。

排查：若沙箱日志（`<NUWAX_HOME>\.sandbox\sandbox.<日期>.log`）出现
`window station lookup failed (stage=…); launching on WinSta0\…`，说明引擎没读到自己所在的窗口站名、退回了
`WinSta0`——在非交互会话里这会让沙箱内 PowerShell、whoami 再次以 `0xC0000142` 退出。把这一整行（含 `stage`、
`error`、`provided`、`needed` 字段）反馈即可定位是哪一步失败。正常情况下日志里没有这一行。

## 7. 图片与排查

本地图片通过结构化图片块发送：Chat 使用 `image_url`，Responses 使用 `input_image`，
Anthropic 使用 `image` 的 Base64 source。无法提供服务端可访问的 URL 时，内联数据是正常
路径；不要把本地 `file://` 路径当成远端可访问 URL，也不要把 Base64 粘成普通提示词文本。
MCP 工具应返回 image 内容块，Code Mode 使用图片输出接口。图片仍消耗视觉 token，
本项目的图片预算与压缩会处理它们，但不能把附件引用理解成零上下文成本。

**两级图片预算**（都可关闭，都不是"越大越好"）：

- **单图**：`NUWAX_IMAGE_MAX_BYTES` 限制单张图片进入会话历史的编码体积，config 键为
  `image_byte_budget_bytes`。不设置时**按线路决定**：Chat 桥一律把 `detail: original`
  改写成 `high`、Anthropic 线没有 detail 字段，这两条线默认 **2 MiB**（多出的字节上游
  也会按自己的上限重采样）；只有 Responses 线且模型声明支持 `detail: original` 才不设
  预算。设 `0` 是显式关闭，设正整数是操作者自己的预算。
- **整请求**：`NUWAX_REQUEST_IMAGE_MAX_BYTES` 限制一次请求内联图片的总量，默认
  **20 MiB**，在会话准备完图片、发请求前执行：超预算就从最大的一张开始对半重压，单张
  压到 192 KiB 以下不再压；压到下限仍超预算时保留原图并打 `warn`（点名 budget/total），
  请求照发。设 `0` 关闭该 pass，非法值告警一次后回落默认。

- **工具输出入口**（2026-11-20 起，可按需调大）：工具结果里的图片在进入历史前还有一道
  入口限额——张数（默认 **8**）、单图 data URL（默认 **16 MiB**）、合计（默认 **24 MiB**）。
  超限会先把最旧的图重编码压小（JPEG 质量阶梯 + 尺寸阶梯，最小档是 64 KiB 量级），
  缩到最小档仍放不下才丢弃并写一行 `[omitted N image(s): …]`。环境变量：
  `NUWAX_IMAGE_MAX_COUNT`、`NUWAX_IMAGE_ENTRY_MAX_BYTES`、
  `NUWAX_IMAGE_ENTRY_MAX_TOTAL_BYTES`（兼容 `CODEX_` 前缀，异值启动报错）。要求
  `合计 ≥ 单图`；非法值或越界在启动时点名变量报错。注意两点：① 调大它们只影响
  "丢不丢/压多狠"，清晰度仍由单图预算和视觉 token 预算决定；② 张数还受**视觉 token
  预算**约束（标准 detail 每张约 1,844 token，单结果上限约 9,744 token），所以
  `NUWAX_IMAGE_MAX_COUNT` 实际超过约 5 张不会带来更多图片。

网关仍返回 413 时先看整请求预算，再看单图预算；token 计数两者都不改变。

遇到接入问题，依次核对：

1. `command -v nuwax-harness`、`--version` 和 ACP 的 `NUWAX_PATH` 是否指向本轮 fork。
2. Base URL、协议、Key、模型是否属于同一个平台/套餐，是否留有上一套环境变量。
3. `nuwax-harness doctor --json` 的 provider、wire 和 bridge 是否符合选择。
4. 是否有 CLI `-c`、本地配置或 ACP 的显式 provider/auth 选择覆盖了环境入口。
5. 上下文窗口、输出上限和模型实际能力是否一致。
6. 抓包看到 `chatgpt.com`，或日志里出现本机 hostname 与 `installation_id`：先核对目标与
   发起路径。OpenAI 第一方出站总闸默认**关闭**，只有 `NUWAX_OPENAI_EGRESS=1` 才打开
   （其他非空值按“写错”处理：报一次并保持关闭）。但旧版托管配置 loader、认证刷新与
   Git attribution 曾独立于该开关，不能仅凭目标域名断言开关已打开。2026-12-02 起，ACP
   延迟 provider 引导不加载默认 ChatGPT 托管配置；Apps、远程插件与 Git attribution 还要求
   当前会话 provider 使用第一方认证路径。默认自定义网关的启动、首轮、恢复和重启均不应
   因遗留登录态连接第一方服务。fork 面向经自有网关访问厂商模型的部署，这类自行联网的
   启动行为（app-server 远程控制、插件目录/已装态同步、curated 同步）不应在默认配置下
   发生。**版本注意**：引擎 `0.18.59` 及更早版本的 `codex exec`（含 `--ephemeral`）不经过
   这道闸，每次运行都会自行请求 `chatgpt.com/backend-api/plugins/featured` 与
   `github.com`（curated 同步）；之后的版本里 `exec`、TUI、app-server 全部受闸。内网部署
   不要用 `0.18.59` 及更早版本直接跑 `exec`。自建的插件目录镜像（非 OpenAI 域名）在闸关时
   照常可用。

自定义/未知模型收到的身份声明会注入**实际模型名**（"You are the {模型} model
… running in nuwax-harness"），因此询问"你是什么模型"应回答真实型号与
nuwax-harness；目录内官方模型（gpt-\*）保持上游身份声明。

不要用 `set -x`、`env` 全量转储或提交受保护环境文件来排查凭据。
### 诊断与外联

手动运行 `nuwax-harness doctor` 会检查本地配置、安装、磁盘、认证状态、数据库和版本缓存。
如果配置明确指定了 `config_server` 或 `chatgpt_base_url`，还可以读取该服务的托管配置。
仅有旧登录态或包内默认地址时，不会自行拉取 OpenAI 托管配置。

| 命令 | 联网行为 |
| --- | --- |
| `doctor [--json]` | 读取明确配置的托管服务，默认跳过模型和版本连通性探测。 |
| `doctor --network-only [--json]` | 加载并激活与运行时相同的有效应用网络策略；策略不可用时停止，拒绝目标在 DNS/建连前失败。普通与 seatbelt 探测共用该策略。OSS provider 与运行入口同优先级：`--local-provider` > 配置层 `oss_provider`；裸 `--oss` 不再固定选择 Ollama，未配置 provider 时明确报错。端点保留 base URL 查询参数，HTTP 重定向原样报告。 |
| `doctor --check-updates [--json]` | 本地诊断加一次 npm dist-tags 查询。 |
| `doctor --probe <url> [--json]` | 对指定的 HTTP(S) URL 发起 HEAD。配置不可用时也可使用，HTTP 重定向原样报告。 |
| `doctor --feedback --json`（内部） | 本地诊断，跳过托管配置和认证初始化，与所有联网参数互斥。 |

其余默认值也从这一版起改为**关闭**：

- `check_for_update_on_startup` 缺省 **false**，TUI 启动不再查 npm。显式写 `true`
  仍按原有缓存策略（20 小时）检查；`nuwax-harness update` 不受影响。
- `[feedback] enabled` 缺省 **false**，反馈上传（Sentry）默认拒绝；显式开启才上传，
  `feedback/save` 本地保存始终可用。

#### 配置坏了，又想确认网络通不通

这正是旧版做得最糟的地方：它会在配置不可用时**猜**目标（硬编码探测 `chatgpt.com`），
既可能是用户根本不用的服务，又是一次未批准的公网请求。现在：

- 默认 `doctor` 只报配置错误并跳过探测，报告里给出下一步提示
- 想知道网关通不通，直接点名目标：

```bash
nuwax-harness doctor --probe https://your-gateway.internal/v1/models
```

这条命令不依赖配置加载，所以配置语法错、变量缺失时同样可用。它只探测你给的那一个
URL，3xx 不会被跟随到别的主机。

**npm 安装形态的行为变化**：运行 `nuwax-harness` 不再因为缓存缺件去 OSS 下载，而是
立即报缺件并给出恢复方式（`npm rebuild -g @nuwax-ai/nuwax-harness`，或离线预置同版本
同平台的归档）。下载只发生在 `postinstall`。依赖"首次运行自动补下载"的部署需要改为
预置 bundle。

`doctor` 验证配置与路由，不代表实际端点已经完成模型调用；用短文本和真实工具各验一轮。
进一步的实现状态见 [ROADMAP](my-docs/ROADMAP.md)。

## 8. 目录布局与扩展配置：skills / agents（subagent 自定义提示词）/ 模型覆盖

配置根目录是 **`~/.nuwax-harness`**（`NUWAX_HOME`/`CODEX_HOME` 可整体改走他处，
如外接盘或持久化卷）。与上游 codex 的 `~/.codex` 完全隔离，互不读写。

```
~/.nuwax-harness/
├── config.toml                  # 主配置：provider、模型、[agents]、[skills]、[plugins] 等
├── <name>.config.toml           # 多 profile（--profile <name> 切换）
├── skills/                      # 技能目录
│   ├── <my-skill>/SKILL.md      # 用户技能：一个目录一个 SKILL.md
│   └── .system/                 # 内置技能，启动时自动刷新，不要手改
├── models.d/*.toml              # 自定义模型覆盖（逐字段深合并，fail-fast）
├── sessions/  history.jsonl     # 运行时产物（自动生成）
└── tmp/  *.sqlite               # 运行时产物（自动生成）
```

### 8.1 Skills（技能）

- **用户技能**可放在 `~/.agents/skills/<技能名>/SKILL.md`，也可放在 Harness 配置根的
  `skills/<技能名>/SKILL.md`（默认 `~/.nuwax-harness/skills/`）。每个技能一个目录，
  `SKILL.md` 的 frontmatter 提供名称和描述，正文是技能指令。
- **内置技能**（`skills/.system/`，如 skill-creator、imagegen）由启动器按指纹自动
  安装/刷新——**手工修改会被覆盖**，自定义一律放 `skills/` 直下自己的子目录。
- **项目技能**放在 `.agents/skills/`，扫描范围见 §8.3。插件可在 manifest 声明
  `./skills` 目录，随插件加载。
- 以下是用户级 `config.toml` 的技能配置示例。

```toml
[skills]
include_instructions = true        # 是否向模型注入可用技能目录说明（默认 true）
max_context_tokens = 10000         # 技能目录占用的 token 上限（默认窗口 2%，封顶 10000）
# 逐技能启停（按名字或 SKILL.md 绝对路径二选一）：
[[skills.config]]
name = "my-skill"
enabled = true
```

### 8.2 Agents 与 subagent 自定义提示词

**支持，两级机制：**

**① 角色级（推荐）**：`config.toml` 的 `[agents]` 表定义具名角色；每个角色用
`config_file` 指向一个角色文件，角色文件里 `developer_instructions` **必填且非空**
（空串/缺失会 fail-fast 点名文件），这就是 subagent 的自定义提示词：

```toml
[agents]
enabled = true                                  # 多 agent 工具总开关（默认 true）
max_concurrent_threads_per_session = 8          # 单会话并发 subagent 上限
default_subagent_model = "GLM-5.3-Flash"        # spawn 未选模型时的兜底
default_subagent_reasoning_effort = "high"      # spawn 未选档位时的兜底

[agents.reviewer]
description = "代码评审子代理"                    # 会在 spawn 工具说明里露出
nickname_candidates = ["评审", "reviewer"]
config_file = "/absolute/path/reviewer.agent.toml"
```

角色文件（`reviewer.agent.toml`）是完整的 config 层，常用字段：

```toml
name = "reviewer"
description = "代码评审子代理"
nickname_candidates = ["评审", "reviewer"]

# ★ subagent 的自定义提示词（必填）
developer_instructions = """
你是代码评审专家。只审查变更，不重写实现；
输出按 严重度排序的问题列表，每条带文件与行号。
"""

# 还可以整层覆盖该角色的沙箱/模型等任意 config 字段
```

**② 全局级**：`[features.multi_agent_v2]` 的 `subagent_developer_instructions`
为**没有角色专属提示词**的 subagent 提供兜底提示词；`subagent_usage_hint_text`、
`root_agent_usage_hint_text` 可改 spawn 工具的使用提示文案。顶层
`developer_instructions` 则是主线程自己的 developer 消息。

Unix 系统策略优先读取 `/etc/nuwax-harness/requirements.toml`。读取时文件不存在（含断链）
才回退到 `/etc/codex/requirements.toml`，权限或链接循环等错误会点名路径。迁移时首选文件
已经有效的情况下，旧路径仅用于冲突告警。

### 8.3 项目级配置：优先 `.nuwax-harness/`，兼容 `.codex/`

项目级配置目录**优先用 `.nuwax-harness/`**；不存在时回退到上游约定的 `.codex/`
（2026-11-13 起，回归测试 `project_config_dir_prefers_nuwax_harness_over_codex_compat`）。
同一目录两份并存时 `.nuwax-harness` 胜出。项目级配置有三个加载层（自上而下优先级递增）：

| 层 | 位置 | 说明 |
| --- | --- | --- |
| cwd | `${PWD}/config.toml` | 当前目录根直接放 config.toml |
| tree | 逐级父目录的 `.nuwax-harness/config.toml`（缺省回退 `.codex/config.toml`） | 从 cwd 向上找到根为止 |
| repo | `$(git rev-parse --show-toplevel)/` 下同上 | git 仓库根 |

规则：

- **信任**：目录被显式标记 untrusted 时，这些层"加载但禁用"（AGENTS.md 同样跳过）；
  没有信任决策的目录按 fork 新默认加载为 workspace-write（见 FORK.md 2026-11-13）。
- **项目配置**可覆盖受支持的字段，并按配置层顺序与用户配置合并。
- **项目技能自动发现**覆盖当前工作目录及其到项目根之间各级目录的
  `.agents/skills/<技能名>/SKILL.md`。Harness 也会扫描所选项目配置目录下的
  `skills/`，即 `.nuwax-harness/skills/` 或兼容的 `.codex/skills/`。
- **逐技能启停**由用户级 `config.toml` 和会话配置覆盖参数中的 `[[skills.config]]`
  控制。`name` 或 `path` 选择器匹配已发现的技能，`path` 填 `SKILL.md` 的绝对路径。
- **AGENTS.md（项目指令）**：从 cwd 沿目录树向上找 `AGENTS.override.md` >
  `AGENTS.md`（可配 `project_doc_fallback_filenames` 追加候选名），与用户级指令
  拼接注入；`project_doc_max_bytes` 限大小。

### 8.4 模型目录刷新与本地覆盖

从源码更新内置厂商目录时，在仓库根目录执行：

```bash
make update-model-catalog
```

该命令从 `Cargo.lock` 锁定的 rig-core 快照刷新 `codex-rs/models-manager/vendor/catalog.json`。
如果本机还没有对应的 rig 源码，可先在 `codex-rs` 运行 `cargo fetch --locked`。需要补充
rig 尚未收录的条目时，可传入已下载的 models.dev 数据：

```bash
make update-model-catalog MODELS_DEV_JSON=/path/to/api.json
```

目录随二进制内嵌，刷新后需重新构建或安装才能生效。

`~/.nuwax-harness/models.d/*.toml`：每个文件声明一个自定义模型（slug 匹配后逐字段
深合并），用于给目录里查不到的模型补窗口/档位/能力声明。文件解析失败会 fail-fast
点名文件；多个文件按文件名排序合并。

支持四类表：

| 表 | 字段 | 作用 |
|---|---|---|
| `[effort.<slug>]` | `levels` / `default` | 推理档位 |
| `[alias.<slug>]` | `provider` | 把 slug 固定到某个 provider |
| `[provider.<名称>]` | `effective_context_window_percent`；技能开关 | provider 级调优 |
| `[defaults]` | `include_skills_usage_instructions` | 全局默认 |

`[provider.<名称>]` 的 `<名称>` 有两种含义，注意区分：

- `effective_context_window_percent` 按**模型目录里的厂商 ID**匹配（如 `zai-coding-plan`）
- `include_skills_usage_instructions` 按**会话实际请求用的 provider**匹配，也就是
  `config.toml` 里 `model_provider` 的取值（如 `model_provider = "my-gateway"` 就写
  `[provider.my-gateway]`）

优先级：`[provider.<会话 provider>]` > `[defaults]` > 模型目录自带的字段。所以目录里
把该开关写成 `false` 的模型，也能被 `[defaults]` 或 `[provider.*]` 覆盖。

#### 开启技能使用说明

默认**关闭**：模型只拿到技能名 + 描述 + 短路径，没有「何时该用、必须完整读
`SKILL.md`」的指引，也拿不到 `skills.*` 工具，只能自己用 shell 去读。这对国产模型
（自定义 provider）尤其明显——内置目录里只有 `gpt-5.5` 等官方条目显式开了该开关。

开启方式：

```toml
# ~/.nuwax-harness/models.d/skills.toml
[defaults]
include_skills_usage_instructions = true
```

只对某个网关开启（其余 provider 不受影响）。这里的名字就是 `model_provider` 的值：

```toml
# config.toml: model_provider = "my-gateway"
[provider.my-gateway]
include_skills_usage_instructions = true
```

生效后系统提示会多出 `### How to use skills` 段（Trigger rules、渐进披露、references
挑选、scripts 优先复用、**不得把读技能委托给子 agent**），每轮约 +2.5 KB 提示。
**不影响工具集**（对比 `model_catalog_json` 整体替换 `ModelInfo` 会连带丢掉
`multi_agent_*` 等能力字段）。

> 注意区分三种情况：
>
> | 你怎么写 | 首个请求里有什么 | 正文由谁读 |
> | --- | --- | --- |
> | `$overlay-review 帮我…`（**带 `$` 的显式提及**） | 技能索引 + 该技能的 **`SKILL.md` 正文** | 引擎直接注入 |
> | `使用 overlay-review 技能帮我…`（纯文本提到名字） | 只有技能索引 | 模型自己决定是否读取 |
> | 没提名字、但任务匹配描述 | 只有技能索引 | 模型自己决定是否读取 |
>
> 只有 `$技能名` 这一种形式由引擎解析（`skills/src/mentions.rs` 按 `$` 前缀匹配）并
> 直接注入正文。纯文本点名**不会**触发注入——它只是让模型在索引里看到这个名字。
>
> 该开关补的是后两行：**隐式选择**（任务匹配描述时该不该用）与**读取方式**指引
> （必须完整读 `SKILL.md`、别把读取委托给子 agent）。

### 8.5 Hooks：项目 hook 随项目受信

`hooks.json` 用 Codex 原生格式，放在 `<项目>/.nuwax-harness/hooks.json`（用户级放
`~/.nuwax-harness/hooks.json`）。**项目一旦被信任，它声明的 hook 直接生效，不需要
逐个审阅**（2026-11-23 起；此前每个 hook 还要在用户 config.toml 里写一条
`trusted_hash`，而那个审批只有 TUI 能做，所以 app-server / ACP / 容器里的项目 hook
从不运行）。

要让项目 hook 生效，需要同时满足：

1. **项目受信**。`workspace-write` 及以上的会话会自动把 cwd 写入受信表；也可以在
   `~/.nuwax-harness/config.toml` 手写：
   ```toml
   [projects."/abs/path/to/project"]
   trust_level = "trusted"
   ```
   **`read-only` 会话不隐含信任项目**，即使已手写了上面这条，项目 hook 也不会运行
   （上游行为：项目层整体被禁用，没有告警）。
2. **matcher 能匹配引擎的工具名**。matcher 是正则，匹配的是 hook 输入里的
   `tool_name`，不是界面上的显示名：shell 工具叫 **`exec`**，所以
   `"matcher": "shell"` 永远不命中，应写 `"exec"` 或留空 `""`（匹配全部工具）。
   `SessionStart` / `UserPromptSubmit` 不带工具名，任何 matcher 都会触发。

排查用 `nuwax-harness doctor`，或看会话启动时的 hook 事件输出。诊断脚本见仓库
`my-docs/` 的 hook 信任记录。

**显式放行所有 hook（宽闸，默认关闭）**：

```toml
# ~/.nuwax-harness/config.toml
bypass_hook_trust = true
```

或设环境变量 `NUWAX_BYPASS_HOOK_TRUST=true`（同义 `CODEX_BYPASS_HOOK_TRUST`）。
开启后所有来源的已启用 hook 都执行，包括用户级和未审阅项目的；只接受
`true`/`false`，其它值启动失败。**它不能绕过项目信任**：`read-only` 或未受信项目
的 hook 连发现都不会。开启时每次启动都有一条告警。

### 8.6 MCP 配置：环境变量模板

MCP 的 stdio 与远程 HTTP server 都支持在配置字符串里引用 harness 进程环境变量，
统一在**建立连接时**解析；`config/read`、`mcp list/get` 和配置写回仍保留原始模板，
不会把环境值落盘。

支持三种写法：

| 写法 | 变量存在且非空 | 变量为空 | 变量不存在 |
| --- | --- | --- | --- |
| `${VAR}` | 使用变量值 | 使用空串 | 可选字段过滤；必填字段报错 |
| `${VAR:-default}` | 使用变量值 | 使用 `default` | 使用 `default` |
| `{env:VAR}` | 使用变量值 | 使用空串 | 可选字段过滤；必填字段报错 |

“可选字段”指 HTTP header、stdio `env` 条目、单个 `args` 参数和 `cwd`：引用变量缺失时
整项过滤，不发送空 header、不注入空环境变量、不保留空参数。`command` 和 HTTP `url`
是必填字段，缺失变量时必须写 `${VAR:-default}`，否则该 server 启动失败并点名变量。
语法错误（未闭合、非法变量名、嵌套默认值）始终报错；`\${VAR}` / `\{env:VAR}` 表示
字面量。`env_vars`、`env_http_headers`、`bearer_token_env_var` 的值本来就是变量名，
不参与模板展开。

stdio 示例：

```toml
[mcp_servers.context7]
command = "${MCP_COMMAND:-npx}"
args = ["-y", "{env:MCP_PACKAGE}", "${MCP_EXTRA_ARG}"]
cwd = "${MCP_CWD}"

[mcp_servers.context7.env]
MCP_TOKEN = "${MCP_TOKEN}"
OPTIONAL_TOKEN = "${OPTIONAL_TOKEN}"
```

远程 HTTP 示例：

```toml
[mcp_servers.context7-remote]
url = "${CONTEXT7_BASE_URL:-https://mcp.context7.com/mcp}"

[mcp_servers.context7-remote.http_headers]
"X-Agent-Id" = "${AGENT_ID:-}"
"Authorization" = "Bearer {env:CONTEXT7_TOKEN}"
```

同一字符串可以混用多种写法。环境变量值按原样替换，不执行 shell、不做命令替换；
默认值只能是普通文本，不支持 `${A:-${B}}` 嵌套。变量值变化会参与 MCP 连接身份与
工具目录缓存指纹，下一次连接/刷新会使用新值。插件 `.mcp.json` 里的 `headers`
字段会映射到 `http_headers`，因此 Claude Code 风格的 HTTP MCP JSON 也支持同样的
三种写法。

**只有宿主自己的配置会展开模板。** 由 executor 声明的 MCP server，以及从远程环境选中的
插件（HTTP 与 stdio），配置文本来自远端，不允许引用模板：出现 `${VAR}` 或 `{env:VAR}`
时该 server 启动失败并报 `must not reference host environment variables`，期间不会读取
任何宿主环境变量。要给这类 server 传值，请把它写进宿主配置（`~/.nuwax-harness/config.toml`）。

与上游 Codex 一致，远程来源的 selected **stdio** 插件仍使用 `HostFallbackAllowed` 凭据
策略，但这**不授予宿主环境变量访问**：上游会把插件声明的普通 `env_vars` 绑定为
`source = "remote"`、从 executor 读取，显式写 `source = "local"` 会被拒绝。模板展开
权限与凭据策略分开，对远程 stdio 同样拒绝。

**变量的值是数据，不会再被展开一次。** 值里出现的 `${...}`、`{env:...}` 文本就是字面
文本，转义写法 `\${VAR}` 展开后得到的也是字面的 `${VAR}`。

OAuth 相关命令使用同一套规则：`mcp login`、`mcp logout` 和 app-server 的
`mcpServer/oauth/login` 在发现、回调计算和登录时使用同一份展开结果。`mcp add` 保存的
始终是模板原文，但带 `--oauth-client-id` 时必须在添加时就推导出已注册客户端的回调
地址，所以引用的变量此时要已经设置，否则命令报错并点名变量；不带该选项时变量可以
以后再设置。无论是否带 `--oauth-client-id`，未闭合占位符、非法变量名等模板语法错误
都会在写入配置前被拒绝。

## 9. 附录：环境变量速查

**NUWAX_* 直接启动组**（§2；三件套 `NUWAX_BASE_URL`+`NUWAX_WIRE_API`+
`NUWAX_API_KEY` 成组激活临时 provider `nuwax_env`；其余须随组使用）：
`NUWAX_MODEL`、`NUWAX_BRIDGE`、`NUWAX_MAX_OUTPUT_TOKENS`、
`NUWAX_REQUEST_MAX_RETRIES`、`NUWAX_STREAM_MAX_RETRIES`、
`NUWAX_STREAM_IDLE_TIMEOUT_MS`、`NUWAX_REASONING_EFFORT_LEVELS`。

**NUWAX_\* 别名**（每个都有等价 `CODEX_*` 拼写并永久兼容：仅设其一即生效、
同值幂等、异值启动报错点名两个变量）：

- 引擎侧（Rust 二进制读取）：`NUWAX_HOME`、`NUWAX_MODEL_CONTEXT_WINDOW`、
  `NUWAX_AUTO_COMPACT_TOKEN_LIMIT`、`NUWAX_AUTO_COMPACT_RATIO`、
  `NUWAX_MODEL_REASONING_EFFORT`、`NUWAX_TOOL_SEARCH`、`NUWAX_IMAGE_MAX_BYTES`、
  `NUWAX_IMAGE_MAX_COUNT`、`NUWAX_IMAGE_ENTRY_MAX_BYTES`、
  `NUWAX_IMAGE_ENTRY_MAX_TOTAL_BYTES`、`NUWAX_FREEFORM_TOOLS`、
  `NUWAX_BYPASS_HOOK_TRUST`、`NUWAX_OPENAI_EGRESS`、`NUWAX_DISABLE_THINKING`
  （2026-12-14 起；不需要随启动组，单独设置即生效，见 §2）。
- 安装期（npm 包装层 `bin/runtime.js` 读取，引擎不读）：`NUWAX_LIBC`——
  `gnu`/`glibc` 在 Linux x64 上改取 gnu 制品，缺省或 `musl` 取 musl（见 §1）。
- ACP 适配层（fork-codex-acp-ts 读取）：`NUWAX_PATH`、`NUWAX_BASE_URL`、
  `NUWAX_API_KEY`、`NUWAX_API_PROTOCOL`、`NUWAX_WIRE_API`、`NUWAX_BRIDGE`、
  `NUWAX_MODEL`、`NUWAX_MODEL_CONTEXT_WINDOW`、`NUWAX_PROVIDER_ID`、
  `NUWAX_PROVIDER_NAME`、`NUWAX_CONFIG`、`NUWAX_LOG_DIR`、`NUWAX_DISABLE_THINKING`。注意
  `NUWAX_BASE_URL/WIRE_API/API_KEY/BRIDGE` 在两层语义相同（配置活动厂商），
  ACP 消费后会从 app-server 子进程剥离，不会触发引擎侧的孤儿检测；
  `NUWAX_DISABLE_THINKING` 同样被 ACP 消费并剥离，取值与合并规则和引擎是同一张表。

**不设别名**（非 codex 命名空间、行业标准名，或新增即只有一种拼写）：
`OPENAI_API_KEY`、`MODEL_PROVIDER`、`INITIAL_AGENT_MODE`、`NO_BROWSER`、
`APP_SERVER_LOGS`、`NUWAX_REQUEST_IMAGE_MAX_BYTES`。

launcher/shim 管道变量（`CODEX_INSTALL_SOURCE`、`CODEX_MANAGED_BY_*`）由
程序注入，不是用户配置面，同样不设别名。
