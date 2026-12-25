# FORK.md — nuwax-codex 与官方 codex 的逻辑差异

维护说明：本文是 fork 行为差异的权威索引。改动 fork 行为时同步更新本文与
`my-docs/codex-review-prompt.md`（§二 补丁面清单）。2026-10-22 的上游同步目标为
`main@342ed69a1`，Rust `1.99.1`、V8 `152.2.0`，rig 升至 `0.47`（2026-10-26 用户解除
0.44 冻结升 `0.45.0`，2026-11-13 升 `0.46`，2026-11-23 再升 `0.47`；0.45/0.46 是机械
适配，行为合同不变；0.47 除适配 HTTP 客户端签名与错误分类外，把停摆计时器接入了
`NUWAX_STREAM_IDLE_TIMEOUT_MS`，rig 侧停摆语义的差异见 §7.x）；合并冲突已解，
main集成与晚间批次已推送，复审输入origin/test=850a87390；备用genai桥已于2026-12-15删除（见3.2）。
不同源码的实网、fixture与CI证据分开，不宣称全部厂商/全部平台已通过。
当前优先级与本轮验证快照见 [ROADMAP.md](my-docs/ROADMAP.md)，
历史执行证据见 [最新验收台账](my-docs/rig-production-completion-2026-10-10/claude-rig-final-acceptance-2026-10-18.md)。
npm 组织包：`@nuwax-ai/nuwax-harness`；发布主二进制/主命令：`nuwax-harness`。
2026-10-23 改为组织包发布，原生 0.18.14 制品保持不变；不提供旧包卸载或迁移流程。
ACP 侧配套包：`@nuwax-ai/nuwax-codex-acp-ts`。

## 1. fork 的使命

让 codex 支持中国厂商（GLM / MiMo / StepFun / DeepSeek / Ollama 等）：他们的
API 是 OpenAI Chat / OpenAI Responses / Anthropic Messages 三种线协议的兼容网关。
fork 通过 rig 桥统一第三方模型的协议转换、传输与会话生命周期；Responses
同协议接入保留透传路径。模型的工具、视觉、推理和窗口能力仍需逐项配置。

本轮协议/桥接六包合同1350/1350通过（另1个schema专用跳过）、四包Clippy严格检查
及最终运行时/存储365/365已有证据；shutdown/startup暴露的SIGABRT已通过具体future
装箱修复，原默认栈/期限/断言不变。Mac152.2.0配对V8按官方action清单链校验并用于
构建，Code Mode真实JS2/2通过；最终Core/app-server/CLI/live-tests all-targets check
也通过。Linux168/271是各自源码快照的定向结果，不是最终HEAD整体/实网验收。

旧head29e7e59d5的M1 mac job已于05:48:01Z成功。新合并树CI run39761410573
的Ubuntu/macOS在弃用API的严格lint阶段失败，Windows在TUI测试编译阶段失败，
三平台workspace测试未运行，Bazel bridge gate通过；本轮已修API和测试适配，
定向复验及后续CI各自登记，不把旧成功当新树验收。

## 2. 配置目录：Nuwax Harness独立默认（v0.18.14起）

| 优先级 | 来源 | 行为 |
|---|---|---|
| 1 | `CODEX_HOME` 环境变量 | 必须是已存在目录，canonicalize；可选外接盘 |
| 2 | `~/.nuwax-harness` | 默认配置、认证、会话与日志位置；不存在时允许初始化 |

用户明确当前开发阶段无需兼容/迁移旧目录，不再自动回落到`.codex-nuwax`、
`.nuwax-codex`或官方`.codex`，也不删除旧数据。已存在的新路径若是文件/坏symlink则报错，
有效目录symlink保留路径语义。官方Codex不受影响；fork专属配置写在新的隔离目录。
环境变量启动指南与模板见[NUWAX-HARNESS](NUWAX-HARNESS.md)。
**项目级配置目录偏好 `.nuwax-harness/`（2026-11-13 起）**：项目内的配置层目录
**优先用 `.nuwax-harness/`**，不存在时回退上游的 `.codex/`（同一目录两份并存时
`.nuwax-harness` 胜出）。改动点：`config/src/loader/mod.rs` 的
`project_config_dir()`（cwd/tree/repo 三层都走该偏好）+ linked-worktree 的
hooks 回指目录仅在 `.nuwax-harness` 实际存在时切换（避免 `.codex` 用户 hooks
失联）。**merge 指引**：上游若改动 `discover_project_layers` 的目录探测逻辑，
保留 `project_config_dir` 助手与两层探测顺序，把上游的新行为叠加在选出的目录上；
上游若引入自己的目录名，改为三选一优先级（`.nuwax-harness` > 上游名 > `.codex`）。
回归测试：`loader::tests::project_config_dir_prefers_nuwax_harness_over_codex_compat`。

**系统级配置目录偏好 `/etc/nuwax-harness/`（2026-11-27 起）**：用户级已是
`~/.nuwax-harness`，系统级此前仍是上游的 `/etc/codex/`。现在两处系统入口都按同一规则
解析：`/etc/nuwax-harness/config.toml` 与 `/etc/nuwax-harness/requirements.toml`
存在时优先使用；不存在时**回退**到 `/etc/codex/config.toml`、`/etc/codex/requirements.toml`，
现有镜像/K8s/compose 里写着的旧路径继续有效。两个同名文件同时存在时用 fork 的并打一条
`warn`（不静默丢弃管理员配置）；两者都不存在时仍返回 Codex 路径——即没有配置文件时
行为与改动前完全一致。

改动点在 `config/src/loader/mod.rs`。Unix 系统默认配置由 `choose_system_file()` 选路，
系统策略由 `load_system_requirements_toml()` 读取。两条路径共用旧路径冲突告警。
`exec-server` 的 `system_skills_root` **不跟随**这个选择：它按
`/etc/nuwax-harness/skills` → `/etc/codex/skills` 依次取第一个存在的目录，因此在已有
`/etc/codex/skills` 的机器上新增 fork 配置文件不会把系统技能“弄丢”
（`system_config_dirs()` 导出两个目录供其判断）。**不改** legacy 的
`/etc/codex/managed_config.toml`（它被当作 `requirements.toml` 读取，属兼容遗留）。

系统策略通过 `load_system_requirements_toml()` 按优先级直接读取。首选路径读取返回
`NotFound`（包括断链或读取时已被移除）才回退，权限、链接循环等错误会点名路径并中止
加载。显式指定的策略路径继续单独读取。首选读取成功后，旧路径只参与冲突探测。

**merge 指引**：合并系统级配置时保留 fork 优先和双路径告警。系统默认配置可以按路径选
取，系统策略的回退必须以读取结果为准。

回归测试：`loader::unit_tests::system_file_prefers_the_nuwax_namespace_when_both_exist`、
`system_file_falls_back_to_the_codex_namespace`、`system_file_uses_the_nuwax_namespace_alone`、
`system_file_keeps_the_codex_path_when_neither_exists`。

**项目 hook 随项目受信（2026-11-23 起）**：项目被信任后，它声明的 hook 不再需要
逐个审阅。上游把 hook 信任与项目信任分成两层——项目受信只让 `hooks.json` 被发现，
每个 hook 仍要用户层写入 `trusted_hash` 才注册，而那个审批只能从 TUI 的启动审阅
写出。于是没有 TUI 的宿主（app-server、ACP、容器）里，受信项目的 hook 被发现、
被列出为 `untrusted`、**从不注册**，既不报错也不打日志。

- 判定点：`hooks/src/engine/discovery.rs` 的 `HookHandlerSource::trusted_by_project`，
  在 `hook_trust_status` 之前短路为 `Trusted`。信任门本身不在这里重判——
  `layers_low_to_high` 只产出启用的层，不受信的 checkout 其项目层已被禁用，
  `hooks.json` 根本不会被读取。
- 范围仅限项目层。用户层 `~/.nuwax-harness/hooks.json`、插件 hook、受管 hook 的
  语义不变（`user_layer_hook_is_untouched_by_the_project_rule`）。
- **这一放宽不构成新的安全边界**：项目是否受信完全由上游的信任门决定，fork 没有
  改它。app-server 的 `thread/start`（`app-server/src/request_processors/
  thread_processor.rs`）在"有效权限能写 cwd"时把 cwd 写入用户受信表并重载；
  `exec` 与 ACP 适配器都经同一入口（exec 把权限档位映射成沙箱模式后转交，
  见 `exec/src/lib.rs` 的 `sandbox_mode_from_permission_profile`）。实测：

  | 沙箱档位 | 项目是否隐含受信 | 已受信项目的 hook |
  |---|---|---|
  | `workspace-write` / `danger-full-access` | 是（自动写入受信表） | 注册并执行 |
  | `read-only` | **否** | **不发现**（项目层被禁用，无告警） |

  所以 `read-only` 会话即使 `config.toml` 里已写了 `trust_level = "trusted"`，
  项目 hook 也不会运行——这是上游行为，不是 bug。fork 的改动只是让"已被信任
  的项目"名副其实地信任它自己的 hook，不再要求一个 app-server 宿主无法完成的
  逐个审阅步骤。
- **matcher 是正则，按引擎的工具名匹配**，不是显示名。fork 的 shell 工具在 hook
  stdin 里的 `tool_name` 是 `exec`（`apply_patch`、`view_image` 等同理），所以
  `"matcher": "shell"` 永远不会命中；要匹配 shell 调用请写 `"exec"` 或留空
  `""`。`SessionStart` / `UserPromptSubmit` 不带工具名，任意 matcher 都触发。
- 回归测试：`hooks/src/engine/project_trust_tests.rs`（5 例，断言的是**注册数**
  `discovered.handlers.len()`，不只是 `hooks list` 的状态）、
  `loader::tests::project_layer_with_only_hooks_json_is_disabled_when_untrusted`。

**未受信 hook 的显式放行（2026-11-23 起）**：`bypass_hook_trust` 原本是纯运行时
开关（`core/src/config/mod.rs` 注释明写 "not from config files"）。现在可由
config.toml 的 `bypass_hook_trust = true` 或 `NUWAX_BYPASS_HOOK_TRUST`（别名
`CODEX_BYPASS_HOOK_TRUST`）提供，**默认关闭**。这是宽闸：开了以后所有来源的已启用
hook 都执行，包括用户层与未审阅项目的。优先级为显式调用参数 > 环境变量 > config.toml，
所以 `NUWAX_BYPASS_HOOK_TRUST=false` 可以临时关掉配置里的授权。只接受
`true`/`false`（大小写不敏感），`1`/`yes`/`on` 一律启动失败而不是猜成真值。开启
时必有一条启动告警。注意它不能穿透信任门：项目层若被信任门禁用，hook 连发现都不会。
回归测试：`config::tests::hook_trust_bypass_{defaults_to_off,can_be_configured}`、
`utils/cli` 的 `env_hook_trust_seed_tests`。


## 3. 模型协议与路由

### 3.1 wire_api 取值（model_providers 表内字段）

| 值 | 官方 | fork |
|---|---|---|
| `responses` | ✅ | ✅（第三方厂商默认走桥，见 3.3） |
| `chat` | ❌（上游已删） | ✅ fork 重新加回 |
| `anthropic` | ❌ 不存在 | ✅ fork 新增（显式声明，解决 Step 等无 URL 标记网关） |

### 3.2 桥 + 逃生舱

`experimental_bridge`（fork 字段）：`"rig"`（默认，rig-core / rig-reqwest `=0.47.2`，2026-12-04 起；0.47.1/0.47.2 对 rig-core 仅目录刷新与版本号，源码 `diff -r` 一致）/
`"native"`（显式选择上游原生Responses传输）。

**备用 `genai` 桥已删除（2026-12-15）**：crate `codex-rust-genai-bridge`、工作区依赖 `genai`、
cargo 特性 `rust-genai`、`ChatBridge::Genai`，以及 live-tests 的 genai 矩阵、A/B 对比和 24 个
`genai-*` 夹具一并移除，rig 是唯一的桥。三个入口写 `genai` 都在加载期报错，不静默换成别的桥：
config.toml 的 `experimental_bridge` 由 serde 报未知变体；`NUWAX_BRIDGE` 报
`Invalid NUWAX_BRIDGE value; expected one of rig or native`（引擎只读 `NUWAX_BRIDGE`；ACP 适配器
的 `CODEX_BRIDGE`/`NUWAX_BRIDGE` 由适配器在启动时拒绝，报 `Invalid …; expected "rig" or "native"`，
不传给引擎）；远端线程配置报 `unknown experimental_bridge: genai`。没写 `genai` 的配置行为不变。旧 rollout 的溯源里可能
留着 `bridge: "genai"`，它只是一个字符串，与当前的 `rig` 不同，跨桥复用时不透明载荷照旧丢弃。
方案与执行记录：[my-docs/remove-genai-bridge-plan-2026-12-15.md](my-docs/remove-genai-bridge-plan-2026-12-15.md)。

桥的中立 trait 在 `codex-api/src/bridge.rs`（`ModelBridge` / `ModelWireProtocol`，
含 `ModelBridgeOptions`：extra_headers、协议、idle timeout、x-codex-turn-state 回传）。
core 经 `&dyn ModelBridge` 分派，不感知具体桥；core 无默认桥 feature，由
cli/exec/app-server 二进制启用。

### 3.3 路由策略（core/src/client.rs）

- **Chat / Anthropic wire**：一律走桥（官方原生只认 OpenAI）。
- **Responses wire**：第一方 OpenAI/Bedrock 走官方原生；**第三方厂商默认也走桥**
  （`uses_model_bridge()` 判定 + `dispatch_model_bridge` 分派，fork 关键策略）。

### 3.4 Responses 同协议透传（rig 桥内）

第三方 Responses wire 不做协议转换：请求类型级 clone（仅跨协议历史投影剥
reasoning envelope）→ 序列化并设置有效输出 cap → 构造 HTTP 请求，经 rig
`HttpClientExt::send_streaming`（0.44 起无 provider `post_sse` builder；建流也受
idle timeout 包裹）→ 原始 SSE 进 codex-api 完整解码器，**严格终止策略**
（`codex-api/src/sse/responses_policy.rs`：顶层 error/failed/incomplete 即停、
畸形帧报错、[DONE] 容忍）。官方原生路径的宽松策略不变。Authorization 在 rig
自动合成 Bearer 后**精确恢复**（api-key-only/无鉴权网关不被改写）。

**custom/freeform 工具默认降级为 function（2026-11-23）**：多数第三方
`/v1/responses` 只实现 Responses 的 function 半边，遇到 `"type":"custom"` 直接
400（MiMo token-plan：`responses_feature_not_supported / custom tools require
MiMo freeform Responses lite mode`，请求根本没到模型）。Codex 把 `apply_patch`
声明为 custom（freeform）工具，于是每个带着补丁工具的请求都会撞上这类网关。
因此透传默认在序列化前把 custom 声明改写成 Chat/Anthropic 线一直在发的 function
包装（单一 `input` 字符串 + grammar 注入 description，见
`request_tools::custom_tool_as_function`）；call 回来时引擎侧
`patch_input_from_payload` 接受两种形状（custom 原文 / function 的 `input`）。
要保留逐字透传，设 `NUWAX_FREEFORM_TOOLS=1`（别名 `CODEX_FREEFORM_TOOLS`，
两值不一致启动即报错点名两个变量）。只影响声明形状，不改任何其他字段。

**两处对显式关闭意图的例外（2026-12-14）**：请求带 `reasoning.effort = none` 时，透传不再保证逐字。
provider 显式 `reasoning_can_disable = false` → 发请求前拒绝，零请求；未声明 → **整个 `reasoning`
字段缺失**（不是 `null`，`summary` 一并去掉），由部署默认决定，并在流的开头发一次
`reasoningControl` 通知（模型在厂商目录里明确记着不思考时不发）。显式 `true` 才原样发
`effort: "none"`。省略走借用型的序列化投影 `WireRequest`（16 个字段穷尽解构，上游加字段即
编译失败），其余请求仍是原结构自己的序列化。决策与 §5.6 的五步表相同。


### 3.5 Chat 线终止判定归属 rig（2026-11-19）

Chat 线**不再要求 `[DONE]` 才认终止**：帧耗尽（EOF）直接交给 rig 的
`ChatDecoder::eof()`（`rig-core/src/providers/openai/wire/chat.rs`），由它按
`finish_reason` 判定——收到非空 `finish_reason` 即正常结束，从未收到才回
`ProviderError::Truncated`（可重试；桥映射为 `TransportError::Network`，走流重试预算）。

背景：**MiniMax-M3 的 chat 流给 `finish_reason:"stop"` 但不发 `data: [DONE]`**
（同厂商 M3.1-Flash 会发，Moonshot 两条线都发）。旧实现（0.18.54 及以前）在桥的
SSE 包装层 `codex-rust-rig-bridge/src/sse.rs` 无条件要求 `[DONE]`，EOF 即报
`model stream ended before its SSE terminal`，导致该组合每次请求都被判截断、重试
5 次后失败（实测 `minimax-chat` + `MiniMax-M3`：6/6 次全部同一错）。

这条拦截属 rig 0.42 时代的产物（那时 rig 对 EOF 宽松，会把截断读成正常结束）；
rig 0.43 起新增 `eof()` 与 `ProviderError::Truncated`（`49ad36191`，首个带它的
发布是 v0.43.0），0.46 语义未变，故删除这段重复策略。**本条取代 2026-10-04 的
那次回退**（`my-docs/claude-acceptance-results-2026-10-04.md` 记录当时"EOF 无
`[DONE]` = 未交付终局"是钉死契约——因为那时的 rig 自己不会在 EOF 判截断，桥的
拦截是唯一防线；rig 0.43 的 `eof()` 接管这条防线后，该前提不再成立）。
Anthropic 线不变（包装层仍持有 `message_delta` 直到 `message_stop`，
EOF 缺 `message_stop` 照旧判截断）。验收：
`core/tests/suite/rig_output_cap.rs` 的
`chat_cap_finish_chunk_without_done_still_reports_the_cap`（有 finish_reason、无
`[DONE]` → 正常结束并报 cap 错误）与
`chat_wire_cut_before_finish_reason_is_retryable_truncation`（无 finish_reason →
rig 截断、仍重试）。

### 3.6 Chat 线把 system 收拢成唯一领先消息（2026-12-01）

Chat 线没有顶层 `instructions`/`system` 字段，指令只能占 `messages[].role=system`。
codex 有两处独立指令来源：`core/src/client.rs` 的 base instructions 与
`core/src/session/mod.rs` 的 `developer_instructions`（含客户端 `_meta.systemPrompt`
注入的会话人设）。桥原先逐条翻译成 `Message::System`，于是前缀是两条 system；运行期
通知（如 `Approved command prefix saved`）还会作为 system 落在对话中间。

严格模板的部署对此零容忍：Qwen3.6-35B-A3B-NVFP4（自建）的 `chat_template` 只要 system
不在 `messages[0]` 就 `raise_exception('System message must be at the beginning.')`，
网关回 `400 BadRequestError`，整轮一个 token 都不生成（2026-12-01 16:39 实测）。同日
13:48 同款模型走 Anthropic 协议正常，因为那边 system 是顶层字段、没有位置概念。

修法：`codex-rust-rig-bridge/src/request_messages.rs::convert_response_items` 在
`RigProtocol::Chat` 下按历史顺序收集 system/developer 正文，循环结束后合并为唯一一条
领先 `Message::System`（`\n\n` 连接，空片跳过）。Anthropic 线不变，仍逐条发出并由 rig 的
`split_system` 提升到顶层 system（rig 0.47 已做，只在协议强制时才改写）。

权衡：中途 system 被提到前缀会改变其生效位置，并使该轮缓存前缀失效；原样发出在严格
模板下必然整轮 400，故取可用性。合并顺序即历史顺序，同一段历史重放稳定。

不判给 rig：`rig-core` 的 Chat 编码器（`providers/openai/wire/chat.rs`）对
`Message::System` 是 1:1 透传，`Message` 没有 instructions 语义位，也拿不到部署用的
模板，合并属调用方职责。实测同一份双 system 请求：阿里云 compatible-mode 回 200、
自建 Qwen3.6 回 400——合不合法取决于部署模板，不能指望网关兜底。

验收：`request_messages_tests.rs` 四条——前缀合并成单 system 且出网形状为
`["system","user"]`、中途 system 被提到前缀、Anthropic 保持原位、空片段不产空消息。

## 4. hosted（服务端）工具翻译（v0.18.8+）

codex 以 Responses 形态声明 hosted 工具（`{"type":"web_search"}`）；官方在
Chat 转换中直接丢弃。fork 的 `hosted_tools.rs` 翻译表：

- 请求侧：`web_search` → Anthropic `web_search_20250305` 服务端工具（GLM 网关
  实测接受）；`filters.allowed_domains`、`user_location` 等可表达约束随翻译保留
  （域名格式/地点字段前置校验），cached/indexed 模式在发请求前显式报错（不静默
  放宽为 live）；无对应物的工具仍丢弃并告警。新工具 = 加表项。Chat 线无 hosted
  概念，声明整体丢弃并 warn（`stream.rs`，2026-10-29 起不再静默）。
- hosted-only 请求的 tool_choice：rig 流式路径在 typed 工具为空时丢弃
  tool_choice，transport 注入服务端工具后恢复请求值（none/any/tool 原语义，
  禁并行标志随恢复生效；required/指定工具在无函数工具时前置报错；Chat 线无
  工具时移除悬挂 tool_choice）。
- 默认 fail-closed：`web_search_mode` 默认 cached，而 chat-family 桥线无法表达
  cached → 新增 `ProviderCapabilities.cached_web_search`，默认 cached 在此类线
  上降级为 Disabled（此前字段丢弃翻译会让 GLM 实际执行 live 搜索，与配置模式
  相反）。需要搜索请显式 `web_search = "live"`。
- 响应侧：当前 rig 0.47 转换路径仍借助 transport 层 tee 原始
  SSE（`anthropic_sse_tee`，eventsource-stream 解帧），流泵在 Completed 前回收
  web-search 块 → `WebSearchCall` 条目（兼容 GLM 的 `web_search_prime` 改名、
  `search_query` 字段、非标准 assistant 侧 `tool_result` 块）。
- **结果对持久化与忠实回放（阶段 D1/D2 + R2+R3 复验后落地）**：
  `server_tool_use` 与结果块按 id 配对；未配对=混合轮 pending
  （`in_progress`），后续响应带回的结果按 server id 回配请求历史中的
  pending call，发出**新的追加**完成条目（rollout 只追加），请求构建时
  同 id 以首个 completed 为准去重。载荷以 `WebSearchCall.wire_blocks` 的
  版本化 envelope 持久化：`{"version":1,"source":<凭据无关来源身份>,
  "blocks":[...],"cited_text":[...]}`（空 cited_text 不序列化）。回放要求
  来源身份与当前请求一致——旧版裸数组与跨来源密文保守降级（不回放、不
  截断）；请求侧按**真实对**强制上限：≤64 对/请求（丢最旧）、单对序列化
  ≤40,960 字节（整体丢弃）、id/形状校验，resume/fork/导入同路径执行。
  带 citations 的文本块随 envelope 持久化并按原位回放；provider 级
  `hosted_results_replay=false` 整体关闭回放（含旧格式）。
- **pause_turn 桥内透明续接（阶段 D3 + R3 B2 原样续接）**：每个
  Anthropic attempt 挂 tee；暂停时重组**全部** assistant 块（thinking/
  signature、text+citations、tool_use、server_tool_use、结果块，按原始
  index 顺序，四类增量到终态），续接请求原样替换/追加暂停 assistant 的
  content（深度相等 wire 回归锁定），工具数组不变，上限 4 次，超出明确
  报错。每用户可见 turn 恰一个 Created。
- **流取消（R4）**：消费端 drop 后 pump 立即停止等待模型（select 于
  channel 关闭，非 idle 超时替代），在途请求与 socket 随之释放；已取消
  的 turn 不再启动暂停续接。回归证：drop 后连接快速中止且无第二请求。
- **hosted 搜索厂商能力矩阵**（2026-10-01 live 实测，工件在
  `logs/live-<vendor>/websearch-*`）：GLM 服务端执行 + 回放被接受（PASS）；
  MiMo 把声明的 server tool 回成客户端 tool_use（core 拒绝后模型降级 shell 查
  询，无 hosted 搜索发生）；Step 直接 400 `input_invalid` 拒绝声明（无搜索的
  anthropic 场景 PASS，隔离出变量）。后两者是网关能力边界，websearch live 矩
  阵收敛为 `["glm"]`，网关支持后加回。pause_turn：三家网关均未产生（本轮全
  部 live 日志零命中），覆盖以离线 wire 测试为准。

阶段 D 的早期设计与证据见 `my-docs/codex-review-2026-10-01.md`。暂停保真及混合轮
已有离线 wire 合同，真实厂商支持仍按上述能力边界分别判断；不能把离线通过扩大
成三家网关都真实产生过 pause_turn。当前版本的字段处置和验收范围以
[最新台账 §2、§4](my-docs/rig-production-completion-2026-10-10/claude-rig-final-acceptance-2026-10-18.md) 为准。

设计：`my-docs/anthropic-hosted-tools/`。
### 三协议字段契约（2026-10-22，验收分别绑定源码与二进制）

fork 明确每个跨协议字段在三条线（Responses passthrough / Chat / Anthropic）
上的语义，避免"开关在一条线生效、另一条静默丢失"：

| 字段/能力 | Responses passthrough | Chat 桥 | Anthropic 桥 |
|---|---|---|---|
| `max_output_tokens` | 请求值 → provider 值 → **模型目录 `limit.output`** → 窗口一半（后两级是 2026-11-23 起的推导顺序，见 §10）；最终值不足 **32** 时抬到 32 并告警（2026-12-01 起，见 §10） | 映射 `max_tokens`（Rig 可按模型转为 `max_completion_tokens`），同样按上面的顺序取上限 | 映射 `max_tokens`；未配置默认 16384 |
| `hosted_results_replay` | 不适用（无桥回放） | 不适用 | false 时整体关闭回放（含旧格式） |
| reasoning effort/summary | 同协议字段保留 | effort 映射 `reasoning_effort`；summary/context 无等价字段，不转发 | 按 Messages 的 thinking/effort 语义映射；不承诺 OpenAI summary/context |
| structured output | 同协议字段保留 | `response_format.json_schema` 保留 schema/name/strict | `output_config.format` 保留 schema；无 name/strict 等价字段 |
| custom/freeform 工具 | 默认改写成 function 包装（单一 `input` 字符串 + grammar 注入 description，`NUWAX_FREEFORM_TOOLS=1` 才逐字透传 `format`）；call 回来两种形状都接受 | grammar（syntax+definition）保留到 tool description，区分外层 JSON 参数与 input 原始文本；仅为模型提示，不等价于服务端 grammar 强约束；声明 grammar 但缺 syntax/definition、或空白工具名均 fail-fast | 同 Chat 注入（Messages 线同样无 grammar 通道） |
| namespace 声明 | 原样透传 | 展平子工具名；namespace description 追加到每个子工具 description；缺 name/tools 或空白 namespace 的坏声明 fail-fast | 同 Chat |
| usage/缓存计数 | 同协议解码，保留字段 presence | wire 观察器按 presence 保留缺失/部分/显式零，缺失或 null usage 合法；非法 counter 报错；CapExhausted 与回放携带 `ReportedResponseUsage`；成功终态按 Rig `Usage::is_reported()` 决定 `TokenUsage` 的 Some/None（不是按 usage 对象是否出现），已映射的缺失 token counter 呈现为 0 | message_start/delta 中的 usage 对象必需，内部 counter 可缺席；跨帧累积且显式零覆盖；错误/回放保留 presence，成功终态聚合规则同 Chat |
| 重试/限流 | 受 provider 配置及 Core 采样策略约束 | 桥传输/流重试与 Core 采样分层；无统一总尝试数保证 | 同 Chat |
| web_search 模式 | 原样（含 cached/indexed） | 丢弃声明并 warn（无 hosted 概念，不再静默） | 仅 live；cached/indexed fail-fast |
| `parallel_tool_calls` | 原样 | 原样 | hosted-only 时还原 tool_choice 并关 parallel |

`cached_web_search` 能力当前按 `native_transport` 绑定（model-provider
`capabilities.rs`）：native Responses为true，可保留cached；Rig Responses桥为false，
Core默认Cached据此降级Disabled。手工构造Responses请求的同协议字段透传是另一层，
不应与Core默认能力混同。Chat/Anthropic桥收到无法表达的cached/indexed请求时fail-fast。按协议×厂商
的精细能力矩阵仍为登记项（R5 追踪），本轮未改默认搜索策略。



### apply_patch 对厂商模型开放（2026-11-12 起）

厂商目录与占位模型此前 `apply_patch_tool_type = None`，工具列表里没有
`apply_patch`——agent 只能把补丁塞进 shell heredoc 或 `python3 -c`，那正是
"改错文件/改半截"事故的来源；实测里 agent 甚至先感叹 "apply_patch isn't
available in this harness?"，再靠 shell 里恰好存在的 `apply_patch` 命令绕过。
现在两类模型都取 `ApplyPatchToolType::Freeform`：补丁是纯文本，模型写坏只会得到
一次工具报错，不会损坏文件。官方目录模型维持原判定。

### 图片与附件的边界

MCP typed image、Code Mode `image()` 与用户图片走准备、图文共享预算及最终
wire 检查，再进入 Chat `image_url`、Responses `input_image` 或 Anthropic
base64 `source`。编码是图片载荷，不按普通文本逐字符估算，但仍计视觉 token
与请求字节；把 Base64 塞进 text/JSON 字符串仍按文本处理。工具图有数量/单图/
聚合上限，完整请求有 32 MiB 上限；视觉估计只是跨模型近似，不是厂商 tokenizer。

默认 AttachmentStore 的 `upload()` 不代表已接入远端 Files API；通用 PDF/Files
生命周期及输出多模态不是截图支持的完成前提。`structuredContent` 与同结果
typed 媒体已可并存；原图跨协议转换预算及普通图混合的下界已有定向修复，
其历史验收不代替本次 main 合并后的复验。详见
[字段与图片说明](my-docs/rig-production-completion-2026-10-10/rig-field-image-closure-2026-10-18.md)
和最新台账。

**图片字节预算（2026-11-12 起）**：两级。
- **能力默认值**：目录里查不到的模型按"支持图片 + `detail: original`"处理（此前恒为
  不支持，等于让用户去写一条自己写不了的目录项）。真正决定像素能不能被读的是线路，
  不是这个标记。
- **单图**：`image_byte_budget_bytes` 现在区分"未设置"与"0"。未设置时**由线路决定**：
  只有 Responses 线且模型声明支持 `detail: original` 才不设默认预算；其余（Chat 桥
  一律把 original 改写成 `high`，Anthropic 线根本没有 detail 字段）默认 **2 MiB**，
  因为上游只会按自己的上限重采样，多出的字节纯属白传。设 `0` 是显式关闭，设正整数
  是操作者自己的预算。判定在 `image_preparation::wire_honors_original_detail`。
- **回合**：新增请求级预算 `NUWAX_REQUEST_IMAGE_MAX_BYTES`（默认 **20 MiB**），
  在会话准备完图片后、发请求前执行：只要请求内联图片总量超预算，就按"从最大的一张
  开始对半重压"，直到回到预算内；单张压到 192 KiB 以下就不再压（再小就不是证据了）。
  之前只有"单个工具结果"的 8 张/16 MiB/24 MiB 上限，跨结果聚合毫无约束，最终由
  网关 32 MiB 兜底成 413——那是错误的地方发现错误的事。设 `0` 关闭该 pass；非法值
  告警一次并回落默认。两条边界：① 若这次又降了某张图的分辨率，紧邻其后的
  `<image_resize_notice>` 会追加一行"更正后的尺寸"，否则模型会拿过期数字算截图坐标；
  ② 压到 floor 仍超预算时保留原图并打 `warn`（点名 budget/total），网关仍可能 413，
  但不会再无声无息。

**像素上限与降采样（2026-11-12 起）**：`MAX_PROMPT_IMAGE_PIXELS`（40 MP）只约束
不变换直接发出的图（`PromptImageMode::Original`，本地上传那条路）；两个会重采样的
策略（`HIGH_DETAIL` 2048/2500 patch、`ORIGINAL_DETAIL` 6000/10000 patch）以及工具
输出收缩阶梯，改由 `MAX_PROMPT_IMAGE_DECODE_PIXELS`（80 MP）约束。起因是一个真实
死锁：DPR-3 整页截图 4320×16764≈72 MP，被 40 MP 判超限直接丢弃；而收缩阶梯
`cap_data_url_dimensions` 内部用的正是同一个 40 MP 解码闸，于是"大到无法被
缩小"——最需要降采样的事实上永远解不出来。伴随两处修正：像素超限改用独立的
`ImagePixelsTooLarge` 错误（不再套 `too large (N bytes)` 文案），占位文本给出
真实 `宽×高`、上限和补救方式（降低 DPR / 截更小区域），不再让 agent 去猜一个
并不存在的字节阈值。注意 80 MP 解码约 320 MB 峰值内存，一次性且随即重编码变小。

## 5. 上下文压缩（compact）

**交接摘要的"必须保留"项（2026-11-12 起）**：`templates/compact/prompt.md` 从
四句话扩到六项，显式要求保留"已验证结论及其量测数据""已排除的假设与误报""改过的
文件/命令/环境细节""横跨步骤也不能丢的用户约束"。起因是实测交接后 agent 会重复
报同一个已排除的假缺陷、并把早轮的结论当新发现——摘要缺的不是文采，是可复核的
事实。


### 5.1 超窗错误分类（v0.18.10，修复同事的压缩失败）

官方对 HTTP 400 一律归 InvalidRequest。桥路线厂商以 400/413 body 报"上下文超
限"（`context_length_exceeded` code、Anthropic "prompt is too long" 等标记），
fork 识别为 `ContextWindowExceeded` → core 的"删最旧条目重试"压缩兜底循环与
turn 级超窗处理才会触发（官方代码里这两个机制只认该分类，但桥路径永远到不了）。

### 5.2 ratio 派生阈值 + 环境变量（v0.18.10）

- 配置键 `model_auto_compact_ratio`（0<r≤1）：limit = ratio × **有效**窗口；
  绝对值 `model_auto_compact_token_limit` 优先；**推导唯一归属 models-manager**
  （在 max_context_window 裁剪之后进行——200k 窗口覆盖 + ratio 0.5 在 60k 模型
  上阈值是 30000 而非 100000）；ratio 经 `ModelInfoOverrides` 全链保持（首轮/
  resume/切模型不丢）；越界（负数/0/>1/NaN）或取整为 0 时忽略并告警（0 阈值
  会导致每轮压缩）。三个键均可由环境变量注入并按 thread 投影到共享 daemon。
- `model_context_window` 显式覆盖的钳制语义（2026-10-28 起）：目录内模型仍被
  目录 `max_context_window` 钳制（目录是权威）；**未知模型的 fallback 元数据
  不再钳制**——其合成 272k 上限是占位值而非厂商知识，显式覆盖全额生效并同步
  抬高 max（大窗口厂商如 GLM-5.3-Flash 1M 可按真实窗口使用，压缩阈值随真实
  窗口派生）。配大了自愈：桥线厂商超窗 400 映射 `ContextWindowExceeded` →
  删旧压缩重试；非正数覆盖忽略并告警。判据 `used_fallback_model_metadata`
  （models-manager `model_info.rs::with_config_overrides` 单点）。同轮补齐
  非正数输入的两层拒绝（复查发现）：`model_context_window` 与
  `model_auto_compact_token_limit` 为 0/负时 config 加载 fail-fast
  （TOML/-c 路径，此前仅 env 入有校验；0/负限额会每轮触发压缩——含
  BodyAfterPrefix 作用域直读原始 config 值的路径），models-manager 层再
  兜底丢弃（app-server 直构 ModelsManagerConfig 的路径），丢弃后 ratio
  仍可派生。
- 环境变量（优先级：显式 `-c` > env > config.toml；非法值带变量名报错）：
  `CODEX_MODEL_CONTEXT_WINDOW` / `CODEX_AUTO_COMPACT_TOKEN_LIMIT` /
  `CODEX_AUTO_COMPACT_RATIO`。同类先行：`CODEX_MODEL_REASONING_EFFORT`。

### 5.3 迁移压缩：大窗口会话降级到小窗口模型（v0.18.30 起）

**问题**：会话在 1M 窗口模型上长到 40 万 token 后切到 32K/16K 模型。旧的
"全量历史摘要"请求本身就超窗：实测（本地 llama.cpp 16K）会先被桥的本地预算
闸门拒绝 6 次、再逐条 trim 4 次，最后只给一句 "ran out of room"。摘要也不能
交给旧模型——旧模型可能已经不可用（key 失效/额度耗尽）。

**做法**：不再"整段替换"，而是**隐藏最老的连续区间 + 保留尾部**：

- 记录 `RolloutItem::SurfaceReplacement`（`my-docs` 迁移压缩方案 S1）：以
  `resume_at_item_id`（稳定 `ResponseItem` id，不用下标，跨 checkpoint/回滚
  仍有效）为边界，边界之前的历史由 `summary` 取代；`supersedes` 让新记录吸收
  旧记录（每次迁移只有一条生效）。
- 摘要**只用当前（目标）模型**做，区间有界，所以每个摘要请求都按预算估算
  装入窗口（最终以网关真实 tokenizer 为准；网关拒绝时由采样后的有界溢出
  重试兜底——仅在尚未产生回复/工具副作用时逐条裁剪重试）：
  `budget = 0.8×window − 实测前缀 − 2048`（前缀 = 上轮上报用量 − 历史估算，
  含指令与工具负载），`retain = 0.16×window`，
  `span ≤ min(0.5×window, budget/2)`（后一项是被桥闸门拒绝后补的：闸门按
  "前缀 + 工具 + span" 计价），单次迁移最多 8 段。
- 触发点：`turn.rs` 在常规 pre-sampling compact **之前**；
- 回放：`rollout_reconstruction` 在重建完历史后按边界裁剪——必须放在重建之后，
  因为旧的 `Compacted` checkpoint 会用 `replacement_history` 整体替换历史，
  边界条目可能在那份快照里而不在 suffix 中（曾因此导致"跳过整段 suffix 但
  checkpoint 的大历史仍在"）；边界找不到时保留全量历史并告警，不静默丢内容。
- 失败语义：摘要失败只 `warn` 并回退旧路径；不会静默截断历史。

**实测（32K 本地 llama.cpp + 2B 模型）**：两段摘要把 26,565 → 23,674 token 压到
预算 22,855 内，本轮正常出结果；后续续聊回放后请求 17.5K token，不再重复压缩。

**极限场景（80 万 token → 32K 窗口，回归测试
`compact::tests::migration_compact_extreme_800k_history_converges_into_32k_window`）**：
单次迁移 pass 最多摘 `max_ranges`(8) 段，只能移走约 7.2 万 token，**一个 pass 装不下**。
`run_turn` 内**循环执行迁移 pass 直到历史入预算**（2026-11-06 第二轮审查起，此前
是每 turn 一次、约 11 个 turn 收敛）：默认配置 806,379 → 15,308 token 需 ~11 个
pass / 79 次摘要请求，**单个 turn 内完成**；`max_ranges=64` 时 3 个 pass。turn 级
硬上限 32 个 pass 防病理空转，摘要失败仍只 warn 回退。

**审查加固（2026-11-06，codex 两轮独立审查）**：
- **旧迁移不覆盖新 checkpoint**：回放只在**有效 Compacted checkpoint 之后**的
  记录里选生效的 `SurfaceReplacement`——checkpoint 的 `replacement_history`
  是权威面，其之前的迁移记录已被吸收，再套用旧边界会删掉新 checkpoint 特意
  保留的边界前内容（回归 `an_older_surface_replacement_cannot_override_a_
  newer_checkpoint`）。
- **摘要输出上限与预留一致**：`RESERVED_OUTPUT_TOKENS`(2048) 不再只是预算减
  法——`Prompt.max_output_tokens` 新增逐请求覆盖，摘要请求在 wire 上真实携带
  2048 上限（native Responses 与 rig 桥同享该字段），provider 的大输出配置
  不再能把 input+output 顶出目标窗口。回归：极限测试逐请求断言
  `max_output_tokens == 2048` 且解压后 `input(4B/token) + 2048 ≤ window`。
- **切点联合约束**：`select_compaction_region` 的边界必须落在带 rollout id 的
  条目上。前移被单调性禁止（尾部保留与 span 上限都停在各自最大合法位置，
  end+1 必破其一）；**无 id 切点向后回退**到最近的"带 id 且配对安全"边界
  （缩小区间必然满足 span/尾部约束）。不存在任何合法边界才返回 None，绝不
  跳到孤立工具结果。另：固定前缀吃满预算（budget ≤ 0）时明确跳过，不再退化
  成 1-token span。
- **未收敛不得落入旧 trim 路径**（第二轮 P1）：迁移 pass 耗尽 `max_ranges` 而
  历史仍超预算时，若继续走常规压缩/推理，旧 trim 循环会**未经摘要地删除最老
  条目**——内容从未进入任何成功请求即消失（实测丢 14/64 段）。修复即上述
  turn 内循环：收敛前不把超窗历史交给会丢未摘要前缀的 fallback。

**端到端 turn 级验证**（`migration_compact_end_to_end_turn_completes_and_keeps_
recent_context`）：对 32K"网关"（mock 按同口径拒收超窗请求）跑完整 `run_turn`。
断言**覆盖不变量**：离开上下文的每段原始历史，必须先进入过至少一个被网关
**接受**的摘要请求（旧 trim 删除的内容只会出现在被拒请求里，过不了该断言）；
最终推理在窗内完成、保留尾部 recent fact、最老 filler 已被摘要。两个前置条件：
TokenBudget 特性会关闭溢出恢复臂（测试显式禁用）；OpenAI 第一方 provider 默认
`remote_compaction=V2`，32K 本地网关场景必须显式 `Unsupported`（桥路径 provider
本就解析为 Unsupported）。

**降级裁剪（2026-11-08 方案，`my-docs/migration-compaction-downshift-plan-2026-11-08.md`）**：
迁移结果拆为 `MigrationOutcome`（NoMigrationNeeded / Converged / StillOverBudget /
CannotSummarize / Cancelled），run_turn 重复 pass（每轮上限 32）后仍超预算、无合法
切点或摘要失败时，走 `degrade_history_to_target_window`：按目标窗口的请求预算
（窗口 − 2048 输出预留 − 指令估算 − max(2048, 窗口/8) 工具/重注入余量 − 本轮输入）
从尾部向前保留连续历史，切点配对安全、落稳定 id（全放不下允许空尾部），持久化
`SurfaceReplacementReason::WindowShrinkOmitted`（空 summary = 无摘要省略，回放按同
一边界裁剪且不种植消息；空边界 id = 隐藏全部），内存投影与记录一致，实际省略时
发一次用户提示。原始 rollout 不动。必要内容（指令+工具+本轮输入+预留）本身超窗
时保留本轮输入并报可行动错误；用户取消立即停（已提交记录仍可回放）。缩窗路径
不依赖旧模型：迁移处理过的 turn 跳过 `maybe_run_previous_model_inline_compact` 的
旧模型摘要入口，也不把未收敛历史交给旧全量 trim 循环。`retain_ratio = 0` 时选择器
从最后一个实际条目回退找切点（此前在 `end == len` 直接放弃）。模型可见历史与原始
记录的区别：裁剪只作用于模型可见面，rollout 永远完整。

**配置键**（`config.toml` 顶层，缺省即下列默认值；越界 fail-fast 并点名键）：

| 键 | 默认 | 含义 |
|---|---|---|
| `migration_compact_ratio` | `0.8` | 历史+固定前缀可占窗口的比例（预算） |
| `migration_compact_retain_ratio` | `0.16` | 原样保留的尾部占比 |
| `migration_compact_max_span_ratio` | `0.5` | 单次摘要请求占窗口上限 |
| `migration_compact_max_ranges` | `8` | 单次迁移最多摘要段数（1–64） |

TUI 进度与 ACP 回执沿用既有 `ContextCompaction` 条目（`compaction_update`），
未新增协议字段。

### 5.4 摘要装不下时的自我修复 + 品牌（2026-11-09 起）

**问题（事故）**：同事的 ACP 定时任务会话从 2026-11-08 18:03 起每小时都以
`Codex ran out of room ...` 失败，耗时恒 1.0–1.3 s、`usage:null`；客户端把该
文本当 `ASSISTANT` 消息写回，下一小时再注入，历史只增不减。根因不是"没有默认
阈值"（默认 80% 一直在生效，见 §5.2 与 `protocol/src/fork_compact.rs`），而是
**摘要请求本身必须装进窗口**：历史一旦越线，整段摘要请求同样被拒；失败路径
又不落盘（`remove_first_item` 只改内存 clone），进程退出后 rollout 原样，下次
resume 在同一状态上再失败——永久原地打转。

**行为**（`my-docs/compact-unrecoverable-selfheal-plan-2026-11-09.md`）：

- **不变量**：任何一轮开始前，历史必须可发送。轮前压缩（`run_pre_sampling_compact`）
  与中途恢复臂遇到 `ContextWindowExceeded` 时不再把错误抛给用户，而是转
  `degrade_history_to_target_window`：按目标窗口预算从尾部保留连续历史，落
  `SurfaceReplacementReason::Overflow`（本 fork 新增用途），并发出一次
  `EventMsg::Warning`（"could not summarize … omitted ~N tokens"）。
  必要内容（指令+工具+本轮输入+预留）本身超窗才返回可行动的 `Fatal`。
- **落盘是硬要求**：降级必须持久化 `SurfaceReplacement`（回放按同一边界裁剪），
  否则 resume 会把超窗历史装回来——这是事故的机制性根因。
- **压缩内部有界补救**：`ContextWindowExceeded` 时先做一次确定性裁剪
  （`prune_oversized_tool_results`：把超长文本工具输出裁成头/尾窗口加标记，无
  模型调用、不动消息与配对），仍超再逐条删最旧（`remove_first_item`，保留
  call/output 配对；`build_compacted_history` 会重新注入 base instructions）。
  删最旧最多 `MAX_OVERFLOW_TRIM_ROUNDS = 2` 轮，之后交还上面的降级链——避免
  "删到装下为止"的无界重试（每轮都是一次已被网关拒绝的请求）。
- **路径区分**：降级提示按 `DegradeReason` 分文案（`ModelDownshift` 保持原文案，
  `CompactionOverflow` 点名 nuwax-harness 与省略量）。
- **中途前台检查点**：`async_compaction` 只在宿主远程压缩 V2 可用时启动，第三方
  网关没有中途压缩点，长工具循环只能等网关拒绝后靠 `fork_overflow_recoverable`
  补救一次。现在每步采样后（`needs_follow_up` 且活跃上下文达到
  `model_mid_turn_compact_threshold_percent`，默认 90、0 关闭、每轮至多 2 次）执行
  前台 `run_auto_compact(MidTurn)`；摘要装不下同样转上面的降级链并 warn。
- **观测上限（2026-11-09）**：采样请求被网关以超窗拒绝时，把当时的活跃上下文
  记入 `ObservedContextCeiling`（仅内存、只降不升），后续
  `context_window_token_status` 把有效窗口钳到该值的 95%，让下一次检查点提前
  压缩。针对"网关实际拒绝点低于宣称窗口"和图片/工具负载被本地低估两种情形；
  resume 后重新学习，不进 rollout。
- **回放语义（2026-11-09 复审修复）**：空 `resume_at_item_id` 的"空尾部"记录不再按
  当前历史的末尾截断——回放改为定位**记录之后第一条 item**，因此裁剪之后新增的
  用户消息/回复不会在 resume 时被一起隐藏（回归
  `a_no_summary_trim_with_later_turns_keeps_them_on_replay`）。
- **轮内降级保护当前指令**：`DegradeProtection::CurrentTurnInput` 保证边界不越过
  最新的 user 消息；若保护后仍装不进预算，返回 `NecessaryContentExceedsWindow`，
  不会出现"重试成功但任务指令已丢"。
- **每步只压一次**：中途检查点执行后重算 `context_window_token_status`，旧的
  rollover 分支不再用压缩前的 `token_limit_reached` 二次压缩。
- **观测上限按路由隔离，且只影响调度**：`ObservedContextCeiling` 记录 model +
  provider，只对同一路由生效；它只参与"该不该压缩"的判定
  （`observed_window_limit`），裁剪预算仍用宣称窗口
  （`full_context_window_limit`），所以一次图片密集请求被拒不会让后续纯文本轮次
  被误判成"必要内容都装不下"。
- **两种"装不下"分流（2026-11-09）**：`NecessaryContentExceedsWindow`（指令+工具+
  本轮输入本身超窗）返回 `CodexErr::InvalidPrompt`，协议映射为
  `CodexErrorInfo::InvalidPrompt`；与"会话上下文耗尽"（`ContextWindowExceeded`）
  形成两个机器判据。此前是 `Fatal → Other`，客户端会误判成可重试的 provider 故障。
- **复审加固（2026-11-09 第二轮）**：① 空尾部裁剪的回放按"记录之后第一条 item"
  定位，若其后的轮次被回滚（id 不再出现在重建历史里）则隐藏全部，不会把被裁掉的
  旧历史放回来；② 轮内降级保护当前指令时，先对保留尾部做一次确定性工具输出裁剪
  （头 4k/尾 1k 字符），一句短指令 + 超长工具输出不再被判成"输入过大"；③ 被网关
  拒绝过的那次重试，其裁剪预算取 `min(宣称窗口, 已观测拒绝点)`，避免原样重发；
  ④ 中途检查点执行后，同一 step 的 rollover 不再二次压缩，且
  `NecessaryContentExceedsWindow` 会明确报成 `InvalidPrompt` 而不是被吞掉。
- **复审加固（2026-11-09 第三轮）**：① 工具输出剪枝随 `SurfaceReplacement`
  持久化（`pruned_tool_outputs`，按 `call_id` 记录头/尾窗口），resume 后回放同样的
  模型可见面，不再恢复完整大输出；② 轮内降级保护"本轮第一条 user 消息"
  （turn_id 归属），追加指令不会挤掉原始任务；③ 裁剪预算与"必要输入超窗"判据
  拆分（前者可含已观测拒绝点，后者只用宣称窗口）；④ 本步已前台压缩时不再取走
  异步候选。
- **复审加固（2026-11-09 第四轮）**：① 回放把**所有**未失效 `SurfaceReplacement` 的
  `pruned_tool_outputs` 合并施加（后写覆盖同 call_id），连续两次降级各剪不同输出时
  resume 不再恢复第一个的完整长度；② 轮内降级的工具输出剪枝升级为预算驱动——固定
  头/尾窗口不够时，循环把"当前最大的输出"窗口减半（至多
  `MAX_PRUNE_ESCALATION_ROUNDS = 6` 轮），多条工具输出合计超窗不再误报"输入过大"。
- **复审加固（2026-11-09 第五轮）**：① 回放按**记录顺序**施加全部剪枝窗口（同
  call_id 可多条、逐条演化），与实时路径共用同一投影函数，连续收缩后 live 与
  resume 的模型可见文本逐字节一致；② 预算驱动剪枝覆盖 `CustomToolCallOutput`，
  上限提到 32 轮并带"无进展即停"检查。
- **复审加固（2026-11-10 第六轮）**：① 轮内剪枝的重试目标改为
  `min(宣称窗口, 观测拒绝点)`（此前用宣称窗口，被拒后可能原样重发）；到 stub 的
  输出标记跳过、继续剪下一条，不再整体退出。② `app-server` v2 新增
  `CodexErrorInfo::InputTooLarge`（wire `inputTooLarge`），harness 的
  `InvalidPrompt`（必要内容超窗）不再翻成 `Other`，客户端经适配器得到
  `input_too_large`（category `request`、actions `[]`），端到端贯通。
- **会话不弃（同日起）**：产品目标是"一个会话一直用、可自由换模型"，所以超窗的
  终态提示不再让用户"开新线程"——`ContextWindowExceeded` 文案改为
  "the conversation is kept; retry, or switch to a model with a larger context
  window"，ACP 侧 `context_exhausted` 的 action 从 `new_session` 改为 `retry`；
  降级警告也改为"本地记录完整，模型需要该细节时换更大窗口的模型"。会话内存中的
  裁剪由 `SurfaceReplacement` 持久化，跨模型继续可用。
- **品牌**：`CodexErrorDetails::ContextWindowExceeded` 的文案改为
  `nuwax-harness ran out of room in the model's context window. ...`。
  机器判据只能是 `codex_error_info == "context_window_exceeded"`；任何按
  ASCII 前缀匹配 "Codex ran out of room" 的客户端（iOS 输入上限分类器）必须
  同批次改判该字段。


### 5.6 thinking / reasoning_effort 默认不传（2026-11-10 起）

**背景**：厂商档位表互不相同（GLM-5.3 只 `low/high/max` 且**不能关闭思考**、官方
默认 `max`；OpenAI GPT-5.x 有 `medium`；现代 Claude 默认开思考），而 ACP 适配器
曾对"无显式档位"硬编码兜底 `medium`，写进 thread settings 后 GLM-5.3 每请求必被
档位门拒。协议侧三家官方文档一致：**该字段非必填，省略 = 模型厂商默认**
（OpenAI 推理指南、Anthropic thinking 总览、GLM-5.3 模型文档）。

**契约**：

- **未设置（用户/环境变量/后端都没给）→ 两个 wire 都不发** `reasoning_effort` /
  `thinking`，厂商按自己的默认执行。适配器身份串用哨兵 `model[default]`（UI 显示
  "Vendor default"），`ModelId.fromString` 也接受无括号的裸 model id（映射为哨兵）——
  裸 id 此前会抛错，使客户端的模型同步静默失效。
- **哨兵永不作为档位下发**：`createCodexCollaborationMode`（resume 与模式切换的
  thread settings 写入路径，即事故路径）把哨兵映射为 `null`。
  ACP 显式切回 Vendor default 时，下一次默认档位的 `turn/start` 在同一请求内清除
  线程已有的 effort。顶层 `effort: null` 仍沿用引擎已有的继承语义。
- **显式设置照发**，档位门校验；`none`（关闭思考）**不走档位门**（2026-12-14 起，见 §5.6
  的关闭决策），声明了档位不再意味着拒绝关闭；只有 provider 显式 `reasoning_can_disable = false`
  时才在发请求前拒绝，适配器与引擎双侧一致。
- **后端/环境变量显式设置优先级最高**（`NUWAX_MODEL_REASONING_EFFORT` /
  `CODEX_MODEL_REASONING_EFFORT`）。
- 客户端**不再按模型名播种**档位（删除两处 GLM-5.3→low 播种）；确需低成本默认由
  后端统一下发，单一策略源。

**引擎侧既有行为（本轮加测试锁定，无行为变更）**：`convert_request.rs` chat wire
`if let Some(effort)` 才插键、anthropic wire 走 rig 类型化通道（`rig_reasoning(None)`
返回 `None`）；档位门对 `None` 放行。目录模型 `default_reasoning_level` 全为
`None`——引擎本来就不会发明档位；注入者只有适配器（已修）与
`multi_agents/spawn.rs` 的 `unwrap_or_default()`（= `Medium`，已改为 Option 透传，
子智能体不带 effort 时不再注入）。

**overlay `default` 字段是探测记录而非请求值**：`effort_table_for` 只取 `levels`；
**禁止**把 `default` 接进 `default_reasoning_level`（那会进入
`effective_reasoning_effort` 变成发送值，违背"默认不传"）。

**已知边界**：档位门（catalog overlay 档位表）只挂在 **chat wire**；Responses 线
由网关自行校验（实测 GLM Responses 端点对 `medium` 宽容、chat 端点拒绝）。引擎
模型列表对无默认档的模型报 `defaultReasoningEffort: "none"` 占位，适配器已显式
将其视为"未指定"而非档位。

**关闭思考的显式机制 `thinking_off`（2026-12-04）**：vLLM/Qwen 一类部署把
`reasoning_effort` 校了两遍，两层词表互斥——请求 schema 只认
`none/minimal/low/medium/high/xhigh/max`，模型模板只认 `xhigh/high/low/off`，交集里
没有"关闭"，所以 `none` 与 `off` 各被一层拒绝（实测见
[my-docs/qwen4-thinking-off-2026-12-04.md](my-docs/qwen4-thinking-off-2026-12-04.md)）。
契约：`model_providers.<id>.thinking_off`（TOML 内联表，键是**精确模型 id**）只支持
`chat_template_kwargs`；命中时，显式关闭意图（`Some(ReasoningEffort::None)`）发
`chat_template_kwargs: {"enable_thinking": false}` 且**不发** `reasoning_effort`。
未配置时行为逐字不变（仍发 `"none"`）——默认不改旧路由的语义。按请求模型查表，
一个 provider 服务多个模型也不会串用；未知值在 provider 构造期报错点名该字段。
档位门（`check_declared`）对声明了机制的路线放过"显式关闭"，正数档位照旧校验。
边界：只有 chat wire + rig 桥会读它，其它组合在**配置加载期**直接拒绝（否则配置看似
生效、线上仍走旧行为）；Anthropic 走 rig 类型化通道，Responses 是透传；Vendor
default（省略）不在此机制内，也不把"省略后的 200"记成"已关闭"。schema 夹具
`core/config.schema.json` 已随生成器更新（`just write-config-schema`）。

**没有任何一端按模型名推导关闭写法**（2026-12-04 决策；引擎 2026-12-05 撤表，ACP 的 M5c
`619ed753` 停止 `qwen4-35b-a3b` 自动写入，2026-12-14 核对两端源码）：`thinking_off` 只来自
用户声明（`NUWAX_THINKING_OFF_STYLE` / `NUWAX_THINKING_CONFIG` / provider 配置）。会话档位
校验读取实际写入 provider 的精确模型映射，因此换模型会按目标模型选择写法。
**ACP 不按引擎版本号门禁**（用户决策
2026-12-04：ACP 与 Harness 配套发版且 ACP 锁定引擎版本；源码构建的引擎版本号恒为
`0.0.0`，按 `≥0.18.85` 硬校验会把本地开发构建全部拒在出站前）。老引擎没有该字段且
`ModelProviderInfo` 不拒绝未知键，会静默忽略——`thinking_off` 只对含该字段的引擎生效。
其他部署可显式声明映射。实测网关差异记录在
[关闭思考实测记录](my-docs/qwen4-thinking-off-2026-12-04.md#13-按网关记录-chat-实测结果)。

**思考控制三轴分离 `reasoning_can_disable`（2026-12-04）**：此前"声明了档位 ⇒ 始终
思考"——`effort_spec` 把 `can_disable` 硬编码 `false`，Chat 档位门对 `none` 一律按
"始终思考"拒绝，ACP 用"档位表里没有 `none`"推断。这表达不了 DeepSeek-V4 / Kimi K2.6 /
MiMo 这类**既有档位又能关**的模型（厂商目录本身就以 `reasoning_options` 数组并列记录
toggle 与 effort；Qwen4 在目录里**没有行**，它靠 `thinking_off` 机制而非目录 toggle）。
现在三个事实独立：`reasoning_effort_levels`（允许哪些档位）、`reasoning_can_disable`
（能否关）、`thinking_off`（怎么编码关闭）。

- 解析顺序（`resolve_can_disable`，每请求一次；2026-12-14 起只喂给 rig 类型化通道的
  模型 spec，显式关闭本身走下面的五步决策）：
  provider 显式 `reasoning_can_disable` → 该模型有 `thinking_off` 机制（隐含 true）→
  厂商目录该模型 `reasoning_options` 含 `toggle` → 否则 `false`。
- 显式关闭**不经过档位门，也不由这条轴拒绝**：`resolve_off_decision` 只听 provider 显式
  的 `reasoning_can_disable`。`persistent`/自定义档位仍按"不是档位"拒绝；正数档位照旧
  校验，拒绝文案点名档位来源。
- 加载期一致性：`reasoning_can_disable = false` 与非空 `thinking_off` 冲突，直接拒绝。
  `false` **可以单独设置，不要求与 `reasoning_effort_levels` 同配**（2026-12-14 撤掉旧规则，
  引擎的 provider 校验、`NUWAX_THINKING_CONFIG` 解析器与 ACP 适配器的解析器三处同步）。
  此前要求同配，是因为关闭闸门只在声明了档位时运行，单独的 `false` 配了也不会被查询；
  现在三条线的关闭决策第一步就读 `false`，与档位无关。
- **`reasoning_can_disable` 是 provider 级标量**，命中后整体覆盖目录的按模型推断：为放行
  一个可关模型写 `true`，会同时放行同一 provider 上始终思考的模型。只应在单模型家族的
  provider 上声明；多家族 provider 保持不设——未声明时不传参数，由部署默认决定。
- **三条线统一的显式 Off 决策（2026-12-05 M5a 起于 Chat，2026-12-14 扩到三条线；同日
  复查后撤掉内置表）**：桥对每个显式 `Some(ReasoningEffort::None)` 请求解析一次
  `OffDecision`（`reasoning_effort.rs`），闸门、编码器与通知共用，**只有 `effort = none`
  才进入决策，正档位不经过它**。按顺序取第一个命中：
  ① 显式 `reasoning_can_disable = false` → `Refuse`：三条线都在发请求前拒绝，零请求，
  文案点名 `NUWAX_DISABLE_THINKING`（别名 `CODEX_DISABLE_THINKING`）与其他关闭来源；
  ② Chat 线精确模型有 `thinking_off` 条目 → `Mechanism`：**按声明编码**
  （`chat_template_kwargs` → 只发模板开关、不发 effort；`none` → 只发
  `reasoning_effort:"none"`）；
  ③ Anthropic / Responses 线显式 `= true` → `ProtocolDefault`：这两条线各只有一种标准关闭
  写法，声明"可关"即声明接受它——Anthropic 发 `thinking: {"type":"disabled"}`，Responses
  原样发 `effort: "none"`。Chat 没有标准写法，同样不传参数，提示的原因是"声明能关但没给
  写法"（这一步直接出结果，不看 ④ 的静默规则）；
  ④ 其余，且厂商目录明确记着该模型 `reasoning = false`、模型名只属于一家 → `Omit`，
  **不传参数也不提示**（模型本来就不思考，提示会误导）；
  ⑤ 其余 → `Omit`：**不传参数**，由部署默认决定，并发一次 `ReasoningControl` 通知
  （`reason` 区分"无任何声明"与"声明能关但没给写法"）。
  **与 12-14 之前的三处行为差异**：Anthropic 线未声明时曾直接发 `thinking: disabled`
  （rig 对无目录行的模型一律放行 `Off`），声明了档位的模型则在 rig 构建请求时被整轮拒绝
  ——现在都不发参数、只在 ⑤ 提示；目录的 `toggle` 曾决定 Anthropic 线发不发
  `thinking: disabled`——现在**目录只决定发不发提示，不决定发什么**；Responses 线从
  `effort: "none"` 原样透传变成整个 `reasoning` 字段缺失（见下）。
  Responses 的 `Omit` 必须是**字段缺失而非 `null`**：`ResponsesApiRequest.reasoning` 没有
  `skip_serializing_if`，所以透传路径加了一个借用型的序列化投影（`responses.rs` 的
  `WireRequest`，对 16 个字段穷尽解构，上游加字段即编译失败），只在省略时走它，其余
  请求仍用原结构自己的序列化；输出预算收紧后的第二次序列化走同一个辅助函数。通知经
  `codex_api::spawn_strict_response_stream_with_lead` 作为流的第一个事件发出（HTTP 成功
  之后才发）。
  编码器带护栏：带关闭意图却没有决策结果的请求直接 `InvalidRequest`，没有任何路径会在
  没人声明的情况下把 `none` 发出去。
  **引擎不内置任何按端点/模型名的表**（2026-12-05 曾加入 MiMo/GLM/Qwen3.8 的探测结果，当天
  撤回）：自建 vLLM/sglang 接受哪种"关闭"写法取决于其模板与启动参数，不是模型属性，部署
  一变就失效；把一次探测写进源码等于替用户做了会静默过期的决定。唯一依据是用户自己的
  声明（`thinking_off` / `NUWAX_THINKING_OFF_STYLE`）。各网关的实测记录见
  `my-docs/reasoning-control-env-plan-2026-12-04.md` §7，只作文档，不入代码。这与 opencode
  一致：它对 `openai-compatible` 自定义模型不生成 Off 变体、不发任何 reasoning 字段，方言
  只挂在厂商专属 provider 上。native 传输不经过这套决策，编码不变
  （`effort: "none"`）。
  方案与评审记录：[my-docs/disable-thinking-plan-2026-12-14.md](my-docs/disable-thinking-plan-2026-12-14.md)。
  **内联拆分**随决策结果走：`Mechanism` → 观察不学习；`Omit`（发不发通知都一样）→ 自动
  模式；正档位 + `thinking_inline = true` → 强制拆分；`thinking_inline = false` → 全关。
- **Anthropic 线正档位的写法（2026-12-06）**：Messages 网关对"正档位"接受所有写法却只执行一种——
  真机对照：GLM-5.3 只认 `output_config.effort` 单发；MiMo Token Plan、MiniMax M3/M3.1-Flash 只认
  它与 `thinking: {"type":"adaptive"}` 并发；Kimi k3 四种写法都无效果（网关侧行为，文档记录）。
  rig 从目录行的 `compat.adaptive_thinking` 决定形状，而网关自有模型 id 没有目录行，默认
  "一无所知"= 单发——于是用户选 `high`，我们发出去、网关 200、却没按它执行，**静默失效**。
  处置与 `thinking_off` 同一模式：`model_providers.<id>.thinking_effort_style = "adaptive" |
  "output_config"` 由用户按部署声明，引擎**不推断**（不按端点、不按模型名）；桥把它写进
  `ModelSpec.compat.adaptive_thinking`，覆盖目录行或默认。未设保持原形状（单发）。仅
  **anthropic wire + rig 桥**读取：配在 Chat/Responses 或 native 上在加载期报错点名；值不在
  词表同样加载期报错。显式 Off 不受它影响（写法由 `reasoning_can_disable` 的决策顺序决定）。MiniMax M3.1-Flash 的
  关闭是已知例外：网关要求 adaptive 且拒绝 `effort:none`，用户应在该 provider 上设
  `reasoning_can_disable = false`（本地零请求拒绝）。
- **统一入口 `NUWAX_THINKING_CONFIG`（2026-12-06）**：一个 JSON 对象描述当前部署的思考行为——
  `default_effort`（`vendor_default` / `none` / 档位）、`force_off`、`reasoning_effort_levels`、
  `reasoning_can_disable`、`thinking_off`（Chat）、`thinking_effort_style`（Anthropic）。与单用途
  变量**按字段合并**：解析后相同幂等，冲突点名两边（JSON 路径 + 旧变量名）。意图字段与现有
  `model_reasoning_effort` 种子合并后**只应用一次**（`force_off` 钉在 none，`default_effort`
  与变量不等报错，显式 `-c` 仍优先）；provider 字段按 `thinking_off_style` 的附着规则落到启动
  组 / `-c model_provider=<自定义 id>`（内置 provider 拒绝），并在种子层跑 provider 校验
  （wire/bridge 不匹配启动期报错）。`env_group_isolation` 白名单加 `reasoning_can_disable`、
  `thinking_effort_style`。解析器在 `model-provider-info/src/thinking_config.rs`，ACP 复用同一
  契约。原则不变：不按端点/模型名推断，错值启动期点名。
- **`force_off` 是运行时锁，不是启动档位（2026-12-06 复查）**：CLI 种子同时写 `model_reasoning_effort=none`
  与内部配置键 `model_reasoning_force_off=true`（不进公开 schema）；core 在每一步的设置派生点
  （`ResolvedStepSettings::with_force_off`）把档位解析为 `None`，所以之后的 `/model` 或协作模式变更也
  无法把思考打开。ACP 侧同一个裁决器覆盖配置选项、旧 `session/set_model` 与两条 prompt 路径。
  路由声明 `reasoning_can_disable = false` 时，适配器在发请求前拒绝并点名开关（三条线都是）；
  其余路由把 `effort: none` 交给引擎，发什么由上面三条线统一的决策决定。
- **`NUWAX_DISABLE_THINKING` 由引擎原生实现（2026-12-14）**：此前只有 ACP 适配器读它，TUI、
  `exec`、app-server 直连时被静默忽略。现在它进 `CliConfigOverrides::parse_overrides`——TUI、
  exec、app-server、doctor 与 CLI 子命令共用的那一个入口——与 `NUWAX_THINKING_CONFIG`、
  `NUWAX_MODEL_REASONING_EFFORT` 在 `merge_effort_intent` 里按同一张表合并（引擎与适配器
  共用夹具 `codex-rs/utils/cli/tests/thinking_merge_cases.json`），落下 `model_reasoning_effort =
  none` 与内部键 `model_reasoning_force_off = true`，走的正是上面 `force_off` 的锁。别名
  `CODEX_DISABLE_THINKING`。配套改动：`force_off` 在 JSON 里改三态（没说 / `true` / `false`），
  `force_off: false` 加开关是冲突；解析器在 `thinking_off` 为空映射时提前返回、跳过其余校验的
  缺陷一并修掉；共享 daemon 的子进程环境剥离这两种拼写（它种下的是两个顶层键，客户端经请求
  参数各传各的；`NUWAX_THINKING_CONFIG` 等 provider 级变量不剥离，走共享 daemon 时靠的正是
  daemon 继承环境）。ACP 适配器继续消费并剥离该变量，取值非法时启动报错点名变量；部署带锁时
  给主线程的 `thread/start` / `thread/resume` 也带上 `model_reasoning_force_off`（此前只有标题
  与提示建议两个辅助线程带）。锁是一个顶层配置键，不在 TUI 复用共享 daemon 的白名单里
  （`tui/src/daemon_startup.rs` 的 `config_exclusion`），所以带锁时 TUI 退回内嵌 app-server，
  与此前 JSON `force_off` 的行为相同。
- **锁在轮内更新中保持（2026-12-06 复查三轮）**：锁是 `ResolvedStepSettings` 实例的属性（`force_off` 字段），
  轮内 `turn/settings/update` 经 `apply_update` 重建设置时沿用，所以同一轮里一个点名正档位的更新不会让
  后续工具续步把思考打开（真机：`step_model_switching` 下 update applied，同轮两个请求均关）。
- **声明档位与目录档位取交集（2026-12-06 复查）**：`reasoning_effort_levels` 比 catalog 行窄时，
  `model/list` 与请求路径都只宣传交集（桥会拒绝其余档位，宿主不应提供选不了的选项）；比 catalog 宽时
  不发明目录没有的档位。两条路径同一函数 `effective_tiers`。
- **`thinking_off: {}` 是显式清除（2026-12-06 复查）**：配置层对该映射整表替换（不按键合并），高层空表
  清除低层映射；两端解析器接受 `{}`，它不构成"关闭机制"所以不与 `reasoning_can_disable=false` 冲突。
- **内联 `<think>` 拆分（2026-12-11；12-12 改为自动）**：vLLM/SGLang 的 Qwen 模板在 assistant 轮预填裸
  `<think>` 且未开 reasoning parser 时，思考以普通 content 到达，直到闭合 `</think>` 才结束；此前整段被当作
  助手消息，宿主在普通消息里看到 thinking。现在分三层，**用户无需配置**：
  1. delta 带 `reasoning_content`（服务端开了 reasoning parser）→ rig 原生处理，一直如此。这是根治手段，
     推荐部署方开启（vLLM/SGLang 的 `--reasoning-parser`）。
  2. content **开头**有显式 `<think>`（前面只能有空白）→ 无歧义，桥拆分，且每个流只拆一次。流中途出现的
     `<think>` 是回答在引用这个标签（写 chat 模板是本工具的常见任务），保持为消息原文，否则回答的后半段会
     被当成思考。"开头"是对整个流判定的，与服务端如何分片无关：`Example: <think>x</think>` 整片到达与
     分成两片结果相同；开头真正的 `<think>` 被拆成 `<thi` + `nk>` 也能识别（可能的标签前缀会暂存，前导空白随它
     一起暂存、不设上限：后随标签则丢弃，后随正文则原样保留）。暂存不设上限不影响耗时：流首空白、闭标签后的
     空白、扫描器的行缓冲都只看新到的字节，总耗时与文本长度线性（1 MiB 前导空白按 16 字节分片，debug 构建
     约 66 ms）。
  3. 模板预填：流一开始就在思考里，只有事后出现的 `</think>` 能证明。引擎从部署自己的流学习——同一
     (base_url, model, 思考旋钮) 的**首个流原样透传并观察**；若出现"孤立的 `</think>`"（全篇无开标签、无
     `reasoning_content`，且按 TUI 渲染所用的同一个 Markdown 解析器 pulldown-cmark、同样的扩展选项
     （STRIKETHROUGH、TABLES；TUI 另有一个不改变代码范围的 TASKLISTS 开关）来读，它不在
     代码里——围栏、缩进、行内代码都算代码，包括列表项内、标题和分隔线之后、跨行的行内代码；用户看到是代码
     的就不是证据。手工按规则识别代码曾反复漏掉构造，所以交给解析器。观察模式的回答文本最多保留 256 KiB，
     超出即丢弃并停止观察；它存在一个连续缓冲里，每个 delta 只追加、不单独分配。证据判定里闭标签与代码区间
     按位置各走一遍，开销与文本长度线性。证据按正文项判定：工具调用前后的两段正文是两个 message item，
     不会拼出一个页面上从未出现的闭标签；同一正文项内的跨 delta 匹配保留。证据先作为候选保留，流的最终
     校验——工具调用完整、原生 reasoning 已确认——全部通过之后才读取并写入学习表，且读的是收尾之后的状态
     （只返回半个闭标签的成功回复会在收尾时把暂存内容发到 reasoning、正文为空，这同样作废学习键），失败的流
     什么都不教；把工具层
     无法解析的参数交给工具层重试的流同样不作证据，因为续请求可能在转换历史时失败。开标签也按正文项检查：
     两项里各半个开标签不算开标签。工具调用或原生 reasoning 到来时，任何规则还暂存着的内容都在这一项之前
     结清——流首未定时是正文（预填模式下是思考），思考段内可能开头的闭标签是思考文本，闭标签后暂存的空白
     直接丢弃——不会被之后另一项的文本补成一个页面上从未出现的标签。被工具调用或原生 reasoning 打断的思考段
     在打断处闭合它的 reasoning item，之后的思考进入新的 item：item 随它所在的正文项结束，Done 之后不能再有
     它的 delta（core 把这种 delta 当协议错误，debug 构建直接 panic）。流的结束按同一套规则结清；只有空白到达
     过时，这段空白就是答案，原样显示），下一个同键请求起把开头到 `</think>` 的内容作为 Reasoning item
     （`item/reasoning/textDelta`）实时流出，之后的是答案。预填模式下开头到首个闭标签之间**一律**是思考
     （含 markup），规则只看字节不看分片：同一段文本整片到达或拆成三片，结果相同。闭标签后先到的空白会暂存
     到答案的第一个字符到达——模板的分隔空白（到最后一个换行为止）去掉，答案自身的缩进（比如紧跟的缩进
     代码块）保留；只有空白则没有答案。拆分后的流若到自然结束都没出现闭合标签，说明
     判断被部署否定：该键在本进程内不再启用（回到透传），不会来回抖动。显式声明 `thinking_inline` 的请求
     不带学习键：声明是最终的，它的流既不能让自动模式学会什么，也不能否定自动模式已经学会的东西。学习表
     有上限（256 个键）：满了先淘汰已学习的、保留已作废的；全是作废记录时停止学习（回到透传）而不是无限
     增长。学习状态只在进程内，所以每个引擎进程的首个流仍是观察流。
  这些规则只描述 OpenAI 兼容的 chat content：Anthropic / Responses 线固定关闭，各自的原生思考事件不受影响。
  学习日志只打 scheme、host、一个加盐的路由摘要（同进程内稳定，用于关联同一路由的多条日志）、模型和思考
  旋钮的**名字**。base URL 的路径、userinfo、query、fragment 都不进日志——凭据可能出现在任何一段。

  为什么不问服务端：vLLM/SGLang 能渲染模板（`/tokenize`），但渲染取决于模板看不到的请求旋钮——实测
  m10092 的 Qwen4，`reasoning_effort: "high"` 的真实请求预填 `<think>`，`/tokenize` 带同一字段却渲染
  `<think></think>`。为什么不做"缓冲到 `</think>` 再判"：不思考的部署每个回答都要等到结束才显示，且回答里
  含 `</think>` 会被误拆。

  拆出来的思考是 reasoning 的**原始内容**（与 `reasoning_content` 相同的事件）：交互式 TUI 默认只显示摘要，
  要看到它需 `show_raw_agent_reasoning = true`；ACP 适配器把它映射成 thought chunk，不受该开关影响。
  provider 字段 `thinking_inline`（仅 Chat + rig）保留为**覆盖**：`true` 强制从首个流起拆分；`false` 是总开关，
  预填拆分、显式标签拆分、学习全部关闭，回到 12-11 之前的行为；不填=自动。该字段自 2026-12-14 起也可写进
  `NUWAX_THINKING_CONFIG`：引擎的 JSON 解析器（`thinking_config.rs`）补齐了 `thinking_inline`，与 ACP 适配器
  一致，CLI 启动组把它当普通 provider 字段种子，`true` 配错 wire/桥在启动期点名变量；此前引擎只认 config.toml，
  JSON 里出现会报 unknown field（12-11 加字段时漏了这一处）。`env_group_isolation` 的种子键白名单同步加入该键
  （`config/src/env_group_isolation.rs`），否则启动组自己种下的字段会被保留 provider 守卫拒绝。
  **两条规则（2026-12-14，`rig-chat-small-model` 首批）**：① **声明档位不替用户选档**——
  `models-manager` 的 `effective_default_level` 改为模型没有自带默认就返回 `None`；此前 `["low","high"]`
  会把 `low` 当默认发出，`["medium","high"]` 发 `medium` 被 m10092 的 Qwen4 以 400 拒绝。只有官方目录
  模型自带的默认被声明表剔除时才退到首个存活档位。厂商目录与未知模型没有自带默认，一律不发档位字段。
  ② **拆分跟随本次实际发出的参数**（Codex 复审后定稿的矩阵）——`stream.rs` 里 `inline` 按顺序判定：
  非 Chat → `Off`；声明 `false` → `Off`；已编码关闭（`OffDecision::Mechanism`）→ `Observe`（不假设预填、
  不学习、显式标签仍拆）；声明 `true` 且本次带正档位 → `Split`（从首个流起）；其余（未声明、`true` 未选档位、
  想关但写法未知回退厂商默认）→ 自动学习，`true` 未选档位与不声明**共用**学习键（同部署、同模型、同参数）。
  判定依据是请求选中的档位（Chat 编码器必把它变成 effort 词，档位门已拒绝表外档位；迁到 rig 类型化方言时要
  跟着挪）。实测依据：m10092 的 Qwen4 在 low/high/xhigh 下都预填、不传档位不预填；此前 `true` 无条件拆分，
  关闭时或默认档位时网关直接给出的答案整段进思考、正文为空（真网关：ACP 同会话 high→none→default→high
  的第三轮正文为空 → 修后为 `49`）。学习机制的边界照旧：进程内、观察 256 KiB、256 键、失配永久作废，
  所以"默认档位也预填"的部署可能连续多个响应透传。闭标签后没有正文时（网关只返回了思考）引擎在 stderr
  记一行 `inline <think> span closed with no answer after it`，不把思考回填成答案、不重采样。
  首版不加按档位声明或 `"always"` 之类的逃生口。证据见 `my-docs/rig-chat-small-model-2026-12-14/README.md`。
  残余风险：不思考的模型在回答里
  单独写出一个裸 `</think>`（非行内代码）会被当作证据，其后的一个请求可能整段显示为思考，该请求结束即撤销
  并作废该键；这种部署可声明 `thinking_inline = false`。
- **工具定义里的 `strict:false` 不回填到 Chat/Anthropic（2026-12-15）**：Codex 的工具声明带
  `strict: false`，桥的 `transport.rs` 原本按协议把它写回 `tools[]`；vLLM 会把工具定义原样渲染进
  模型可见的 prompt（[vLLM #52741](https://github.com/vllm-project/vllm/issues/52741)、
  [SGLang #29061](https://github.com/sgl-project/sglang/issues/29061)），m10092 的 Qwen4(vLLM) 因此
  更频繁地把无标签推理写进 `content`。现在 Chat 的 `tools[].function` 与 Anthropic 的 `tools[]` 只在
  `strict == true` 时写该字段，`false` 省略（已有则删除）；Responses 透传线保留原始字段（其 `strict`
  省略的语义不同）。实测：harness 抓包重放带 false 8 次中 5 次正文混思考，去掉后 4 次全干净；同一
  Qwen4 的 llama.cpp 部署（`ggml-org/Qwen4-35B-A3B-GGUF:Q8_0`）两者都正常，思考在 `reasoning_content`。
  证据见 `my-docs/rig-chat-strict-false-plan-2026-12-15.md`。
- **回退通知**：桥 → `ResponseEvent::ReasoningControl` → core 每轮**只发一次**
  （`TurnContext::reasoning_control_emitted`，重试与工具续步合并）→ `EventMsg::ReasoningControl`
  → app-server `reasoningControl` 通知（`threadId/turnId/requested/effective/reason`）。它是
  瞬态事件（rollout 不持久化、不进助手历史），不改写会话保存的 Off 选择；TUI 本轮不渲染，
  Electron 在 M5c 按 `sessionId+turnId` 去重消费。
- `NUWAX_THINKING_OFF_STYLE`（引擎新名，ACP 旧名 `NUWAX_THINKING_OFF` 留别名）：
  `nuwax_env.rs` 解析 JSON 映射种进 provider `thinking_off`——随完整启动组，或附着到
  `-c model_provider=<自定义 id>`；间接选中（config.toml/profile）报错点名变量；附着内置
  provider（openai/amazon-bedrock*/gcp/ollama/lmstudio）报错——加载器会用内置定义重建它们并
  丢弃该字段。`thinking_off` 已加入 `env_group_isolation` 白名单。
- 目录快照：在仓库根目录执行 `make update-model-catalog`，按 `Cargo.lock` 锁定的
  rig-core 快照刷新 `models-manager/vendor/catalog.json`。`_meta.rig_path` 和
  `rig_generated_at` 记录来源。rig 升级后需要显式运行该目标，让 `toggle` 推断使用新目录。

**审批默认问用户、不问模型（2026-11-10，适配器侧）**：上游 ACP 适配器的默认
session mode 是 `agent`（"Auto review"：`approvalPolicy=on-request` +
`approvalsReviewer=auto_review`），每个需要审批的动作都交给引擎的 guardian
reviewer——**一次模型调用**——由它代替用户批准。nuwax-client 自己就有 ask/yolo
权限协调器（yolo 本地自动放行、ask 弹窗），被 guardian 抢先后再也收不到
`session/request_permission`（实测 842 次 guardian、0 次权限请求，ask 模式形同
虚设）。fork 把默认 mode 改为 `workspace-write`（**沙箱与原默认完全相同**，只是
审查者从模型换成用户）；`agent` 仍可在 mode 列表里显式选。引擎侧
`approvals_reviewer` 配置默认仍是 `user`，TUI 一向如此、不受影响。

**压缩工具调用一定有终态（2026-11-13）**：ACP 用 item id 收尾工具调用，所以任何
`ItemStarted` 都必须配一次 `ItemCompleted`。此前的两类漏口径：

- **id 不同**：迁移压缩的 `finish_announcement` 另建了一个 item 去发完成，客户端因此
  留下一个永远 in_progress 的 `Compact conversation`，旁边多一条没有 start 的
  completed（`core/src/compact.rs` 的 `MigrationAnnouncement` 已修）。
- **缺完成**：主压缩路径的取消/超限/重试耗尽、`compact_remote_v2` 与 installation 的
  `Err` 早退都只发过 start。现在 `run_compact_task_inner_impl` 由外层 wrapper 统一补
  completed，`remote_v2`/installation 在 `Err` 前补。

适配器侧（`fork-codex-acp-ts` 1.2.36 起）对 ACP v1 客户端补了兜底：登记已 announce 的
压缩 id，完成事件 id 对不上时按 announce 的 id 收尾；turn 结束时仍未终结的压缩补终态
（interrupted→failed+取消文案）。终态带英文结果文本：`Context compaction completed.` /
`Context compaction failed.` / `Context compaction cancelled.`（ACP 没有 cancelled 状态，
取消也发 failed，用文案区分）。

**workspace-write 默认放行出站网络（2026-11-13）**：上游 `SandboxPolicy::WorkspaceWrite`
的 `network_access` 缺省 `false`，在本地 CLI/客户端部署里等于每次 `curl`、包安装都要
走一轮审批。fork 把**缺省值**改成 `true`，`config.toml` 里不写
`[sandbox_workspace_write]` 表时也按放行构造 `PermissionProfile`；写盘边界不变（仍只
允许工作区与显式 `writable_roots`）。收紧仍是一行配置：
`[sandbox_workspace_write] network_access = false`，客户端显式发 `false` 同样生效；
`read-only` / `danger-full-access` 不受影响。落点：`protocol/src/protocol.rs`（serde
default）、`config/src/types.rs`、`config/src/config_toml.rs`（无表路径）、app-server
v2 的 `SandboxWorkspaceWrite` 与 `SandboxPolicy`（线格式默认值同步，否则客户端省略字段
时会重新收紧），以及随之重生成的 `core/config.schema.json` 与
`app-server-protocol/schema/**`。

**未做信任决定的目录也默认 workspace-write（2026-11-13）**：`SandboxMode` 的
`#[default]` 从 `read-only` 改为 `workspace-write`，`default_builtin_permission_profile_name`
对"没有信任决策的目录"同样返回 `:workspace`。上游语义是"新目录先只读，等用户做出
信任决定"，实际效果是本地客户端/CLI 在任意非信任目录里既不能改文件也跑不了 `curl`。
写盘边界仍然只到工作区与显式 `writable_roots`；`read-only` 与
`danger-full-access` 都还能显式选中。UI 侧同步：`approval-presets` 的
"Default/workspace" 预设、TUI 无项目目录默认值、debug_config 的权限探测、cyber
模型设置页都改用带 `NetworkSandboxPolicy::Enabled` 的 workspace 构造器（否则从 UI
选一次就又把网络收回去）。**唯一保留受限的路径**是 session 的 guardian 降级
（审查者不受信任时从 `danger-full-access` 降到 workspace-write 且禁网），属安全
降级，不可继承网络默认。注意 `nuwax-harness sandbox`（调试子命令）仍刻意强制
read-only，它用来验证沙箱本体，不代表产品默认。回归测试：
`config::tests::default_permission_profile_is_workspace_write_with_network`。

**`.nuwax-harness/` 列入工作区元数据写保护（2026-11-14）**：项目配置目录偏好
`.nuwax-harness/`（见 §2）后，模型必须不能改写其中的 config/hooks——否则可以
改写后续生效的项目配置。`PROTECTED_METADATA_PATH_NAMES` 增加 `.nuwax-harness`
（protocol/src/permissions.rs）：元数据拒写判断、target 投影、profile 交集、
seatbelt 投影、orchestrator 均从该列表消费，一处添加全平台生效。FS-policy
workspace-write 构建器对其追加**无条件**的 skip_missing 只读条目（目录尚不存在
也保护——评审发现的缺口）；legacy subpaths 路径按 `.aws` 先例仅目录存在时加入。
**merge 指引**：上游给 PROTECTED_METADATA_PATH_NAMES 增删名字时，同步三处：
FS-policy 构建器的 append 列表、legacy `default_read_only_subpaths_for_writable_root`
的条件 push、`permissions_tests` 的期望列表。回归测试：
`filesystem_policy_blocks_protected_metadata_path_writes_by_default`。

**超大截图先缩小再丢弃（2026-11-10）**：工具输出的图片入口界（单张 16 MiB
编码后、合计 24 MiB、`detail: Original` 按 16×16 patch 计费至 10000 token）此前
是**纯丢弃**——一张 12 MB 的 Retina 全页截图（base64 16.35 MB）会整张变成一行
"[omitted 1 image(s): ...]" marker，模型完全看不到画面（用户 agent 实测反馈）。
现在入口前加三级收缩：**① 像素**——超视觉预算的图先把最长边压到
`longest_edge_for_visual_budget`（10000 token 预算 → 约 1430px，只降尺寸不降质量，
因为 UI 文字在小图上比低画质上更可读）；**② 单张字节**——JPEG 质量阶梯
85→75→65，再不够才走尺寸阶梯 2048→1600→1280→1024；**③ 合计字节**——从最旧的图
开始收缩到剩余预算（最新的图是本轮证据，优先保像素）。仍放不下的才走原丢弃路径
（含 marker）。无损优先：alpha 全 255 的截图打平转 JPEG（视觉无损），真半透明保
PNG。无法解码的 payload 原样透传、交给入口丢弃。

**入口限额可按部署调大（2026-11-20）**：上面那组入口界（张数 / 单图 / 合计）从编译期
常量改为进程级可配置——`NUWAX_IMAGE_MAX_COUNT`、`NUWAX_IMAGE_ENTRY_MAX_BYTES`、
`NUWAX_IMAGE_ENTRY_MAX_TOTAL_BYTES`（兼容 `CODEX_` 前缀），默认值仍是 8 / 16 MiB /
24 MiB。解析集中在新 `codex_utils_output_truncation::image_limits`：首次使用时读一次
环境（`current()`），非法值在 core 加载配置时经 `env_error()` 失败并点名变量；要求
`合计 ≥ 单图`，范围分别是 1–16、1–64 MiB、8–128 MiB。默认行为不变，纯增量。
注意张数仍受每结果 10,000 视觉 token 预算约束（标准 detail 每张 1,844 token），实际
上限约 5 张——`NUWAX_IMAGE_MAX_COUNT` 大于 5 不会多留图，只是把入口界放宽。
原图视觉估算也跟随入口单图上限（此前固定 16 MiB：调大入口后，16–64 MiB 的合规
original 图会因估算失败被按 10,000 token 丢弃）；桥侧（`wire_images` 的 original
计费与转换前估值）同样取配置的入口上限，避免入口按真实 patch 数放行、请求却按
10,000 计费。收缩触发与**缩图目标尺寸**都改用**本次调用实际生效的预算**：`TruncationPolicy`
经 `bounded_image_output_policy` 后的 token 预算（默认上限时是 9,744 = 10,000 − 256
控制余量；工具预算更小时由 `visual_budget_tokens_for(policy)` 给出更小的值）。这样
4000×4000 这类图既不会因 `> 10_000` 永远不成立而跳过收缩，也不会在小工具预算下
"缩到全局上限、仍被准入丢弃"。头部可读但像素超 40 MP 的图（≤80 MP 解码
上限内）也会显式报告 10,000 上限，从而进入缩图而不是被当成"无法识别"丢弃；
>80 MP 仍返回未知（无法安全解码）。视觉缩图按 `detail` 与准入同口径：只有
`original` 按 patch 计费并触发像素收缩，`high`/`auto`/`low` 固定 1,844 token，
不因像素数缩图（字节超限仍由 Pass 1/2 处理）。另注意
`longest_edge_for_visual_budget` 有 **256 px 最长边下限**：方图缩到下限是 256×256
（约 64 patch），预算更小时方图仍会被丢弃；长条图（如 256×32 只需 8 patch）可以保留。
这是有意的画质下限，不是缺陷。省略 marker 的识别改成稳定格式并校验括号内
字段（`max N images, N MiB each, …; unknown original costs N tokens …`），数字允许
是历史限额，但形似文本不会被误判为引擎生成的提示。本地跑 `cargo nextest` 的图片断言
假设默认限额；导出了这些变量再跑测试会改变期望（CI 环境干净，不受影响）。

**resume 的覆盖边界：与用量同源，且不跨越表面重写（2026-11-11 三次修正）**

这一项改了三轮，前两轮都不够正确，记录清楚免得再踩：

1. 第一版把**全部重载条目**标成已覆盖 → 漏算上报之后追加、随后被中断的条目。
2. 第二版数"最后一次 `TokenCount` 之前的 `ResponseItem` 条数" → 两个缺陷：(a) 用量查找
   会跳过 `info: None`，边界却取最后一个任意 `TokenCount`，两者可能指向**不同事件**；
   (b) 该计数取自**原始 rollout**，而 `Compacted`/`SurfaceReplacement` 会重写它前面的
   表面（100 条压成 5 条再追加 2 条 → 原始计数 100、重载后 7，`min(100,7)=7` 把两条
   未上报的也标成已覆盖）。
3. 现行：`last_token_usage_with_coverage` 一次性返回**同一个事件**的用量与边界；
   若该事件**之后**有任何表面重写，覆盖数直接记 0（宁可在估算上保守，也不能把真实条目
   藏起来——少算只会提前压缩，多算会漏掉内容）；否则只数**最后一次重写之后**到该事件
   之间的 `ResponseItem`。调用方再 clamp 到重载条目数。
   `token_usage_coverage_tracks_the_same_report_and_respects_rewrites` 覆盖四种组合。

4. 第四版（现行）：不再枚举改写类型，改用**顺序无关的不变式**——只有当"rollout 里的
   `ResponseItem` 总数 == 重载后的历史条目数"（重建无损）时才信任记录的位置，否则覆盖数
   记 0。列举法已经漏过一次 `ThreadRolledBack`（两轮已上报 → 回滚第二轮 → 追加一条未上报
   输入：重载成 2 条，新输入被算作已覆盖）。比较两个总数能覆盖压缩、表面替换、回滚、
   丢弃孤儿等全部情形，无需逐个识别。

5. 第五版（现行）：总数相等**也不够**——"回滚删一条 + 子智能体消息加一条"能让总数不变
   而位置全移。现在对**已知会改变表面位置的条目**（`Compacted`、`SurfaceReplacement`、
   `InterAgentCommunication`、`EventMsg::ThreadRolledBack`）直接否决覆盖数，再叠加
   总数相等作为兜底；任一命中即 0。

代价：被压缩/回滚的会话在 resume 后退化成"整段重估"，可能重新出现提前压缩。彻底修法
是在**回放过程中**同时推导边界（回放是逆序的，需要给 `RolloutReconstruction` 增加
"有效用量 + 对应重建位置"的字段），作为独立提案推进。

**重启后立刻压缩的真因：恢复用量时丢了边界（2026-11-11 复盘修复）**：
`get_total_token_usage()` = 上次服务端用量 + 未上报条目的估算。恢复会话时只调了
`set_token_info`，没设 `last_server_reported_usage_item_count`，边界停在 0——于是
**整个重载历史被再估算一遍叠加上去**，14.8 万 token 的会话看起来像几十万，
`full_context_window_limit_reached` 在第一条消息就为真。实测：7 次引擎重启，
每次 **+0.9 秒**都出现一次 Compact conversation。改为 `set_token_info_with_boundary`
（覆盖数 = 重载条目数），并加回归测试
`resuming_anchors_the_token_count_to_the_recorded_usage`（断开边界时断言"必然多算"）。

同批代码审查修复：

- **用户上传的图片绝不被剪枝**：`prune_stale_images` 原先把 `Message` 里的图片也计入
  候选，用户传三张会有一张被换成占位符——那是用户自己的输入；且 Message 没有 call id，
  剪了无法写进 `SurfaceReplacement`，导致实时与重载不一致。现在只剪工具输出。
- **413 在 token 合规时也真的剪**：`degrade_history_to_target_window` 原先
  `total <= history_budget` 就直接返回"没裁"，于是 body 超限的重试原样再发一次 → 再
  413 → 终态。现在 `CompactionOverflow` 会走完确定性剪枝（旧图 + 超大工具输出），并
  照常记录回放。
- **迁移压缩不再抢跑**：它原先每轮按 `ratio*窗口`（≈80%）无条件跑，绕过惰性轮前判断。
  现在只在**换模型**或**真的装不下**时执行。
- **单图合规时仍做合计收缩**：`shrink_oversized_tool_output_images` 原先"每张都合规"
  就 return，多张图合计超限时进不到 Pass 2，只能被入口整张丢弃。
- **fail-fast 认环境授权头**：`has_authorization_header` 只看静态 `http_headers`，
  漏了 `env_http_headers.Authorization`——合法配置会被误拒。
- **配置 schema 补 `image_byte_budget_bytes`**（`config_schema_matches_fixture` 此前
  实红）。
- **图片字节预算改为随调用传递**：它原本是进程级 `AtomicU32`，每次配置加载写一次——
  两个会话配不同预算会互相覆盖，失败的加载也会改写。现在预算作为参数穿过
  `prepare_response_items → prepare_message_content / prepare_tool_output_content →
  prepare_image`，由调用方从**会话自己的 config** 读取（`image_byte_budget(&config)`），
  全局单元与其 setter 已删除。guardian 审阅图走 `resize_image(..., None)`（不设预算）。

**压缩惰性化：不在每轮开头按 80% 线压缩（2026-11-11）**：`run_pre_sampling_compact`
此前只要 `token_limit_reached`（自动压缩额度，未显式配置时=窗口的 80%）就压缩。
结果是一个停在 80% 出头的会话，**每发一条新消息都先压一次**——UI 上表现为上一轮
回答后面冒出一块 "Compact conversation"、用户要等几分钟才看到自己的问题被处理。
改为只在**真的装不下**时压缩：`full_context_window_limit_reached`（窗口有效上限，
含观测拒绝点）、本轮待加入输入让总账越线，或**显式配置的**自动压缩额度被击穿。
最后一条是关键区分：派生出来的 80% 是调度启发式（该忽略），而
`model_auto_compact_token_limit` 或目录声明值是运维的**意图**（该遵守）——
`ContextWindowTokenStatus.auto_compact_limit_is_explicit` 记住这个来源。其余场景由
既有机制兜底——轮内检查点（自己的 90% 线）会在工具循环里拦住漂移，
`fork_overflow_recoverable` 在网关真拒绝时反应式自愈。

**413 走完整自愈链 + 压缩剪掉保留尾部的旧截图（2026-11-11）**：两处实战缺陷。

- ① **413 在压缩路径上变成终态**：采样 413 → 触发压缩 → 压缩请求本身也带全量
  历史 → 又 413 → 三个"压缩失败"分支只认 `ContextWindowExceeded`，`RequestTooLarge`
  被当未知错误直接返回，于是**从未走到降级链**，用户只看到终态错误。三处判断
  （轮前、轮内、guardian 待处理输入）都改为同时接受 `RequestTooLarge`。
- ② **截图密集任务无限压缩**：正常摘要压缩只切前缀，保留尾部按 `retain_ratio`
  （0.16）想留 30k，但当前轮全是浏览器截图、自己就 100k+，结果压缩后仍贴近 80%
  触发线，下一轮立刻再压——UI 上就是连续三条 "Compact conversation"、数分钟没有
  回复。修复：摘要成功后对**保留尾部**同样做确定性剪枝（旧图换占位、保留最新两张），
  并把剪枝窗口写进 `SurfaceReplacement.pruned_tool_outputs`，回放逐字节一致。

**未配置时的 fail-fast（2026-11-10）**：`to_api_provider` 在"无 base_url、无 auth
mode、provider 无 key、headers 无 Authorization、无 aws/auth.command/gateway_oauth、
环境无 OpenAI key"时直接报错点名配置项，不再发出必然 401 的请求——内置默认域名
因此不会出现在用户可见的错误里（产品考量：避免用户对国外域名产生数据泄露疑虑）。
显式选择官方 OpenAI（配 key 或 ChatGPT 登录）完全不受影响；AWS / `auth.command` /
`gateway_oauth` 等凭据在别处的 provider 也不受影响。

**已知限制（2026-11-09，观察中）**：guardian reviewer 自己的回合超窗时仍按
fail-closed 失败并丢弃 reviewer 会话（`review_session_setup` 只在 Reusable 时
保存 checkpoint）。这不影响用户会话：下一次审批会从干净会话重建。长会话里可能
出现"审批周期性失败"的抖动，先只收集结构化日志（窗口/证据 token/丢弃原因），
再决定是否做 reviewer 有界化。详见方案文档 §12。

## 6. daemon：npm 安装不自启（v0.18.8）

官方 TUI 默认自启共享 daemon，需要"完整本地包布局"（codex-package.json、
code-mode-host、rg）。先前fork npm包只发单二进制，自启所需布局不完整；v0.18.14补入Code Mode host，
但仍不宣称具备上游完整daemon bundle（如独立rg）
。fork 在
`tui/src/daemon_startup.rs::exclusion` 排除 NpmNuwax 安装方式（安装方式参数
注入，hermetic 可测），TUI 走内嵌 app-server；显式 `app-server daemon` 命令不受影响。

## 7. fork 专属字段与环境变量总表

**config.toml 键**（官方 schema 不认识，只写 `~/.nuwax-harness`）：
`model_providers.*.wire_api = "chat"|"anthropic"`、`experimental_bridge`、
`experimental_bearer_token`、`model_auto_compact_ratio`、`model_max_output_tokens`
（全局输出上限，填空到未声明 `max_output_tokens` 的 provider）、`bypass_hook_trust`
（默认 `false`，见 §2）、
`model_providers.*.anthropic_prompt_caching`（2026-10-26 起：Anthropic 线 opt-in
cache_control 断点，rig 0.45 起原语，5m TTL；远程 thread config 无该字段线格式，
同步时丢弃、恢复为 None，同 `max_output_tokens` 的既有边界）、
`[tools] tool_search = false`（2026-10-26 起：MCP 工具全量直出开关，见 §7.1）、
`model_providers.*.models`（2026-11-04 起：声明式模型列表，见 §7.2）。

**环境变量**：`CODEX_INSTALL_SOURCE=npm_nuwax`（launcher 设置，install-context
识别 NpmNuwax）、`CODEX_MODEL_REASONING_EFFORT`、`CODEX_MODEL_CONTEXT_WINDOW`、
`CODEX_AUTO_COMPACT_TOKEN_LIMIT`、`CODEX_AUTO_COMPACT_RATIO`、
`CODEX_TOOL_SEARCH=false|true`（2026-10-26 起：种 `[tools] tool_search`，见 §7.1）。
**NUWAX_ 前缀别名**（2026-10-28 起）：用户可设的 `CODEX_*` 变量均接受同义
`NUWAX_*`——`NUWAX_HOME`、`NUWAX_MODEL_REASONING_EFFORT`、
`NUWAX_MODEL_CONTEXT_WINDOW`、`NUWAX_AUTO_COMPACT_TOKEN_LIMIT`、
`NUWAX_AUTO_COMPACT_RATIO`、`NUWAX_TOOL_SEARCH`。解析规则统一在
`utils/home-dir/src/env_alias.rs`（NUWAX 优先；同值幂等；异值 fail-fast 报双
变量名——脑裂配置不得静默选边）；值为 OsString 直通，Unicode 校验留在各消费点
既有边界（种子层显式 `-c` 优先检查仍先于 env 校验，非 Unicode 值仅在真正被
使用时报错；home 解析沿用忽略非 Unicode 值的旧行为）；`find_codex_home`、全部 CODEX_HOME 散读点
（config symlink/doctor disk/daemon background_command/Windows provisioning）、
种子层（utils/cli）与 daemon 子进程剥离名单（NUWAX 种子随 CODEX 种子一并剥）
均已接线；launcher 注入的 `CODEX_INSTALL_SOURCE`、包管理器 shim 的
`CODEX_MANAGED_BY_*` 与程序间传信变量不加别名（非用户配置面）。

**图片请求预算（2026-11-12 起）**：`NUWAX_REQUEST_IMAGE_MAX_BYTES`（字节数，
默认 20 MiB）限制一次请求里内联图片的总量，超了从最大的一张开始降采样，见 §4
"图片字节预算"。`NUWAX_IMAGE_MAX_BYTES`/`image_byte_budget_bytes` 仍是单图预算：
未设置为"按模型自动"，`0` 为关闭。

**Linux 制品默认 musl（2026-11-24 起）**：npm 包装层（`npm/bin/runtime.js`）在
Linux x64 上一律取 `x86_64-unknown-linux-musl`（arm64 本来就只有 musl）。理由：
musl 是**静态链接**，任何发行版都能启动；gnu 制品链接的是**构建宿主**的 glibc——
当前三台 `linux-host` 是 Ubuntu 24.04（2.39）与 26.04（2.43），所以 0.18.60 的
gnu 制品在 Ubuntu 22.04（2.35）上直接 `GLIBC_2.39 not found`，Debian 12（2.36）
同理。上游 codex 的 Linux 包**只发 musl**（`@openai/codex@0.172.0-linux-x64` 的
vendor 目录就是 `x86_64-unknown-linux-musl/`），ACP 适配器与 Electron 客户端也
早已 musl 优先（`resolveCodexBinary.ts`、`binaryLocator.ts`、`prepare-harness.js`），
npm 包装层是最后一个仍优先 gnu 的入口——本次只是把它对齐。
`NUWAX_LIBC=gnu`（接受 `glibc` 拼写）显式回退 gnu，供需要 glibc NSS 的主机
（AD / LDAP / sssd 的账号与主机名解析，musl 不实现）使用；在 musl 主机上强制
gnu 会 fail-fast 点名变量（那个二进制在 musl 上跑不起来），非法取值同样报错
而不是静默取默认。**gnu 制品继续发布**，改的只是默认选择。

**OpenAI 出站总闸（2026-11-12 起）**：`NUWAX_OPENAI_EGRESS`（别名
`CODEX_OPENAI_EGRESS`，`NUWAX_` 优先）默认**关闭**。fork 面向的是经自有网关访问
厂商模型的部署，"抓包看到 chatgpt.com"或"日志里出现本机 hostname +
installation_id"是信任事故，不是文案问题，因此上游那些会自行联网的启动行为统一
过这道闸：
- app-server remote control：向 `https://chatgpt.com/backend-api/` 开 websocket，
  并把 `installation_id` 与本机 `server_name` 写进日志；未登录时会以约 1 Hz
  循环解析偏好（日志实测 1500+ 行/天）。
- 插件启动任务：`chatgpt.com/backend-api/plugins/*`（featured、目录、已安装态
  同步）与 curated 同步（`api.github.com`、`github.com/openai/plugins.git`、
  `chatgpt.com/backend-api/plugins/export/curated`）。其中 featured 请求在
  API-key 鉴权下**不带认证头也照发**，必然 401。
- 落点：`AppServerRuntimeOptions::default()` 取 `PluginStartupTasks::Skip` 与
  `RemoteControlStartupMode::DisabledEphemeral`，`codex`/`codex app-server` 两个
  二进制仅在闸开时才改回 `Start`/`ResolvePersisted`。判定点
  `codex-http-client/src/openai_egress.rs`。
- **2026-11-23 补洞（`exec` 路径此前不经过这道闸）**：上面两个落点只覆盖独立的
  app-server 进程；`codex exec` 走 `InProcessAppServerClient`，其消息处理器固定以
  `PluginStartupConfig::Current` 构造（`app-server/src/in_process.rs`），启动任务照常
  拉起。实测方法：本地记录型转发代理 + 隔离 home + 本地假模型服务，让引擎经代理出网
  并只记录目标主机。修复前 `exec` 每次运行（`--ephemeral` 亦然）都连接
  `chatgpt.com`（featured）与 `github.com`（curated 同步）各若干次，并在用户目录
  落下 OpenAI 的 curated 插件市场；TUI 与 app-server 无外部连接。现改为在源头设
  两道闸，对任何入口都成立：
  1. `maybe_start_plugin_startup_tasks_for_config` 在闸关时**不启动**——包括 curated
     同步与 marketplace 的 git 自动升级，这些走 git 子进程，不经过 HTTP 客户端；
  2. `OpenAiEgressGatedClientPool` 包住插件服务的全部 HTTP 客户端（管理器的
     `remote_plugin_service_config`、`RemotePluginServiceConfig::new`、
     `StartupSyncHttpClient` 三处构造）：闸关时指向 OpenAI 运营目的地的请求在进程内
     即被拒绝（`codex_http_client::RequestBuilder::refused`，不解析域名、不建连接），
     错误带原因「OpenAI first-party egress is closed by default; set
     NUWAX_OPENAI_EGRESS=1 …」。
  判定**按目的地而非按进程**：`chatgpt.com` / `openai.com` 及其子域，以及 GitHub 上
  `openai` 组织的仓库路径。操作者自建的插件目录镜像、内网 marketplace 在闸关时照常
  可用（政企自建目录不受影响），上游用回环 mock 充当 chatgpt.com 的测试也不受影响。
  修复后同一审计：`exec` / TUI / app-server 默认均无外部连接，`exec` 不再刷 featured
  401 告警；设 `NUWAX_OPENAI_EGRESS=1` 则恢复为 `chatgpt.com`×1、`github.com`×2。
  回归：`core-plugins` 的 `http_client_selector` 5 例（含关闸仍可达回环镜像）、
  `http-client` 的 `a_refused_request_never_reaches_a_transport`。
设为 `1`（`true`/`yes`/`on` 同义）恢复上游行为；无法识别的值按关闭处理并告警
一次（不静默选边）。显式 `--remote-control` 仍然生效——那是操作者主动要求。
Analytics 不在此闸内：仍由 `[analytics] enabled` / `--analytics-default-enabled`
控制（默认关），开启后同样指向 `chatgpt.com/backend-api/codex/analytics-events`，
需要彻底禁网时两处都要关。

**ACP 出站与模型发现（2026-12-02）**。ACP 以隐藏参数
`app-server --acp-provider-selection-deferred` 启动引擎，并在 supervisor 重启时复用。延迟期间，
默认 OpenAI 路由的后台和主动模型目录读取使用内置数据，后台 workspace 查询跳过，认证管理器
只接纳直连模型凭据，已保存的 Codex 后端身份等显式登录后才会加载。可信 `requirements.config_server`
仍使用自身的认证与传输，加载企业策略时保持 ACP 的路由延迟状态。会话内隐式 Apps MCP、远程插件与
Git attribution 同时要求当前 provider 使用第一方认证路径且 `NUWAX_OPENAI_EGRESS` 显式开启；
用户显式 MCP、自建镜像与可托管服务不受影响。Git attribution 在读取或刷新认证前禁用。

**直接入口与 ACP 辅助模型调用（2026-12-04）**。exec、TUI、独立 app-server 和普通 CLI
配置读取以有效 provider 的认证路径决定是否启用 ChatGPT 托管回退。直连网关只接纳直连
凭据，已保存的 Codex 后端身份和环境中的 Workload Identity 不参与初始化。可信
`requirements.config_server` 仍独立加载。AIR 自动建议与自动标题都从会话取得 provider
和模型路由，避免辅助请求继承 app-server 的默认路由。

**OTLP 与成本查询（2026-12-04）**。OTLP 只在配置的导出端点发送遥测。模型成本查询在收到与
成本后端 provider 匹配的回合事件后才启动，空闲和认证变化本身不会探测成本接口。
名为 OpenAI 的直连网关按自己的 provider 路由查询成本。

**其他第一方后台入口（2026-12-04）**。daemon 的定时安装器下载和登录事件触发的 curated
同步也受 `NUWAX_OPENAI_EGRESS` 控制。手动更新、企业 MCP 登出和显式 cloud 命令保留各自的认证流程。

**第一方认证路径要求 OpenAI 自营源（2026-12-04）**。`uses_first_party_auth_path()` 现在还要求
`base_url` 缺省或指向 OpenAI 自营 HTTPS 源（复用 `is_openai_api_url`）。此前用
`openai_base_url` 指向自建网关时，内置 openai provider 仍带 `requires_openai_auth`，已保存的
ChatGPT 登录会被加载并刷新 `auth.openai.com`，托管配置还会启动拉取并每 15 分钟轮询
`chatgpt.com`；容器抓包已复现（exec 2 次 auth.openai.com + 20 次 chatgpt.com，app-server 4 + 40）。
已识别的官方 HTTPS 源允许第一方认证。非 HTTPS、非 443、带凭据或仿冒域名会走直连认证判断。
`requires_workspace_routing()` 随之收紧。

**CLI 子命令统一走 provider 认证路径（2026-12-04）**。`mcp list`、
`plugin`、`debug models` 和 `debug prompt` 改用
`AuthManager::shared_for_provider_auth_path()`：非第一方 provider 只加载直连凭据，不再因磁盘上
残留登录态而刷新 OpenAI 令牌。`login --status` 的主路径本来就只读本地存储；其 Workload
Identity 分支保持原样，因为 WIF 由运维通过环境变量显式启用。

ACP `providers/set` 的候选网关目录不再由 Node `fetch`：新增
`modelProvider/models/list` 与 `modelProvider/models/context` JSON-RPC。Harness 以有效策略构造
禁用重定向的 HTTP 客户端，结构化追加 `/models` 并保留 base query；4xx 返回 `models: null`，
策略拒绝、3xx、5xx、坏响应和策略变更均明确失败且不回退旧路由或 Node 直连。目录缓存键同时
包含 provider 配置与有效策略指纹，凭据轮换、策略更新和 supervisor 重启均重新校验。旧引擎
缺少 RPC 时返回升级 `nuwax-harness` 的错误。`providers/set` 在实际接手的连接上确认策略指纹，
变化时重新请求候选 `/models`。重启后校验失败用旧路由恢复会话，再向调用方返回错误。旧目录刷新仅在
发起时的路由对象仍是当前对象时回写，晚返回结果不能覆盖新 provider。

Native、Rig 的模型传输只允许同 scheme/host/port 的重定向，最多 10 跳；原本 Reject 的
路由仍拒绝。Rig 每次 SDK HTTP 请求及 SSE body 持有 `NetworkPermit`，策略撤销或认证
所有者切换会终止旧请求/流，不把会话策略固化进共享 TLS 客户端。Native 使用同一
`ClientRedirectPolicy::SameOrigin` 语义（实现为模型路由的 Default builder）与可撤销 body；受管传输
关闭 reqwest 自动回调、由连接池手动逐跳处理时，在下一跳建连前执行同一同源判断。跨源拒绝、
不支持的跳转协议和达到跳数上限都按终止错误处理。

**Doctor 探测范围（2026-12-02）**。手动诊断允许读取明确配置的托管服务。
`--network-only` 激活已加载配置中的有效应用网络策略，普通与 seatbelt 均用同一策略 client，
拒绝在 DNS/建连前发生；`--oss` 复用运行入口的 `resolve_oss_provider`，优先级为
`--local-provider` > 配置层 `oss_provider`，两者都未配置时明确报错。探测 URL 用 URL 组件保留 base query
并编码配置参数。`--probe` 只探测给定 URL，两类探测均不跟随重定向。反馈附件的内部诊断跳过
云配置及可发起令牌交换的认证初始化。详见 [诊断与外联](NUWAX-HARNESS.md#诊断与外联)。

**Rig 档位限制的配置来源（2026-12-02）**。请求从会话配置快照解析
`models.d` 中的 `[effort.<slug>]`，并按原有规则合并内置厂商档位。
provider 显式声明的 `reasoning_effort_levels` 优先，
`ignore_catalog_effort_levels = true` 仍可跳过目录限制。
Rig 出站限制独立于模型目录的 `supported_reasoning_levels`。
运行中的会话不再受其他配置加载更新的全局档位表影响。

**模型改派告警仅限 OpenAI 第一方（2026-11-23 起）**：上游在回复里的 `model` 与请求的
模型 slug（各自小写后）不一致时，发 `ModelReroute{reason: HighRiskCyberActivity}` 与一条
「Your account was flagged for potentially high-risk cyber activity … routed to gpt-5.2 …
chatgpt.com/cyber」告警。这是为 OpenAI 自己的后端写的：账号被风控改派时，回复的 `model`
是唯一线索。上游没有"仅第一方"的门控，而第三方网关返回带日期后缀的快照名、别名或上游
通道的真实模型名是常态——对这类用户它就是一条凭空捏造的"封号"提示（文案是引擎本地的
`core/src/session/mod.rs` 硬编码，不涉及任何账号查询或外部请求）。
- 现由 `server_model_mismatch_is_a_reroute(provider, requested, server)` 判定：仅当
  provider 的 **`provider_id == "openai"`** 且名字不同才告警；其余只记一条 info 日志
  （`… the provider is not OpenAI, so this is not a reroute`）。
- 为什么不用现成的两个判定：`is_openai()` 看的是**显示名**（第三方 provider 完全可以叫
  "OpenAI"）；`is_first_party()` 把 Bedrock 两条托管传输也算在内，而它们不做这种改派。
- 实测：MiMo/Step 三条线回复的模型名与请求一致，GLM chat 回小写 `glm-5.3-flash`
  （大小写差异本就不告警），所以现网三家原本就不触发；本地假服务器可稳定复现旧问题。
- 回归：`session::server_model_mismatch_tests`（5 例，含显示名与 Bedrock 两个反例）与
  `core/tests/suite/server_model_mismatch.rs`（走完整采样循环 × rig 桥 Chat 线：第三方
  网关回带日期后缀的名字 → 无告警；OpenAI provider → 仍告警）。变异验证：去掉 provider
  判定后 4 例转红、OpenAI 两例与同名用例保持通过。
- 顺带发现：上游自带的桥端到端用例（如 `rig_output_cap.rs`）用的是第三方 provider +
  `"model": "cap-test"`，此前每条都在向事件流里塞这条告警，只是没有断言。

**输出下限 32**（2026-12-01 起）：`wire_output_cap` 在应用窗口裁剪之后，若最终
`max_output_tokens` 小于 32，抬到 32 并打 `warn`（带 requested/floor 字段）。原因是网关
对下限的校验是硬拒绝而非截断——DeepSeek 返回 `Invalid 'max_output_tokens': must be
greater than or equal to 16, got 1.`，一个探测请求或把模型存成 1 的配置会让「能用的模型」
看起来不可用。32 只是下限，正常配置（4096/8192/384000）不受影响；Chat/Anthropic 共享
同一个函数，所以三条协议一致。

**provider 级输出预算**（2026-10-01 起）：`model_providers.*.max_output_tokens`
（正整数）→ 桥线输出 cap（Anthropic `max_tokens` 覆盖默认 16384；Chat 可选，
Rig 对部分 OpenAI reasoning 模型转换为 `max_completion_tokens`）；
Responses typed HTTP/WS 请求采用 `max_output_tokens`，未配置时省略字段。远程 thread config 尚无此字段线格式（转 None）。

**桥性能/安全项**（2026-10-01 起）：
- 连接复用：每个 protocol 最多一个不保存请求头的 reqwest 连接池（进程内共三个，
  请求头和鉴权按轮注入；custom CA 路径仍逐轮构建）。
- tee 有界：Anthropic wire tee 与 cassette 录制缓冲上限 8 MiB，溢出停采并告警
  （流本身不受影响；块恢复只解析完整帧，截断尾不产生半块）；未声明 hosted 工具
  时 tee 整体跳过。

**NUWAX 启动组**（2026-10-01 起；来自真实进程环境，`$CODEX_HOME/.env` 不可注入）：
`NUWAX_BASE_URL`+`NUWAX_WIRE_API`（responses|chat|anthropic）+`NUWAX_API_KEY`
三者齐设激活本次运行的临时 provider `nuwax_env`（凭据仅以
`env_key="NUWAX_API_KEY"` 引用，不落 config/rollout/诊断），`NUWAX_MODEL` 可单
独选既有 provider 的模型。优先级：typed CLI（-m/--oss）> 显式 `-c` > 本组 >
config 文件；显式选其他 provider 时整组忽略。CLI/TUI/exec/standalone
app-server 同语义接线；组激活时共享 daemon 被排除（每进程凭据），doctor
`--json` 新增 `config.model_routing` 检查。部分设置/非法值 fail-fast 报变量名。
2026-10-03 增加 `NUWAX_MAX_OUTPUT_TOKENS`，三协议均可用；Responses 使用
`max_output_tokens`。2026-10-04 增加 `NUWAX_REQUEST_MAX_RETRIES`（0=只发一次）、
`NUWAX_STREAM_MAX_RETRIES`、`NUWAX_STREAM_IDLE_TIMEOUT_MS`（毫秒）：与组同激活、
同优先级（typed CLI > 显式 `-c` > env），孤立设置 fail-fast，daemon 子进程启动时
剥离。握手重试与 Core 采样重试分开计数，无单一总预算。
2026-10-20 增加 `NUWAX_BRIDGE`（值域同 provider 的 `experimental_bridge`：
`rig`|`native`）：种子层随之写入 `experimental_bridge`，让官方 GPT 经中转
端点时用上游原生 Responses 传输而不是 rig 桥；`native` 必须配
`NUWAX_WIRE_API=responses`（chat/anthropic组合明确报错，不静默忽略），未知值与孤立设置同样 fail-fast 报变量名。未设置时仍是 fork 默认 `rig`，
daemon 子进程同样剥离该变量；doctor 的 `config.model_routing` 收据相应显示
`bridge: native transport` 并列出 `experimental bridge override:`。
多进程应分别设置独立 `CODEX_HOME`；参数表、启动示例、远程与会话
边界见 [容器多进程审查](my-docs/container-multiprocess-env-review-2026-10-03.md)。
（ACP-TS 侧另有 `CODEX_BASE_URL`/`CODEX_API_PROTOCOL`/`CODEX_WIRE_API`/
`INITIAL_AGENT_MODE` 等，见该仓库。）
ACP的CODEX_*入口显式选择custom-gateway；自 2026-10-28（fork-codex-acp-ts
`7e65bde`）每个网关 CODEX_* 变量均接受同义 NUWAX_* 别名（解析规则同引擎
env_alias：NUWAX 优先/同值幂等/异值报双变量名；错误不回显值），消费掉的
别名从 app-server 子进程环境剥离，故引擎 NUWAX_* 启动组不受孤儿影响——
原先"NUWAX_BRIDGE 刻意不做别名"的规则由此废止并为测试锁定新语义。native仅允许OpenAI Responses，非法组合
启动失败。环境网关已授权，无需显式authenticate；显式providers/set或任何authenticate
请求按既有优先级替换/清除该环境配置。隐藏标题线程复制完整活动provider定义，防止
遗漏bridge/headers/query或回退到固定官方模型。28/28子进程fixture与GLM原生实网4/4
见[收尾记录](my-docs/rig-production-completion-2026-10-10/codex-core-closure-2026-10-22.md)。

### 7.1 `[tools] tool_search`——MCP 工具全量直出开关（2026-10-26）

**背景**：官方 codex 对支持 Responses search-tool 能力的模型默认启用 MCP 懒加载——
MCP 工具注册为 Deferred、不进首个请求的工具列表，模型经 `tool_search`（BM25 检索，
默认 limit 8）按需取回 schema；另有连接级懒启动（`LazyWhenCached`，仅 SubAgent）。
自托管/第三方网关常需工具全量直出（网关不识别 `tool_search` 线格式、或部署侧要
确定性工具表），官方无任何开关（`features.tool_search` 已 `Stage::Removed`，无
环境变量），fork 增设配置键。

**用法**（config.toml 或 profile）：

```toml
[tools]
tool_search = false   # MCP 工具在首个请求全量直出，不注册 tool_search
```

`true`/不设 = 官方默认（跟随模型目录的 `supports_search_tool`）。profile 同样生效：
`[profiles.<name>.tools] tool_search = false`。环境变量
`CODEX_TOOL_SEARCH=false|true`（2026-10-26 起，与其他 `CODEX_*` 种子同优先级：
显式 `-c tools.tool_search=…` > env > config.toml；仅接受大小写不敏感的
`true`/`false`，其他值带变量名 fail-fast；daemon 子进程启动时剥离）。

**实现**（`8c6a60193`，与官方差异的完整链路）：

- 唯一判据：`ModelInfo.supports_search_tool`。core `spec_plan.rs` 的 5 个分支
  （MCP 注册 Deferred/Direct、exposure 策略裁剪、`tool_search` 注册、deferred
  指引文案、扩展工具 exposure）全部由它派生，翻转它即可整体关闭懒加载，无旁路。
- 单点收口：models-manager `model_info.rs::with_config_overrides`——远程目录与
  fallback 两条模型元数据路径的公共终点（`construct_model_info`），未来上游新增
  的 `supports_search_tool` 分支自动跟随。只允许强制 OFF（`Some(false)` 才翻转），
  不会给不支持 wire 特性的模型强制 ON。
- 管线：`[tools].tool_search` → `Config.tool_search_enabled`（默认 true）→
  `ModelsManagerConfig.tool_search_enabled: Option<bool>`（禁用时 `Some(false)`，
  否则 `None`）→ `ModelInfoOverrides` 双向携带（首轮/resume/切模型不丢，同
  `model_auto_compact_ratio` 的既有约束）。所有生产 `get_model_info` 调用点
  （review/child/guardian/doctor 等 11 处）均经 `to_models_manager_config()`，
  子代理/审查会话自动继承。
- schema：fork 的 `core/config.schema.json` 已含该键（官方 schema 无）；顺带修复
  了 fixture 此前漏随 `anthropic_prompt_caching` 更新的 drift。
- 测试：收口单测（强制 OFF/OFF-only/None 不动）、`ModelInfoOverrides` round-trip
  端到端（StaticModelsManager 解析后 `supports_search_tool=false`）、config 解析
  传播三例；行为层由既有 `suite::search_tool` 覆盖（`supports_search_tool=false`
  → 无 `tool_search`、MCP Direct 路径已验证）。

### 7.2 `model_providers.*.models`——声明式模型列表（2026-11-04）

**背景**：env-key 自定义 provider 无 `model_catalog_url` 时，`/model` 列表落入
bundled GPT 种子（11 个 gpt-\*，与该 provider 毫无关系），Enter 会把种子 slug
写进 config.toml。内置厂商目录（models.dev 快照）只有按 slug 的元数据，没有
"该 provider 服务哪些模型"的映射，无法自动推导——列表必须由用户声明。

**行为契约**：
- 声明 `models = [...]` 后，该 provider 的全部列表 surface（`/model`、
  model/list、get_remote_models）恰好给出声明 slugs（保持声明顺序），
  同时替换 bundled 种子、缓存快照与线上 catalog——显式声明最高。
  实现：`SelectedCatalog::Declared`（models-manager），per-slug 携带真实 origin。
  - 可见性（2026-11-19 修复）：声明 slug 一律 `ModelVisibility::List`。
    此前沿用 vendor 目录默认的 `None`，于是 `model/list`（不带
    `includeHidden`）和 TUI `/model` 对声明 provider 返回空列表——与本节
    契约相反，ACP 客户端还会在 `session/new` 直接报
    `nuwax-harness did not return any models`。实现：
    `models-manager::manager::declared_catalog_model`；测试：
    `declared_models_replace_remote_seed_and_cache_lists`（断言
    `ModelVisibility::List`）。
- 元数据按 slug 仍走 `vendor_catalog::resolve`：命中 → `ModelOrigin::Vendor`，
  fork 窗口覆盖策略走"显式全额生效"路径（与未声明时 `-m GLM-5.3-Flash`
  的既有行为一致，声明不改变窗口语义）；未命中 → 占位元数据（272k 窗口）
  + 一次性告警提示设置 `model_context_window`。
- 占位元数据 turn 内告警彻底降级（2026-11-07）：占位元数据
  （`ModelOrigin::Synthetic`）原本每个 turn 弹用户可见警告 "Model metadata
  for `<slug>` not found…"。三方网关普遍使用带日期的快照 slug（如
  `...-1017`），任何目录快照都不可能收录——这是文档化状态而非异常，
  **一律只写 `tracing::warn` 日志，不再发 turn 警告事件**（0.18.30 曾按
  "是否命中 provider `models` 声明"分流，未命中的仍可见；终端用户无行动
  价值，ACP 客户端会把它渲染进聊天流）。实现：`core/src/session/
  turn_context.rs::maybe_emit_model_warnings_for_turn`；测试：remote_models
  套件 `fallback_model_metadata_is_never_a_user_visible_warning`（声明与
  未声明都 0 条事件）。ACP 侧另有兜底过滤（`CodexEventHandler::
  createWarningEvent` 丢弃该模式并写日志），覆盖旧引擎。
- 声明治理列表、不治理选择：`-m` / `NUWAX_MODEL` 选声明外的 slug 照常解析
  （走同一 vendor 目录兜底）——声明不是白名单闸门。
- `/model` Enter 持久化守卫（tui model_defaults）：激活 provider 声明了
  `models` 时，非声明 slug 拒绝写入 config 并报错点名 provider；
  未声明 provider 的持久化行为不变。
- 校验 fail-fast（`ModelProviderInfo::validate`）：空列表、空/空白 slug、
  重复 slug（大小写不敏感）在 config 加载即报错。
- 优先级：`model_catalog_json`（StaticModelsManager，最重逃逸口）> `models`
  声明 > `model_catalog_url` 发现 > bundled 种子。
- 远程 thread config 线格式新增 `models`（repeated string，tag 27；空 = 未
  声明），from/to proto 双向携带——顺带修复了 `.proto` 文件中合并残留的
  重复字段块（experimental_bridge/max_output_tokens/hosted_results_replay
  与上游 project_id/location/credential_file 的 20/21/22 号冲突；vendored
  生成代码本身无此问题）。
- 内置 key（如 ollama）的 Occupied 合并例外在 `experimental_bridge` 之外
  现也携带 `models`（本地模型策展进 `/model`）。

**测试**：声明解析/round-trip、校验 fail-fast、merge 携带
（model-provider-info）；声明列表替换种子/缓存/远端 + Vendor origin 与窗口
策略保持 + 声明外 slug 逃逸（models-manager）。

**2026-11-05 审查修复**：`model_providers.openai` 配 `models` 由静默忽略改
为 fail-fast 报错；声明存在时跳过 catalog 网络刷新（原"拉了再丢"+ 假错
误日志）；远程 thread config 的 proto 路径补空 slug 校验；Declared 查找改
大小写不敏感（与 TUI 持久化门对齐，防大小写变体静默降级占位元数据）；
Declared 目录在 `with_declared_models` 一次性物化缓存（原每轮 turn 全量重
建，每 slug 含一次 ~20KB 指令模板渲染）。

### 7.3 多厂商会话切换——恢复侧入口（2026-11-04，P3+P2 核心）

提示条新增 **`r` = resume with current model**：以当前
config 的 `model`+`model_provider` 显式覆盖重新 `thread/resume`（协议原语
2026-11-03 实测：跨厂商 resume 成功、线程 re-home、后续无覆盖 resume 亦正常）。
（2026-11-05 起提示条只在"provider 已不再配置"或策略冲突时出现，见本节末"路由不阻塞"。）

- **适用变体**：`ModelProviderMismatch` 与 `ModelProviderNotConfigured`
  （当前配置能接手即能 re-home）；`PolicyConflict` 不给该键（组织要求的
  provider 不是用户能绕的）。
- **实现**：`ResumeSource::ActiveWithCurrentModel`（config 刷新同 `Active`，
  仅 model_settings 强制 `OverrideFromCurrentConfig`）→
  `resume_target_session_with_source`；提示条 footer 条件渲染 `r` 快捷键。
- **与 `c` 的区别**：`c` 开新会话、把旧转录当文件引用；`r` 保留同一会话与
  全部历史，thinking 跨源按既有 envelope 机制丢弃。
- **CLI 等价**：`resume <id> -c model=… -c model_provider=…`（早已支持）。
- 快照锁定：`provider_errors`（mismatch/未配置带 `r`，policy 不带）。

**`/model` picker 跨厂商条目（P2 核心，2026-11-04）**：All-models 列表在当前
provider 的模型之后追加"其他厂商"行——数据源是各 provider 声明的
`models` 列表（§7.2；未声明 `models` 的 provider 不出现——没有真实列表可
展示）。每行带 provider 显示名（category tag/description），选中（二次确
认，footer 说明"历史保留、旧模型 thinking 不跨厂商"）即以
`ResumeModelSettings::Explicit { model, model_provider }` 走同一 re-home
resume;`env_key` 声明了但环境变量为空 → 行置灰并提示 `set $KEY …`;
运行中的轮次不热切换：记录最后一次选择，收到该轮 `turn/completed`（正常完成或停止完成）后自动切换；重复选择覆盖待切换项。等待期间暂停后续输入自动发送，切换完成后恢复；离开该会话取消待切换项。同 provider 的后续选择沿用官方设置更新路径并覆盖此前的跨厂商待切换意图。`nuwax_env` 保留 ID 不列出。切换是会话级的,
不写 config.toml;失败的 resume 按既有错误路径提示，原会话不动。

**同一会话切换修复（2026-11-04）**：显式跨厂商选择不再被当前线程的
`Already viewing` 导航去重拦截；恢复前先解除本客户端订阅，使 app-server
能够重建空闲线程并应用路由覆盖（其他客户端仍订阅或线程忙时，不强制接管）。
恢复结果必须匹配所选 model/provider，否则明确报切换未生效；成功后同步
TUI 的完整 provider 配置与模型默认值，保留同一线程、历史和输入草稿，
不改磁盘默认厂商。恢复失败会尝试重新订阅原线程并显示错误。
回归覆盖 MiMo→Step→MiMo 的 resume 参数、返回 provider、界面当前模型、
草稿和历史保留，以及执行中多次选择、正常完成/停止后仅应用最后一项。
协议测试与真实 app-server 集成测试分开；本机真实集成曾阻塞于 macOS
FSEvents 注册（首次 resume 阶段），不以协议模拟通过宣称真实集成已通过。
**未开始会话的切换（2026-11-05，实测修复）**：刚启动、还没有任何 turn 的会话
点跨厂商模型会失败——`thread/resume` 只能从**已落盘**的 rollout 重建，新会话
（rollout 路径已分配、文件尚未生成）会被 app-server 以
`no rollout found for thread id …` 拒绝，TUI 显示
`Failed to switch model: thread/resume failed … (code -32600)`。空会话没有需要
保留的内容，所以切换改为**用目标路由新开一个会话**：`thread/read` 先确认当前
会话没有 turn（读取失败同样视为"未开始"），再走
`AppServerSession::start_thread_on_route`——它在 `thread/start` 参数里显式带上
`model`+`model_provider`，因为 `thread_start_params_from_config` 只转发由
session/env/profile 层选中的 provider，纯 config.toml 默认值会被传成"无偏好"、
由服务端按自己的默认值落线（实测会把 step 落回 mimo）。草稿随
`restore_input_after_model_switch` 带过去；有 turn 的会话仍走原 resume 路径，
并保留"rollout 被删时按同一错误回退到新会话"的兜底。
**路由必须同时进会话层**：`thread/start` 的类型化 `modelProvider` 参数不进线程的
config layer stack，而 turn 准入用 `load_latest_config_with_session_layers` 重放
层栈——只传类型化参数时首条消息会被判成 `ModelProviderMismatch`（UI 显示
"read-only / Continue in a new chat"）。所以起线程时把 `model`+`model_provider`
一并写进 `params.config`（会话级覆盖）；回归断言了 `thread/start` 的
`config.model_provider` 与 `modelProvider` 两个位置都带目标路由，并**实际发起一次
`turn/start`** 验证切换后的会话可直接继续对话（该检查正是只读条的来源）。
目标是"同一会话内跨厂商切换后继续使用"，因此切换成功即用会话层路由，
不出现只读提示。
**路由不阻塞（2026-11-05 用户决策，取代此前的只读策略）**：打开/续接一个 provider 与当前
配置不同的会话时**不再设为只读**。会话保留自己创建时的 provider——`load_for_resume` 把它
镜像进会话层，保证真正加载出来的 config 用它（此前只是放行，config 仍跟随磁盘默认，等于
静默换厂商）；准入检查与续接校验在 provider **仍然配置**时降级为 `tracing::info`
（记录 `thread_provider`/`config_provider`）并继续，不再返回 `ModelProviderMismatch`。
只有两种情况仍会拦：该 provider **已不再配置**（`ModelProviderNotConfigured`）与组织
策略要求的 provider 冲突（`ModelProviderPolicyConflict`）——这两种 UI 才出现带 `r`/`c`/`n`
的提示条。`ModelProviderMismatch` 变体仅为协议兼容保留，当前无生产路径产生它。
上游断言"默认选择变化必须拒绝既有会话输入"的用例按新语义重写
（`model_provider_enforcement` 的 default 分支、`thread_resume_recovers_after_provider_configuration_is_restored`）。

**跟进项已闭环（2026-11-04 晚，三层根因）**：真集成变体失败并非"rejoin 顺序"
本身，而是一整条链：①`load_for_resume` 与 turn 准入检查同源的磁盘漂移比较
把显式跨厂商 resume 全部拒掉（P0 的孪生 bug）——现改为**客户端显式指定
provider 时该指定即本次 resume 的权威选择**，只跳过磁盘比较，策略/存在性
校验保留，无显式指定时只读保护不变；②resume 成功后未把有效路由写回存储
——现在 resume 响应组装前把 `model_provider`+`model` 直接 upsert 进
durable thread store（manager 的 loaded 路径只进 staging，物化前读不到）；
③Legacy 合并读（`read_thread.rs`）用 rollout 线程替换 sqlite 线程时回填了
model 却没回填 provider——现补"sqlite 观测 provider 非空且 ≠ 存储默认时
覆盖 rollout 头"（默认值填充的修复行仍让位 rollout，上游测试语义保留；
**已知边角**：re-home 到恰好等于存储默认 provider 的会话读侧仍显示旧头）。
真集成变体已恢复（取消 `#[ignore]`）。

**2026-11-05 审查修复批**（10 角度代码审查 + 逐条验证后落地）：
①`load_for_resume` 把显式 typesafe `model`/`modelProvider` 镜像进 request
overrides，使其落成 SessionFlags 层——修复跨厂商切换 resume 成功后**首次
turn 准入仍被拒**（typesafe 载体对准入重建不可见；回归测试
`rehome_admission_probe` 锁定全链）；②继承路径的磁盘加载错误恢复 fail-fast
传播（原 `.ok()` 静默跳过漂移检查）；③**行为变化记录**：profile/env-seed
设置的普通 resume 因总携带显式 modelProvider，现在会**静默 re-home** 并落
章（原合并后行为是只读提示）；无 sqlite 元数据的线程仍走漂移检查；④排队
切换：被后续选择（含限流降级提示）取消时现在显式提示、widget 替换路径统
一清理待切项（防跨会话还原抑制标志）；中止轮（无 TurnCompleted 通知面）
的搁浅为已知残留，导航/再选择可解锁。

**P2 剩余（后续）**：目标窗口 < 当前会话用量时的"建议先 /compact"黄色警
告（需要 TUI 侧 token 用量接线；确认交互沿用现有行内二次确认）。P4 配置
向导已落地为 §7.5。

### 7.4 终端状态协议应用标识（2026-11-04）

TUI 发出的 OSC 7501 生命周期状态使用 `app=nuwax-harness`（原 `app=codex`），
包括 idle/working/blocked/done/error；状态名、阻塞原因、清理序列和 iTerm2
OSC 21337 字段不变。快照覆盖全部状态。该改动不重命名 Cargo bin/crate，
也不保证 IDE 按进程名生成的终端标签随之变化；Qoder 标签仍需实际验证。

### 7.5 TUI 厂商配置向导（2026-11-04，P4）

`/model` 的 All-models picker 底部新增 **"Manage providers…"** 行（列表非空
即出现，`tui/src/chatwidget/model_popups.rs`），发出 `AppEvent::OpenProviderWizard`
进入链式弹窗向导：`tui/src/chatwidget/provider_wizard.rs` 渲染各步，
`tui/src/app/provider_wizard.rs` 逐步校验推进（一步一个 `AppEvent` 变体）。

- **步骤 1 预设选择**：8 个精选预设——`glm` / `glm-chat` / `mimo` /
  `mimo-chat` / `deepseek` / `moonshotai` / `stepfun` / `minimax`（GLM/MiMo
  各含 anthropic 与 chat 双入口）+ "Custom…"。**预设仅做 UI 预填**：id/名称/
  base_url/wire_api/凭据（`api_key` 或 `env_key`）/models 皆可编辑，不参与请求行为——引擎侧模型
  元数据仍按 §7.2 走 bundled vendor catalog 的 per-slug 解析。已配置的 id
  在行上标注 "already configured — saving overwrites these keys"。
- **预设路径**：凭据步骤（见下）→ models（逗号分隔，可编辑预填）→ 预览。
- **Custom 路径**：provider id（仅小写字母/数字/连字符；`nuwax_env` 保留，
  拒绝）→ 显示名（留空默认 = id）→ base URL（必须 `http://` 或 `https://`
  开头）→ wire_api picker（`anthropic`/`chat`/`responses` 各带一行说明）→
  凭据步骤 → models → 预览。
- **凭据步骤（§7.6 起重构）**：三选一——**直接 API Key（默认）**、环境变量
  （高级）、无鉴权。选直接键时进入专用隐藏输入框（`render_ref_masked('*')`），
  粘贴的 key 只存在于向导意图中直到确认写入；选环境变量才走
  UPPER_SNAKE_CASE 变量名步骤（留空 = 本地免鉴权网关）。
- **预览步**：逐字展示将写入的 `[model_providers.<id>]` TOML 块（直接键只显示
  圆点状态行，绝不显示值）；覆盖已有 provider 时注明只覆盖所列键、其余保留；
  环境变量方式提示 `export $KEY` 并重启 TUI，直接键方式保存即生效、无需重启；
  "Save provider" 需显式二次确认（`require_explicit_confirmation`）才落盘。
- **写入路径**：`config/batchWrite`（`persist_model_defaults`），每字段一条
  key-path edit——`model_providers.<id>.{name,base_url,env_key,api_key,wire_api,models}`
  （`MergeStrategy::Replace`；`api_key` 为 §7.6 的三态写：缺省 Keep / null Clear /
  值 Set，设置主凭据时同批删除其它主凭据字段）——同 provider 表下未列出的
  其它键原样保留。models 空列表行内拒绝（至少一个 slug），与 §7.2 的加载期
  fail-fast 呼应。
- **安全红线**：key 值不得进入提示、错误、日志、预览 TOML 块或公开配置投影
  （`config/read` 层视图替换为布尔）；只有用户级配置文件本身以 0600 持有明文
  （§7.6）；`nuwax_env` 为保留 id 不允许使用。
- **与 §7.2/§7.3 衔接**：保存后该 provider 声明的 `models` 进入 `/model`
  （P1），All-models 出现其跨厂商行并可会话级切换/re-home（P2/P3）；向导
  本身不改当前会话与磁盘默认厂商。

### 7.6 直接 API Key 凭据模式（2026-11-05）

用户决策:允许真实 key 明文保存在用户级 config.toml（`model_providers.<id>.api_key`），
环境变量降为高级选项（my-docs/direct-provider-api-key-2026-11-05/）。

- **鉴权**：`ModelProviderInfo.api_key: Option<RedactedString>`（Deserialize 接受、
  Serialize 跳过——公开投影永不携带）；`api_key()` 显式键优先、无回退；
  `has_static_api_key_source()` 统一四处散落的显式鉴权判定；与
  env_key/experimental_bearer_token/auth/aws 互斥，加载即 fail-fast（只报字段名）。
  三协议 loopback 实测鉴权头（responses/chat=Bearer、anthropic=x-api-key），双
  provider 不串 key（`direct_api_key` 测试族）。
- **写入**：`modelProvider/config/write` 扩展 wire_api/models/api_key 三态
  （缺省=Keep、null=Clear、值=Set）；设置主凭据同批原子删除其它主凭据字段；
  空白 key、空 models、非法 wire_api、来源冲突写入即拒且不回显值；
  `GatewayAuth::DirectApiKey` 摘要只报已配置状态。
- **脱敏边界**：config/read 的层视图把 api_key 值替换为布尔（`false` 才可能被写回
  磁盘，掩码字符串永不落盘）；`write_atomically` 在 Unix 上对配置文件与临时文件
  强制 0600；错误消息/Debug 不回显。
- **轮换**：加载线程的 resume 现比较 provider 定义（含 api_key）——同名换 key 触发
  重建（空闲、无其它订阅者时），下一轮用新 key；执行中轮次保持旧快照（既有边界）。
- **TUI**：向导凭据步骤三选一（直接键/环境变量/无鉴权，默认直接键）；隐藏输入
  （`render_ref_masked('*')`）粘贴 key；key 只存在于向导意图直至确认写入；预览显示
  圆点状态行；保存后刷新内存配置、无需 export/重启。
- **远程 proto 不携带 key**（thread_config 无该字段——各后端读自己的用户配置）。

**2026-11-05 第六轮审查修复**：①刷新"已生效"判据改为**双条件**——`widget_generation`
计数器只在真正替换 widget 的单一交换点自增（此前在 resume 包装函数入口自增，终端
清除失败时会给出假"已生效"），且必须 `result.is_ok()`；两个保存路径（执行中排队
与应用前空闲态）都据此判定，失败保留抑制与待刷新意图并明确提示，不再静默。
②类型错误值脱敏**收口到两处 Display**（`format_config_error` 与
`ConfigLoadError::Display`，后者经 `io::Error::to_string()` 进入 app-server 的
"invalid configuration" 告警），匹配规则改为"值位置内、受引号包裹的第一个片段"：
兼容 serde 对字符串的**双引号**渲染与 `unknown variant` 形态，且不再误伤
`expected one of \`a\`, \`b\`` 这类期望值；`diagnostics` 10 例单测 + 一处
`replace_chat_widget` 计数器语义测试锁定。③顺带恢复 clippy 闸门：本批范围内
`config`（`remote.rs` 的 `then_some`、`ConfigLoadError` Display 路径）、
`model-provider-info`（测试里的冗余 clone）、`app-server`（provider 写入的两处
`redundant_closure`/`needless_borrow`）与 `tui`（`expect_used`、`needless_late_init`、
`print_stderr`）的 deny 级 lint 全部清零；并移除模型切换测试里遗留的 `eprintln!`
计时输出（`codex-tui` 现 `cargo clippy --all-targets` 通过）。④补齐**第三处脱敏缺口**
（2026-11-05 复查实测发现）：exec/TUI 启动走的是"合并后 TOML 反序列化"路径，
`deserialize_config_toml_with_base` 直接把裸 `toml::de::Error` 塞进 `io::Error`，
`downcast_ref::<ConfigLoadError>()` 失败后走 `eprintln!("...{err}")` 兜底，实测把
`api_key = 987654` 原样打印。现由 `codex_config::RedactedConfigError` 包装该路径
（Display 即脱敏文本），exec/TUI 兜底分支再叠加 `redact_config_error_text`，
日志 `Failed to deserialize overridden config` 也随之脱敏；`diagnostics` 补 1 例，
共 11 例。

**Responses 线网关兼容 shim（2026-11-14，provider 级 opt-in）**：智谱官方
`/v1/responses` 拒绝以 `function_call_output` 结尾的对话（400 `messages 参数非法`），
且经代理实测**拒绝任何形态的 fco content-parts 数组**（连纯文本数组都拒，矩阵 A-E）
——读图工具（view_image 等）的结果恰是数组形态，导致识图必败且毒化整个会话
（后续每轮重放数组继续失败，"无法恢复对话"）。
`codex-rust-rig-bridge/src/responses.rs` 两个变换，**默认启用**（2026-11-14
起）：数组形态是较新的协议特性，国产网关的 Responses 转换器普遍可能不完整
（智谱是第一个实测确认的），默认开启让识图开箱即用；对官方 OpenAI 该搬移
形态完全合法、语义等价。opt-out：`model_providers.<id>.
responses_trailing_tool_result_user_turn = false`（规格忠实网关恢复 verbatim
透传；契约测试 `responses_wire_sends_the_request_verbatim` 显式关闭以锁定
该契约）：

1. `move_tool_result_arrays_to_user_turns`：所有 fco content 数组改为纯字符串
   output，图片挪进紧随的 user message（代理矩阵 E 实测可用；官方线语义等价）；
2. `append_trailing_tool_result_user_turn`：末项为 fco 时追加最小 user turn
   （智谱直连矩阵 Z7/Z10 实测可用）；
3. `downgrade_original_detail_to_auto`：智谱 `/v1/responses` 不接受
   `input_image` 的 `detail: "original"`（任意尺寸均 400，二分定位实证）——
   Responses 线把 original 降级为 **auto**（协议默认值，兼容性最好：每个
   厂商都会为自家模型选择真实支持的档位；auto 在智谱实测 200）。目标选
   auto 而非 high，是因为部分模型可能连 high 都拒绝——auto 是最中性的
   兼容值。**识图 400 的真根因**：fco 数组与挪图形态在直连智谱时都正常，
   真正的 400 触发点是 detail original（130 项真实请求二分定位）。

**merge 指引**：上游 rig 若原生支持上述网关兼容（或智谱修复），可删除两个 pass
与开关；上游重构 Responses 透传时保留开关位。配置字段：
`ModelProviderInfo::responses_trailing_tool_result_user_turn` →
`codex_client::Provider::trailing_tool_result_user_turn`。回归测试：
`trailing_tool_result_shim_tests`（3 个，构造带开关的请求体断言线格式）。

### 7.x rig-core 0.45 → 0.46 升级（2026-11-13，分支 `rig-0.46-upgrade`，已合入 `test`）

rig 升级到 0.46（`rig-core`/`rig-reqwest` =0.46，bridge + live-tests 两处 pin）。
迁移本体很小：`Native` 结构新增 `baseline`/`edited`/`blob_slot` 三字段，6 处
构造点补齐。**阻塞项与 fork 侧解法**（这是 merge 官方源码时最容易丢的部分）：

- **根因**：`exec-server-protocol` 为 JSON-RPC 数字精确透传启用 serde_json 的
  `arbitrary_precision`；Cargo feature 统一后全 workspace 的 serde_json 都带它，
  而 rig 0.46 新 catalog 的 `CostTier` 用 serde flatten，数字经缓冲变 map →
  `invalid type: map, expected f64` → 内嵌 models.dev 快照 1744 行中 191 行
  解析失败 → `Catalog::builtin()` 首次访问 panic（进程崩溃，无 feature 开关）。
  实验对照：无 arbitrary_precision 0 skipped；加它 191 skipped，首条
  claude-haiku-5-5 一字不差。官方 rig 自己的测试环境无此 feature，其
  `the_checked_in_catalog_loads_whole` 全绿——**不是上游数据坏，是 feature
  组合 × flatten 的已知不兼容**。
- **fork 解法**：vendored 快照 `codex-rust-rig-bridge/src/catalog_models.json`
  （rig 0.46 同一份 models.json）+ `reasoning_effort.rs` 的 `nuwax_catalog()`：
  改用 `Catalog::from_models_dev()` **宽容解析**（一次性 warn 记录跳过数；
  191 行为 claude/gpt 等 vendor 行，fork 不服务），`Catalog::builtin()` 不再
  被调用——catalog 从此与 serde_json feature 环境解耦。
- **merge 指引**：①上游合并 catalog 解析修复（arbitrary_precision 兼容或
  claude-haiku-5-5 行修正）后，可删除 vendored 快照与 `nuwax_catalog()` 恢复
  `builtin()`；②上游 catalog row/`CostTier` 结构再变时，同步
  `catalog_models.json`（`cargo xtask catalog sync` 的产物）与 `nuwax_catalog()`
  的解析注释；③`reasoning_effort.rs` 是唯一 `builtin()` 调用点，merge 时确认
  没有新增调用点绕过宽容目录。遗留：给 rig 上游报 catalog 解析在
  arbitrary_precision 下失败的兼容问题；153 个桥测试超时需在低负载时复验
  （与本升级无关的环境噪声嫌疑）。

### 7.x wire_budget：`output >= window` 不再判为配置矛盾 + 错误带实测值（2026-11-17）

`rig-bridge/src/wire_budget.rs` 的快速失败校验原语义：`output_tokens >=
context_window_tokens` 即报 `Configuration`（"model context must be positive
and larger than the configured output budget"）。该比较把**两个不同数据源**
硬性对撞：

- `context_window_tokens` = 平台/部署配置的窗口（如女娲网关下发的
  deepseek-flash 256k，经 95% effective 折算 243k）；
- `output_tokens` = rig catalog（models.dev）声明的模型理论输出上限
  （deepseek-v4-flash 384k）。

网关部署窗口小于模型理论输出上限是**合法现实**（代理只暴露缩减窗口），
跨源比较会把每个此类部署误判为配置矛盾——deepseek-flash 会话恢复即在
对话开头报错、无法使用。

**修复语义**：只有 `window <= 0` 才快速失败；`output >= window` 时输出
预算被窗口钳制，由既有的 context estimate 校验兜底。`Configuration`
错误现在携带 `context_window_tokens` / `output_tokens` 实际值，报错即可
定位成因（裸文本曾无法区分窗口配错与预算过大）。

**merge 指引**：上游若对同位置有改动，保留 fork 分支的钳制语义与新错误
签名（含字段的 struct variant）；`wire_budget_tests.rs` 的
`impossible_output_reservation_is_a_configuration_error` 期望已同步更新
（`output >= window` 用例移出失败清单）。测试注意：nextest 并发跑多个
测试二进制时 outbound_tests 偶发资源干扰（4 例失败、单线程全过）——
复验用 `cargo test --test wire -- --test-threads=1`。

#### 续：超窗判定同样改为"只按历史估算"，三条线都钳制 max_output（2026-11-17 同日）

上一条只解决了 `Configuration`（装配阶段）报错，**`Context` 超窗判定仍在犯同类错误**：
`exceeds_context = estimate + output_tokens > window`。而 `output_tokens` 是模型目录
（models.dev）声明的**理论上限**，与网关部署窗口来自两个数据源——deepseek-v4 目录
声明 `limit.output=384000`，女娲网关窗口只有 243200，于是
`56,020 + 384,000 > 243,200` **恒真**：任何请求、任凭历史多短都报
`ran out of room`，降级裁剪到 50k 仍失败。实测四元组（`Context` 错误已带值）：

```
estimate_tokens=56020, context_window_tokens=Some(243200),
output_tokens=Some(384000), wire_bytes=224077
```

修复三点：

1. **预留按剩余空间钳制**：`reserve = min(output_tokens, window - estimate)`，
   只有 `estimate` 本身超过窗口才判超窗（原式等价于"给历史留 0 时也算超"）。
2. **chat/anthropic 线**（`stream.rs`）：发给网关的 `max_tokens` 钳到窗口一半——
   请求 384k 输出给 243k 窗口的网关，上游本来也会拒。
3. **responses 透传线**（`responses.rs`）：同样钳制 `max_output_tokens`（透传线
   不经过 `stream.rs`，最初漏了这一处，复查时补上）。

**为什么数值本身没错**：384000 是 DeepSeek V4 系列声明的单次响应上限（平台
`OPENCODE_EXPERIMENTAL_OUTPUT_TOKEN_MAX` 也下发同一个值），不是实际用量；错的是
"把理论上限当作每次请求都要预留的空间，并拿去和部署窗口硬比"。

**merge 指引**：①三处钳制（`stream.rs` 的 chat/anthropic、`responses.rs`、
`wire_budget.rs` 的 reserve）必须同时保留，漏一处就会有某条线重新发出超窗请求；
②`Context` 现在是带四个字段的 struct variant，`to_api_error` 的 match 需同步
（`ContextWindowExceeded` 的映射不变，字段仅供报错文本）；③上游若引入
"按窗口推导输出上限"的机制，可直接替换 fork 的钳制，但需保证钳制值 ≤ 窗口一半。

#### 输出上限不再只按窗口推导（2026-11-23）

MiMo token-plan 的 `/v1/responses` 对 1M 窗口 / 128k 完成上限的模型报了
`max_completion_tokens is too large: 498073`：请求与 provider 都没声明上限时，桥回退到
`window/2`（996147/2 = 498073），而网关只接受 131072。

改成三级来源，任何一级命中都不再用 `window/2`：

1. `Prompt.max_output_tokens`（逐请求覆盖，压缩摘要用）；
2. `model_providers.<id>.max_output_tokens`（provider 级；`-c` 或 config.toml）；
3. **模型目录的 `limit.output`**——`models-manager` 早已解析成
   `VendorModel::output_limit`，只是没接到请求上；现在由
   `vendor_catalog::output_limit_for(slug)` 供给 `client.rs`；
4. 都没有才回退 `window/2`。

配套新增**全局默认上限** `model_max_output_tokens`：`NUWAX_MAX_OUTPUT_TOKENS`
（别名 `CODEX_MAX_OUTPUT_TOKENS`）会 seed 这个键，config load 时**填空**到选中
provider 的 `max_output_tokens`（provider 自己声明了就不覆盖）。因此这个环境变量
现在对 config.toml 选中的 provider 也生效，不再只属于 NUWAX 临时 provider 组。

三条线共用这一处推导（`core/src/client.rs` 的请求构造），桥里的
`wire_output_cap` 只负责再和窗口一半取小、`WireBudget` 负责与输入一起收敛。

**目录数据源（2026-11-23 起）**：`models-manager/vendor/catalog.json` 原样内嵌进引擎，
更新依赖后，在仓库根目录运行 `make update-model-catalog`，从锁定的 rig-core 快照
（`rig-core-*/src/catalog/models.json`）刷新，再随引擎一起构建发布。rig 对 provider 做了归一化
（`zai`/`xiaomimimo`/`moonshot`），且不收录 Qwen/StepFun/SiliconFlow/智谱官方与
plan 变体，因此那些条目仍由 models.dev 种下、不由 rig 刷新；provider 键与白名单
永远是我们自己的，刷新不会改写。可用 `make update-model-catalog MODELS_DEV_JSON=/path/to/api.json`
合并已下载的 models.dev 快照，补充 rig 未收录的条目。刷新脚本的 `--check` 只校验白名单、
锚点与体积预算。只有带 `limit.context` 的文本模型会被新增，
图片/语音行与无窗口的预览版不会进目录。

`doctor` 的 model_routing 现在打印输出来源与目录事实：`output cap: N [source:
provider|vendor catalog|window/2 fallback]`，以及 `catalog limits` / `catalog
capabilities` / `catalog interleaved field` / `catalog provider` 四行。后两者单独
成行是有意的：plan 类 provider id（如 `xiaomi-token-plan-cn`）含 `token` 一词，曾
触发 doctor 报告的密钥脱敏启发式，把同行的窗口数字一起吞成 `<redacted>`；脱敏
匹配已改为按词边界（`redact_detail_does_not_treat_plan_provider_ids_as_secrets`）。

另外，529 提交大合并保留了 `routing_sources` 与 `model_routing::check` 却丢了调用，
导致有效窗口、压缩阈值、输出来源从未进入任何报告（测试里仍在调用，所以一直
是绿的）。2026-11-23 已把它重新接回 config 分支。

#### 复审第二轮：三条线都收紧上限 + 读取失败不再当空会话 + 测试/格式接线（2026-11-19）

1. **Chat/Anthropic 也按剩余空间收紧上限**（`transport.rs`）：这两条线的请求体由 rig
   在深处序列化，拿不到"最终下发值"就 tightening，只能退回硬校验——于是同一份请求
   Responses 能发、Chat/Anthropic 各报 `ContextWindowExceeded`（窗口 8000：输入 5732 +
   上限 4000 > 8000，但 5732 + 2268 是够的），触发本可避免的压缩。
   现在在 `RigHttpClient` 拿到最终 body 后：用 `WireBudget::tightened_output_tokens`
   算剩余空间 → 改写 body 的 `max_tokens` → **用收紧后的上限**校验并发送。
   实测三线一致：`est + cap = 生效窗口`，全部成功发包。
2. **TUI 跨 provider 切换不再把读取失败当空会话**（`event_dispatch.rs`）：原实现
   `thread_read(..).ok()` 把所有错误当"线程还没落盘"，读取超时/分页失败会把有历史的
   会话静默丢进新空线程。现在只有 `Ok(turns.is_empty())` 或明确的
   `no rollout found for thread id …` 才允许新建；其他错误保留当前会话并提示重试。
   相应测试 `rehome_keeps_the_conversation_when_the_thread_read_fails` 改为验证新语义。
3. **测试接线与格式**：`responses_cap_tests.rs` 之前没被 `mod` 挂载（Nextest 看不见那
   3 个用例），已挂载；`cargo fmt -p` 三个 crate 已通过 `--check`。

**已知（非本轮引入）**：`codex-tui` 的 `startup_defaults_tests` 有 4 个用例在
`b84cea4001..f1b5dfee3e` 上就失败（permission profile 断言），与本轮改动无关。

#### 输出上限与预算校验对齐 + 诊断值落日志（2026-11-19，代码复审后修）

复审指出三处，已全部核实并修复：

1. **预算校验与实发上限脱节**：`check_body` 用的是"钳制后的预留"
   `min(output, window - estimate)`，而实发 `max_output_tokens` 只钳到 `window/2`。
   例：窗口 1100、输入估算 875、实发 550 → 本地通过，但 `875 + 550 > 1100`，
   凡是校验"输入+输出"的网关都会拒。
   现在 `check_body` 直接用**实发上限**判定（`estimate + output_tokens > window`），
   `responses` 线还会按剩余空间把上限**收紧**到 `window - estimate` 并重序列化
   （transport 的预算用收紧后的值）；`chat`/`anthropic` 线共用
   `responses::wire_output_cap`（窗口一半）；输入本身就放不下时仍走可恢复的
   `ContextWindowExceeded`（压缩/降级）。
2. **`Context` 诊断值在转换时丢失**：桥把 `WireBudgetExceeded::Context{..}` 转成
   无字段的 `ApiError::ContextWindowExceeded`（分类不能改，否则丢恢复路径），
   现在转换前打 `WARN`，带出 `estimate_tokens` / `context_window_tokens` /
   `output_tokens` / `wire_bytes`。
3. **占位窗口告警去重顺序**：去重集合原先"先登记再判断"，导致配了窗口的 provider A
   把同名 slug 登记掉，未配窗口的 provider B 不再 WARN。现在 warn/debug 各自去重，
   且只在真正输出时登记（`note_placeholder_once`）。

**merge 指引**：`check_body` 的语义是"实发上限参与预算"，不要退回预留钳制；
`responses` 的收紧必须发生在 transport 构造**之前**（否则预算仍用旧上限，
见本次修复中间态）；`wire_output_cap` 是两条输出线的唯一上限规则。

#### 占位窗口告警按“是否已配置窗口”分流（2026-11-18）

`models-manager` 对目录里没有的模型用 272k 占位窗口，并 WARN 提示“设置
`model_context_window`（或 `NUWAX_MODEL_CONTEXT_WINDOW`）”。但该覆盖是在
占位值**之后**才应用的，于是出现自相矛盾的日志组合：

```
model_context_window: 200000          ← env 种子已生效
model_context_window_override: true
model_context_window_effective: 190000
WARN ... using fallback placeholder ... set NUWAX_MODEL_CONTEXT_WINDOW ...
```

（源码核对：`app-server/src/startup_config.rs` **确实**调用
`parse_overrides()`，env 种子在 ACP 路径生效——这一点曾经被误判为“ACP 不消费”。）
现在 `model_info_from_slug_with_context_window(slug, Option<i64>)`：已配置窗口时只
打 debug，未配置时才 WARN。`construct_model_info` 传入
`config.model_context_window`；`declared_catalog_model`（选择阶段、无 config）保持原样。

#### 身份头：rig 三线补 User-Agent / originator + 鉴权错误不重试（2026-11-18）

**身份头**：抓包发现 rig 桥的 chat / anthropic / responses 三条线**完全不发
`User-Agent`**（只有 `x-api-key` 与 `x-codex-*` 元数据）。按客户端身份白名单准入
的网关（Kimi Coding Plan 报 `Coding Plan is currently only available for Coding
Agents`）因此一律拒绝，与协议选择无关。现在出站 header map 构造处合并
`codex_login::default_client::default_headers()`（`originator` +
`get_codex_user_agent()`），调用方已设置的同名头优先、不覆盖显式 `http_headers`。

**鉴权错误不重试**：`CodexErr::retry_delay()` 把 `UnexpectedStatus` 一律当可重试，
实测一次 401（平台 token 失效）连打 7 个请求，压缩检查点也各打一次（必然同样
401），界面表现为重复的 "Compact conversation" 卡片后才报错。现在按状态码分流：
`400/401/403/404/422` 为终态不重试，`5xx/408/429` 仍退避重试。

**merge 指引**：①`retry_delay` 只有两个消费点（`responses_retry.rs` 的模型流重试、
`client.rs` 的 401 恢复选择），工具调用不经过它——上游若新增消费点需重新评估；
②`with_identity_headers` 依赖 `codex-login` 依赖，上游若把该函数挪走需同步；
③身份头的具体值由 `get_codex_user_agent()` 决定，不要在此处硬编码产品名。

#### release 产物 debuginfo 清零（2026-11-15）

`[profile.release]` 的 `debug = "line-tables-only"` 改为 `debug = false`：
Windows Gitea runner（31.52，32GB）链接 release 产物时 line tables 把提交
内存推过上限，链接进程静默死亡（run 197/199/203 三轮复现，无错误输出）。
发布产物不需要行表；panic backtrace 保留函数名。同批 CI 测试编译设
`CARGO_PROFILE_DEV_DEBUG=0` / `TEST_DEBUG=0`（fork-cargo-pr 的 nextest）。
**merge 指引**：上游改 `[profile.release]` 时保留 `debug = false`。

#### 已知数据差异：目录 deepseek 系声明与网关实测（2026-11-17 观察）

vendor/rig 两份目录声明 deepseek-v4 系 `context 1M / output 384k`；女娲
网关实测窗口 190k（平台下发 `NUWAX_MODEL_CONTEXT_WINDOW=190000`，客户端
注入链：平台 agent_config.env → 客户端 `NUWAX_MODEL_CONTEXT_WINDOW` →
引擎）。目录值虚高导致**首次撞墙前压缩不触发**（触发点按 1M×80%=838k
永不到达），撞墙后 observed-ceiling 机制才按实测收紧。平台下发值优先级
高于目录，现网行为正确；models.dev 上游数据问题不修，记录备查。

### 7.x rig-core 0.46 → 0.47 升级（2026-11-23，分支 `test`）

rig 升到 0.47（`rig-core`/`rig-reqwest` =0.47；bridge 与 live-tests 两处 pin 同步）。0.47
的 changelog 有 215 条，绝大多数在 rig-agent / rig-basics / rig-ecs / rig-tui / rig-cli /
rig-memory；**桥只依赖 rig-core + rig-reqwest**（`cargo tree -i rig-core` 只有桥与
live-tests 两个依赖方），迁移集中在 HTTP 客户端层、错误分类与停摆计时器三处。

- **先弄清 0.46 的旧语义，再逐处选类**（本条是升级后自审纠回的）：0.46 的
  `transient_transport()` 对 `Error::Instance` **一律返回 true**——旧桥所有 `Instance`
  在 rig 眼里都是可重试的。0.47 把它拆成 `Transient` / `Permanent`，迁移指南明说
  "只有 `Transient` 会重试，custom `HttpClientExt` 必须谨慎选类"。桥的选类：
  - **发送前就确定的失败 → `Permanent`**：URL/请求构造、请求体改写与序列化、
    `wire_budget` 拒绝、`request_capture` 失败。它们本来就在两个决策点（桥的握手重试
    `classify`、codex 侧 `api_error` 拦截）被判为不可重试，`Permanent` 只是让 rig 的
    判定与事实一致。
  - **回复中途的失败 → `Transient`**：坏帧、usage 计数畸形、缺/重复 terminal。这是 0.46
    的原判定，也是 §4 写明的"可重试失败"契约。初版迁移曾把它们标成 `Permanent`，等于
    悄悄翻转 rig 侧判定。
  - **内层传输错误原样透传**：`sse.rs` 的 `EventStreamError::Transport(error)` 里的
    `error` 已经是 `http_client::Error`（带 rig 的判定或保留的状态码）。初版把它又包了
    一层 `Transient`，会让 401/`Permanent` 变成可重试并丢掉状态码——codex-core 的 401
    恢复正靠读它。
  - **EOF 文案不变**：Anthropic 线 terminal 前 EOF 仍报
    `model stream ended before its SSE terminal`（§4 以此文案记录该症状），只是外层从
    `Instance` 变成 `Transient`；没有改用 `Error::StreamEnded`。
  - **必须传具体错误值，不要 `Box::new(value)`**：后者的 boxed 具体类型是 `Box<T>`，
    `api_error()`/`classify()` 对 `T` 的 downcast 会失败（本轮实测踩过）。
- **`HttpClientExt` 签名**：`send` / `send_multipart` / `send_streaming` 统一为
  `Request<Bytes>` / `Request<MultipartForm>` → `Response<LazyBody>` / `StreamingResponse`，
  去掉 `<T,U>` 泛型；`LazyBody` 不再泛型。`transport.rs` 的实现、`prepare` 与
  `sanitize_response` 同步简化；`sanitize_error` 对 `Transient`/`Permanent` 都剥离
  reqwest 的 URL。
- **错误链回溯**：`wire_budget::api_error` / `request_capture::api_error` 显式下钻
  `Transient`/`Permanent` 的 boxed source（与原有 `ProviderError::Http(Arc)` 下钻一致）；
  否则预算/捕获错误会被当成普通网络错误重试（两个既有测试因此转红，修好后恢复）。
- **握手重试尊重传输层的判定**：`request_retry::classify` 只对 `Transient` downcast
  reqwest 错误判超时/连接；`Permanent` 一律不重试，不再从里面的 reqwest 错误二次判断
  （rig 0.47 起 builder/redirect 错误"立即失败"）。移除已删除的
  `NoHeaders`/`InvalidHeaderValue` 分支。
- **停摆计时器接入配置**：rig 的 `driver::Model` 自带"无**帧**即 `ProviderError::Stalled`"
  的计时器，默认 `STREAM_IDLE_TIMEOUT` = 5 分钟；0.47 起只有真正的帧能重置它（SSE 注释
  keep-alive 不算，0.46 任意字节都算）。桥此前从未把 `stream_idle_timeout`
  （`NUWAX_STREAM_IDLE_TIMEOUT_MS`）传给它，所以配置超过 5 分钟时，静默段会被悄悄截断在
  5 分钟。现在 `build_chat_model` / `build_anthropic_model` 经
  `rig_stream_idle_timeout()` 把它交给 `Model::with_idle_timeout`，规则是
  **`max(配置值, rig 默认 5 分钟)`**：
  - 配置 ≤ 5 分钟：rig 的计时器仍是 5 分钟，到点先触发的是桥自己的计时器，产出与升级前
    完全相同的 `TransportError::Timeout`；
  - 配置 > 5 分钟：rig 的计时器跟随配置值，等待不再被截断。
  - 不能简单取"等于配置值"：`codex-api/src/api_bridge.rs` 把 `Timeout` 映射为
    `CodexErr::RequestTimeout`、把 `Network` 映射为 `CodexErr::Stream`，两者在 codex-core
    的后续处理不同。配置短于 5 分钟时若让 rig 的计时器也等于配置值，两个计时器会几乎
    同时到期，错误类别随毫秒级时序在两种之间摆动；取 `max` 让 5 分钟以内的配置有确定
    结果（只有桥的计时器会到点）。配置恰为或超过 5 分钟时两个计时器等长、近乎同时到期，
    报出的是二者之一——本轮实测 330 秒配置下先到的是桥的计时器（`request timed out`）。
- **rig 侧的运行时行为变化（桥无法关闭，属已知差异）**：
  - 默认 5 分钟配置下，**只发注释 keep-alive 的静默段**（如 OpenRouter 的
    `: OPENROUTER PROCESSING`）现在到点报 `Stalled`（映射为 `Network` → `CodexErr::Stream`，
    走流重试），此前是桥自己的 `Timeout`（→ `CodexErr::RequestTimeout`）。触发时刻相同
    （都是 5 分钟），差别只在错误类别与是否按流重试。
  - rig-http 对每条流有 **64 MiB/帧、行或输入** 上限；**2xx 流式回复一律按流读取**
    （原仅 200）。常规 delta 与工具参数远低于上限；超大单帧的供应商需实网回归。
  - `ProviderError::Stalled` / `Truncated` / 截断前 EOF 的可重试映射由
    `provider_error_tests` 钉住。
- **验证**（2026-11-23，全部在本机完成）：
  - 单测：`codex-rust-rig-bridge` **394/394**。本轮新增的 7 个用例逐一做过变异验证——
    把 bug 改回去，对应用例必须变红，再恢复。core 侧走桥的端到端 suite（`rust-rig`
    feature，需注入 `CARGO_BIN_EXE_codex` / `test_stdio_server` /
    `test_streamable_http_server`，nextest 不会代建辅助二进制）：`rig_*` **54/54**、
    `rig_image_history` 串行 **16/16**、`truncation`/`retry_after`/`direct_api_key` 等 **65/70**
    ——余 5 个是上游「内置 OpenAI provider」的 CLI 用例，走原生 Responses 传输、不经
    rig，**rig 0.46 基线二进制上同样 5 个失败**。
  - 停摆计时器（真实 CLI + 本地假 SSE 服务器，静默流，`stream_idle_timeout_ms=330000`）：
    0.46 基线在 **301 秒**被 rig 截断（`stream disconnected … sent nothing for 300s`）；
    0.47 在 **331 秒**由桥的计时器结束（`request timed out`）。配置 3 秒时,"只发注释
    keep-alive"与"完全静默"两种流都在 3 秒报 `request timed out`。
  - 实网 A/B（3 厂商 × 3 协议共 8 个组合，新旧二进制各跑一遍）：成败与报错**逐字一致**
    ——3 个成功（MiMo/Step 的 Anthropic 线、Step 的 Chat 线），5 个是与 rig 无关的既有
    失败（见下「升级外发现」）。控制执行顺序后，两版的 `cached_input_tokens` 相同
    （step 9728 / step-chat 9664 / mimo 9536，输入约 9.8k），且能互相命中对方焐热的
    前缀缓存。
  - 线格式（假服务器落盘请求体再比对）：Anthropic 线请求体新旧**逐字节相同**；Chat 线
    仅 `prompt_cache_key`（每次运行的会话 UUID）不同。
- **升级外发现（0.46 基线同样存在，本次未改，待定夺）**：
  - **Chat / Responses 线的 `max_tokens` 可能超过模型上限**：`wire_output_cap` 取
    `min(请求值, 窗口/2)`，不看模型自身最大输出；未显式给上限时就发 `窗口/2`。按当前
    全局配置实测：`mimo-chat` 发 498073（MiMo 上限 131072）→ 400；`glm-responses` 同类
    400，且被当作流断连重试 5 次。Anthropic 线有 `DEFAULT_ANTHROPIC_MAX_TOKENS=16384`
    兜底，不受影响。
  - **模型名不一致会误报封号告警**：响应 `model` 与请求 slug 不同即提示"账号因高风险
    网络活动被标记"。**已于 2026-11-23 修复**，见「模型改派告警仅限 OpenAI 第一方」。
  - **`exec` 会请求 `chatgpt.com/backend-api/plugins/featured` 与 `github.com`**
    （`NUWAX_OPENAI_EGRESS` 未设置时照样发出）：**已于 2026-11-23 修复**，根因与
    两道闸见「OpenAI 出站总闸」的补洞一条。

### 7.x 厂商目录补 GLM-5.4（2026-11-24）

智谱 2026-11-23 发布 **GLM-5.4**（Loop Transformer 旗舰，1M 上下文、128K 输出、原生视觉），
但 fork 内置的 models.dev 快照生成于发布当天早些时候，目录里没有它——引擎会退化到
"not in any catalog" 的占位元数据（**272,000 窗口**），自动压缩因此过早触发。

- 在 `codex-rs/models-manager/vendor/catalog.json` 的 `zai` / `zai-coding-plan` /
  `zhipuai` 三个 provider 下补 `glm-5.4`：`limit.context = 1000000`、
  `limit.output = 131072`、`reasoning_options = effort [low, high, max]`、
  `modalities.input = text/image/video/pdf`、`interleaved.field = reasoning_content`。
  规格依据智谱官方说明（1M 上下文、128K 输出、视觉），输出上限另经 API 实测
  （`max_tokens=131073` 被拒，错误提示上限 131072）。
- 该文件是 `cargo xtask catalog sync` 的产物，下次同步若上游已收录 5.4 会自然覆盖；
  若仍缺，按本条重新补齐。
- 回归：`GLM-5.4` 在 chat / anthropic / responses 三条线均 `turn.completed`；无
  fallback 元数据警告；声明档位后 `medium` 在请求发出前被拒并点名可用档位。

### 7.x 恢复会话时 token 用量重复计数 → 一恢复就压缩（2026-11-24 修复）

**现象**：带压缩记录的长会话，每次重启 agent 恢复后，用户第一条消息之前就触发
`Compact conversation`。实测某个 7 次压缩、9.8 MB 的会话：恢复后立刻
`migration compaction … history_tokens=65165 budget=6873 window=190000`。

**根因**（fork 独有，官方无此路径）：resume 时用量 = 「上次报告的用量」+「边界之后
所有条目的估算」。边界由 `resume_usage_coverage` 给出，而它只要看到 rollout 里有
`Compacted`/`SurfaceReplacement`/rollback 就一律返回 `covered = 0`（2026-11-11 为防
「过度申报覆盖」引入的保守策略）。于是整段恢复出来的历史在报告之上**再被估算一遍**：

```
125,691 (报告) + 65,165 (历史重复估算) = 190,856 > 190,000 → 判定窗口已满
```

注释里「Claiming nothing only costs an earlier compaction」这个前提在 fork 里不成立：
多估出来的量会直接触发 migration compaction（`full_context_window_limit_reached`，
或其 `prefix_tokens = active − history` 被推高到 ~14 万使预算只剩 6873）。

**修复**：重建（`reconstruct_rollout`）在重放后缀时，于「usage 报告被重放的那一刻」
记录当前表面条数，作为 `RolloutReconstruction::usage_covered_items` 返回；resume 播种
用量时优先采用它（`resume_usage_coverage_with_reconstructed`）。只有报告位于
**被实际采用的压缩之后**时才给值——报告测的正是「该压缩的 replacement_history +
其后按序重放的条目」。报告在压缩之前、或存在无 window_number 的 legacy 压缩（整卷
重放）时仍返回 `None`，保持原有保守行为。

**验证**：
- 新增 3 例：报告在压缩之后 → 覆盖 = replacement + 已报告后缀（`Some(3)`）；报告在
  压缩之前 → `None` 且表面确已被替换为空；端到端 `record_initial_history` 恢复后
  `get_total_token_usage() == 报告 + 仅未报告的尾巴`。
- 变异验证：播种类忽略重建位置 → 端到端用例变红（8,814 vs 5,006：修复前历史被重复
  估算，修复后只多出未报告的 6 token）。
- 重建/覆盖范围既有用例 55/55。

**排查提示**：`rollout_reconstruction` 现在会在 info 级打印
`resumed a thread from its rollout restored_kib=… compaction_baseline_kib=…
suffix_kib=…`，配合 `codex_core::compact` 的 `migration compaction` 日志即可判断恢复后
是否会立刻压缩。

### 7.x 恢复用量边界要跟着回滚/裁剪走（2026-11-25 复审修复）

上一节（2026-11-24）把恢复用量改成「报告 + 边界之后估算」，边界取自「报告被重放时
的条数」。这个条数只在表面形状不变时才有意义：**回滚**和 **surface replacement**
（窗口降档）都会改写表面，让旧条数指错条目。结果是边界越过实际覆盖范围，报告从没
测过的条目被当成「已计量」跳过估算（静默低估，压缩触发偏晚）。

修复（`rollout_reconstruction.rs`）在边界会失真的位置就地重算，按**条目本身**而不是
按长度：

- 回滚不只是截尾。`drop_last_n_user_turns` 还会按输入接受顺序移除「回答被回滚输入」
  的助手消息/工具调用——它们可能排在切点**之前**——也会删掉内容被清空的 developer
  消息。于是「报告之后才到的条目」能滑进原本已计量的范围。现在用
  `drop_last_n_user_turns_tracking_prefix(n, tracked)`：回滚时新旧表面都在手上，逐项
  对齐，返回「前 `tracked` 项里仍按原顺序留在表面最前面的有多少」，边界取这个数。
  对不上就停在那儿（宁可多估，也不漏估）。
- 裁剪：`apply_active_surface_replacement` 回报「裁剪前条数 / 保留起点 / 是否种了
  摘要 / 记录在后缀里的位置」，边界换算成「保留尾部里已被计量的前缀」。
- **摘要的 `+1` 只在报告晚于裁剪记录时成立**：回放是先重放完整个后缀、最后才裁剪，
  所以「报告被重放时」的表面其实是裁剪前的；只有写在裁剪记录**之后**的报告，在真实
  会话里才见过那条种入的摘要。更早的报告测的是未裁剪的表面，摘要对它是新内容。
- 后缀里若重放了一条会整体重建表面的压缩，边界直接作废（`None`），回落到既有保守
  路径。

**验证**：6 例——简单截尾回滚 → `Some(2)`；切点前也被移除的回滚 → `Some(2)`（修前
`Some(3)`）；无摘要裁剪 → `Some(1)`；报告早于裁剪、种了摘要 → `Some(1)`（修前
`Some(2)`）；报告晚于裁剪 → `Some(2)`；端到端恢复后总用量 = 报告 + 回滚后新输入。
变异验证：把逐项对齐换回长度截断、或无条件给摘要 `+1`，对应用例分别变红。

### 7.x Responses 线的 custom 工具历史（2026-11-25 复审修复）

`NUWAX_FREEFORM_TOOLS` 默认关闭时，`downgrade_custom_tools` 只改写**声明**（把
`apply_patch` 从 `type: "custom"` 变成 function 包装），历史里的
`custom_tool_call` / `custom_tool_call_output` 原样发出。只实现 function 半边的网关
（MiMo token-plan：`custom tools require MiMo freeform Responses lite mode`）会连
历史一起拒。

触发面比"同进程内切厂商"更宽：`freeform_tools_enabled()` 是进程级 env，而 **Chat /
Anthropic 线保留 custom 声明**并把返回的调用还原成 `CustomToolCall` 落库——所以任何
「先在 chat 线上跑过、再切到 responses 网关」的同一线程都会命中。

现在 `prepare_responses_input` 一次性决定整条线的工具模型，顺序固定：
① 历史成对改写（保留 `call_id`，自由文本装进 `{"input": …}` 包装，与
`custom_input_schema` 一致）→ ② 尾部 tool-result 修补（它只认
`function_call_output`，所以改写必须在它之前，否则改写出来的结果拿不到那条补位用户
轮）→ ③ 声明改写。

**验证**：新增 2 例（历史成对改写 + 尾部补位照旧生效；纯 function 历史字节不变）。
变异验证：关掉历史改写、或把②①顺序对调，第一条用例都变红（后者报 3≠4）。

### 7.x 插件出站闸按跳检查（2026-11-25 复审修复）

`NUWAX_OPENAI_EGRESS` 关闭时的闸门原本只判初始 URL（`RequestBuilder::refused`），
而重定向由传输层自己跟：运营商配一个内网镜像，镜像 302 到 OpenAI 域名，这一跳只会
过通用网络策略。闸门的承诺是「抓包里不出现这些域名」，那个空档正好把它破掉。

现在 `RequestBuilder` 可以挂一个 `DestinationGuard`（每跳判一次，命中即
`Build(reason)`，在解析路由/域名之前返回），插件池在闸门关闭时把同一个
`is_openai_operated_url` 判定挂上去。

**guard 决定「谁来检查每一跳」，不决定「跟不跟重定向」**：

- 默认出站策略 `ReqwestDefault` 下传输层自己跟重定向、闸门看不到第二跳，所以挂了
  guard 的请求在**会跟重定向的客户端**上改编到手工重定向路径
  （`follows_redirects_manually = 原判定 || (guard.is_some() && 客户端允许重定向)`）。
  路由缓存键随之从 `route` 变成 `(route, 是否手工重定向)`，两种客户端不互相复用。
- 用 `without_redirects()` 构建的池本就把 `302` 原样交给调用方、不会开第二跳，没有
  可检查的东西：保持原样（复审第二轮指出，初版会在这里报 `Build` 错误并吞掉响应）。
- guard 挂到固定客户端（非路由池）上时传输层无从回调，**明确报错**而不是静默不生效。
- Windows 代理认证重试路径（`retry_windows_proxy`）透传请求级的重定向判定，不靠
  「带 rustls 缓存的池一定是手工路径」这个隐含前提。

**验证**：http-client 3 例（对照组证明不带 guard 时会真的连第二跳、带 guard 时第二跳
连接数为 0；`without_redirects` 池挂 guard 仍原样返回 `302`；固定客户端挂 guard
报错）；插件侧 1 例（本机镜像 302 到 `chatgpt.com`，闸门关闭 →
`Build(OPENAI_EGRESS_CLOSED)`，镜像侧只收到第一跳）。变异验证：去掉「guard 强制手工
重定向」、去掉每跳检查、让 guard 无视客户端的重定向设置、或让插件池不再挂 guard，
各自变红。

**Windows 实测记录（2026-11-25）**：macOS 上 `#[cfg(windows)]` 分支既不编译也不运行，
所以专门在一台 Windows 11（rustc 1.99.1-x86_64-pc-windows-msvc、`rust-lld`）上编译并
跑了 http-client 测试：HEAD `168 passed / 0 failed`，本次改动后
`171 passed / 0 failed`（多出的 3 项即新增的 guard 用例）。两点复现条件：

- 用的是 `cargo test -p codex-http-client --lib`，不是 nextest——nextest 要先对整个
  workspace 做 metadata，需要全部 8 个 git 依赖；那台机器 git 走 schannel，到 github.com
  的 TLS 握手失败，拉不下来。http-client 自己的依赖闭包里没有 git 来源的 crate，所以
  把根 `Cargo.toml` 的 `members` 临时裁成 `http-client` + `utils/rustls-provider`
  （去掉 `[patch]` 表）即可，其余文件原样。
- 构建要挂在保持打开的 ssh 会话里：用 `nohup` 脱离 MSYS 伪终端后，会话一断子进程就
  起不来（`rustc -vV` 报 `0xC0000142 STATUS_DLL_INIT_FAILED`）。

### 7.x 恢复诊断改为流式计数（2026-11-25 复审修复）

`resumed a thread from its rollout` 那三个字节数原本用 `serde_json::to_vec(...).len()`
算，等于为一个长度再分配一整份序列化缓冲，而且是在 `tracing::info!` **之前**作为局部
变量求值——关掉 INFO 也照跑。带内联截图的长会话在恢复瞬间可能几十 MB。

现在整段计算包在 `tracing::enabled!(… INFO)` 里，并且用只计字节、不留缓冲的 writer
（`json_size`）。新增 1 例验证它与 `to_vec().len()` 逐字节一致（诊断单位不能悄悄变）。

### 7.x Doctor 脱敏的词边界与无冒号标签（2026-11-25 复审修复）

`3ca8abbaa2` 想让 `xiaomi-token-plan-cn` 这类 plan id 不被当成凭据，但
`contains_secret_key` 的「词字符」只认 `[A-Za-z0-9_]`，连字符仍算词边界，于是 MiMo
token-plan 的上下文窗口整行被遮成 `effective context window: <redacted>`。

现在：连字符在**散文里的标识符**中算词字符（`xiaomi-token-plan-cn` 是一个名字），但在
**路径成分**里不算（`/tmp/doctor-secret-sqlite/...` 这类行只说明位置，而路径段正是
粘贴凭据最爱藏的地方，仍然整行遮盖）。

**保留标签的边界（复审第二轮修正）**：初版为了救活 `3ca8abbaa2` 里那条「无冒号也
保留标签」的断言，把 key 名之前的文字当标签保留——可无冒号的行是自由文本（TOML
解析错误会原样回显出错的源码行），那段文字里恰好会带着凭据。现在：

- `name: value` 形态的行保留 `name`，但 `name` 也按 token 过一遍凭据识别
  （`sk-…`、`ghp_…`、AWS key、`password=…` 这类），命中即遮。
- 没有 `": "` 的行整行 `<redacted>`。那条断言的期望改为 `<redacted>`：原期望本身
  不安全，doctor 的生产代码里也没有任何一条无冒号详情依赖标签。

**注意**：`redact_detail_distinguishes_database_paths_from_field_labels`
（上游 `3b7a8520ef`）与 `redact_detail_does_not_treat_plan_provider_ids_as_secrets`
（`3ca8abbaa2`）在 HEAD 上都是红的；上面的「路径 vs 散文」区分是让两条同时成立的
最小规则，另有 1 条断言把路径例外钉住。doctor 全集另有 10 条既有失败（品牌文案
快照、终端/环境相关），与脱敏无关，基线对照过。

### 7.x 工具调用开始信号（NW-566，2026-12-14 方案 / 2026-12-17 实现，未发版）

模型写工具参数期间界面没有任何反馈（慢模型写大调用要十几秒）。根因不在桥：桥按 09-27
合同把调用缓冲到终帧；core 也只在工具**开始执行**时才发条目。修法是加一个**不带参数的
开始信号**：桥在 rig `Start{ToolCall, name}` 时立即发 `ResponseEvent::ToolCallStarted{start_id=分段
id, name}`（直接返回，不进 `suffix` 缓冲），core 用每 turn 一份的 `ToolCallStarts`
（`core/src/session/tool_call_starts.rs`）登记、在 `OutputItemAdded` 时按"条目 id==start_id"
关联（对不上则以 `call_id` 为 start_id 合成一个）、在条目 `ItemStarted` 时交接，并在
`try_run_sampling_request` 的薄包装里于采样函数退出时收尾：未确认→`unconfirmed`，已确认未交接→
正常返回 `not_executed` / 出错 `interrupted`；回合结束处再兜底一次 `interrupted`。每个开始态恰好
一个结局；事件 `EventMsg::ToolCallStart` 为**瞬态**（rollout policy 与 rollout-trace 都归入不落盘
类，恢复不重放）。app-server 发两条通知 `turn/toolCall/started` / `turn/toolCall/resolved`
（schema/TS/Python 已重生成）；exec 两处、TUI 两处只忽略；`turn_timing`/otel 归为非 TTFT 事件。
桥的延迟发布合同、ACP 协议、发往网关的字节都没变；改动的是"终帧前什么都没有"的断言，现为
"终帧前只有开始信号"。适配器（`fork-codex-acp-ts`，见其 `docs/air-extensions.md`）只对声明 AIR
的客户端早建卡 `tool_call{toolCallId:startId,title:tool,status:in_progress}`，之后以 `call_id`
为键的条目事件在投递层改键到 `startId` 并把 item 的 start 降级为 update（只发变化字段），审批请求
同样换键；`linked` 只记别名，`unconfirmed/interrupted`→failed，`not_executed`→completed，卡片已终态
则忽略后续结局，turn 结束清空。已知限制：重放历史时同一调用的卡片 id 是持久化条目 id；rig 线上
ACP `toolCallId` 是桥的分段 id。方案与决策见 `my-docs/tool-call-start-state-plan-2026-12-14.md`。

### 7.x 2026-12-17 批次的实网验证（小米 MiMo，2026-12-18）

用源码构建的本批次引擎（0.0.0）对 `mimo-v2.6-flash` 实网验证（密钥只经环境变量，不落仓库）：

- 三线冒烟：`chat` / `anthropic` / `responses` 各一次 `exec`，均回答 OK、turn 完成。
- 工具参数截断恢复（Chat，`NUWAX_MAX_OUTPUT_TOKENS=1500`，要求一次 `echo` 1761 字）：抓包 3 次请求——
  ① `finish_reason=length`，`exec_command` 参数 1558 字符被截断；② 引擎把合成 invalid 错误反馈后模型改发
  122 字符的小调用并真实执行；③ 正文 1154 字 `stop`，turn 成功，无任何英文错误上屏。
- 纯文本续写（Chat，上限 500，`features.output_continuation=true`，1200 字短文）：两次续写（413/472/643
  字符三段）后第三次仍截断 → 按预算（2 次/turn）以结构化 `output_limit` 结束；同一提示词关闭特性时一次
  截断即结构化结束。
- 经 ACP 适配器（源码运行，AIR 客户端）：Chat 与 Anthropic 两线都在命令条目出现前 ~0.3–0.7s 收到早建卡
  `tool_call{toolCallId:rigseg_…,title:exec_command,status:in_progress}`，随后同卡 `tool_call_update`
  改标题为 `echo hello` 并 completed；app-server 原始顺序为 `turn/toolCall/started` → `resolved{linked}` →
  `item/started commandExecution`。输出超限失败时 prompt 结果为 `_meta.codex.sessionFailure={kind:"output_limit",
  category:"limit",actions:["retry"]}`，没有英文 agent 正文。
- 未验证：MiMo 的 reasoning 很长，200/1200 上限下模型把预算全花在思考上、无正文无工具（此时为不可恢复的
  `output_limit` 失败，符合设计）；`mimo-v2.6-pro` 未测；Windows/Linux 制品待发布后按惯例复跑。

### 7.x 输出上限截断的工具调用恢复（2026-12-17，本地实现，未发版）

当 rig 线（Chat / Anthropic）以 `FinishReason::Length` 结束、且桥缓冲中有被输出上限
截断的未确认工具调用时（provider 没给 native item，参数落在 `invalid_arguments`），
不再直接把整个响应作为 `CapExhausted` 终止 turn。桥不发布任何原半截调用，只发出内部
类型化的 `ResponseEvent::OutputCapRecovery(OutputCapRecovery::TruncatedToolCalls{...})`
加 `Completed(end_turn=false)`；core 的 `handle_output_cap_recovery` 据此构造一条
合成的 `invalid` 工具调用（参数含 `_nuwax_truncated_tool_call: true`、被截断的工具名/
字节数与错误说明）和匹配的 `FunctionCallOutput` **直接写入模型历史**，不经过工具路由、
不执行原始工具（原始参数不回放），并设置 `needs_follow_up`，让模型在同一 turn 拆成
多个较小工具调用重试。自动恢复最多 **2 次**（`OutputRecovery.recoveries`，按 turn 计数），
再截断则回到 `CapExhausted` 终止错误，并从 typed 事件带回最后一次采样的 `response_id`
和 `reported_usage` 记账。

边界（当前实现即未完成面）：

- 纯文本被 `Length` 截断、或 `Length` 但缓冲里只有完整参数调用而非半截调用，仍走
  原 `CapExhausted` 终止错误（不执行未确认调用）。纯文本的自动续写见下一节，默认关闭。
- 原生 Responses 线已同样接入（2026-12-17 第三轮）：`response.incomplete(max_output_tokens)`
  的 `response.output` **最后一项**若是参数被截断的 `function_call`/`custom_tool_call`
  （status 非 completed），解码器发 typed `TruncatedToolCalls` 事件 + `Completed{end_turn:false}`；
  若是带正文的 `message`，发 typed `TextContinuation` 事件 + 正文 Done +
  `Completed{end_turn:false}`（typed 事件先于 Done，core 关闭续写时与旧行为一致）；
  `output` 为空、只有 reasoning、或最后一项已完成（截在两项之间）时仍是 `CapExhausted`。
  实现为 `process_responses_event_all`（一帧可产多事件；SSE 与 WebSocket 两个泵都改用它），
  原单事件 `process_responses_event` 保留给其余路径与测试。原生线之前已流出该条目的
  `Added` 与参数 delta，但不执行、不入历史。**2026-12-18**：`response.output_item.done`
  若 item 仍 `status:"incomplete"`，解码为 `OutputItemIncomplete`，core 不把它当已确认条目
  （不记录、不调度工具）；早卡在采样结束时按 `Unconfirmed` 收尾。压缩用的
  `drain_to_completed` / 远端压缩收集器对 typed recovery 一律返回 `CapExhausted` 且不写
  checkpoint（压缩没有续写语义）。
- 同一 turn 的跨多次 sampling 计数保存在 turn 内；恢复错误不向用户界面显示原始英文。
- **跨压缩保留重试约束（2026-12-21）**：合成的 invalid 调用 + 配对工具错误是“本调用未执行、
  请拆小重试”的唯一载体，mid-turn 压缩会用摘要替换整段历史（实测 375/496 两处 compact
  后该反馈消失，模型再次尝试整份重写并在预算耗尽后失败）。`OutputRecovery` 新增
  turn 级 `tool_retry_constraint_active`，首次 `TruncatedToolCalls` 恢复后置位，由
  `run_sampling_request` 对同一 turn 的每个后续请求追加一条 transient `developer`
  指令（`OUTPUT_TOOL_RETRY_INSTRUCTION`：禁止整份重写或删除后重建，改为少量增量编辑并
  逐次验证）。该指令**不写历史、不跨用户轮、不占恢复预算**，在压缩后和后续成功编辑后
  仍会重新注入；Chat/Responses 两条线的截断错误文案也补上了同一句可执行指引。
- 合成 invalid 调用不产生用户可见工具卡片/不执行；服务端适配器不需要为该恢复路径
  新增协议变更（成功恢复后仍是普通工具调用事件）。

### 7.x 输出上限最终失败是结构化错误 `outputLimitExceeded`（2026-12-17，本地实现，未发版）

恢复耗尽（或纯文本截断）后，`CodexErrorDetails::CapExhausted` 不再映射成 `Other`：
`protocol::CodexErrorInfo` 新增 fork 变体 `OutputLimitExceeded`（核心线 snake_case
`output_limit_exceeded`），app-server V2 的 `CodexErrorInfo` 同步新增
`outputLimitExceeded`（camelCase），schema/TS/precomputed 导出已重新生成。旧客户端对该
变体的处理沿用既有 `Other` 兜底解码，不会崩。

下游合同（适配器 `fork-codex-acp-ts` 与客户端 `nuwax-client` 同步改，均在各自仓库）：

- 适配器 `CodexEventHandler`：`outputLimitExceeded` → 失败种类 `output_limit`
  （category `limit`，actions `["retry"]`，severity `error`）。legacy 客户端**不再收到英文
  provider 原文的 `agent_message_chunk`**，只在 prompt 结果 `_meta.codex.sessionFailure`
  带 `{kind, category, actions}`（不带英文 message）；typed/AIR 客户端走现有 session failure
  update。Guardian reviewer 对该错误不重试。
- 客户端 `acpSessionFailure.shouldFailTurn`：`output_limit` 判为**失败轮**（不要求换会话）；
  `AcpEngine` 失败时用 `outputLimitFailureMessage(SYS_USER_LANG)` 给中文/英文业务文案，
  不再透出 `Output token limit reached; increase max_tokens before retrying`。

### 7.x 后台进程工具卡不随 turn 失败被伪造为 failed（2026-12-17，适配器侧）

引擎在 turn 终止后会 `reset()` 内存 thread history（`app-server/src/thread_state.rs`），
后台 unified_exec 进程晚到的 `ExecCommandEnd` 在内存变更集中因 turn id 已未知被丢弃并记
WARN——但它仍持久化到 rollout，实时 `item/completed` 通知也照常发出。真正可见的 bug 在
适配器：`turn/completed` 非成功时 `finishOutstanding` 把**所有**开放工具（含带终端的后台
进程）标 failed，两分钟后进程真实退出又收到 completed，出现 failed→completed 反转。
修复：`CodexSessionToolCalls.finishOutstandingExceptBackground` 只对前台调用伪造失败；带
终端的后台进程保持 `in_progress` 并继续被跟踪（`clearExceptBackground`），直到引擎报告
真实完成；引擎进程退出时仍用 `finishOutstanding` 全部失败（此时无人再报告完成）。**只对
`failed` 的 turn 生效**（输出上限、流错误：引擎会继续报告后台进程的真实结局）；用户
`interrupted` 与 `completed` 的 turn 保持旧行为——全部关闭/清空，因为中断时客户端在拆掉
这一轮、没有别的东西能结束卡片，而正常结束的 turn 不该被后续进程重启补判。

### 7.x 纯文本截断自动续写（`features.output_continuation` / `NUWAX_OUTPUT_CONTINUATION`，2026-12-17，默认关）

> 2026-12-18：新增环境变量 `NUWAX_OUTPUT_CONTINUATION=true|false`（`utils/cli/src/config_override.rs`，
> 与 `NUWAX_UPDATE_PLAN` 同一套 seed：显式 `-c` 优先、非法值启动报错点名变量、无 `CODEX_*` 别名）。
> 决策：**保持默认关**，与 nuwaxcode 对齐（其正文截断在 `session/prompt.ts` 的循环里直接退出、
> 不续写也不报错；它少撞上限是因为默认输出上限 32,000 而非 8096）。需要时由平台按部署/智能体下发。

桥在 `FinishReason::Length` **且有已流式正文、无任何缓冲工具调用**时不再抛
`CapExhausted`：先发内部类型化的 `OutputCapRecovery::TextContinuation{response_id,
reported_usage}`，再正常收尾正文 Done，最后 `Completed{end_turn:false}`。core 的
`handle_output_cap_recovery` 处理该事件（不是 ResponseItem，模型/工具文本无法伪造该形状）：
不记录、不显示；开启 `features.output_continuation` 且预算未耗尽时置
`continuation_pending` 并 `needs_follow_up`，下一次 `run_sampling_request` 构造 prompt 时
把 `OUTPUT_CONTINUATION_INSTRUCTION` 作为**临时** developer 项追加到该次请求（不进历史，
Chat 线按既有规则并入领先 system）；关闭或预算耗尽时返回 `CapExhausted`
（带桥给的 response_id/usage），并由 `Session::account_cap_exhausted_sampling` 做与流错误
完全相同的用量记账 + CapPartial 诊断——所以 **typed 事件先于正文 Done**：不续写时正文不会
被收尾成 AgentMessage、不入历史，与旧行为逐字节一致。续写与工具截断恢复共享
`OutputRecovery.recoveries`（每 turn 2 次）。传输重试期间同一逻辑续写采样的每次尝试都会
重新带上该临时指令（只在进入该逻辑采样时消费一次 `continuation_pending`）。已知限制：
续写的文本是新的一段助手消息卡片（不新增用户气泡），不是同一卡片继续增长；
`response_id` 为空时用量记录沿用 `response_key`。配置见 NUWAX-HARNESS.md §4。

### 7.x 2026-12-18 Codex 复核后的修正

- **恢复信号不再伪装成模型条目**：新增 `ResponseEvent::OutputCapRecovery(OutputCapRecovery)`
  与 `OutputItemIncomplete(ResponseItem)`；解码器不再合成带 marker 的 developer message
  或 `invalid` FunctionCall。core 只在 typed 事件上构造合成工具调用；模型或工具输出即使
  复制 `_nuwax_truncated_tool_call` / `_nuwax_output_continuation` 也走普通条目路径，不消耗
  恢复预算、不置续写状态。
- **压缩不消费截断输出**：`drain_to_completed`（本地/迁移压缩）与远端压缩 v2 收集器遇到
  typed recovery 返回 `CapExhausted`（按携带的 response_id/usage 记账），不把半截摘要写入
  历史或 checkpoint。
- **早卡终态**：typed 截断恢复不再调用 `confirm`，native 的未完成 `output_item.done` 也不
  确认早卡，故预算耗尽/恢复后早卡以 `unconfirmed`（failed，未执行）收尾而不是
  `not_executed`（completed）。
- **适配器后台别名**：失败轮保留后台 `openToolCalls` 时 `ToolCallStarts.release` 也保留
  对应 `callId→startId` 别名；真实 `item/completed` 落回早卡后 `releaseCall` 释放别名，
  session 关闭时按会话释放（prompt handler 的 `dispose()` 不再清连接共享表）。
- **客户端 v3.5.0 回补**：`release/v3.5.0` 上 `de6a903d` 的合并覆盖了 `a73b48d6` 的
  `output_limit` 判定，2026-12-18 在最终发布树 `9dece29e` 重新补回 `shouldFailTurn` 与
  `outputLimitFailureMessage`（`SYS_USER_LANG` 中/英文案），并由 `acpSessionFailure.test`
  覆盖真实 legacy prompt result 形状。

第二次复核（2026-12-18 晚）：

- **别名生命周期按会话/调用管理**：`CodexEventHandler.dispose()` 不再清空连接共享的
  `ToolCallStarts`；`AcpClientDelivery.closeSession(sessionId)` 用 `releaseSession` 按
  session 强制释放。`turn/completed` 把仍存活后台项的 callId 在 `ToolCallStarts` 标为
  `longLived`（`markBackground`），因此后续正常完成的 turn 结束也不会清其别名；
  `openToolCalls` 在 failed/completed 轮结束都用 `clearExceptBackground` 保留运行中的
  后台命令及别名（第四次复核补齐成功轮），interrupted 或重启收尾失败后才移除；真实
  `item/completed` 发送后 `releaseCall` 删除该调用别名。被 interrupt/`finishOutstanding`
  判 failed 的调用同步 `releaseCall`。避免 prompt 返回、下一轮成功结束或另一会话事件
  误清早卡；provider restart 对已无前台 turn 的会话失败全部留存后台调用，仍有前台 turn
  时只失败该 turn 的项，避免误判更早结束轮的后台项。
- **显式未完成的工具 Done**：`response.output_item.done` 的 function/custom/local_shell/
  client `tool_search_call` 若 `status:"in_progress"`（或任何 item `status:"incomplete"`）都转为
  `OutputItemIncomplete`，不确认、不路由；缺省 status 与 completed 保持旧兼容行为。
- **截断用量的 PostModelRequest 报告**：typed cap recovery 失败分支把
  `account_cap_exhausted_sampling` 返回的 `TokenUsage` 赋给 `request_token_usage`，与普通
  stream-cap 分支一致，钩子不再收到 null；账本既已记账则成功/失败口径不变。
- **停流用例夹具对齐**：`chat_stalled_stream_after_length_chunk_costs_the_idle_budget`
  的 provider 设 `stream_max_retries=0`、`request_max_retries=0`，与只接受一次连接的
  raw gateway 一致；单跑通过（约 11s）。并行高负载下仍可能压到 25s 墙钟测试上限。

第三次复核（2026-12-20，未发版）：

- **截断恢复后不再续接旧 Responses 上下文**：`map_response_events` 在响应中出现
  `OutputCapRecovery` 或 `OutputItemIncomplete` 时把该响应的 `LastResponse`
  标为 `continuation_allowed=false`；下一次 `prepare_websocket_request` 返回
  `NonIncrementalReason::UnconfirmedOutput`，走完整历史且不带 `previous_response_id`。
  这样服务端不会再保留被截断的原半截调用与本地合成 `invalid` 调用/结果并存；之后收到正常
  completed 响应时该标记自然恢复。WebSocket 回归接收真实截断
  `response.incomplete(max_output_tokens)` 并断言恢复请求无 `previous_response_id`、含完整
  原始输入与合成调用/结果。
- **引擎重启收尾失败轮遗留后台早卡**：provider restart 完成旧订阅排空后，无论会话是否还有
  前台 turn 都调用 `finishOutstandingToolCalls`；因此失败轮已结束、仅保留后台
  `openToolCalls` 的卡也会按原早卡 ID（`toolCallId=startId`）发 `failed`，并在终态发送后
  `releaseCall` 释放别名。ACP v1 AIR 失败轮后台早卡的 `providers/set` 回归覆盖了原早卡 ID
  下发终态、不泄漏 `callId` 及别名已清除。
- **Done 过滤补上客户端工具搜索**：`response.output_item.done` 的 in_progress 守卫新增
  `tool_search_call`（core 会调度 `execution:"client"` 的此类调用），缺省/completed 兼容不变。

第四次复核（2026-12-20 下午，未发版）：

- **后台调用跨成功轮保留并随重启收尾**：`CodexEventHandler` 在 completed/failed 轮结束
  都保留 `openToolCalls` 中的后台命令（仅 interrupted 全清）；因此后台命令跨过一次或多次
  成功轮后，`providers/set` 仍能失败它并发终态。第五次曾按非空 `processId` 判定后台，
  第六次更正为以引擎 `thread/backgroundTerminals/list` 确认的 `itemId + processId` 存活项
  为准；`hasTerminal` 只决定终态是否带 `terminal_exit`。重启无条件收尾全部留存项而不按
  当前 turnId 排除旧轮；已完成条目在 `item/completed` 时删除。新增成功轮后重启、失败轮后
  成功轮再重启的 v1 AIR 回调和 v2 completed-turn 回归。
- **尚未交接条目的早卡重启收尾去重**：`ToolCallStarts.finishOutstanding` 对没有对应
  `openToolCalls` 条目的未终态早卡直接按 `startId` 发 `failed` 并移除映射；已被真实条目
  接管的卡（`callId` 或 `startId` 在 `openToolCalls` 中）跳过，由条目清理经别名下发
  一次。新增“仅 started / linked 未 item/started / 已被接管三者并存”的重启回归，断言
  三个原早卡 ID 各收到一次失败且无 `call-*` 泄漏。
- **WebSocket 预热夹具按 `generate:false` 分流**：测试服务器新增
  `start_websocket_server_with_prewarm`，对 `generate:false` 请求返回单独的预热响应脚本
  而不消耗实际对话脚本；恢复回归按 `generate != false` 过滤实际请求，再断言截断请求与
  恢复请求的完整历史和 `previous_response_id`。默认特性与 `--features rust-rig` 重新编译
  后均通过，原有正常增量 WS 用例在同次默认特性下通过；全仓
  `cargo check --workspace --tests` 4m11s 通过。适配器全量单测 2784/2784，
  `tsc --noEmit` 通过。

第五次复核（2026-12-20 晚，未发版）：

- **后台进程与“拥有终端字段”分离**：`CodexSessionToolCalls` 条目增加独立 `background`，
  第五次按 `commandExecution` 且 `processId` 非空视为可跨轮后台（第六次已改为引擎存活
  列表确认，见下）；`hasTerminal` 仅用于终态
  `_meta.terminal_exit`。普通 foreground shell（`processId:null`）在 completed/failed 轮
  按前台失败/清理；`finishOutstandingExceptBackground` 也给带终端的 foreground 失败更新
  补 `terminal_exit`。旧 D2 `exec-1`（`processId:null`）在 turn-a 结束即清除，后续新轮
  重启不再误报；真实带 `processId` 的后台跨轮保留。
- **引擎退出收尾全部留存后台**：provider restart 调无 `turnId` 过滤的
  `finishOutstanding`，所以即使新前台轮正在运行，旧轮仍由旧引擎持有的后台进程也会被
  `failed` 并按早卡别名发原 `startId`，同时 `releaseCall` 释放 callId 别名；已完成条目
  已在 `item/completed` 删除，不会重报。新增 v1 AIR 回归：旧轮 `seg-old/call-old`
  后台（`processId:"42"`）+ 新轮 `work-new` 前台同时重启，断言两者都失败、无 `call-old`
  泄漏且别名清除。
- **普通/prompt 失败轮不再冒充引擎退出**：新增 `finishFailedTurnToolCalls`，只对
  `finishOutstandingExceptBackground` 和未接管早卡发 “Tool call failed: the turn ended
  before it finished.”，保留运行中后台进程等真实 `item/completed`。非 prompt v2 的
  `trackCodexTurnCompletion` 与 prompt-owned 的 `sendIdle` 都改用该分支；引擎退出的
  `finishOutstandingToolCalls` 只留给 provider restart。新增 unowned 和 prompt-owned 两条
  `outputLimitExceeded` 回归：旧后台 `bg-old` 跨成功轮后经失败轮从未被判 `failed`、
  不出现 process-exited 文案，并在真实完成时落到 `completed`；本轮前台 `fg-fail` 被
  `failed`。新增终端前台命令分类单测。
- 验证：适配器全量单测 2789/2789、`tsc --noEmit` 通过；定向
  `CodexSessionToolCalls` / provider-restart / session-compaction / tool-call-starts /
  prompt-v2 97/97 通过。本轮未改引擎或客户端，npm 仍为 `0.18.93` / `1.2.79`。

第六次复核（2026-12-20 深夜，未发版）：

- **后台状态改为引擎确认的存活 PID**：实测 unified exec 对所有命令启动时都给非空
  `processId`（只读 `echo` 也有），不能静态据此判后台。`CodexSessionToolCalls` 改存候选
  `processId`，在 `turn/completed` 前由 `CodexBackgroundTerminalTasks` 查询/等待引擎
  `thread/backgroundTerminals/list`，只把 `itemId` 与 `processId` 同时匹配的条目
  `applyConfirmedLiveProcesses` 标为后台；AIR asyncTasks 启用时复用同一次列表查询，
  非 AIR 会话也抓取存活列表供判断（第七次更正：仅当有未确认命令候选或 AIR 任务时才查询，
  并加 1 秒有界等待）。真实引擎返回空列表把 `echo` 判为前台：失败轮会收到
  failed，成功轮即清除，之后 provider 切换不再误报；无 appServer 查询能力的纯单测夹具
  保留按候选 processId 回退。列表在 appServer 替换/清理时失效；第七次更正：查询失败或
  空列表不清除已确认后台状态，旧 appServer 代次的成功/失败结果都不得修改新快照。
- **自动 crashed 路径收尾普通工具卡**：`AppServerRecovery` 的 `crashed` 回调对所有**没有
  活动 prompt** 的会话调用 `finishOutstandingToolCalls`，与 `providers/set` 共用 open item
  + 早卡 + 别名释放；活动 prompt 保留其自身的 crash cleanup/取消顺序，避免重复发布
  failed 更新干扰 `session/cancel`。新增空闲 ACP v1 AIR 会话崩溃回归：早卡 `seg-bg` 在
  未发生 `providers/set` 的自动崩溃后收到原 `startId` 的 `failed`（进程退出文案）。
- 新增回放回归：`processId` 非空但 `item/completed` 缺失的短命令，失败轮
  `echo-fg` 收到 failed；成功轮 `echo-old` 被清除且随后 provider 重启不再误报。原后台
  回归均显式 mock `thread/backgroundTerminals/list` 返回存活项，新增动态确认单测
  （itemId/processId 双匹配、列表清空、无查询能力回退）。
- 验证：适配器全量单测 2793/2793、`tsc --noEmit` 通过。本轮未改引擎或客户端，npm 仍为
  `0.18.93` / `1.2.79`。

第七次复核（2026-12-20 深夜，未发版）：

- **无候选轮不再等待后台列表，查询有界**：`CodexSessionToolCalls.needsLiveConfirmation()`
  只在存在 `background=false` 且带候选 `processId` 的命令时为真；`CodexEventHandler` 将其
  传给 `asyncTasks.handleNotification`。`turn/completed` 若既无未确认候选也无 AIR
  asyncTasks 正在跟踪的任务，直接返回不查列表，纯文本 ACP v1 `session/prompt` 与 v2
  `idle` 立即完成。需要查询时 `queryLiveTerminals` 对完整分页读取加
  `BACKGROUND_TERMINAL_QUERY_TIMEOUT_MS = 1000` 上限，超时只记录错误并让轮次按未确认
  /已确认旧状态收尾，不会永久挂住。
- **已确认后台状态单调保留，不再因空/报错列表误判失败**：`applyConfirmedLiveProcesses`
  只做“确认为后台”的晋升，`background=true` 的条目不会因后续空列表、PID 不匹配或查询
  失败被降级；`reconcile`/`captureLiveTerminals` 的 catch 不再写入空缓存。成功空列表只
  表示当前不在存活列表，后台卡保持 `in_progress` 和早卡别名直到真实 `item/completed`
  或引擎退出/会话关闭。迟到完成按早卡 `startId` 发一次 `completed` 并释放别名，不再先
  发 `failed` 再向原始 `callId` 发 `completed`。新增列表 error/empty 双场景回归。
- **旧代次查询失败不再清空新引擎快照**：`queryLiveTerminals` 在发起时捕获
  `appServer` 实例和 `generation`，`readPages` 内每页及最终成功/异常都用
  `isCurrentQuery(appServer, generation)` 校验；旧代次的成功返回 `null`、旧代次报错也
  直接归为过期（不抛错、不写缓存）。新增延迟旧列表 reject 后新引擎 `command-new` 快照
  保持不变的回归。
- 验证：适配器全量单测 2802/2802、`tsc --noEmit` 通过；新增
  `background-terminal-liveness.test.ts` 5 条（v1/v2 纯文本不查询、1s 有界候选等待、
  error/empty 后台卡迟到完成），async-tasks 增补 4 条跳过/失败保留/旧代次回归。引擎、
  客户端本轮未动；npm 仍 `0.18.93` / `1.2.79`。

第八次复核（2026-12-21 上午，未发版）：

- **首次后台确认不确定也保留卡片与早卡别名**：`CodexSessionToolCalls` 为带候选
  `processId` 的未确认命令增加 `uncertain` 状态。`applyConfirmedLiveProcesses` 未命中
  存活列表（报错、超时、空列表或 PID 不匹配）时只标记不确定，不再把它当作已证实的前台
  失败；`finishOutstandingExceptBackground`、`clearExceptBackground` 与
  `backgroundIds()` 都保留这些条目及其 `ToolCallStarts` 别名。真实 `item/completed`
  按早卡 `startId` 完成一次并释放别名；只有引擎退出/会话关闭才失败清理。失败轮、成功轮
  与 prompt 收尾均已覆盖；原先“echo-fg 轮末直接 failed / echo-old 完成后重启不 failed”
  两条回归按新契约更新为“保留到真实完成或引擎退出”。
- **超时后的分页共享截止与取消**：`CodexBackgroundTerminalTasks.queryLiveTerminals`
  在 1 秒截止时通过 `AbortController` 把超时传入 `backgroundTerminalPages`；分页循环在
  每页前后检查 `signal.aborted` 与 `deadline`，迟到的第一页即使带 `nextCursor` 也不再
  请求第二页。`CodexAppServerClient.threadBackgroundTerminalsList` 支持
  `vscode-jsonrpc` `CancellationToken`，`backgroundTerminalPages` 在信号中止时取消正在
  等待的 RPC（底层 `MessageConnection.sendRequest` 据此发送 `$/cancelRequest`），并把
  取消错误归一为超时错误；不支持取消的测试 mock 仍会被分页循环的截止检查截断。
- 验证：适配器全量单测 2807/2807、`tsc --noEmit` 通过；定向 69/69 通过（新增首轮
  error/timeout/empty 三元回归、失败 prompt 1 秒内 idle 并有界收尾、超时后取消令牌置位
  且迟到带 cursor 首面不触发第二页、未确认候选跨清理保留及引擎退出清理单测）。引擎与
  客户端代码未动，未发布新版本；npm 仍 `0.18.94` / `1.2.80`。

第九次复核（2026-12-21 上午，未发版）：

- **中断只收尾被中断的 turnId**：`CodexSessionToolCalls.finishOutstandingForTurn` 仅失败
  所属 `turnId` 等于被中断轮的条目，缺少归属的遗留条目也不误杀；`CodexEventHandler`
  的 interrupted 分支改用该方法。旧轮保留的 uncertain/background 卡片、早卡别名均保持，
  当前被中断轮的命令卡按 `"Tool call cancelled."` 收尾并释放自身别名；旧轮真实
  `item/completed` 仍只向原早卡完成一次。
- **旧 uncertain 不阻塞后续纯文本轮**：`needsLiveConfirmation(turnId)` 只在指定轮的
  未确认候选中判断；`CodexEventHandler` 将当前轮判定与 `hasHistoricalCandidates` 传给
  `CodexBackgroundTerminalTasks`。轮末只有本轮新增候选（或 AIR tracked task）同步等待
  列表；旧 uncertain 走后台 `reconcile`/`captureLiveTerminals`，纯文本 v2 prompt 立即
  `idle/end_turn`，旧候选仍保留到真实完成或引擎退出。
- **限制未回包的列表 RPC**：`CodexAppServerClient` 用 WeakMap 跟踪每个客户端/线程的
  在途查询与每页 RPC。`backgroundTerminalPages` 以 `awaitWithAbort` 让超时立即结束
  迭代器并继续发送 `$/cancelRequest`；同线程已有未回包 RPC 时跳过新查询，整连接最多
  4 个未回包列表 RPC，待原始回包/拒绝后才释放计数并允许后续查询，防止不响应引擎上
  无限积累待响应记录。真实双端 `vscode-jsonrpc` `MessageConnection` 回归验证取消令牌
  触发、迭代器及时失败、重叠查询不再发 RPC、回包后计数归零且新查询恢复。
- 验证：适配器全量单测 2811/2811、`tsc --noEmit` 通过；定向 83/83 通过（新增中断旧轮
  保留、旧 uncertain 后纯文本不等待、真实连接未回包限流与恢复、turnId 范围清理单测）。
  本轮未改引擎取消通知处理；引擎、客户端代码未动，未发布新版本；npm 仍
  `0.18.94` / `1.2.80`。

第十次复核（2026-12-21，未发版）：

- **ACP 限流跳过区分与逐页校验**（适配器 `517cc3cc`）：`backgroundTerminalPages`
  在限流跳过或下一页额度不足时抛 `BackgroundTerminalListDeferredError`，不再静默返回
  空页；`session/close` 不会把跳过当成功空列表直接解绑，而是失败可重试。新增
  `canReserveBackgroundTerminalListPage` 在每页发出前校验线程/整连接未回包额度，恢复
  的分页迭代不能发出第 5 个请求。适配器全量单测 2813/2813、`tsc --noEmit` 通过。
- **工具截断重试约束跨压缩保留**：截断恢复后的“未执行、拆小重试”原先只存在于合成
  invalid 调用/工具错误中，mid-turn compaction 会把它们替换成摘要。现于
  `OutputRecovery` 增加 turn 级 `tool_retry_constraint_active`，首次截断恢复后在同一
  用户轮每个后续请求都追加 transient developer `OUTPUT_TOOL_RETRY_INSTRUCTION`
  （禁止整份重写/删除重建，改为少量增量编辑并逐步验证）；不写历史、不跨用户轮、
  不消耗额外预算，`MAX_OUTPUT_RECOVERIES` 仍为 2，半截补丁仍永不执行。Chat/Responses
  两条线截断错误文案同步强化。定向测试：core 单测 3/3、codex-api 1/1、rust-rig bridge
  1/1、core `rig_output_cap` 集成（`--features rust-rig`，含半截工具不执行与重试约束
  断言）1/1 通过。未做实网 Qwen4 复测；用户下次 `make harness-local` 会重新构建本地
  引擎验证实际模型行为。
- **失败轮绿勾/重复错误文案**（客户端与平台改动待按分支流程提交）：平台
  `SandboxAgentClient` 错误分支只通过 `AgentException` 结束失败轮，不再先发
  `finished=true` 的错误正文；前端 `nuwax` 的 `reduceTerminalEvent` 对 ERROR 文案与
  已展示代码块去重并同步 `finalResult.outputText`，FINAL_RESULT `success=false` 不再
  写回 Complete，历史/渲染 V2 的 `RunOver` 按失败显示“运行出错”并保留已生成内容。
  前端 conversation 全套 175 文件/1787 通过、类型检查通过；平台定向 JUnit 3/3 通过。
  未重建前端 dist / Electron，未做真实 UI 验收。

第十一次复核（2026-12-21，引擎 0.18.95 已发；客户端/平台修复仍在工作树）：

- **迟到 ERROR 不再丢失完整正文**：`reduceTerminalEvent` 处理 ERROR 时比较流式正文与
  `finalResult.outputText`，保留更长/完整的一份再追加一次错误，并同步回
  `finalResult.outputText`；避免 FINAL_RESULT 已补齐后半段后被较短的流式片段覆盖。
  新增“流式只有开头 + ERROR 迟到”回归。前端 conversation 全套 176 文件/1795 通过、
  `conversation` 类型检查 137 文件 0 diagnostics、`lint:arch` 通过。
- **重开历史失败轮恢复失败终态**：平台 `AgentExecutor.chatError` 对非取消失败轮沿用
  `ChatMessageDto` 既有字段落库 `finished=true` + `finishReason="ERROR"`，把已生成正文与
  错误原因按去重口径并入助手消息 `text`（空正文保存 fenced 错误正文；取消轮不写失败标记）。
  前端新增 `hydrateHistoryFailureStatus`，在各历史水合入口（runtime/legacy 初始、分页、
  snapshot，以及 ConversationAgent 终态 reload）将缺 `status` 且 `finishReason=ERROR`
  的 ASSISTANT 消息恢复为 `Error` 并补最小 `finalResult(success=false)`，保留已生成内容与
  错误原因；成功轮、取消轮、未知 finishReason 与已有实时 status 不受影响。平台定向 JUnit
  7/7（新增失败落库/去重/空正文/取消 4 条）、前端全套 176 文件/1795 通过。旧失败历史没有
  `finishReason` 无法回溯；其他编排循环未改；未部署平台/未重建前端 dist，未做 Electron 验收。
- **ACP 单页列表调用纳入同一限额**（适配器 `6e78f48e`）：未回包请求计数与额度校验移到
  `CodexAppServerClient.sendRequest`，所有 `thread/backgroundTerminals/list`（含分页、
  更新 system prompt 的直接单页调用）共用每线程与整连接上限，达 4 个未回包请求时在发包前
  抛 `BackgroundTerminalListDeferredError`，不回退成空列表。新增真实双端 `vscode-jsonrpc`
  单页调用拒绝回归；适配器全量单测 2814/2814、`tsc --noEmit` 通过。平台 `pom.xml` 重复
  `app-platform-file-sdk` 依赖也已移除。

第十二次复核（2026-12-21，修正第十一次的两处展示/上下文缺陷；引擎与适配器未改，npm 仍 0.18.95）：

- **带工具标签的流式正文与完整最终回答分开更新**（前端 `eb7c092436`）：ERROR 到达时
  `message.text`（含工具/过程标签的流式正文）与 `finalResult.outputText`（完整最终回答）
  各自独立追加一次错误，不再按原始字符串长度二选一；仅流式正文为空时前者回退到最终回答。
  从而工具标签撑长流式字符串时也不会覆盖 FINAL_RESULT 已补齐的完整正文。新增该反例回归；
  前端 conversation 全套 176 文件/1797 通过、`conversation` 类型检查 137 文件 0
  diagnostics、`lint:arch` 通过。客户端本地分支 `codex/fix-failed-turn-terminal-state`
  含 `d135e86811` + `eb7c092436`，外层 pin 为 `e645cb48`，未推送/未开 PR。
- **失败原因单独保存，不进入下一轮模型上下文**（平台工作树）：`ChatMessageDto` 新增展示用
  `errorMessage`；`AgentExecutor.chatError` 的非取消失败轮只把实际生成正文（空正文保存空串）
  写入 `text`，错误原因写入 `errorMessage`，仍用 `finished=true` + `finishReason=ERROR`
  标记失败；取消轮不写失败标记或原因。`ChatMessageDto.toMessages` 仍只转换 `text`，模型历史
  不再包含「模型输出达到上限」等 UI 提示。前端历史水合按 `finishReason=ERROR` 恢复 Error，
  并用 `errorMessage` 补展示正文与最小 `finalResult.error/outputText`（无正文用 fenced 形态，
  已有尾部同文案不重复）。平台定向 JUnit 7/7 通过（含部分正文/空正文的模型上下文断言）；
  未部署平台、未重建前端 dist，未做 Electron/真实 Qwen4 验收。

第十三次复核（2026-12-21，修正三个边界；引擎与适配器未改，npm 仍 0.18.95）：

- **按可见正文决定最终回答回退，保留原始排版**（前端 `14dc64e3ca`）：新增会话域
  `displayText` 纯函数去掉空白/HTML 包装/过程与思考展示标签后判定可见性，V2 的
  `stripCustomTags` 与终态 ERROR 归约共用。`message.text` 与 `finalResult.outputText`
  各自按可见性选择回退：两份都有可见正文时分别独立追加错误；最终回答仅空白或只有展示
  标签时回退到已流出的可见正文，不再因追加错误后变非空而隐藏流式正文；选中的原始文本
  不 trim，保留换行与缩进。新增空白/展示标签最终回答回退和原始排版保留回归。
- **漏收 ERROR 时从同一失败快照补展示原因**（前端同上提交）：快照合并保留本地已终态
  正文与 `finalResult` 时，若 incoming 是同一消息且带 `errorMessage`（或失败终态 error），
  通过共享 `appendDisplayFailureReason` 分别追加到本地 `text` 与 `finalResult.outputText`，
  补 `finalResult.error/errorMessage` 并维持 Error 状态；已有尾部同文案不重复，重复快照
  幂等。新增“先收失败 FINAL_RESULT、后收失败历史快照”回归。
- **模型历史跳过无可见正文的失败助手消息**（平台工作树）：`ChatMessageDto.toMessages` 对
  `finishReason=ERROR` 且去掉系统/过程标签、包装和空白后无可见正文的助手消息跳过，不再构造
  空 `AssistantMessage`；历史落库记录与前端展示保留不动，部分正文失败轮仍照常进入上下文。
  新增 JSON 往返 + 前后各一成功轮的配对回归，断言模型上下文只保留两轮成功问答且角色交替
  正常。平台定向 JUnit 8/8 通过。
- **复核补修：轨迹标签保留**（前端 `dc159d0a82`）：可见性判定仅控制
  `finalResult.outputText` 是否回退；`message.text` 是流式轨迹原文，只要非空就保留工具/
  过程标签与原始排版再追加错误，避免“仅有工具标签的流式正文”被最终回答替换而丢失轨迹。
  新增该回归。
- 验证：前端 conversation 全套 176 文件/1802 通过、6 skipped，`conversation` 类型检查
  138 文件 0 diagnostics，`lint:arch` 通过，pre-commit ESLint/Prettier/verify-commit 通过。
  客户端本地分支 `codex/fix-failed-turn-terminal-state` HEAD `dc159d0a82`，外层 pin 提交
  `21b0ccb0`；仍未推送/未开 PR。平台改动仍为未提交工作树；未部署、未重建 dist、未做
  Electron/真实 Qwen4 验收。

第十四次复核（2026-12-21，补三处边界；引擎与适配器未改，npm 仍 0.18.95）：

- **本地无可见正文时用同一失败快照补最终回答**（前端 `062de26560`）：快照合并补失败
  原因时分别判断本地 `finalResult.outputText` 与 `text` 的可见正文；二者都不可见且 incoming
  同轮失败快照有可见回答时，最终回答采用快照回答并追加一次展示原因，本地 `message.text`
  仍保留工具轨迹/原排版并追加原因；重复合并幂等。此前仅用本地空白/标签文本会令 V2 只剩
  错误提示。新增回归；外层 pin 提交 `89eb459d`，未推送/未开 PR。
- **平台统一实时与落库错误展示文案**（平台工作树）：`AgentExecutor` 抽出
  `resolveErrorDisplayMessage(agentContext, e)`（空/纯空白异常消息回退同一本地化
  `InternalError` 文案）；`AgentExecutor.chatError` 的持久化 `errorMessage` 与
  `ChatApplicationServiceImpl` 实时 `ERROR` 事件都调用它，不再一边本地化文案、一边异常类名。
  新增空消息异常一致性单测。
- **模型历史剔除 Unicode/HTML 空白失败助手消息**（平台工作树）：`ChatMessageDto` 判定
  失败助手是否有可见正文时，补充 `&nbsp;/&#160;/&#xA0;`（大小写不敏感）、Unicode
  `isWhitespace/isSpaceChar`（含 U+00A0/U+3000）与零宽字符处理；只影响是否转换为模型历史，
  不改写有正文消息发给模型的原文。新增 U+00A0、全角空格、零宽字符、`<p>&#xA0;</p>`/
  `<p>&nbsp;</p>` 等跳过与可见原文保留回归。
- **复核补修：纯空白流式正文回退可见最终回答**（前端 `4bc824394e`）：`message.text`
  若只有空白且最终回答可见，回退到最终回答并保留原始排版；若含过程/思考展示标签则即使
  没有叙述正文仍保留轨迹标签，不被最终回答覆盖。新增该回归。
- 验证：前端 conversation 全套 176 文件/1804 通过、6 skipped，`conversation` 类型检查
  138 文件 0 diagnostics，`lint:arch` 通过；平台 `core-application`（含改动）编译
  `BUILD SUCCESS`，定向 JUnit **10/10** 通过。客户端本地分支
  `codex/fix-failed-turn-terminal-state` HEAD `4bc824394e`，外层 pin `4a855e1b`；平台
  改动（`core-application`、`core-infra`、`core-adapter`、pom 与测试）仍在工作树未提交；
  未部署/未重建前端 dist/未做 Electron 或真实 Qwen4 验收。

第十五次复核（2026-12-21，补两处前端可见性边界；引擎、适配器、平台均未改，npm 仍 0.18.95）：

- **快照合并前剥除已追加失败提示再判断本地正文**（前端 `cccdabe925`）：新增
  `stripDisplayFailureReason`，在快照补失败原因的分支里先去掉本地尾部同一展示错误，再判
  断本地 `finalResult.outputText` / `text` 是否有可见正文。这样先收到 ERROR 时本地即使
  只有「工具标签 + 错误提示」，也不会被误判为已有正文，仍会采用同一失败快照中的完整回答；
  本地工具轨迹与错误提示保留且不重复。新增 ERROR 先到再合并快照的回归，原有先快照/后
  ERROR、无可见正文回退和幂等回归保持通过。
- **前端可见性判断忽略零宽字符及 HTML 实体**（同提交）：`displayText` 可见性检查补充
  字面 U+200B/200C/200D/U+2060/U+FEFF 与 `&#x200B;`/`&#8203;`/`&ZeroWidthSpace;` 等
  实体；只在判定时忽略，不改写最终选中的正文原文。最终回答仅 `\u200B` 或
  `<p>&#x200B;</p>`/`<p>&#8203;</p>` 时回退已流出正文并保留排版。新增回归。
- 验证：前端 conversation 全套 176 文件/1808 通过、6 skipped；`conversation` 类型检查
  138 文件 0 diagnostics；`lint:arch` 通过；ESLint/Prettier/verify-commit 通过。平台未再改，
  沿用本轮定向 JUnit 10/10 与 `core-application` 编译通过结果。客户端本地分支
  `codex/fix-failed-turn-terminal-state` HEAD `cccdabe925`，外层 pin 提交 `8ddc9f74`；
  未推送/未开 PR。未部署、未重建 dist、未做 Electron 或真实 Qwen4 验收。

第十六次复核（2026-12-21，补三处边界；引擎与适配器未改，npm 仍 0.18.95）：

- **中断恢复补终稿时保留本地工具轨迹**（前端 `a65f097c83`）：`canRecoverInterruptedAnswer`
  分支在本地存在 `markdown-custom-process/think` 标签时保留本地 `text` 并补失败原因，
  最终回答继续采用快照 `finalResult`；普通无标签中断轮仍按原契约以协议终稿正文纠正。
  修复 PROCESSING → ERROR → 历史快照（漏收 FINAL_RESULT）时快照正文覆盖本地工具标签、
  导致 V2 工具节点消失。新增该回归，既有 stopped/短旧快照/终稿纠正回归保持通过。
- **异常文案尾随换行不再造成双错误提示**（平台工作树 + 前端）：平台
  `resolveErrorDisplayMessage` 对展示错误文案 `.trim()`，实时 ERROR 与落库/代码块一致；
  前端把失败原因尾部匹配抽为 `hasTrailingDisplayFailureReason` 等共享逻辑，reducer、
  历史水合、快照合并统一识别代码块内带尾随空白的同一错误原因（比较块内容 trim 后相等），
  已有代码块不再追加裸文案，并保持原文不变。新增尾随换行异常持久化/实时一致与
  “代码块内多一个空行”回归。
- **数字 HTML 实体按码点解码判定可见性**（前端同提交）：`displayText` 在可见性检查副本
  解码 `&#十进制;` / `&#x十六进制;`（支持前导零），再按码点忽略零宽/空白；仅判定不改写
  展示正文。补齐 `&#8204;`、`&#8205;`、`&#8288;`、`&#65279;`、`&#08203;`、`&#x200C;`
  等与可见 `&#65;` 保留原文回归。
- 验证：前端 conversation 全套 176 文件/1819 通过、6 skipped；`conversation` 类型检查
  138 文件 0 diagnostics；`lint:arch` 通过；ESLint/Prettier/verify-commit 通过。平台
  `core-application`（含改动）编译 `BUILD SUCCESS`，定向 JUnit **11/11** 通过。客户端
  本地分支 `codex/fix-failed-turn-terminal-state` HEAD `a65f097c83`，外层 pin 提交
  `7853b768`；未推送/未开 PR。平台改动仍为未提交工作树；未部署、未重建 dist、未做
  Electron 或真实 Qwen4 验收。

第十七次复核（2026-12-21，补四处边界并统一编辑工具标题；引擎未改，npm 仍 0.18.95）：

- **漏收 FINAL_RESULT 的快照恢复同时给 V1 补快照正文**（前端 `65276bd4f2`）：
  `canRecoverInterruptedAnswer` 保留本地工具/过程标签时，若本地轨迹没有可见回答正文，
  将快照可见正文接到本地轨迹之后，再追加一次失败原因；V1/V1 回退从 `message.text`
  可看到完整回答，V2 继续用快照 `finalResult.outputText`。新增/更新 PROCESSING → ERROR
  → 历史快照回归，验证工具标签、快照正文、错误提示同时存在且无重复。
- **尾部错误围栏只匹配最后一个独立代码块**：`TRAILING_FENCED_BLOCK` 禁止跨过内部反引号，
  前面有普通代码块时仍能识别最后一个错误块并去重，不再追加裸文案。新增双代码块回归。
- **转义 HTML 示例保持可见**：前端可见性判断先剥真实 HTML 包装，再解码数字实体；
  `&#60;br&#62;` 解码后的 `<br>` 是字面正文，不二次当空白标签删除，且保留原实体排版。
- **平台可见性过滤数字零宽实体**（平台工作树）：`ChatMessageDto` 通用解码十进制/十六进制
  HTML 实体（支持前导零）后再忽略 Unicode 空白/零宽码点；`&#8203;`、`&#x200B;`、`&#8204;`
  等失败正文不再产生模型历史。有正文的原文保持不改写。
- **平台编辑工具标题整句本地化**（平台工作树）：`SandboxAgentClient.rewriteTitle` 原先对
  以 `Edit` 开头的标题做 `replaceFirst("Edit", "编辑文件")`，会把 ACP `FileChangeReporter`
  的 `Editing files` 改成 `编辑文件ing files`、权限请求的 `Edit files` 改成
  `编辑文件 files`。现优先精确识别完整短语 `Editing files` / `Edit files`（保留后续路径），
  不再落回单动词前缀替换；其它 `Edit ...` 标题保持原行为。新增 3 个标题重写回归。
- **ACP 适配器统一编辑标题**（适配器 `39c33adb`，已推送 `origin/dev`）：
  `FileChangeReporter` 的 `FILE_CHANGE_TITLE` 由 `Editing files` 统一为精确的 `Edit`，
  标准通道权限标题也由 `Edit files` 统一为 `Edit`；完成态仍只更新 `status`。同步更新
  AIR/普通通道快照及 `docs/air-extensions.md`；全量 **2814/2814 通过（39 skipped）**、
  `npm run typecheck` 通过。
- 验证：前端 conversation 全套 176 文件/1821 通过、6 skipped；`conversation` 类型检查
  138 文件 0 diagnostics；`lint:arch` 通过；ESLint/Prettier/verify-commit 通过。平台定向
  JUnit **14/14** 通过。客户端本地分支 HEAD `97d370971d`（在 `65276bd4f2` 上补重复合并
  幂等断言），外层 pin 提交 `b2c00367`；
  未推送/未开 PR。平台改动仍未提交工作树；未部署、未重建 dist、未做 Electron 或真实
  Qwen4 复测。

第十七次复核的代码走查（2026-12-21，未改行为）：

- 前端 `displayText` / `historyFailureStatus` / `conversationInfoMessageList` 逐行走查，并用临时
  探针跑了 22 组可见性边界（NBSP/零宽实体的边角位置、前导零、大小写 `x`、代理项、
  `&#60;br&#62;`、带过程的标签）与多代码块去重，结果均符合预期；`stripDisplayFailureReason`
  去掉尾部错误块后保留 `\n\n` 属既有行为，调用方均 `trimEnd` 或只用于判空。
- 漏收 FINAL_RESULT 的恢复分支重复合并幂等（正文与 `finalResult` 均不重复），已补断言。
- 标题契约 `Editing files`/`Edit files` → `Edit` 的消费者核查：前端 `getToolPresentationKind`
  以 `kind`/diff 优先、名称正则含 `edit\b`/`编辑`，不受影响；`chatUtils.isFileOperation` 的
  `title.includes('Edit ')` 只匹配带路径的 `Edit /path`，新旧标题都不命中，无回归；
  Electron 审批规则（agent-kit `matchToolApprovalRules`）按 `kind` 与 command/tool_name 匹配，
  title 仅为无 `tool_kind` 规则的兜底目标之一，常规自动审批不受影响；仅当用户自写了
  以 `Edit files`/`Editing files` 为 glob 的无 kind 规则时需要改成 `Edit`。平台
  `startsWith("Edit")` 的路径拼接与 `kind: edit` 判断均兼容 `Edit`。适配器仓库（含 `docs`、
  测试数据、`scripts`）无旧标题残留；版本号由 release-please 按提交管理，未手改。

第十八次复核（2026-12-21，修 Codex 指出的三处；引擎、适配器、平台未再改）：

- **[P1] 标题改 `Edit` 不能让旧审批规则失配**（外层仓库 `fdfc0c99`，agent-kit +
  Electron 桥接测试）：agent-kit `extractToolNameValues` 取 `firstWord(title)`，
  `extractMatchTargets` 取完整 title；`Edit files`/`Editing files` 的规则失配后会回落到
  会话默认策略，默认更宽松时等于绕过审批。新增 `legacyToolTitleAliases`：仅当
  `title.trim()==="Edit"` 且 `kind==="edit"` 时补 `Edit files`/`Editing files` 作为匹配
  目标，通用规则（完整标题）与带 `tool_kind` 的单目标规则都补；其他带自定义标题的
  edit 类工具、kind 非 edit 的 `Edit` 标题不补。agent-kit 单测 **22/22**，Electron
  permission 四个测试文件 **78/78**；`tsc` 156 个错误与改动前数量一致（renderer 既有）。
  agent-kit 以 `file:` 依赖经 `dist` 被引用，`tsup` 重建后 inode 变化，`node_modules`
  的硬链接仍是 11-19 的旧产物——本轮已把新 `dist` 同步过去；正式环境需 `pnpm install`
  重新拷贝才生效。
- **[P2] 快照恢复不重排工具轨迹**（前端 `027ff7e2bc`）：V2 按 `executeId` 去重并保留最后
  一次出现，快照正文接在本地轨迹后会把其中重复的卡挪到末尾。新增
  `stripProcessTagsDuplicatedIn`：接入快照正文前去掉已在本地出现的工具卡标签，只保留
  本地没有的卡与正文；`finalResult.outputText` 同步用去重后的正文（否则重复卡会留在
  V2 最终回答里）。新增“本地两张卡、快照只含第一张卡与完整回答”回归，验证顺序、
  不重复与重复合并幂等。
- **[P3] 零宽实体夹住真实 `<br>`**（同上）：`&#8203;<br>&#8203;` 原被判可见，V2 最终只剩
  错误提示。`hasVisibleText` 改为两轮收敛：实体解码出的空白类字符保留真实字符、非空白
  字符换成私有区占位符，去零宽后再剥边缘真实包装；因此转义的 `&#60;br&#62;` 仍是字面
  正文，而实体空白夹住的真实 `<br>`/`<p>` 会被剥空。新增 reducer 回退回归。
- 验证：前端 conversation 全套 176 文件/**1823** 通过、6 skipped；`conversation` 类型检查
  0 diagnostics；`lint:arch` 通过。外层 pin 提交 `5d360019` → `nuwax@027ff7e2bc`；
  两层均未推送/未开 PR。平台改动仍未提交；未部署、未重建 dist、未做 Electron 实机或
  实网 Qwen4 复测。

真实链路集成验证（2026-12-21，Qwen4-35B-A3B → `0.18.95` → ACP 适配器工作树 `39c33adb`，
探针脚本 `fork-codex-acp-ts/tmp/e2e-qwen.ts`（git 忽略目录），原始流量在
`/tmp/qwen-acp-e2e/*.ndjson`）：

- **编辑标题**：真实 `apply_patch` 编辑发出 `tool_call {title:"Edit", kind:"edit"}`，完成更新
  只带 `status`；read-only 模式下真实 `session/request_permission` 的 `toolCall.title` 也是
  `"Edit"`。用上一个适配器提交 `6e78f48e`（临时 worktree）同样跑出 `title:"Editing files"`。
  两份真实事件固化为平台 `SandboxAgentClientAcpToolCallContractTest`（经反射调用
  `buildComponentExecutingDto`）：新标题 → `编辑文件`；旧标题 → `编辑文件`。反向验证：临时
  去掉 `rewriteTitle` 的完整短语匹配后，旧标题用例产出 **`编辑文件ing files`**（即用户截图
  的文案），恢复后通过。平台定向 JUnit **16/16**。
- **审批规则**：把真实权限请求喂给构建出的 agent-kit（`dist`），无 `tool_kind` 与
  `tool_kind=edit` 两种规则下 `Edit files` / `Editing files` / `Edit` / `Edit*` 均按预期命中。
- **截断恢复（ACP 路径）**：`NUWAX_MAX_OUTPUT_TOKENS=800`、要求一次性写入 6000 字长文：
  首次超大补丁被截断后模型原话“明白，改为单次 apply_patch 但分块增量追加内容”，随后
  10 次 `Edit` 小步完成，28KB 文件，`end_turn`。另一轮同上限但模型自行改为分步读取后
  未动手即 `end_turn`——低上限不必然导致失败，失败复现需逼出超大工具调用。
- **中间层**：平台不直接对接适配器，而是订阅沙箱 `/computer/progress/{session}` SSE；
  本地 `rcoder` 检出里 `agent_session_notify.rs` 把 ACP `tool_call` update 整体序列化为
  `data`（title 原样透传），`SessionPromptError` 形态为 `sessionPromptEnd`+`sub_type=error`+
  `data.message`，与平台消费端一致。沙箱实际部署的中间层版本未能在本地确认。
- **通用失败轮对 legacy 客户端不可见（已于第十九次修复，见下）**：把模型端点指向不通地址，引擎重试 5 次后
  app-server 发 `turn/completed {status:"failed", error}`（直调 `exec` 也是 `turn.failed`、
  退出码 1），但适配器对未声明 AIR `sessionFailure` 能力的客户端按既有设计返回
  `{"stopReason":"end_turn"}`，`_meta` 只有 `quota`；错误仅在非标准的
  `session_info_update._meta.codex.error` 里。Electron 客户端初始化只声明
  `clientCapabilities:{terminal:true}`（legacy），其引擎用真实结果跑
  `readSessionFailureMeta → null`，会当作正常完成；`session_info_update` 也只按原名转发，
  不会触发引擎监听的 `subType:"error"`。输出上限/上下文耗尽有特例透出（原始事故因此
  可见），网络/网关类失败则走不到。属跨仓库协议语义，待决策后再改：适配器对 legacy
  客户端在 prompt 结果 `_meta.codex.sessionFailure` 透出通用失败，且 Electron
  `shouldFailTurn` 对通用失败也判失败（或 Electron 声明该能力）。
- 本轮未做：Electron 实机 UI、平台部署、前端用真实捕获数据跑渲染（仅单测）。

第十九次复核（2026-12-21，修 Codex 指出的三处；引擎、平台未改）：

- **[P1] 通用失败轮显示为正常完成**（适配器 `2c4ff94b`，已推送 `origin/dev`；Electron 外层
  `bca1ad64`）：适配器 `handleFailedTurn` 不再因客户端未声明 AIR `sessionFailure` 能力而跳过，
  凡 app-server 确认 `turn/completed.status=failed` 都记录终态失败；`turn.error` 为空时用同轮
  终态 `error` 通知里的真实原因定 kind。`legacyTerminalFailureMeta` 对全部 kind 放行，失败挂在
  prompt 结果 `_meta.codex.sessionFailure`；legacy 客户端的 `stopReason` 仍为 `end_turn`、仍不发
  `session_failure` 更新、鉴权失败仍走 `authRequired` 拒绝。通用失败保留原先"伪装成功"路径里
  的会话兜底标题（仅普通提示词路径；斜杠命令路径与上下文/输出上限三种特例不变）。标准 ACP v2
  客户端的 idle/error 状态因此带上失败详情（13 个快照纯新增，已逐条目视核对后接受）。
  Electron：`shouldFailTurn` 对任何带 kind 的终态失败判失败（`rate_limited` 在结果上即“重试
  耗尽”）；新增 `providerFailureMessage`（中英），非上下文类失败不再落到“上下文窗口不足”
  文案，也不展示 provider 英文原文。真实链路复验：端点不通 → 结果
  `_meta.codex.sessionFailure {kind: transport_lost, category: connection}`，Electron 判
  `shouldFail=true`；正常编辑轮仍 `end_turn`、无 `sessionFailure`。适配器全量 **2815 通过**、
  typecheck 通过；Electron permission/session-failure 相关 30 文件 **474 通过**。
- **[P2] 审批别名作用域**（agent-kit + Electron `bca1ad64`）：别名改为调用方显式开启
  （`legacyFileEditTitleAliases`），默认不补；带 `tool_kind` 的规则恢复只匹配原有字段；
  `AcpPermissionCoordinator` 仅在握手 `agentInfo.name` 为 `@nuwax-ai/nuwax-harness-acp-ts`
  时开启，销毁时复位。其他引擎的 `Edit` + `kind: edit` 请求不再命中旧规则。
- **[P3] 快照去重破坏 Markdown 换行**（前端 `caf70a0fc1`）：删除重复工具卡时用空行顶替，
  保持块边界；新增“说明段、重复卡、列表”回归。前端全量 176 文件/**1824** 通过。
- 外层 pin `6426ba8f` → `nuwax@caf70a0fc1`；前端两层与 Electron 改动均本地提交，未推送/未开 PR。
  agent-kit `dist` 已重建并同步到本机 `node_modules`（其他环境需 `pnpm install`）。

第二十次复核（2026-12-21，修 Codex 指出的三处；引擎、平台未改）：

- **[P2] 通用错误同时作为助手正文下发**（适配器 `726f4a87`，已推送 `origin/dev`；Electron 外层
  `e7919e00`）：新增通用客户端能力 `_meta.codex.terminalFailureMeta: true`（`docs/air-extensions.md`
  已记）。声明者与 AIR typed 客户端同契约：终态 `error` 通知不再回退成 `agent_message_chunk`
  文本，失败只挂在 prompt 结果 `_meta.codex.sessionFailure`；未声明的旧客户端保持原文本可见性。
  能力由 server 在两处构造 `CodexEventHandler` 时显式传入（末尾可选参数，既有调用不受影响）。
  Electron 初始化声明该能力。真实链路复验（探针同样声明）：失败轮 `transport_lost`、无助手文本；
  正常编辑轮照常回答。适配器全量 **2816 通过**、typecheck 通过。
- **[P2] 审批别名开关依赖 agent 自报名**（Electron `e7919e00`）：开启条件改为
  `agentInfo.name` 匹配 **且** 本机启动配置 `engineName === "nuwax-harness"` 且无
  `customEngineCommand`；agent-kit `legacyToolTitleAliases` 另要求请求带非空 `locations`
  （真实 harness 权限报文带路径、无 rawInput；其他引擎缺 `file_path` 时的 `Edit` 不带
  locations，不被别名）。Electron permission 相关 4 文件 **54 通过**；`tsc` 错误数与基线一致。
- **[P3] 去重压缩无关空行**（前端 `1b8f0db20e`）：`stripProcessTagsDuplicatedIn` 只替换命中的
  卡片区间（开头为 `''`，否则 `'\n\n'`），去掉全局 `\n{3,}` 压缩，仅剥首部空白；新增“重复卡
  后跟含多空行的代码块”回归。前端全量 176 文件/**1825** 通过。
- 外层 pin `245530f4` → `nuwax@1b8f0db20e`；前端两层与 Electron 改动均本地提交，未推送/未开 PR。

第二十一次复核（2026-12-21，仅 Electron 外层 `d21d0135`；引擎、适配器、平台、前端未改）：

- **[P1] 内置 harness 正常启动路径不开别名**：`agent:init` 把 `nuwax-harness` 归一化为
  `codex-cli` 再建引擎，上轮的 `engineName === "nuwax-harness"` 永不成立。开关判断抽为
  `acpLegacyEditTitles.ts#shouldEnableLegacyEditTitleAliases`：握手名称 + `isHarnessEngineId()`
  + 无自定义命令，单测覆盖 `nuwax-harness`/`codex-cli`/`codex` 三种拼写与自定义命令。
  去掉 agent-kit 的 `locations` 约束：无关联条目的 harness 审批没有 locations，形状与其他
  引擎缺 `file_path` 的 `Edit`（同样无 rawInput）无法区分，别名范围交由引擎开关限定，该回退
  路径同样命中旧规则。`normalizeEngineId` 保持归一化到 `codex-cli`——它是平台下发/会话回传
  的 wire id，改归一化目标需平台先切；仅修正了“产品名为 nuwax-harness”的误导性注释。
  Electron 相关 6 文件 **101 通过**，`tsc` 与基线一致。
- **[P3] 前端工具卡去重删代码缩进**：`nuwax` web 前端不归本组负责（用户 2026-12-21 明确），
  未改；问题转交：`displayText.ts#stripProcessTagsDuplicatedIn` 的全局 `^\s+` 剥离会删首行
  缩进，卡片正则吞掉后一行缩进，未命中时也应原样返回。此前该文件上的本地前端提交
  （`027ff7e2bc`…`1b8f0db20e`，未推送）待负责人决定保留或丢弃。

- 走查补修（Electron 外层 `61d3819f`）：Electron 声明自己渲染终态失败后，上轮对所有非上下文类
  失败一律用通用文案，盖掉了适配器专门写的 `request` 类可操作说明（如“当前 provider 读不了
  这个线程早先的推理，请切回原 provider 或新开线程”）。文案选择收为
  `terminalFailureMessage`：输出上限固定文案；上下文类用说明/固定文案；`request` 类带说明用
  说明；其余通用文案、不展示 provider 原文。acp 目录 31 文件 **487 通过**，`tsc` 与基线一致。

第二十二次复核（2026-12-21）：

+- **[P2] `category=request` 不能证明 message 是写给用户的说明**（适配器 `9a6016d2`，已推送；
+  Electron 外层 `1b47855d`）：`model_not_found` 等上游诊断同属 `bad_request/request`，上轮的
+  “request 类用说明”会把它直接展示。适配器新增 `userFacingServiceExplanation()`：只有适配器自己
+  为“已知条件、已知补救”写的句子（加密推理不可读、workspace 路由不可达）才在失败记录上带
+  `guidance`；`message` 仍是诊断文本。Electron `terminalFailureMessage` 只认 `guidance`，其余用
+  本地化通用文案。适配器 7 个快照为纯新增 `guidance`（逐条核对），全量 **2817 通过**；Electron
+  acp 目录 31 文件 **488 通过**，`tsc` 与基线一致。
+- **[P3] 前端去重删代码缩进**（前端 `c2d1eed28a`）：按匹配区间拼接，卡片正则止于标签边界，
+  跳过其后空行但保留下一行缩进；未命中原样返回；新增 `displayText.test.ts`（卡片在开头、
+  代码在前/紧跟、无命中、保留本地没有的卡）。前端全量 177 文件/**1835** 通过。
+- **前端走 PR**（用户 2026-12-21 授权“拉分支、提 PR”，不直接改主干）：分支
+  `codex/fix-failed-turn-terminal-state`（基于 `origin/main`，15 个提交）已推送，PR
+  **nuwax-ai/nuwax#327**（目标 `main`，可改 `feat-*`），请 web 前端负责人评审。外层 pin
+  更新为 `c2d1eed28a`。
+- **Electron 专用分支**（按 Codex 建议，本地未推送）：`codex/fix-acp-terminal-failure-and-approval-alias`
+  基于 `44cdad65`（已在 `origin/release/v3.5.0`），cherry-pick 6 个只含 `nuwa-electron-shell` 的提交，
+  web pin 保持基点的 `517397114c`，零非 Electron 文件。是否推送/开 PR 待用户确认合入授权。
+
Electron 改动合入 `release/v3.5.0`（2026-12-21，用户指示“先 pull 再 merge”）：

+- 外层 `nuwax-client`：切到 `release/v3.5.0`，`git pull --ff-only` 到 `e0c40743`（同事新增 4 个
+  CI/打包提交，与 Electron 源码不相交）；`--no-ff` 合并 Electron 专用分支
+  `codex/fix-acp-terminal-failure-and-approval-alias`（6 个提交）→ 合并提交 **`cc6a7eb7`**，已推送。
+  变更 12 个文件全部在 `nuwa-electron-shell/` 下；`nuwax` web 子模块 pin 保持 release 原值
+  `517397114c`（前端修复仍走 nuwax-ai/nuwax#327 评审）。合并树上 agent-kit **22** 通过、Electron
+  engines 目录 40 文件 **629** 通过、`tsc` 156 与基线一致且合并触及文件 0 错误。
+- 未包含：Electron 锁文件仍锁适配器 1.2.80（`terminalFailureMeta` 相关修复需升到 1.2.81 才
+  生效，待用户决定）；20:24 本地工作分支上由 `scripts/client/update.mjs` 产生的
+  `336fa5f9`（仅 `nuwax-dist` 指针）不属于本次合并。

适配器 1.2.81 发布（2026-12-21，用户授权“检查无误即发布到 npm”）：

+- 范围：`fork-codex-acp-ts` dev 上自 1.2.80 后的 8 个提交（含 4 个本轮：标题统一 `Edit`、
+  legacy 客户端终态失败透出、`terminalFailureMeta` 能力、`guidance` 标记）。引擎无代码变化，
+  不重发；Gitea 上没有适配器仓库（`ci/codex-acp-ts` 不存在），沿用该仓库既有的 GitHub Actions
+  tag 驱动发布（与 1.2.80 相同），不是 Gitea 流水线。
+- 发布提交 `7083e061 Release v1.2.81`：适配器 1.2.81、锁定引擎 0.18.94 → **0.18.95**、lock 重新
+  生成、使用指南补说明；annotated tag `v1.2.81`。run `50801569701` verify → publish-to-npm →
+  create-release 全绿。
+- 发布前检查：typecheck、全量 **2817** 通过、clean build；**用构建产物 `dist/index.js`**（非源码）
+  跑真实 Qwen4 三条路径——正常编辑 `end_turn`/标题 `Edit`、声明能力的失败轮
+  `_meta.codex.sessionFailure {transport_lost}` 且无助手文本、read-only 权限请求标题 `Edit`。
+- 发布后核实：公共 npm `latest=1.2.81`（npm 处理约 3 分钟后可见）；tarball shasum
+  `2727559aaed8…` 与 CI 日志一致；包内版本 1.2.81、引擎依赖 0.18.95、4 个文件；发布包
+  `dist/index.js` 与本地验证过的构建 **sha256 逐字节相同**；隔离安装后 ACP initialize 返回
+  `version: 1.2.81`。
+- 待办：Electron 锁文件仍为 1.2.80，需升级到 1.2.81 后才能做安装包验收（1.2.80 会忽略
+  `terminalFailureMeta` 并保持旧行为）。
+
Qwen4 实网复测（2026-12-21，使用发布的 `0.18.95` 二进制，隔离 `CODEX_HOME` 与 `/tmp`
PPT 项目副本，原始工作区未改）：

- **基础调用**：本地 `~/.nuwax-harness/config.toml` 的 `qwen4-vllm`（`qwen4-35b-a3b`，
  `https://m10092.nuwax.com/v1`，OpenAI Chat，`thinking_off=chat_template_kwargs`）配置
  同样通过 `exec` 使用；最小请求返回 `QWEN4_095_OK`（9112 input / 10 output tokens）。
- **未压输出上限**：以原 `redesign_ppt/generate_ppt.py` 为输入、要求整体升级极简设计，
  模型完成 17 次增量文件编辑，脚本通过 `py_compile` 并成功生成 14 页 9.3MB PPT。
- **输出上限 2048 强制截断**：模型先尝试整份重写并在 `rm` 后创建骨架时触发截断；随后
  明确转为 “I'll build this incrementally with small patches”，改用小块追加；但每个小块
  对 2048 仍偏大，预算耗尽后按设计返回 `Output token limit reached`（不无限重试）。
- **输出上限 4096 恢复成功**：模型先写入设计系统与前 5 页；后续大块触发截断恢复后改为
  “Splitting into smaller patches — pages 6–8 next”，共 12 次文件编辑完成 824 行脚本
  （原 516 行），`py_compile` 与结构/越界检查通过，成功生成 14 页 9.3MB PPT；工具序列无
  未完成大块执行，成功结束（`rc=0`）。真实 Electron UI/平台部署仍未验收。

### 7.x MCP 环境变量模板（2026-12-24，v0.18.96 首发；凭据边界修复随 v0.18.97 发布，见本节末）

MCP typed config 在连接建立时支持 `${VAR}`、`${VAR:-default}`、`{env:VAR}` 三种
环境变量模板，stdio 与远程 HTTP 都生效。展开只作用于 transport 的 `command`、
`args`、`env` values、`cwd`、`url` 与 `http_headers` values；`env_vars`、
`env_http_headers`、`bearer_token_env_var` 继续按变量名解析，不参与模板展开。

- `${VAR:-default}` 按 POSIX `:-` 语义：unset 或 empty 使用默认值；`${VAR}` 和
  `{env:VAR}` 没有默认值。可选字段（header、stdio env 条目、单个 arg、cwd）引用
  缺失变量时整项过滤；必填的 `command`/`url` 缺失时该 server 启动失败并点名变量。
- 只做 typed string 展开，不做 TOML/JSON 文本前替换：环境值不能注入新配置字段，
  原始 layer、`config/read`、`mcp list/get` 与配置写回均保留模板。语法错误、嵌套
  默认值 fail-fast；`\${VAR}` / `\{env:VAR}` 为字面量转义。插件 `.mcp.json` 的
  `headers` 字段在规范化时映射到 `http_headers`，Claude Code 风格的 HTTP MCP JSON
  也走同一套模板展开。
- 实现：`config/src/mcp_env.rs` 提供解析器与 `McpServerConfig::resolve_env`。
  `codex-mcp/src/server.rs` 用两个独立权限：`McpCredentialPolicy` 保持上游语义
  （`HostFallbackAllowed` / `ExecutorOnly`），新增 `McpTemplatePolicy` 决定模板能否读
  宿主环境。`McpTemplatePolicy::{resolve_config_env, resolve_transport_env}` 是 crate
  内唯一读取宿主环境展开模板的位置：宿主配置/宿主插件 `HostEnvironmentAllowed`；
  executor 声明、远程环境选中的插件（HTTP 与 stdio）一律 `HostEnvironmentDenied`，
  只要引用模板就在任何查找之前拒绝。
  与上游一致，远程来源的 selected **stdio** 插件在凭据策略上仍保留
  `HostFallbackAllowed`：上游发现逻辑会把普通 `env_vars` 绑定为 `source = "remote"`
  并从 executor 读取，显式 `source = "local"` 会被拒绝；因此它不能借模板取得宿主值。
  上游回归 `selected_plugin_credential_policy_follows_origin_and_survives_catalog_rebuild`
  锁定了凭据策略区分；模板权限另行按配置来源判定。
  `EffectiveMcpServer::resolved_config` 由 `make_rmcp_client`、连接 identity、
  `compute_auth_status`、ChatGPT trust 检查共用；连接 identity 与缓存 fingerprint
  都纳入模板权限，远程配置只纳入变量名、不读宿主值。底层 helper（`oauth_login_support`、
  `McpRuntimeContext::resolve_http_client`）不再自行展开，改由各入口展开且只展开一次：
  CLI `mcp add/login/logout`、app-server 的 `mcpServer/oauth/login` 与插件安装、core 的
  skill 依赖安装。展开后的值是数据，不得再展开——转义占位符和环境值里的字面
  `${...}` 第二次都会被替换。OAuth discovery、credential key、headers helper 与
  CLI login/logout 使用同一份展开结果；doctor 对可选缺失变量按过滤后的配置检查，
  并避免回显 resolved URL。
- v0.18.96 的三处缺陷（2026-12-24 Codex 复核发现，修复随 v0.18.97 发布）：
  1. `make_rmcp_client` 在判断凭据策略**之前**就用宿主环境展开了 `url`/`http_headers`，
     其后的检查只限制 `env_http_headers` 和 header helper；连接 identity、
     `compute_auth_status`、ChatGPT trust 检查和缓存 fingerprint 同样不分策略地读取
     宿主环境。executor 声明的 server 可借模板把宿主环境值送进远程连接和 OAuth
     发现请求，越过 `ExecutorOnly` 的隔离。
  2. app-server `mcpServer/oauth/login` 与 CLI `mcp add --oauth-client-id` 把模板原文
     交给回调计算和登录，而发现请求用的是展开后的 URL。`${BASE_URL}/mcp` 这类原文
     不是合法 URL 的写法直接失败（`mcp add` 退出码 1：`relative URL without a base`，
     app-server 报 `invalid MCP server URL`）；原文恰好能解析成 URL 的写法（模板在
     路径或主机名位置）不报错，但 `mcp add` 持久化的回调地址是从模板原文推导的，
     不是真实服务器 URL。
  3. CLI `mcp login` 先展开配置，再把结果传给会二次展开的 scope 发现函数。
- 回归：codex-config 448/448（其中解析器 8 项覆盖三语法、默认值、空值、转义、
  非法/嵌套、可选过滤与原始配置不变）；codex-mcp 本地集成 3 项：① 真实 stdio
  子进程用 `test_stdio_server` 验证 `env`/`args`/`cwd` 三种语法展开并回读；②
  wiremock Streamable HTTP 服务端校验 `Authorization` 的 `${VAR}`、
  `${VAR:-default}`、`{env:VAR}` 三种写法都真实发出且可完成 initialize/tools-list；
  ③ 插件 `.mcp.json` 与 Agent Plugins JSON 解析后保留模板并能 resolve 三种语法。
  另有 identity/缓存定向 2 项；CLI doctor MCP 9/9；CLI/app-server workspace check
  通过。codex-mcp 全量 289/291，另 2 项为既有环境/品牌快照失败（缺
  `target/debug/codex`、`codex_apps` 旧命名期望），与本改动无关。

- 凭据边界/单次展开修复（2026-12-25，v0.18.97 发布）的验证：
  - 策略 helper 用注入 resolver 单测：`ExecutorOnly` 引用模板时**零次宿主查找**直接
    拒绝；`HostFallbackAllowed` 正向对照正常展开；`ExecutorOnly` identity 不含任何
    宿主环境值；`make_rmcp_client` 对 executor 模板在连接前拒绝；OAuth 发现不再二次
    展开。
  - CLI 新增 5 个用例：`${BASE_URL}/mcp` 配 `--oauth-client-id`、路径位置模板的回调
    推导、变量缺失时带 client ID 失败/不带 client ID 照常保存、`mcp login` 不二次展开；
    app-server 新增完整 OAuth 登录用例（模板 URL + 环境值本身为字面模板文本）。
    该 app-server 用例在修复前二进制的基线上失败、修复后通过，证明有区分力。
  - 结果：codex-config + codex-mcp **743/744**（唯一失败是既有 `codex_apps` 品牌改名
    快照）；CLI MCP **31/31**（1 个既有网络策略用例 flaky、重试后通过）；app-server
    新用例及既有 OAuth 登录用例通过。
  - app-server 扩展套件 87 项中的 4 个 Apps 清单失败和 9 个埋点超时，均用修复前源码
    构建的 `codex-app-server` 二进制复现，确认是既有问题，与本修复无关。
  - 真实二进制对照（发布版 0.18.96 vs 修复版）：`mcp login` 修复前同时请求
    `expanded-twice` 与字面占位符路径，修复后只请求后者；`mcp add --oauth-client-id`
    对 `${BASE_URL}/mcp` 修复前退出码 1（`relative URL without a base`），修复后成功，
    持久化模板原文且回调从展开后的 URL 推导。

- 第二轮复核修复（2026-12-25，v0.18.97 发布）：
  - 对比上游最新源码与提交 `c7e80f873f6` 后，**撤回**把远程 selected stdio 统一标为
    `ExecutorOnly` 的过度修复。上游专门用
    `selected_plugin_credential_policy_follows_origin_and_survives_catalog_rebuild`
    锁定「远程 HTTP = ExecutorOnly、远程 stdio = HostFallbackAllowed」；远程 stdio
    显式转发宿主变量是用户选择插件后授予的合法能力，不能按 HTTP 一刀切。
  - 启动失败后的凭据诊断改用同一策略展开后的 URL/header；展示与写回仍用原配置。
  - `mcp add` 写盘前先校验模板语法；未闭合占位符、非法变量名直接失败，合法模板的
    变量缺失仍可保存。
  - 工具目录缓存的 stdio 指纹只在策略明确为 `HostFallbackAllowed` 时读取环境值；
    策略未知或 `ExecutorOnly` 时只哈希变量名，避免在拒绝非法配置前先读宿主环境。
  - 回归：codex-mcp 298/299（唯一失败仍为既有品牌快照），启动诊断/插件来源/指纹
    策略测试通过；CLI MCP 32/32（1 个既有 flaky），新增语法拒绝测试通过；
    app-server OAuth 完整登录回归通过；codex-mcp clippy 通过。

- 第三轮复核修复（2026-12-25，v0.18.97 发布）：
  - 保留上游 `HostFallbackAllowed` 枚举和远程 selected stdio 的合法执行/显式变量转发；
    新增独立 `McpTemplatePolicy` 按配置来源决定模板能否展开宿主环境。
  - 远程 selected stdio 虽为 `HostFallbackAllowed`，但模板权限为
    `HostEnvironmentDenied`：上游会把普通 `env_vars` 绑定为 `remote` 并拒绝
    `source = "local"`，所以它不能借模板取得原先拿不到的宿主值。
  - 连接 identity、缓存指纹、trust 检查、启动诊断统一使用模板权限；stdio 指纹只在
    `HostEnvironmentAllowed` 时读取环境值。
  - GitHub Copilot PAT 提示改用展开后的配置匹配 URL，模板指向同一端点时不再错过指引。
  - 回归：新增远程 stdio `HostFallbackAllowed + HostEnvironmentDenied` 零宿主查找、
    catalog 模板权限、指纹策略、PAT 模板提示测试；定向 5/5 通过。

## 8. 版本与发布

**`v0.18.97` → `00055a2614` 已发布（2026-12-25，Gitea run 539）**：MCP 环境变量模板的
凭据边界与单次展开修复，无适配器侧配套改动。内容为 v0.18.96 全部改动加 6 个提交：
`85478aaec0`（模板展开统一走凭据策略、OAuth 只展开一次）、`e17126316a`（启动诊断用展开
配置、`mcp add` 写盘前拒绝模板语法错误、stdio 指纹只在明确授权时读环境值）、
`3dcfeb9141`（对照上游 `c7e80f873f6` 撤回对远程 selected stdio 的一刀切，保留
`HostFallbackAllowed`）、`9bc7118590`（新增独立的 `McpTemplatePolicy`，按配置来源判定
模板权限；GitHub Copilot PAT 提示识别展开后的 URL）、`5f9a340366`（文档与死代码收尾）、
`00055a2614`（策略传播回归测试）。回归：codex-config + codex-mcp 743/744 → 最终树
299/300（唯一失败均为既有 `codex_apps` 品牌改名快照）；CLI MCP 32/32（1 个既有 flaky）；
app-server 新增完整 OAuth 登录用例在修复前二进制的基线上失败、修复后通过；扩展套件里
4 个 Apps 清单失败和 9 个埋点超时均用修复前源码构建的 `codex-app-server` 复现，确认是
既有问题。本版是 `windows-31-42` 首次承接正式发布构建，排障记录：
- 首跑 task `1233`：两个 cargo build 均成功（43m58s + 3m10s），`Package archive` 因该机
  `python3` 解析到 WindowsApps 的商店占位程序而失败；补 `D:\Python312\python3.exe`。
- 重跑 `1238`：打包成功，`Upload the archive` 报 `nuwax-upload is not installed`。根因是
  工作流用 `[ -x ]` 检测工具，而 Git Bash 下 npm 生成的 `.cmd` 没有执行位；在
  `C:/ci/bin/npm-global/bin/` 提供可执行 wrapper。
- 重跑 `1239`：S3 multipart 上传多个分片 `error sending request`（同机 20 路并发实测
  可过，属偶发断流）；wrapper 增加失败重试并在两条出口间交替。
- 重跑 `1240` 成功：上传 14.8s、OSS 成功；`verify artifacts`（task `1241`）与
  `publish npm`（task `1242`）成功。
回查 npm `latest=0.18.97`、`gitHead=00055a26140db2c3297dec823f232f10fac08802`；全新隔离
安装后 `nuwax-harness --version` 输出 `0.18.97`，mac 二进制 sha256 与 `SHA256SUMS` 一致；
从 S3 下载的 Windows 包 sha256 `fbd2d737a9ee9836aa744ffe9bb1c1fa1e89e83731807c6628c02772efa0d2a6`
与 `entry.json` 一致。适配器与客户端 pin 随后同步，见下。

适配器 1.2.83 发布与客户端 pin 更新（2026-12-25，用户指示“加固发布工作流，升级 acp 适配器，
然后更新客户端 pin”）：

- 适配器 `fork-codex-acp-ts` 发布提交 `d21733c9 Release v1.2.83`：适配器 1.2.83、锁定引擎
  0.18.96 → **0.18.97**、lock 重新生成、使用指南补 0.18.97 的模板权限说明；annotated tag
  `v1.2.83`，适配器代码无改动。run `51786825927` verify → publish-to-npm → create-release
  全绿；npm `latest=1.2.83`。
- 发布前检查：`generate-types` 重生成的 app-server 类型与 HEAD 语义一致（ClientRequest 113 个
  方法、Notification 91 个方法，仅 import 顺序不同，已还原）；typecheck 0 错误、全量 **2817**
  通过、build 通过；三线协议验证 18/18（被测二进制 sha256 `17884eac…27a2` 与 0.18.97 清单一致）。
- 客户端 pin（两处，锁文件都只换适配器与它带进来的引擎包，无其他漂移）：
  - `nuwax-client` `release/v3.5.0` 提交 `2e3ae2eb`：
    `nuwa-electron-shell/crates/agent-electron-client` `^1.2.82 → ^1.2.83`，连同
    `nuwa-electron-shell/pnpm-lock.yaml` 共 13 增 13 删。
  - `nuwaclaw` `feature/electron-client-0.8` 提交 `675fb10c`：`crates/agent-electron-client` 与
    `crates/agent-kit`（peer 依赖）`1.2.82 → 1.2.83`，连同 `pnpm-lock.yaml` 共 15 增 15 删。
- pin 更新的验证（两个仓库各做一遍）：`pnpm install --frozen-lockfile` 通过；锁文件 integrity
  与 npm 注册表一致；crate 实际解析到适配器 1.2.83 / 引擎 0.18.97；`prepare:harness` 输出
  `1.2.83, 引擎 0.18.97`。单测：`nuwax-client` `test:commercial` 380 文件 **4688** 通过、2 跳过，
  `typecheck:main` 0 错误；`nuwaclaw` 由 pre-commit 钩子跑 Electron 单测 118 文件 **1483** 通过、
  18 跳过。vendored 引擎的文件哈希与 `SHA256SUMS` 不同是客户端 `prepare-harness.js` 的既有行为
  （复制后 `codesign --force --sign -` 占位签名）：对清单核对过的二进制单独重签可逐字节复现
  vendored 文件，签名段之前只有 Mach-O 头部 8 个字节不同。
- 未做：两个客户端都没有发版（`nuwax-client` 由 `release/v3.5.0` 的下一次构建带入；
  `nuwaclaw` 需推 `prerelease-v*` / `electron-v*` tag）。`nuwax-client` 仓库级 GitHub Actions
  处于关闭状态（`actions/permissions` `enabled=false`），推送到 `release/v3.5.0` 不触发任何
  远端 CI，上面的本地门禁就是这次 bump 的全部验证。
- 发布工作流加固（`ffec9a076c`，`.gitea/workflows/release.yml`）：新增 `Select a working python3`
  步骤（商店占位 `python3` 不可用时把真实解释器做成 shim 放到 PATH 首位，找不到则 fail-fast）；
  上传工具检测接受 `.cmd`，不再只靠 `[ -x ]`；S3 / OSS 上传整体最多 5 次重试。25 个 bash 步块
  `bash -n` 通过，新增逻辑的本地行为测试 22 条通过。此后在 Windows runner 上发版不再需要上面
  记录的机器侧补丁。`windows-31-42` 上已装的 `python3.exe` 与 `nuwax-upload` /
  `nuwax-ossutil` wrapper 保留；wrapper 自带的内层重试（6 次）会与工作流重试（5 次）叠加，
  最坏约 30 次调用，可按需简化成普通启动器。

**`v0.18.96` → `7058821549` 已发布（2026-12-24，Gitea run 495）**：MCP 配置环境变量插值
（`${VAR}`、`${VAR:-default}`、`{env:VAR}`，stdio 与远程 HTTP，坏/缺必填配置 fail-fast，
原始配置保持模板，详见 §7.x）。本地回归：`codex-config` 448/448、`codex-mcp` 289/291
（2 项既有环境/品牌快照失败，与本次无关）、新增 stdio/wiremock/插件集成 3/3、doctor 9/9、
`cargo check -p codex-cli -p codex-app-server` 通过。发布流水线排障：
- 首次 Windows task `1136`/`1140` 落到缺 V8 缓存的 `windows-31-42` 失败；切到 `windows-31-54`
  后 task `1155` 因本机 `CARGO_HTTP_CHECK_REVOKE`（schannel 吊销服务器离线）导致 cargo
  更新 registry 失败，设置 `CARGO_HTTP_CHECK_REVOKE=false` 后重跑 task `1156` 成功。
- `x86_64-unknown-linux-gnu` task `1137` 编译打包成功但 S3 上传偶发网络错误，重跑 task `1153` 成功；
  `aarch64-unknown-linux-musl` 首次排队/重跑完成，最终六个平台构建全部成功。
- `verify artifacts`（task `1190`）、`publish npm`（task `1191`）成功；`npm view` 确认
  `latest=0.18.96`、`gitHead=70588215491fc6d1f809e16d9c7dd22809dac6e9`，全新隔离安装
  `@nuwax-ai/nuwax-harness@0.18.96` 后 `nuwax-harness --version` 输出 `0.18.96`。
- 按用户要求优先修复/预置主 Windows runner `windows-31-42`（i9-14900K/128 GB）依赖：
  V8 归档与 `CARGO_HTTP_CHECK_REVOKE=false` 已种入（sha256 与清单一致），建立 VS 2022
  BuildTools junction 到 `D:\VS\BuildTools`（`win-build.cmd` 预检通过），`~/.cargo` 配镜像并
  复用 `D:\cargo\registry`，`~/.rustup` 安装 Rust `1.99.1` 及 components/target；
  `cargo fetch --locked` 预热通过（crates 经 USTC 镜像下载，GitHub git 依赖经临时代理克隆，
  `~/.cargo/git` 约 6 GB）。当前 Windows 发布由 `windows-31-42` 优先承接
  （`windows-31-54` 改为 `win54-backup` 备份标签，不再抢 `windows-host`）。

**`v0.18.95` → `05a714fc9e` 已发布（2026-12-21，Gitea run 470）**：发布工具截断恢复约束
跨压缩保留（turn 级 `tool_retry_constraint_active`，同轮后续请求 transient 注入增量编辑
约束，预算仍为 2、半截补丁不执行），以及 Chat/Responses 截断错误文案强化。发布前
`cargo check --workspace --tests` 通过（16m18s）；core 恢复单测 3/3、codex-api 1/1、
rust-rig bridge 1/1、core `rig_output_cap` 集成（`--features rust-rig`）1/1 通过。
首次 Windows job（`1206`）被调度到缺 V8 缓存的 `windows-31-42` 而失败；单 job 重跑后由
`windows-31-54` 完成，最终六平台构建、`verify artifacts`、`publish npm` 全部成功。回查 npm
`latest=0.18.95`、`gitHead=05a714fc9ebee24dde7f8f0e074a9bc27f53e861`；从 npm registry
全新隔离安装 `@nuwax-ai/nuwax-harness@0.18.95`，`nuwax-harness --version` 输出 `0.18.95`。
未做实网 Qwen4 复测，未同步发布适配器新版本（引擎修复不含客户端/平台展示改动）。

**`v0.18.94` → `1a8512bb8c` 已发布（2026-12-21，Gitea run 463）**：发布 Responses WebSocket
截断恢复修复（恢复后的首个请求重发完整历史且不携带旧 `previous_response_id`）、
`tool_search_call` 未完成 Done 过滤，以及多次 ACP 复核对应的引擎侧文档/测试夹具更新。
Gitea run 463 六个平台（`aarch64-apple-darwin`、`x86_64-apple-darwin`、
`x86_64-unknown-linux-gnu`、`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`、
`x86_64-pc-windows-msvc`）、`verify artifacts` 与 `publish npm` 全部成功；回查 npm
`latest=0.18.94`、`gitHead=1a8512bb8c7988685ba7e67ffa75bcd6c1de3546`，隔离安装
`nuwax-harness --version` 输出 `0.18.94`。配套适配器
`@nuwax-ai/nuwax-harness-acp-ts@1.2.80`（`dev@811ac5f1`，tag `v1.2.80`，GitHub Actions
run `50655365277` verify/publish/create-release 三 job 全绿）锁定引擎 `0.18.94`，包含
多轮 ACP 复核修复：后台调用只按引擎存活列表确认、跨成功/失败轮与 provider 重启/自动崩溃
收尾工具卡和早卡别名、普通/prompt 失败轮不误报后台进程退出、后台列表查询按需 1 秒有界、
查询失败/空列表/旧代次异常不破坏已确认状态；隔离安装同时得到适配器 `1.2.80` / 引擎
`0.18.94`。发布前验证：适配器全量单测 2802/2802、完整 typecheck、build、pack 通过；引擎
`cargo check --workspace --tests` 通过，定向 `codex-api` 解码 4/4、core client WebSocket
3/3、WebSocket 截断恢复（`--features rust-rig`）1/1 通过。

**`v0.18.93` → `dad5765540` 已发布（2026-12-19，Gitea run 454）**：发布第二轮 Codex 复核
修复（responses `output_item.done` 显式未完成工具调用不确认、typed 截断的
`PostModelRequest` 用量记账、停流用例重试夹具对齐）和第三轮别名生命周期修复（后台早卡别名
跨 prompt 退出/后续成功轮保留，会话关闭按 session 释放）。首次 run 仅 Windows 失败于
新构建机旧环境（`C:\ci\run-runner-fixed.cmd` 为 LF 行尾导致 PATH 行无效，命中
WindowsApps 的 WSL bash 桩；改成 CRLF 后 Git Bash 生效），第二次 Windows 又因
`nuwax-ossutil` 未在 PATH/可执行检测路径失败；在 `192.168.31.54`（`windows-31-54`）
安装全局 `nuwax-ossutil` 后单 job 重跑通过。最终 run 454 六个平台、verify artifacts、
publish npm 全绿；回查 npm `latest=0.18.93`、`gitHead=dad5765540`，隔离安装
`nuwax-harness --version` 输出 `0.18.93`。配套适配器
`@nuwax-ai/nuwax-harness-acp-ts@1.2.79`（`dev@3ea833ee`，tag `v1.2.79`，GitHub Release
与 npm latest 均已确认）锁定引擎 `0.18.93`，包含后台早卡别名生命周期修复；隔离安装
同时得到适配器 `1.2.79` / 引擎 `0.18.93`。全仓 `cargo check --workspace --tests` 通过；
适配器 unit 2779/2779、`tsc --noEmit` 和 GitHub Actions `publish.yml` verify/typecheck 通过。
当前 Windows runner 机器：`192.168.31.54`（`C:\ci\act_runner\run-runner-fixed.cmd` 需保持
CRLF 并把 Git Bash 放在 PATH 前；`nuwax-ossutil` 装在默认 npm 全局前缀）。

**`v0.18.92` → `c397f100c6` 已发布（2026-12-18，Gitea 发布链，run 448）**：新增
`NUWAX_OUTPUT_CONTINUATION=true|false`（控制纯文本截断自动续写，默认关，与 nuwaxcode 对齐；
经 ACP 适配器原样透传）。六平台构建、verify artifacts、publish npm 一次通过（8/8）。回查 npm
`latest = 0.18.92`；隔离安装后 `--version` 为 `0.18.92`，`NUWAX_OUTPUT_CONTINUATION=yes` 启动即报
`Invalid NUWAX_OUTPUT_CONTINUATION value`，`=true` 被接受。内容为 v0.18.91 全部改动加本变量。
配套适配器 `@nuwax-ai/nuwax-harness-acp-ts@1.2.78`（`dev@10aa8544`，GitHub Release 已发，npm latest
1.2.78）锁定本引擎：`outputLimitExceeded` → `output_limit` 会话失败（legacy 客户端不再收到英文正文）、
failed turn 不伪造后台命令卡失败、AIR 早建工具卡（NW-566）。用 npm 上的 1.2.78 + 其锁定引擎对 MiMo
复验：命令条目前 ~0.3s 出现早建卡并同卡完成；输出超限为 `_meta.codex.sessionFailure.kind=output_limit`，
无英文正文。客户端 `release/v3.4.0@a73b48d6` 含本地化文案，尚未进 beta。

**`v0.18.91` → `05b7bd0920` 已发布（2026-12-18，Gitea 发布链，run 444）**：输出上限截断恢复
（rig 与原生 Responses 两线、纯文本续写 `features.output_continuation` 默认关）、结构化
`outputLimitExceeded` 错误、工具调用开始信号（§7.x 各节）。首次运行 `aarch64-unknown-linux-musl`
在构建工具下载阶段 `curl: (28) Failed to connect to cdn.kernel.org`（网络抖动，非代码问题），
其余五平台成功；在 Gitea 上重跑该 job 后六平台构建、verify artifacts、publish npm 全部成功。
回查 npm `latest = 0.18.91`，隔离安装后 `--version` 为 `0.18.91`；用发布制品对 MiMo 实网
`exec` 正常，app-server 已发出 `turn/toolCall/started|resolved`。配套：适配器 `dev@10e5bd1d`
（未发版，需 1.2.78）、客户端 `release/v3.4.0@a73b48d6`（只触发 CI）。tag 只推 Gitea。

**`v0.18.89` → `3678f5ac84` 取消、从未发布 npm，tag 保留不改写**：恢复构建时两个 Linux musl job
（x86_64 / aarch64）在 `install-musl-build-tools.sh` 下载 `libcap-2.75.tar.xz` 收到 404
（`mirrors.edge.kernel.org` 已下架该版本），其余四个平台构建成功、未进入 verify/publish。
修复为 `libcap 2.78`（`cdn.kernel.org`，更新 SHA-256，新提交 `a8638ba58d`）后改发 v0.18.90；
原始 tag 与 run 439 保留。

**`v0.18.90` → `a8638ba58d` 已发布（2026-12-15，Gitea 发布链，run 441）**：六个平台构建、
verify artifacts、publish npm 全部成功（8/8 jobs）；回查 npm `latest = 0.18.90`。内容为
v0.18.89 的改动加上 libcap 构建修复：
- Chat / Anthropic 工具定义不再输出 `strict:false`（§5.6 条目）；思考关闭意图三线统一、
  `NUWAX_DISABLE_THINKING`、声明档位不替用户选档、`thinking_inline` 拆分跟随实际参数；
  删除 genai 备用桥，rig 为唯一桥。
- Windows 私有桌面的窗口站名称查询加固：查询结果改为带阶段的 `Result`（取窗口站 /
  读 `UOI_NAME` / 校验返回值），首次 256 个 u16 不够、且错误码是 `ERROR_INSUFFICIENT_BUFFER`、
  所报长度合法时按系统报告的字节数扩容重读一次（上限 64 KiB，其他错误码、奇数、0、越界长度
  不重试，最多读两次），成功后只解析报告范围内的名称，要求末单元是唯一的 NUL、非空、合法
  UTF-16；最终失败只记一条警告（`logging::log_note`，含阶段、错误码、已提供/所需字节数、
  回退目标）后退回 0.18.88 的 `WinSta0`。为让 runner 进程里的警告可见，
  `LaunchDesktop::open_private` 多了日志目录参数。正常路径不变（只查询一次、拼实际窗口站）。
  证据见 `my-docs/windows-window-station-query-2026-12-14/` 与 §10 对应行。

配套适配器 `@nuwax-ai/nuwax-harness-acp-ts@1.2.75`（`6d87f818`）锁定本引擎，GitHub Release 与
npm latest 1.2.75 已发布；客户端 `v3.4.0-beta.14`（`b5b48afd`）内置该适配器并开放模型抓包改进，
五平台构建、29 个资产校验与 beta 同步成功。harness tag 只推 Gitea（未推 GitHub）；适配器与
客户端 tag 推 GitHub 既有远端。v0.18.89/90 的 release 记录提交在 tag 之后；当前无代码未发版改动。

**`v0.18.88` → `f0a81ea88f` 已发布（2026-12-13，Gitea 发布链，run 434）**：修复 Windows unelevated 沙箱在
SSH/会话 0 下 PowerShell 以 `0xC0000142` 退出（见下面第 6 条与 §10）。6 个平台构建、verify artifacts、npm
publish 全部成功；回查 npm `latest = 0.18.88`，隔离安装后 `--version` 为 `0.18.88`。**用正式制品复跑了验收**
（Windows 11 与 Windows 10 均经 SSH/会话 0，npm 安装后取缓存的官方二进制）：沙箱内 PowerShell 输出
`SHELL_START_OK`、whoami 正常、cmd 正常，只读限制在 PowerShell 与 cmd 下都生效（读得到、写被拒、目标文件未
生成）。macOS 上经 ACP 的真机三回合不变。配套适配器 `@nuwax-ai/nuwax-harness-acp-ts@1.2.74`（`f4350823`）锁定本
版本；Nuwax 客户端 v3.4.0-beta.10 起随包内置 1.2.74。tag 只推了 Gitea。

**`v0.18.87` → `cf030d5a43` 已发布（2026-12-13，Gitea 发布链，run 426）**：思考控制整套 + Chat 线内联
`<think>` 自动拆分 + rig 0.47.2。6 个平台构建、verify artifacts、npm publish 全部成功；回查 npm
`latest = 0.18.87`，隔离安装后 `--version` 为 `0.18.87`；经 ACP 驱动在 Qwen4 @ m10092 上用发布版引擎复跑
（首个响应原样，之后自动拆分）。配套适配器 `@nuwax-ai/nuwax-harness-acp-ts@1.2.73`（`d9aa9e07`）锁定本版本。

**发布后平台实测（2026-12-13，用 npm/OSS 上的正式制品）**：
- Linux x86_64（两台 Ubuntu 24.04.4）：gnu 与 musl 两个归档 gzip 与 `SHA256SUMS` 全对，`--version` 为
  `0.18.87`；npm 隔离安装（postinstall 选的是 musl 静态版）；三回合真机（Qwen4 @ m10092）首个响应原样、
  之后拆分；"思考中途调用工具"的脚本化响应顺序正确（reasoning → 工具调用 → reasoning → 正文）；
  `exec --json` 在只读沙箱里真实执行了 `echo 2+2`；适配器 1.2.73 经 stdio 三回合正常。
- Windows 11（26300）与 Windows 10（19045）：zip 完整、五个文件 `SHA256SUMS` 全对，`--version` 为
  `0.18.87`；npm 安装后 postinstall 下载了 msvc 二进制；三回合学习、"思考中途调用工具"、适配器 1.2.73
  三回合均正常；Windows 11 上经审批后真实执行了 `echo 2+2` 与 `whoami`——`whoami` 输出的是登录用户本人，
  即命令**不在沙箱里**运行（原因见下面第 3 条）。**Windows 沙箱本身没有被验证通过**，见第 3、4 条。
- 没有执行 `aarch64-unknown-linux-musl` 归档（x86_64 机器上没有 qemu），只校验了完整性。
- 实测发现（都不是 0.18.87 引入的）：
  1. **Ubuntu 24.04 默认设置下引擎起不了沙箱会话**。发行版默认
     `kernel.apparmor_restrict_unprivileged_userns=1`，`thread/start` 直接失败：`Codex's Linux sandbox uses
     bubblewrap and needs access to create user namespaces.` 发行版自带的 bwrap 带 AppArmor 配置所以能用，
     归档里自带的 bwrap 没有。同一台机器上 0.18.61、0.18.78、0.18.87 表现完全相同。放开该 sysctl 后一切
     正常（测试时临时放开，测完已恢复）。要用户放开 sysctl，还是归档附带 AppArmor 配置/改用发行版
     bwrap——待决定。
  2. Windows 归档的 `SHA256SUMS` 是 CRLF（Linux 归档是 LF）：Git Bash 的 `sha256sum -c SHA256SUMS` 会把
     文件名读成带 `\r` 而报找不到文件，去掉 `\r` 后全对。
  3. **默认配置下 Windows 的沙箱后端是关闭的**（`WindowsSandboxLevel` 默认 `Disabled`，要
     `windows.sandbox = "elevated"` 或 `"unelevated"` 才启用）。于是带文件系统限制的策略（如 `-s read-only`）
     没有后端可以依赖：无人审批时引擎保守地拒绝未匹配规则的命令（`rejected: blocked by policy`，所以非交互
     `exec` 里连 `echo 2+2` 也跑不了，与 PowerShell 无关）；有人审批时命令照常执行，但不在沙箱里——审批是
     唯一的闸门。同样的 `echo 2+2` 在 Linux 由 bwrap 兜底，白名单直接放行。
  4. **Windows 11 测试机上启用 `windows.sandbox = "elevated"` 后，沙箱内启动一律失败**：`Failed to create
     unified exec process: CreateProcessWithLogonW failed: 267`（目录名无效），与工作目录无关（`C:\`、
     `C:\Users\Public`、用户目录下都试过）；引擎随后要么升级成"审批后不带沙箱重跑"，要么失败。0.18.85 在
     同一台机器上完全相同，不是 0.18.87 引入的。原因没有查清：该机器的 `CodexSandboxOffline/Online` 账号
     存在且启用，但配置文件目录从未生成。重跑 `codex-windows-sandbox-setup.exe` 也许能修好，但会改动系统
     账号，没有擅自执行。另：启用 elevated 沙箱时引擎会重设这两个账号的密码（测试中已发生）。
  5. 新版 npm 的 install-scripts 预览会警告 `@nuwax-ai/nuwax-harness` 的 postinstall "not yet covered by
     allowScripts"；目前只警告、脚本照常执行。npm 以后若改成拦截，用户需要先
     `npm install-scripts approve @nuwax-ai/nuwax-harness`。

  6. **Windows unelevated 沙箱：引擎从 SSH/会话 0 启动时，沙箱内 PowerShell、whoami 等会初始化 USER32 的进程
     以 `0xC0000142`（STATUS_DLL_INIT_FAILED）退出，cmd.exe 正常。** 根因在
     `windows-sandbox-rs/src/desktop.rs`：私有桌面用 `CreateDesktopW` 建在**引擎进程自己的窗口站**里，而
     `lpDesktop` 写死成 `Winsta0\<name>`（第 218、254 行）。交互会话的窗口站恰好就是 WinSta0，所以桌面
     用户没事；从 SSH（或任何会话 0 的启动器）启动时窗口站是 `Service-0x0-<LUID>$`，这个名字指向一个不存在的
     桌面，子进程连不上桌面。与受限令牌无关，与只读限制无关。证据：
     - 同一制品、同一配置、同一用户和目录：两台机器（Windows 11 26300、Windows 10 19045）交互会话里沙箱内
       PowerShell 成功，SSH 下 `0xC0000142`；0.18.85 完全相同，不是 0.18.87 引入的。
     - 受控实验（引擎同款受限令牌 + 同款私有桌面 DACL，只变 `lpDesktop`）：SSH 下 `Winsta0\X` →
       `0xC0000142`；`<真实窗口站>\X`、只写桌面名、NULL 都成功；交互会话下四种都成功。
     **已修复并发版（v0.18.88，见 §10）**：`startup_name` 改为用调用进程实际所在的窗口站名拼
     （`GetProcessWindowStation` + `UOI_NAME`），读不到时退回原来的 `WinSta0`；只涉及 desktop.rs 两处
     （ConPTY 路径取同一个值）。官方 `origin/main`（`6837a0f914`）仍是写死的写法——不是我们引入的。验收
     （Windows 11 26300，MSVC debug 构建，从 SSH/会话 0 运行）：沙箱内 PowerShell 输出 `SHELL_START_OK`、
     whoami 正常；只读限制仍生效（PowerShell 与 cmd 读写对照）；app-server 默认 shell 的工具调用真实执行
     （`echo 2+2`，审批开/关都通过）；交互会话（WinSta0）行为不变。受影响的启动方式：SSH、服务、计划任务
     "不管用户是否登录都运行"、CI runner。ACP 适配器由桌面客户端启动，本来就不受影响。elevated 模式在
     SSH 下**仍然不可用**，但报错从 `CreateProcessWithLogonW failed: 267` 变成
     `timed out … connecting runner pipe-in`——还有独立于桌面名的问题，单独跟踪。

两条发版记录：
- **`v0.18.86` → `0f786d74c9` 已取消、从未发布 npm，tag 保留不改写**：Linux 三个构建在 vendor 预检失败——三台
  `linux-host` 的 vendor 目录停在 rig-core 0.47.0，没有跟进 `=0.47.2`（见
  [`scripts/gitea-ci/README.md`](scripts/gitea-ci/README.md)"vendor 目录有三份"）。按文档在开发机上
  `vendor-deps.sh` 重做、`sync-vendor.sh --check` 验证后换入三台（旧目录保留为 `ci-vendor.old-rig-0.47.0`）。
  重跑前 codex 又发现一处收尾边界的证据问题（只返回半个闭标签的回复不作废学习键），修复后改发 0.18.87。
  取消时 run 421 的 darwin-arm64 已完成并上传了 `v0.18.86` 的归档到 S3/OSS——没有对应的 npm 版本，无人会
  下载；要清理可删 `nuwax-codex/v0.18.86/`。取消 run 不会杀 runner 上的编译进程：本次在两台 Linux runner 上
  各清掉一个 `ppid=1` 的 `cargo build`（mac-mini 上没有残留）。
- tag 只在 Gitea 与本地；没有推到 GitHub（会触发 GitHub 的 release 链，与 Gitea 重复发布/OSS 覆盖）。
  `v0.18.85` 及更早的 tag 两个远端都有——是否补推由你决定。

正式版本 `v0.18.14` → `f82730975` 已发布（2026-10-23）：
[Release39792664843](https://github.com/nuwax-ai/codex/actions/runs/39792664843) attempt1、10/10 jobs success，
GitHub七个平台归档公开、OSS7/7、npm `nuwax-codex@0.18.14` / latest 已实际查询与隔离安装。
Mac ARM默认/显式home、Linux/Windows显式CODEX_HOME的实际初始化与metadata通过，正式Mac host stdio1/1、
正式制品ACP四组28/28；Intel CI制品经Apple Silicon上的Rosetta实际运行验证，不冒称物理Intel宿主。
`v0.18.13` 的前一 Release 已主动取消、从未发布 npm，原 tag 保留不改写。
macOS 使用当前标准 runner，musl 编译并行限制为 2；Rust/V8 继续从仓库固定版本与
可信配对清单读取。完整制品、首败与执行边界见
[发布记录](my-docs/rig-production-completion-2026-10-10/nuwax-harness-release-0.18.14.md)。
Release成功不改写旧完整Core CI三条nextest红，平台限制继续按§10维护，主线已收口。

**"publish npm 成功"必须回查（2026-11-24 起）**：npm 对 publish 先回 `202`，版本
还在传播时 npm CLI 就打印 `+ pkg@version` 并退出 0 —— 于是"CI 绿了但用户装不到"
可以真实发生。0.18.61 的发布就是这样：07:12:11Z 发布、07:14:16Z 才对 registry 可见，
中间 `npm view` 一律 404，重发同版本还会拿到
`409 Cannot publish over previously staged version`（那条 staged 记录属于正在转正的
本次发布，不是遗留垃圾）。现在 publish job 在 `npm publish` 之后会轮询
`npm view <pkg>@<version> version` 最多 15 分钟，只有真正可下载才判成功；失败时把
"传播延迟"与"悬空 staged 版本（需 npm 支持清理）"两种成因分别写出来。
注意：撤销 staged 版本需要**非 bypass-2fa 的 token**（granular access token 带
`bypass_2fa` 会被 `403 ... may not perform this action` 拒绝）。

**发布执行者：Gitea 优先（2026-11-13 起）**。GitHub 那条链的 `aarch64-apple-darwin`
在冷缓存 runner 上撞到单 job 6 小时上限被取消（run 43257256775），Release 与 npm
发布被跳过；同一天把 Gitea 侧补齐成可以独立发 npm：

- 构建矩阵仍是 6 个目标（2 darwin / 3 Linux / x86_64 Windows），每个 build job 在打完
  包后**同时**上传 S3（`ci-gitea/<version>/<target>/`，给内部下载用）与**阿里云 OSS**
  （`nuwax-codex/v<version>/nuwax-codex-<version>-<target>.<ext>`，npm postinstall 的
  唯一来源，布局见 `npm/bin/runtime.js`）。
- 新增 `publish-npm` job（needs `build` + `verify-artifacts`）：先逐个 HEAD 校验 OSS 上
  6 个平台归档都是 200，再 `npm/publish/update-base-package.sh <version>` + `npm publish
  --access public --registry=https://registry.npmjs.org`。顺序不可反：npm 同版本不可重发，
  先发布会留下装不上的版本。
- 需要的仓库 secrets（已写入 Gitea）：`OSS_ACCESS_KEY_ID`、`OSS_ACCESS_KEY_SECRET`、
  `NPM_TOKEN`（新版 90 天有效，过期需换）；S3 那套 `NUWAX_UPLOAD_*` 仍用于内部归档。
- **已知缺口**：`aarch64-pc-windows-msvc` 在 Gitea 侧关闭（`windows-host` 没装 VS
  ARM64 工具链），GitHub 才有。publish 校验 6/6 即可发布，但 Windows-on-ARM 用户会
  404；补齐工具链后把该矩阵项打开即回到 7/7。
- 并发度按宿主内存派生，但**必须按 OS 读内存**：Linux 读 `/proc/meminfo` 的
  `MemAvailable`（宿主还跑 gitea/容器，31 GB 机器常被占掉一半）、Darwin 用
  `sysctl -n hw.memsize`、Windows 用 `CIM Win32_ComputerSystem`。2026-11-19 把预算从
  “30 GB/单元、上限 3”下调为 **6 GB/单元、上限 4**：实测 rustc 常驻 1.5–3 GB，
  旧值让 31 GB/16 GB 机器单核编译 1.5–2 小时；可按 runner 用 `CI_CARGO_JOBS` 覆盖。
- **取消 run 不会杀 runner 上的编译进程**（2026-11-19 踩到）：`v0.18.55/56` 取消后，
  31 GB runner 上残留一个 `ppid=1` 的 `cargo build aarch64-musl`（跑了 2 小时），
  一直占着 target 锁，新 job 的 `bwrap` 空等 1 小时。取消/重发前先在该 runner 清理
  本仓库路径下 `ppid=1` 的 cargo/rustc：
  `ps -eo pid,ppid,args | awk '$2==1 && /cargo build|bin\/rustc /'` 后逐个 kill。
  注意只杀 `ppid=1` 的孤儿，正在跑的 job 的 cargo 有 job shell 作父进程。

**ACP 冒烟：真实会话验证配置透传（2026-11-20）**。改引擎侧环境变量（如
`NUWAX_IMAGE_*`）后，用适配器自带的 ACP 客户端起一次真实会话，确认变量确实
透传到 app-server 子进程、且非法值按预期 fail-fast。前置：适配器仓库
`npm install && npm run build`（`dist/index.js` 存在），本机引擎可执行文件路径
用 `NUWAX_PATH` 指过去（源码装即 `~/.nuwax-cargo/bin/codex`）。

```bash
cd fork-codex-acp-ts

# 反例：非法值必须在 initialize/session-new 阶段失败并点名变量
NUWAX_PATH="$HOME/.nuwax-cargo/bin/codex" NUWAX_IMAGE_MAX_COUNT=abc \
  node --import tsx examples/simple-client.ts --no-build < /dev/null
# 期望：RequestError: nuwax-harness process has exited with code 1:
#       Error: Invalid NUWAX_IMAGE_MAX_COUNT value "abc"; ...

# 正例：合法值下会话建立成功
NUWAX_PATH="$HOME/.nuwax-cargo/bin/codex" NUWAX_IMAGE_ENTRY_MAX_TOTAL_BYTES=50331648 \
  node --import tsx examples/simple-client.ts --no-build < /dev/null
# 期望：connected to @nuwax-ai/nuwax-harness-acp-ts <ver>
#       session <id> in <cwd>     （stdin EOF 后正常退出）
```

`--no-build` 复用已构建的 `dist/index.js`（示例客户端默认会先重新构建，冒烟时
没必要）；`< /dev/null` 让客户端在 `session/new` 后立即退出，适合无交互冒烟；
要手工发 prompt 就去掉重定向。更重的验证：`npm run test:acp-validation`（mock vendor
契约）、`npm run test:integration` / `test:e2e`（需真实网关）；客户端侧可导出
`NUWAX_*` 后启动 Nuwax 客户端，查 `NUWAX_LOG_DIR` 下 app-server 日志确认。

- workspace 版本恒为占位 `0.0.0`；npm 版本号来自 git tag（`v*` → release.yml，
  7 平台构建 → 阿里云 OSS 二进制 → npm publish；cargo bin 名保持官方 `codex`，
  npm 打包时主程序改名 `nuwax-harness`，postinstall 从 OSS 下载平台二进制到
  `~/.nuwax-harness-cache`）。旧命令 `nuwax-codex` 仅由 npm 层 JS 转发
  （`bin/nuwax-codex.js`，`package.json` bin 注册）提供兼容入口；
  **发布归档与平台分包不再附带 `nuwax-codex` 二进制别名**（2026-11-06 起——
  此前 zip 无硬链接语义，同一主二进制被完整复制两份，Windows 包白占 ~121 MB；
  tar.gz 侧原以 tar hardlink 免费携带，一并移除以统一语义）。下游按文件名解析
  二进制的脚本须改用 `nuwax-harness`（ACP `CODEX_PATH` 用
  `command -v nuwax-harness`）。
- 主程序 `--version`/`-V` 只输出版本号本身（如 `0.18.14`），不带官方的
  `codex-cli` 前缀；tarball 安装脚本 `install.sh` 的版本探测兼容新旧两种输出。
  实现方式是 `disable_version_flag` + 手动 `version` 字段（打印
  `CARGO_PKG_VERSION`），而**不是** clap 的自动版本标志——后者渲染
  `<crate name> <version>`，即 `codex-cli 0.0.0`。该实现曾在 2026-11-03 的
  529 提交合并中丢失（合并只留下 `version,`），2026-11-05 已按 `v0.18.19` 的
  原样恢复并加解析回归；源码构建因此显示裸 `0.0.0`，npm 制品显示裸 `0.18.x`。
- live-tests crate（`LIVE_VENDORS` + `.env.local` 凭据）按 厂商×桥×场景 矩阵跑
  真实请求；compact 场景已入 exec 矩阵（三线）。
- **用户可见文案改名须同批次协同客户端**（2026-11-09 起，§5.4）：错误 prose
  可以改，但机器判据只能是 `codex_error_info`；任何按字符串前缀匹配的客户端
  （如 iOS 输入上限分类器）必须同步改为读该字段，否则改名即漏判。

## 9. 差异未及之处

不能再把沙箱、审批、MCP、TUI 等整体标为与官方完全一致：后续已有后台模型选择、
退出清理、图片入口以及Linux沙箱deny等修复。self/thread-self/net家族deny现已
明确Fatal（不再静默失效），并不承诺可运行地拒绝任意per-pid视角。显式/dev分支
的初始缺席不等于不可重建，晚间复审的隔离修正与限定能力见最新复审记录。
当前补丁与未闭合安全边界
见 [ROADMAP.md](my-docs/ROADMAP.md) 和最新台账；补丁索引仍见 `my-docs/codex-review-prompt.md` §二。设计文档见
`my-docs/nuwax-home/`、`my-docs/anthropic-hosted-tools/`、
`my-docs/rig-responses-phase1|2/`。

## 10. 已知限制与历史修复

| 局限 | 坐标/依据 | 状态 |
|---|---|---|
| **工具循环保护曾上线，现已整体移除**（2026-11-30）。曾按"重复的确定性失败"计数，在第 5 次执行前拦截同类工具调用；复审另指出计数口径（逻辑响应 vs 工具调用）、注册表 LRU 淘汰与"终止让位于取消"三处问题 | 无（代码已 revert：`e5184a49f2`、`aa8845a736`、`31c32428de`、`991c5d6037` → 回退提交 `badba29927`、`f3aa191668`、`de94235b72`、`e45a3ddcb2`） | **已移除（2026-11-30）**：决定性理由是**无法与合法的轮询/监听区分**——模型反复检查同一个后台任务或进程状态时，行为与"卡死的循环"一模一样，按次数拦截误杀风险高于收益。回到上游行为，不在工具层内置循环检测。若将来要做，前提是能区分"等待外部状态变化"与"无进展空转"，那属于 goal 的 no-progress 审计（见 NUWAX-HARNESS.md 目标一节），不应在工具层按计数拦截 |
| **系统没有 CA 证书时，rig 桥建不出 HTTP 客户端，连 `http://127.0.0.1` 都失败**（已修 2026-11-24）。报错是 `rig http client build failed: builder error`，而且被掩盖：`ApiError::Transport` 属于可重试错误，core 重试 5 次后整轮静默结束、没有任何回复。根因：reqwest 0.13 的 `rustls` 特性用 `rustls-platform-verifier`，**在建客户端时就加载平台信任根**；系统没有 CA bundle（精简容器、裁剪发行版、`SSL_CERT_FILE` 指向不存在的文件）时 `build()` 直接失败——客户端是 http/https 通用的，所以纯 http 目标也建不出来 | `codex-rust-rig-bridge/src/client.rs`：新增 `bundled_roots_builder()`（`use_rustls_tls()` + `webpki_root_certs::TLS_SERVER_ROOT_CERTS` 逐张 `add_root_certificate`），平台根加载失败时回退到编译进二进制的 Mozilla 根；构建失败改报 `ApiError::InvalidRequest` 并写出修复命令（apt/apk/dnf 装 ca-certificates 或设 `SSL_CERT_FILE`），不再当作可重试的传输错误 | **已修（2026-11-24）**：明确**不关闭证书验证**——agent 会把 API key 与源码发往网关，关验证等于对中间人敞开；内置根仍然校验证书链，只是不依赖系统存储。上游 codex 默认走 `native-tls`（openssl 在握手时读系统 CA），所以没有"连 http 都建不出客户端"的问题；这是 fork 新增 rig 桥（reqwest 0.13）才引入的。测试：3 个单测（内置根能建出可用客户端、失败被归类为 InvalidRequest 且文案含修复指引、两种协议都能取到池化客户端）；`codex-rust-rig-bridge` 405 项除 5 个既有并发敏感失败（HEAD 同红、单跑通过）外全绿 |
| **`update_plan`（待办清单）默认关闭，需要时怎么开**（2026-11-27）。上游 0.152.0 把 `tools.update_plan.enabled` 改成 opt-in（openai/codex#41744），关闭时还会从提示词里剥离相关指引；本 fork 跟随上游默认值，但多给一个进程级开关，便于部署侧统一打开 | `utils/cli/src/config_override.rs`：新增 `NUWAX_UPDATE_PLAN=true|false`，seed 到 `tools.update_plan.enabled`。无 `CODEX_*` 别名（上游从未有该变量），非法值 fail-fast 并点名变量；显式 `-c tools.update_plan.enabled=...` 仍优先于环境变量（沿用既有 env < `-c` 分层） | **已实现**：本地实测 `NUWAX_UPDATE_PLAN=true` + MiMo 时模型确实调用 `update_plan`，终端渲染出 `→ reply` / `✓ reply`；不设该变量时同样的提示词下模型无工具可用。注意：清单是展示层，压缩后可能丢失，长任务的防漂移靠 goal（见 NUWAX-HARNESS.md 目标一节） |
| **`request_user_input` 在不可用的模式下仍然发给模型**（2026-11-30）。该工具只在 Plan 模式可调用，Default 模式与子代理线程调用会被 handler 拒绝，但上游把它无条件注册进模型可见清单，模型第一次提问就白烧一轮（`request_user_input is unavailable in Default mode`） | `core/src/tools/spec_plan.rs` 的注册处：按可调用性选择 `ToolExposure` —— 当 `root_capabilities_restricted` 或当前协作模式不在 `request_user_input_available_modes(features)` 时用 `ToolExposure::Hidden`（保持注册、不对模型暴露），否则沿用上游的 `DirectModelOnly`。用 `Hidden` 而不是干脆不注册，是为了让 mock/恢复路径仍能按名调用、旧提示词残留时还能拿到 handler 的说明性拒绝（而不是 "unknown tool"） | **已实现**。上游 issue [openai/codex#64530](https://github.com/openai/codex/issues/64530)（open，Backlog）确认了同一 bug；本 fork 的修法与之建议一致（只影响"是否展示"，`codex_protocol` 分类与重试不变）。实测：Default 模式 CLI 请求工具数 13 → 12；`tools::spec_plan::tests` 57/57、`model_runtime_selectors` 5/5 通过。**遗留（单独处理）**：`core/tests/suite/snapshots/` 里约 109 个快照列了该工具，需要逐个核对更新；且这批快照在 HEAD 上已因品牌改名 `codex_apps`→`nuwax_apps` 漂移而变红，必须先还基线再改快照 |
| **厂商 429/错误被压成一句状态码，看不到上游原文**（2026-11-27）。智谱 Coding Plan 的"5 小时额度用完"返回 `{"error":{"code":"1316","message":"已达到 5 小时使用上限…"}}`，用户只看到 `exceeded retry limit, last status: 429 Too Many Requests`，无法判断是模型侧拒绝还是 harness 自身故障 | `codex-api/src/api_bridge.rs`：429 分支在找不到 OpenAI 形状的 `type`/`code` 时，把 body 里的可读文本写进 `RetryLimitReachedError::message`（`protocol/src/error.rs`）并追加到 Display。提取顺序 `error.message` → `error.detail` → 顶层 `detail` → 顶层 `message` → `error.code`（`code: <code>`）→ `error.type`（`type: <type>`）；**结构化响应只取已识别字段，都取不到就只显示状态码**。解析失败且“声明了 JSON / 带 rig 截断标记 / 以 `{`、`[`、`"` 或 UTF-8 BOM 开头”任一成立的响应同样不回显（含被截断的 JSON 字符串），避免把网关回显的请求内容带给用户；只有非 JSON 响应（纯文本 / CDN HTML）才折叠控制符/空白并截断 300 字符兜底。**BOM 先剥离再解析**（2026-12-01 修复：此前带 BOM 的 JSON 解析失败后又落到原文回显，整段 body 含请求回显一起进了用户错误行）。其余 429 行为（重试次数、`codex_error_info` 分类）不变 | **已实现**：这是**有意反转**上游的隐私取向——原测试的夹具名就叫 `sensitive upstream detail` 且断言不回显。因为整条用户文案链（TUI / app-server `ErrorEvent.message` / ACP `additionalDetails`）都来自 `CodexErr::to_string()`，改 Display 一处即全链路生效。**不做厂商业务码映射**（后端可接任意模型，按码分类不可维护）；**不做脱敏**（原始 body 本就在桥接日志里）。实测：智谱 1316 形状 → TUI 与 ACP 客户端都显示完整中文原文；OpenAI `usage_limit_reached` 形状文案不变；空 body 保持原句 |
| **配置/诊断文本里的原始值被脱敏，掩盖了排障信息**（2026-12-01 已移除）。此前 fork 在配置错误消息、doctor 输出、命令展示里用 `<redacted>`/`mask_*` 遮盖取值（`invalid type: integer \`12345\`` 变成 `<redacted>`），排查"哪个字段配错"时只能反推 | `config/src/diagnostics.rs`：删除 `mask_type_error_values` / `redact_config_error_text` / `RedactedConfigError` 的遮盖逻辑，`Display`、`format_config_error`、exec/TUI 的 `eprintln!` 全部原样输出；`config/src/lib.rs` 去掉导出 | **已移除**：配置错误只由跑 CLI 的人自己看，打码把"哪个字段坏了"一起藏了起来。同批还移除了 rcoder（`ModelProviderConfig` Display、`redact_error_text`、`mask_url`、`redact_cmdline` 等）与 nuwax-client（`logRedact`、引擎日志尾部）的日志脱敏；**保留** CUA 的截屏隐私保护（命中密码框/锁屏时不上送）与上游 `redact_secrets` 的命令展示（改动会让 UI 直接显示明文凭据，需单独决定） |
| **技能只有「索引」，没有「使用说明」**（2026-12-01 修复）。上游把技能使用说明（Trigger rules / 渐进披露 / 不得把读技能委托给子 agent）由 `ModelInfo::include_skills_usage_instructions` 控制，该字段 `#[serde(default)]` 即 false，且 `vendor_catalog.rs` / `model_info.rs` 的构造器都写死 false —— 只有远程模型清单里标 true 的（内置目录仅 `gpt-5.5`）才注入。自定义 provider 的国产模型因此只看到「技能名 + 描述 + 短路径」 | `models.d` 的 `[defaults]` / `[provider.<会话 provider>]` 新增 `include_skills_usage_instructions`，并在 `manager::construct_model_info::apply_user_overlay` **统一应用**（catalog / vendor / unknown 三条路径都经过这里，所以目录里写 false 的条目也能被覆盖）。优先级：`[provider.<会话 provider id>]` > `[defaults]` > 目录字段；provider 用 `config.model_provider_id` 匹配（不是目录厂商 ID），该 id 经 `ModelsManagerConfig` 与 `ModelInfoOverrides` 往返携带。**同批修复三处既有断线**：① `models.d` 从未接线（解析并存入 `Config.user_overlay`，但 `resolve()`/`effort_table_for()`/`vendor_model_info()` 全传 `None` 或读内置 overlay）；② `ModelInfoOverrides` 往返丢弃 overlay 与 provider id，导致 step 级重建 config 后配置失效；③ rig 的档位校验调用 `effort_table_for(model, None)`，`[effort.<slug>]` 限制的档位请求仍会发出（改为 `effective_effort_table_for`，现在会在出站前拒绝）。全局注册从 `OnceLock` 改为 `RwLock`，App Server 运行期新建 `models.d` 后重新加载 config 即可生效 | **已实现**：每轮多约 2.5 KB 提示、工具集不变。刻意不走 `model_catalog_json`——整体替换 `ModelInfo` 会连带丢掉 `multi_agent_*` 等能力字段（实测 13→8 个工具）。显式 `$技能名` 本就注入正文，该开关补的是隐式选择与读取指引 |
| **默认外联面过大**（2026-12-01 起收窄）。审计发现三个入口在只有 `NUWAX_*` 配置时会走到默认 `openai` provider，`doctor` 在坏配置时还会主动探测 `chatgpt.com`；完整 `doctor` 每次查 npm；TUI 启动查 npm；`[feedback] enabled` 默认 true 会发 Sentry；npm 包装器在缓存缺件时于**运行期**下载 OSS | ① `doctor` 的 `load_config` 改走 `config_builder_from_parsed_overrides` + `model_cli_overrides`，与交互入口共用解析（含 env seed）；② 独立 app-server 启动改用与 `--print-startup-config` 同一个 `nuwax_launch_overrides`；③ `ConfigManager::load_non_project_config` 补 `env_seed_overrides`（TUI 内嵌 server 的 `account/read`/初始线程就靠它）；④ 删除 `default_reachability_plan`，坏配置不再回退公网探测；⑤ `doctor` 默认本地，新增 `--check-updates`，`--network-only` 只探有效端点，`--feedback` 与联网参数互斥；⑥ `check_for_update_on_startup` 与 `[feedback] enabled` 缺省 false；⑦ npm 包装器 `ensureBinary` 只读本地缓存、缺件报错，下载收进 `installBundle`（仅 `postinstall` 调用） | **已实现**。默认路径零公网请求；显式开关才联网。npm 形态不再"首次运行自动补下载"，依赖该行为的部署需预置 bundle（`npm rebuild -g @nuwax-ai/nuwax-harness` 或离线归档）。审计与验收矩阵见 `my-docs/network-egress-audit-2026-12-01/` |
| **ACP/独立 app-server 启动会因遗留企业登录态外联 OpenAI**（2026-12-02 修复）。`ConfigManager::update_managed_config_loader` 无条件构造托管 loader，而 `managed_config_bundle_loader` 在没有 `config_server` 时退回 ChatGPT 后端——于是「自定义网关 + 用户目录里一个遗留企业登录态」就让启动阶段去连 `chatgpt.com` 与 `auth.openai.com`，而用户并没有配置任何托管服务 | 只在两种情况下走托管路径：部署方显式配置了 `requirements.config_server`，或当前 provider 确实走 OpenAI 认证（`model_provider.requires_openai_auth`）。其余一律用 `CloudConfigBundleLoader::default()`（恒返回 `None`，不读盘也不联网）。**代价**：这类会话不再加载托管策略（含此前缓存的），因为加载它必须先认证——政企下发策略请走 `config_server` 或 requirements 文件，不要依赖 ChatGPT 登录态 | **已实现** |
| **桥接绕过应用网络策略，并跟随 307 把凭据发给第二地址**（2026-12-02 修复）。rig 与 genai 各自内嵌不同 major 的 reqwest 自建传输，策略只挂在 native 客户端的 `HttpClientFactory` 上，桥拿不到——托管拒绝规则拦住了 Native Responses，同一条请求却经 Rig Chat / genai Chat 到达被拒绝的网关；两个桥还都用 reqwest 默认重定向策略，网关回 307 就把**字节相同的请求体**（含 provider 凭据）发给 `Location` 指向的地址 | ① `ModelBridgeOptions.network_policy` 由 core 从 `http_client_factory.network_policy()` 填充（仅受管时携带），rig 的 `stream_via_rig_attempt` 与 genai 的 `bridge_impl` 在**任何字节发出前**对 `provider.base_url` 执行 `NetworkPolicy::acquire`；② 两个桥的传输都换成自定义重定向策略，只放行同源（scheme/host/port 全等）跳转，跨源直接 `error`。`NetworkPermit` 无 `Drop` 副作用，检查后不持有，只损失长请求期间的中途撤销追踪（下一次请求会重新检查） | **已实现** |
| **MCP server 名含中文等非 ASCII 字符时整台 server 起不来**（已修 2026-11-24）。报错 `Invalid MCP server name '图像服务': must match pattern ^[a-zA-Z0-9_:@/.-]+$`，但**配置解析阶段不校验**：`mcp list` 显示 enabled、看起来一切正常，直到会话里冒出一个失败的 `图像服务__startup` 工具调用才暴露——用户无法从那里反推到自己起的名字不合规 | `codex-mcp`：**注册、禁用规则、OAuth 凭据与 `mcp list` 一律以配置原名为身份**，`catalog.rs` 不再改写名字（改写会让两台不同服务器撞成同一个键，也会让上一版的 OAuth 查找键失效）；`start_server_task` 与 CLI（`mcp add` / `mcp remove`）用同一规则，只拦空名；`mcp login` 提示里的名字按需加引号，含空格的名称也能直接复制执行。模型可见的工具名在 `codex-mcp/src/tools.rs` 生成时净化（`sanitize_responses_api_tool_name`，非法字符转 `_`），并在冲突时追加 SHA1 短哈希、受 128 字符上限约束，因此中文名可以照常配置且不会互相合并。**升级注意**：0.18.71 按下划线净名保存的 OAuth 凭据 / 禁用清单需按原名重新配置。测试：`non_ascii_server_names_keep_their_configured_identity`、`disabling_a_non_ascii_server_name_disables_the_configured_registration`；`codex-mcp` 282 通过、`codex_apps_connector_metadata_is_preserved` 为既有失败（HEAD 同样红） |
| **模型请求/响应抓包，用来判定「网关到底发没发正文」**（2026-11-27）。`CODEX_RIG_REQUEST_CAPTURE_FILE` 只记请求，日志库记的是 rig 解析后的视图，两者都答不了这个问题 | `NUWAX_RIG_WIRE_CAPTURE_DIR`（旧名 `CODEX_RIG_WIRE_CAPTURE_DIR` 仍可用）在传输层每次 HTTP **尝试**落一份证据：`<dir>/<millis>-<pid>-<seq>/0001-<protocol>.request.json` / `.request.body` / `.response.sse`。运行目录 0700、文件 0600 且独占创建（不复用已有路径）；捕获点在重试循环内，429 后重试成功的请求会同时留下失败那一跳；单次响应上限 64 MiB，超限告警后停止。Windows 无 mode 位，文件继承运行目录 ACL；因此运行目录在创建后会把 DACL 替换为**仅当前用户**一条 ACE 并设为 PROTECTED（不再从父目录继承宽松条目；2026-12-01 修复，此前典型用户目录下 `Users` 组可读），设 ACL 失败则删除目录而不是留下可读的 | **已实现**（本地调试用，默认关闭） |
| **发布包不带 ripgrep，`search` 只能用系统 rg**（已修 2026-11-24）。根因不是合并丢失，而是**打包器从没采纳上游的"包布局"**：引擎的 `CodexPackageLayout::from_exe` 只在可执行文件所在目录名为 `bin`/`codex-resources` 时才认包，或（Windows 专有）在可执行文件旁读到 `codex-package.json`；我们的发布包是扁平布局（`nuwax-harness` 在根、无元数据），于是 `package_layout = None`、`path_dir` 恒空，引擎**根本不去看** `codex-path/rg`。对照实验（同一二进制、同一 rg 文件）：扁布局 `⚠ search could not be verified`，摆成官方布局立刻 `✓ search file exists (bundled, …/codex-path/rg)` | `install-context/src/lib.rs::CodexPackageLayout::from_exe`（去掉元数据分支的 `#[cfg(windows)]`，任何平台只要元数据点名了该可执行文件即认包）、`.github/scripts/package_nuwax_release.py`（产出 `codex-package.json` + `codex-path/rg`，并按需缓存下载 ripgrep 14.1.1） | **已修（2026-11-24）**：发布包现在自带 `codex-package.json`（`layoutVersion/entrypoint/resourcesDir/pathDir`）与 `codex-path/rg`；二进制仍在包根，因此 npm 启动器、`install.sh`、客户端都**不需要改**（无迁移风险）。aarch64-linux-musl 例外：上游只有 glibc 版 rg，塞进静态包会在纯 musl 主机上从"回退系统 rg"退化为"必然失败"，故该目标不塞 rg 但保留元数据。测试：`install-context` 新增扁平布局识别 2 例；打包 6 例（含"无官方 musl rg 的目标仍自带元数据但不塞 rg"）；真机 A/B 见上 |
| **Ubuntu 24.04+ 沙箱起不来**：`bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted`。原因是 24.04 默认 `kernel.apparmor_restrict_unprivileged_userns=1`，非特权 userns 被 AppArmor 挡掉；实测同机 `unshare -Ur true` 与系统自带 bwrap 同样失败 | `bwrap`（上游资产，见 `codex-rs/bwrap` 与 `npm/bin/runtime.js` 的 Linux 文件清单） | **上游同源问题，非 fork 缺陷**：2026-11-24 在 31.23（Ubuntu 24.04）实测官方 `@openai/codex@0.172.0` 与我们 0.18.60 报**一字不差**的同一错误。规避：临时 `--dangerously-bypass-approvals-and-sandbox`，或给 bwrap 装 AppArmor profile / 放开该 sysctl。待补：`doctor` 里加这一条检测并给指引 |
| **Chat 线偶发整轮失败：`Invalid Rig tool call: arguments must be a JSON object`**（已修 2026-11-24）。模型偶尔把工具参数发成非对象文本（截断的对象、或整段补丁当自由文本），rig 把它放进 `ToolCall.function.invalid_arguments`（**原文保留**），桥原本直接 `ApiError::Stream` 终止整轮，用户看到 `Reconnecting… 5/5` 后本轮报废 | `codex-rust-rig-bridge/src/response_tools.rs::PendingTools::complete`：有 native item 时不再报错，改为①自定义工具（`apply_patch`）把原文当作 `input`（其输入本就是自由文本）②函数工具把原文原样作为 `arguments` 下发，由 core 的解析失败转成 `FunctionCallError::RespondToModel`，模型可在同一轮内修正重试。rig 自身已复原"双重编码的 JSON 字符串"（`ToolFunction::parse`），故到达此处的都是真正非对象文本 | **已修（2026-11-24）**：MiMo chat 线实测 3 次里 1 次触发、与架构/libc 无关（macOS arm64 同样复现）。新增 4 个单测钉住契约（原生 item + 坏参数不再终止、截断对象原样下发、补丁文本成为 custom input、自由文本原样下发），并改写旧的"必须报错"断言；`cargo nextest -p codex-rust-rig-bridge` 除 5 个既有并发敏感失败（HEAD 同样红，单跑通过）外全绿 |
| **Linux npm 默认从 gnu 改为 musl**（2026-11-24）：gnu 制品链接构建宿主的 glibc，runner 升级到 24.04/26.04 后地板从 2.35 悄悄升到 2.39/2.43，Ubuntu 22.04 用户 `npm i -g` 装到的是跑不起来的包 | `npm/bin/runtime.js::getTargetTriple`、`scripts/test_nuwax_npm_package.mjs` | **已修（2026-11-24）**：Linux x64 一律 musl，`NUWAX_LIBC=gnu` 显式回退（需要 glibc NSS 的域机器）；ACP 适配器与 Electron 客户端本就 musl 优先，仅 npm 入口滞后。真机验证：31.23（linux/x64，glibc 2.39）默认解析为 `x86_64-unknown-linux-musl`；契约测试 8/8；musl 制品在 Alpine、Ubuntu 24.04、麒麟 UOS 均实跑通过 |
| 显式 `:danger-full-access` 命令曾被同 profile ID 的 Ask preset 抢先匹配，跳过确认 | `tui/src/chatwidget/permissions_menu.rs`；`15283cc98` | 已修：profile-id 入口选 canonical full-access，显式 on-request 与两 reviewer 仍先确认；Ask 菜单既有语义保留，权限模块 49/49 |
| Windows legacy 沙箱 workspace-write **不约束既有文件删除**（内核 WRITE_RESTRICTED 不覆盖 DELETE 权位，diag1-7 证据链见台账 §6.57；显式 deny-write 路径有 DENY ACE、删除受保护）。运行时降级有 WARNING 日志；完整删除约束需 elevated 后端 | `windows-sandbox-rs/src/unified_exec/backends/legacy.rs`、台账 §6.57 | 用户决策 B+警告（2026-10-22），上游继承问题不再扩fork补丁面 |
| **Windows 沙箱：引擎从 SSH/服务/会话 0 启动时，沙箱内 PowerShell、whoami 等会初始化 USER32 的进程以 `0xC0000142`（STATUS_DLL_INIT_FAILED）退出，cmd.exe 正常**。根因（上游同样存在，`6b3d82daca` #14400 起）：私有桌面用 `CreateDesktopW` 建在引擎进程自己的窗口站（非交互会话是 `Service-0x0-<LUID>$`），`lpDesktop` 却写死 `Winsta0\<name>` | `windows-sandbox-rs/src/desktop.rs`（`open_private`、`prepare`） | **已修（2026-12-13，v0.18.88）**：`lpDesktop` 用调用进程实际所在的窗口站名拼（`GetProcessWindowStation` + `UOI_NAME`），读不到时退回 `WinSta0`。交互会话下拼出来就是 `WinSta0`，行为不变。验收与证据见 §8 第 6 条。**查询加固（2026-12-14，未发版）**：0.18.88 的查询固定 256 个 u16、任何失败都静默变成 `WinSta0`；现改为带阶段的 `Result`，仅当错误码为 `ERROR_INSUFFICIENT_BUFFER` 且所报长度合法时按所需字节扩容重读一次（上限 64 KiB，其他错误与异常长度不重试、不无界分配），校验末单元为唯一 NUL、非空、UTF-16，失败只记一条警告（`stage=… error=… provided=… needed=…` 与回退目标，写进沙箱日志 `<NUWAX_HOME>\.sandbox\sandbox.<日期>.log`；elevated 路径由 runner 记到其 `codex_home`）。单测 7 个新增场景（一次读取、扩容重读、各阶段失败与最多两次读取、非缓冲不足不重试、异常长度、非法返回值含 `W\0X`、错误文案、回退仅一条警告）；Windows 11 26300 原生 `cargo nextest -p codex-windows-sandbox --lib` 282/284，2 个失败与基线 `dac48eacf2` 同红同位置（elevated 用例在 SSH 下、legacy 删除用例为上游继承限制）。真机对照 0.18.88：Windows 11 26300.10251（SSH/会话 0 与交互桌面 WinSta0）、Windows 10 19045.6466（SSH/会话 0），候选 debug 构建 SHA-256 `ce1733d9…2b65`，unelevated + read-only 下 PowerShell/cmd/whoami 退出码 0、读成功、新建与覆盖被拒、日志无窗口站警告——与 0.18.88 结果一致。**未覆盖**：真实触发回退的场景（无法在真机上让 `GetProcessWindowStation`/`UOI_NAME` 失败），回退可见性只由注入失败的单元测试证明；elevated 后端在 SSH 下仍不可用，本次未动 |
| **Chat/Anthropic 工具定义曾把 `strict:false` 回填进模型可见的 prompt**（2026-12-15，未发版）：Codex 工具声明带 `strict:false`，`request_tools.rs` 收进 `ToolMeta.strict`，`transport.rs` 对 Chat/Anthropic 原样写回；vLLM 会把工具定义渲染进 chat template，m10092 的 Qwen4 因此更频繁地把无标签推理直接写进 `content`，同模型通过 nuwaxcode（opencode/AI SDK，不写 `strict` 字段）不会 | `codex-rust-rig-bridge/src/transport.rs`（Chat/Anthropic 只在 `strict == true` 时写该字段，false 省略/删除；Responses 透传不动）；[vLLM #52741](https://github.com/vllm-project/vllm/issues/52741) 同类报告 | **已修（2026-12-15，未发版）**：tests/wire 断言 false 不再出现在 `tools[].function`/Anthropic tool 上、true 保留；真网关 m10092 重放 8 次带 false 的 harness 请求 5 次混思考，去掉后 4 次全干净；llama.cpp 部署同模型两种都干净；证据见 `my-docs/rig-chat-strict-false-plan-2026-12-15.md` |
| Chat/Anthropic 输出预算可通过 provider.max_output_tokens 配置；Anthropic 未配置时仍默认 16384，Responses typed HTTP/WS、Rig passthrough 与预算已采用该字段 | `codex-rust-rig-bridge/src/stream.rs`、`client.rs` | 三协议已接线；验收见 `provider-request-controls-2026-10-03/tasks.md` |
| 无 Anthropic prompt caching（`cache_control`） | 已实施（2026-10-26）：provider 级 `anthropic_prompt_caching` opt-in；rig 0.45 手动断点（末工具/system 尾/末消息，ephemeral 5m）+ 桥的 agent 断点（多轮时标记上一轮结束处，`CachePoint::Messages(倒数第二)`）；默认关、字节不变 | **GLM 实网已验证**：两轮会话 turn2 命中 11,008 cached tokens（修复 agent 断点前为 0）；其他网关按矩阵待验 |
| 普通 TLS 客户端复用且请求头按轮注入；自定义 CA 仍专用构建 | `codex-rust-rig-bridge/src/client.rs`、`transport.rs` | 取消与连续工作流已有定向/实网证据；本次 main 合并后重新验收受影响部分 |
| 搜索来源身份、恢复上限、混合轮配对已入库；厂商能力仍分别受限 | `hosted_replay.rs`、`hosted_replay_budget.rs`、`model_output_projection.rs` | 离线 wire 与真实厂商证据分开，不能把 GLM 搜索支持扩大至 MiMo/Step |
| 病态网关"HTTP 200 + 非 SSE JSON 错误体"两线均 EOF 丢体 | `sse.rs` EOF 路径；三家目标厂商 live 未见此行为 | 已知边界（可选加固：EOF 时附 body 摘要） |
| **Anthropic 线 `effort=none` 时发送 `thinking:{"type":"disabled"}`**：Anthropic 现行契约在 Opus 5.5 / Sonnet 5.5 上对该值**一律 400**（Opus 5 仅 effort≤high 接受），GLM 网关有同类规则（`1210 该模型始终思考，不支持关闭思考；请使用 low、high 或 max`） | 原坐标 `transport.rs:254` / `stream.rs:397` / `convert_request.rs:295` 均已随下一条修复移除；现由 `reasoning_effort.rs` 的三条线决策决定（2026-12-14）：未声明时省略 `thinking` 并提示，显式 `reasoning_can_disable = true` 才发 `thinking: disabled`，显式 `false` 在发请求前拒绝 | **用户决策：不在引擎里静默改写**（2026-10-29）。正解是按文档**省略 `thinking` 并把 effort 降到 `low`**，但这类跨网关差异**应由环境变量显式设置**（原计划 `NUWAX_ANTHROPIC_THINKING_MODE` 由 `reasoning_can_disable` 的声明取代，2026-12-14），而不是桥在背后黑盒兼容——静默改写会让"用户配了什么"与"线上发了什么"不一致，问题只能从抓包反推 |
| **GLM 的 effort 档位，与"200 不等于被采纳"**：官方文档 (concept-param#reasoning_effort) 写明 GLM-5.3 / GLM-5.3-FLASH / GLM-5.3-FLASHX **仅支持 max / high / low**;GLM-5.2 支持七档，且 low 与 medium 映射为 high、xhigh 映射为 max、none 与 minimal 放弃思考。我们桥把 Codex medium 映射为 Anthropic medium(convert_request.rs:295)，对 GLM-5.3-Flash **不是真实档位** | convert_request.rs:295;NUWAX-HARNESS.md 档位表 | 实测(2026-10-29，官方 Anthropic 端点):output_config.effort 取 low/medium/high/xhigh/max/minimal/ultra/none **全部 200**，含任何 GLM 档位表里都没有的 minimal 与 ultra——**该端点不校验 effort 取值**，所以 200 只说明请求被接受、**不说明档位被采纳**。1210 因此无法用我们的请求形态在该端点复现(疑为代理上游不同)，但"发了 medium 却拿到 high 或默认档"这种**静默语义偏差是真实存在的**:请用 NUWAX_MODEL_REASONING_EFFORT 选模型真实存在的档位。**已修(2026-10-29)**:effort 改走 rig 的类型化通道(见下条)，不再裸注入 body |
| **effort 曾绕过 rig 的校验通道，裸注入 body**：rig 对 `reasoning` 有完整的按模型校验（`ReasoningSupport::Listed { levels, can_disable }`，默认策略`OnUnsupported::Error`，在编码请求时就拒绝），但桥为了控制线值把 `output_config.effort` 与 `thinking:{"type":"disabled"}` 直接插进序列化后的 body（`transport.rs`），类型化通道一个字段都没设——等于把 rig 这门关整个绕掉。于是"模型不接受的档位"与"不能关闭思考的模型被关思考"都不会在本地失败，只能靠网关自觉；而 GLM 的 Anthropic 端点不校验 effort（见上一条），medium 被静默按 low 执行，排查只能靠抓包 | `codex-rust-rig-bridge/src/reasoning_effort.rs`（新增）、`convert_request.rs`（改设 `completion.options.reasoning`）、`client.rs::build_anthropic_model`（按 provider 声明的档位绑 `ModelSpec`）、`transport.rs`（删除两处裸注入）、`utils/cli/src/nuwax_env.rs`（`NUWAX_REASONING_EFFORT_LEVELS`） | **已修（2026-10-29）**：effort 走 rig 的类型化通道，provider 可用 `NUWAX_REASONING_EFFORT_LEVELS`（或 `model_providers.<id>.reasoning_effort_levels`）声明模型真实档位；档位词表直接用 rig 的 `Effort` 反序列化器读，不自己维护副本（rig 自己读厂商目录也是这么做的，`rig-core/src/catalog/row.rs`）。声明后，选了模型没有的档位、或对始终思考的模型关思考，都在**请求发出前**失败（测试断言本地服务器一个请求都没收到）。不声明则保持修复前的宽松行为。注意绑 `ModelSpec` 会让 rig 把它当能力权威：其默认 `input.image=false` 会丢图片，但 Anthropic 线的图片命名规则为 `None`（`is_none_or` 短路），spec 的 modalities 不被读取——已用测试钉住（带图请求在绑定后仍完整到达）|
| **Chat 线的 effort 仍是裸注入，档位校验由桥自己做**：`wire_api = "chat"` 的 `reasoning_effort` 仍作为 raw body key 发出，没有走 rig 的类型化通道  | `codex-rust-rig-bridge/src/convert_request.rs`（Chat 分支的 `params.insert("reasoning_effort", …)`）、`client.rs::build_chat_model`（facts 保持不绑定）、`reasoning_effort.rs::check_declared`（桥自己的档位门）、`stream.rs`（解析一次，两条线共用）  | **已修（2026-10-30）**，但** deliberately 不用 rig 的类型化通道**：rig 的 `Rewrite::OutputCapRename`（`completion/options/merge.rs`）在 `reasons(facts, model) == Some(true)` 时把 `max_tokens` 改名为 OpenAI 专有的 `max_completion_tokens`，而同一个 `reasons()` 正是类型化通道打开的——rig 把"要不要校验 effort"和"输出上限拼哪个字段"耦合在了一起。兼容网关（GLM/MiMo 等）不认 `max_completion_tokens`，配好的输出上限会**静默失效**；而未绑定 facts 时 `reasons()` 回落到按模型名判断，对网关模型返回 `None` 从而不改名——rig 正是为此把该重写限定到模型（"this same wire reaches compatible servers"）。只要给 Chat 绑 spec，改名必然触发。**所以档位门由桥自己下**：规则本来就是我们的（档位表是我们的配置），词表仍然是 rig 的（过 `Effort` 反序列化器读），拒绝点仍然在请求构建之前。已用测试断言：声明档位后 Chat 选 `medium` 会被拒且本地服务器一个请求都没收到，而合法档位的 body 与未声明时逐字节一致 |
| **上下文窗口溢出曾直接硬报错，不自动压缩（长会话废掉）**：采样阶段收到 `ContextWindowExceeded`——三方网关的拒绝体（GLM `1261 prompt is too long`，fork 在 `api_bridge.rs` 映射）或桥层字节预算闸门（`wire_budget.rs`）——turn 循环里本有"压缩一次→重试一次"的恢复臂，但其守卫要求 guardian 本地检查才插的 `ExhaustedReviewBudget` 标记，两条三方常态来源都不带 → 落入通用错误臂硬报错。事前同样有缺口：轮前压缩判断只看**上一轮已报用量 vs 阈值**，看不到本轮待加入输入，单轮大输入（实测每轮 16.3 万 token 对 10 万余量）一步跨过阈值与网关真实上限（实测 GLM-5.3-Flash：81.5 万 token 通过、约 98 万被拒，真实窗口 ~1M）。fork 没有自家模型，网关拒绝是常态错误源，upstream 的"自家标记才恢复"是其官方模型前提的残留 | `core/src/session/turn.rs`（新增恢复臂：无 marker 的采样阶段溢出同样压缩一次重试一次，复用既有每步一次的有界标志；`run_pre_sampling_compact` 接入 pending 估算）、`core/src/session/context_window.rs`（`pending_input_reaches_limit`：待加入输入**只对齐完整窗口上限**，不叠加操作者软阈值——软阈值跨过只会把压缩延迟到下一轮边界检查，真实窗口才是会致死的线；未显式设软阈值时派生阈值=完整窗口，两道同时守住）、`core/src/context_manager/history.rs`（`estimate_user_input_token_count`，guardian 闸门同款粗估，图片按 resized 地板） | **已修（2026-11-02，两面）**：①事后——网关拒绝/桥层闸门/guardian 本地三类来源一律触发"压缩一次、重试一次"（有界：每步一次，压缩失败即原样报错；压缩被禁用时维持硬报错）；②事前——轮前判定把本轮输入的逐项估算计入完整窗口，防单轮跳步（窗口未配置时该机制不生效，由①兜底）。压缩请求自身被拒由 upstream 的 trim 循环（`compact.rs` 溢出→丢最老一条→重试）自愈，已有 HTTP 体场景测试钉住。测试：3 个集成场景（拒一次→压缩→重试成功；持续拒绝→有界报错；pending 触发预轮压缩先于采样）+ 判定/估算单测；发版前另以多轮堆叠脚本对 GLM 真网验收 |
| **自动压缩派生阈值 90%→80%,显式值不再被 90% 封顶**：upstream 的派生默认(90%×窗口)同时充当一切显式值的封顶(`min(显式, 90%×窗口)`)——三方网关场景两处不合适:①网关为输出留预留(实测 GLM 1M 窗口在 ~95-98 万拒),90% 触发线距拒绝线只剩 5 万余量,一轮大输出即穿;②压缩请求自身带全量历史,90% 触发时压缩请求贴近网关上限,实测被 1261 拒、靠 trim 丢史自愈。另外用户设 950k 会被静默钳到 900k(违反 fail-fast) | `protocol/src/openai_models.rs::auto_compact_token_limit`(派生 8/10;显式值权威不封顶)、`models-manager/src/model_info.rs`(显式值越过 full-window 线时告警不钳制) | **已修(2026-11-02,方案 B)**:未配置的模型(fallback/无显式值目录模型)按 80%×窗口触发;显式值(目录或用户)直接生效——官方目录模型的显式值均 ≤90%,**行为零变化**;>90% 的显式配置从静默钳制变为生效+必要时告警。显式值 ≥ 窗口×有效百分比(full-window 线)时 warn 一次提示"常规压缩不会先于兜底触发"。测试:单测四态(80% 派生/≤90% 不变/>90% 解封/窗口未知)+ 更新一个依赖旧封顶的断言;compact 全套回归 |
| **厂商模型元数据目录(models.dev 快照 + overlay + models.d)**:三方模型此前走 fallback 占位(272k 窗口/95%/Text 工具面),十余处行为与目录模型不一致(轮内转向拒、审阅预算钳 128k、图片不入审阅等)。Spec 见 `my-docs/vendor-model-catalog-plan-2026-11-02.md`(2026-11-02 四项决策:逐字段深合并/仅实证档位/维持隐藏/200KB) | `models-manager/vendor/catalog.json`(白名单 15 厂商快照,`scripts/refresh_vendor_catalog.py` 幂等生成+锚点校验,运行时零网络)、`vendor_catalog.rs`(解析/小写索引/同 slug 消解:别名>套餐>最大窗口+告警)、`model_info.rs::vendor_model_info`(命中=目录待遇,`used_fallback=false`)、`MetadataSource` 枚举与窗口四态(vendor/fallback 显式全额+向上告警;官方维持 upstream 钳制)、`core/config::load_user_models_overlay`(`$NUWAX_HOME/models.d/*.toml` 逐字段深合并、fail-fast 点名)、桥内档位目录默认(未声明 `reasoning_effort_levels` 时回落目录表;逃生口 `model_providers.<id>.ignore_catalog_effort_levels`,默认 false 不序列化)、doctor 窗口行标来源 | **已实施(2026-11-02,T1-T5;e2e 实证)**:零配置 GLM-5.3-Flash(用户拼写大小写同命中)→ 目录 1M 窗口与 80% 阈值;`medium` 发送前被目录档位门拒(原需手配 NUWAX_REASONING_EFFORT_LEVELS);逃生口回退宽松;models.d 坏文件 fail-fast;快照 165KB。已知边界:NUWAX_* 环境组的逃生口暂无 env 种子(用 config.toml provider 或 provider 档位显式配置),models.d 的窗口/百分比经 models-manager 生效;**models.d 档位表当前不进请求期档位门**(桥只读 committed overlay,等价做法是用 provider 级 `reasoning_effort_levels` 显式配置)——已记 T7 跟进。T6 剩:全量 §9 组合验收与文档 |
| **品牌残留清扫与旁路功能禁用(2026-11-03 审计)**:另一 agent 全量审计(`my-docs/brand-residue-audit-2026-11-03.md`)后三批清理——①P0 模型可见(ToolSearch 描述/transcript 任务前缀/目标文件前缀/网络代理拒绝);②P1 用户可见 ~100 文件(exec 横幅/TUI 命令与提示/CLI 帮助/doctor/login/core/protocol/config;含 `exit_summary` 重连命令 `codex`→`nuwax-harness` 的功能性修复);③P2 日志与主目录可见文件名。**决策项落地**:#4 pets 禁用(命令提示禁用 + CDN 拉取 bail);#5 官方公告 tip 拉取禁用(prewarm 直接置 None,不再访问 raw.githubusercontent.com/openai/codex);#6 TUI 自更新提示禁用(原本引导装 @openai/codex);ChatGPT Plus 升级 URL 从用户错误中移除。**MCP 名称替换**(无历史兼容负担,用户确认):`codex_apps`→`nuwax_apps`(常量 `CODEX_APPS_MCP_SERVER_NAME`→`NUWAX_APPS_MCP_SERVER_NAME`,`mcp__codex_apps__*`→`mcp__nuwax_apps__*`,128 文件)、`codex_tui`→`nuwax_tui`(MCP namespace)、`list_mcp_resources`/`list_mcp_resource_templates` 默认 server `codex`→`nuwax-harness`、rate-limit `limit_id` 同步。红线全保:模型名/URL(拉取禁用处的常量除外)/`CODEX_*` 环境变量/`codex.*` 遥测族/二进制名/`<codex_internal_context>` 标签族/`:codex-followup` 等输出协议(专项待定) | `tui/src/tooltips.rs`(公告禁用)、`tui/src/chatwidget/slash_dispatch.rs`(pets 禁用)、`tui/src/pets/asset_pack.rs`(CDN bail)、`tui/src/update_prompt.rs`(更新提示禁用)、`codex-mcp/src/mcp/mod.rs`(服务器名常量)、`core/src/tools/handlers/mcp_resource/*`(默认 server 名)、以及品牌批量清单(见审计文档 §3) | **已实施(2026-11-03)**;复扫 tui/cli/exec/core 归零(审计脚本 `scripts/brand_audit.py`);workspace --all-targets 0 错误;测试断言同步(device_code 警告、usage-limit、strict_config);`codex.*` 遥测事件名/tracing 字段在批量误伤后逐一还原。**仍未动**(专项):`<codex_internal_context>` 标签、`:codex-followup`/`codex-file-citation` 输出协议、`CODEX_SESSION_ID` shell 变量、originator/UA(OpenAI 认证线) |
| **origin/main 大合并(529 提交,2026-11-03)后 fork 集成点重接线**:合并取上游结构性重构(`ModelOrigin`/`CatalogModel` 取代 `used_fallback_model_metadata`/`MetadataSource` 字段、Prompt 按值、Cow 输出截断等),fork 逻辑随之迁移——`MetadataSource` 枚举删除,fork 的 vendor 来源并入 `ModelOrigin::Vendor { provider }` 常驻 provenance(该枚举因此去掉 `Copy`);`with_config_overrides` 恢复窗口四态/ratio 派生/绝对值告警/tool_search 三态(签名加 origin 参数);`construct_model_info` 恢复 vendor 目录插入(官方目录之下、fallback 之上);`core/config` 恢复 `models.d` 加载、`model_auto_compact_ratio`/`tool_search_enabled`/`user_overlay` 三字段与 `to_models_manager_config` 填充;`turn.rs` 恢复溢出双向修复(`estimate_pending_input_tokens` 轮前臂 + `fork_overflow_recoverable` 采样后臂,与 upstream 新增的 guardian 预算臂互补);`is_first_party`/`provider_id` 盖章恢复(改在 `merge_configured_model_providers` 终点盖,避开 GCP override 的 `default()` 比较陷阱),`deserialize_model_providers` 恢复 `ignore_catalog_effort_levels` 逃生舱提取;`local_model_messages(slug)` 身份渲染三件套恢复;品牌批量替换以三方补丁重放找回被合并覆盖的 ~130 处(命令引用/自称/`codex_apps`→`nuwax_apps` 全树改名/`bin_name`),ChatGPT Plus 升级 URL 二次移除;telemetry 零旁路(statsig→none、DEFAULT_ANALYTICS_ENABLED=false)与 pets/公告/自更新禁用经核验在合并中存活 | `protocol/src/openai_models.rs`、`models-manager/src/model_info.rs`+`manager.rs`+`vendor_catalog.rs`、`core/src/session/turn.rs`+`config/mod.rs`、`model-provider-info/src/lib.rs`+`merge_configured_model_providers`、`config/src/config_toml.rs`、`app-server/src/config_manager.rs`、品牌重放清单(89 文件) | **已重接线(2026-11-03)**;另:合并曾把 `rust-toolchain.toml` 解析为上游的 1.95.0,**已回钉 fork 的 1.99.1**(rig-core 0.45 的 MSRV 是 1.97.1,上游不用 rig 可以钉 1.95.0,fork 不行——此文件冲突永远取 fork 侧)。编译 `--workspace --all-targets` 0 错误;回归:workspace 全量 24772/24810 过,余 38 失败逐一核验——5 个截断测试按 fork 图片管线适配后 31/31 绿;tui 2 个 ABRT 加大栈即过(已知 Mac 栈环境);`resume_lists_all_providers`(fork provider 过滤)经 pre-merge 对照树复跑**同样失败**,属本机环境预存在(PTY+daemon);voice-host 3 个真实 UDP/TCP 协商测试本机网络环境(代理)超时,单跑亦挂;v8-poc 2 个中 1 个 pre-merge 同红、1 个为上游钉 git fork rusty_v8 与 fork 钉 crates.io 152.2.0 的绑定差异。追加修复:上游版 `BearerAuthProvider` 丢了 `immutable_credential_headers` 快照 → 投影作用域从 credentialInstance 退化到 config-selector → 压缩检查点跨轮被丢(compact_remote 图片计费/skill_catalog/code_mode 等 5 测试红),已按 fork 版恢复并与上游 fedramp 检测合并;原生 Responses HTTP 路径补回 `output_provenance` 写入;strict_config 增加 model_providers 未知键走查器(serde_ignored 看不穿 raw-table 拦截)。注意:`-p codex-core` 单包跑测试不带 `rust-rig` feature,涉桥测试需 workspace 跑(特性统一)。上游新功能面(529 提交)的**旁路**审计已于 2026-11-09 完成(见下行),品牌审计仍待做 |
| **529 合并新旁路面审计(2026-11-09,内网政企部署验收)**:验收标准"除用户配置的模型网关外零外联",逐面核验:①模型目录发现:`models_endpoint.rs` 仅当 `base_url.is_none()` 且无 `model_catalog_url` 时才改指 `chatgpt.com/backend-api/codex`;vendor 恒有网关 base_url → `/models` 发现打自家网关;vendor 目录 `models-manager/vendor/catalog.json` 为 `include_str!` 内嵌,运行时零网络。②AnalyticsEventsClient(`analytics/src/client.rs`,POST `{chatgpt_backend}/codex/analytics-events/events`)三层门:`[analytics] enabled=false` → `AnalyticsEventsClient::disabled`;API-key 认证仅保留带 plugin_id 的插件族事件(纯 vendor CLI 为空集);非 codex-backend 认证直接 return——**2026-11-09 起改为 opt-in**:`core/src/config/mod.rs` 未配置时解析为 `Some(false)`(原为 None→客户端驻留靠 auth 门兜底),session.rs 即构造 `AnalyticsEventsClient::disabled`,TUI `terminal_size_telemetry`(上游未配置时默认开启)一并归 off;显式 `enabled=true` 仍可开启。③statsig 内置导出器:`otel/src/config.rs::resolve_exporter` 无条件 Statsig→None(端点与 key 不携带);上游 TUI 侧 `default_analytics_enabled=true`(`startup_orchestration.rs:729`,upstream 提交 a0bed4be21)被此兜住,exec 侧本为 false。④guardian:审查模型经 `reachable_review_model_id` 非 first-party 回落活跃模型→自家网关(与会话同通道);guardian-v2 异步打分 websocket 有 `uses_codex_backend` 门。⑤agent-identity/runtime-agent-instance(auth.openai.com JWKS+注册):`runtime_agent_instances` feature 默认 false(UnderDevelopment)。⑥remote_control websocket:仅 app-server 显式启动模式,CLI/TUI/ACP 默认不启。⑦realtime/voice 走 experimental 配置覆盖或 OpenAI 实时端点,仅用户主动触发,vendor 部署不配置即不可达;pets/公告(raw.githubusercontent.com)/自更新提示已于 2026-11-03 禁用 | `otel/src/config.rs`、`analytics/src/client.rs(send_track_events)`、`models-manager/src/manager.rs(should_refresh_models/supports_api_key_discovery)`、`model-provider/src/models_endpoint.rs`、`core/src/otel_init.rs`、`features/src/lib.rs` | **旁路审计完成(2026-11-09,本行)**:未发现 vendor 默认路径到 OpenAI 的旁路;同日 analytics 改为配置层 opt-in 默认关(`core/src/config/mod.rs`,测试 `load_config_analytics_is_opt_in_default_off`;按 upstream 旧默认断言的 9 个测试——mcp_auth_elicitation×6、plugins×2、tui terminal_size×1——fixture 已显式 opt-in/更新期望,analytics 过滤集 188 测试串行全过);品牌面审计仍未做;内网验收纵深兜底:出口防火墙仅放行网关域名 |
| **529 合并带入的 turn 准入检查曾拒绝一切会话级路由的网关会话**:`check_thread_model_provider_for_input`(app-server)每轮 turn 把线程 provider 与 `load_latest_config`(纯磁盘+进程 CLI)比较,会话级选择(thread/start 的 `modelProvider`+provider 定义、resume 覆盖、§7.3 re-home)不在其中 → ACP 网关会话(custom-gateway vs 磁盘 openai)首条 prompt 即 `ModelProviderMismatch`,适配器 0.18.28 集成测试全灭(0.18.26 无此检查) | `app-server/src/config_manager.rs::check_thread_model_provider_for_input`:改用 `load_latest_config_with_session_layers(current.config_layer_stack, cwd)`——会话层(SessionFlags/EnvSeed)随线程重放,会话级路由即线程的权威路由;磁盘继承(无会话选择)的线程仍做磁盘漂移检查;managed-requirements 校验原样保留;profile(用户层)选择仍按进程可见性拒 | **已修(2026-11-04)**;测试:`input_provider_check` 拆三态(explicit 会话覆盖随线程过/profile 仍拒)+ 新增 ACP 形态用例(请求覆盖带 provider 定义、磁盘 openai → 准入过;磁盘继承后磁盘改选 → 拒);enforcement 套件 mismatch 两测过。附带发现(既有未修):suite `builtin_bridge_requirements…lmstudio` 被保留 ID 校验拒;`malformed_system_defaults…` 超时(HEAD 同样) |
| raw 工具定义转换失败或整数超出精确可表示范围 | `request_tools.rs::request_tools` | 已改为 `InvalidRequest`，不再 panic/清空工具表/近似化整数；不是仍待修的 nit |
| TUI 标题与 fallback 指令身份显示 "OpenAI Codex"、指令声明"OpenAI 主导"（厂商模型自述会沿用该身份幻觉成 GPT） | `tui/src/history_cell/session.rs`、`models-manager/prompt.md`、`protocol/src/prompts/base_instructions/default.md` | 已修（2026-10-28，两轮清查）：fallback 模板身份行渲染实际 slug（"You are the {slug} model ... in nuwax-harness"，`{{model}}` 占位符 + `local_model_messages(slug)`）；protocol 静态默认同步中性化；快照归一化改 `is_fallback_model_instructions`（拒绝花括号，防未替换占位符自匹配）；目录内 gpt-\* 保持上游指令。第二轮遗漏清查补齐：TUI 品牌/输入占位符（"Ask nuwax-harness to do anything"）、**exec 回复标签**、CLI `bin_name`/usage/补全名与全部子命令帮助文案（含 `mcp add` 帮助里 `~/.codex`→`~/.nuwax-harness` 路径纠错）、**模型可见字符串**（`USER_MESSAGE_BEGIN` 权威常量"## My request for nuwax-harness:"、task_mentions 标题/引用块、dynamic_tools 工具描述、memories 整合提示词自指）、错误/警告消息中的自指与可操作命令引用（`codex doctor/unarchive/logout/fork/app`→`nuwax-harness ...`）。有意保留：目录 gpt-\* 指令、Codex Cloud/Desktop/Apps 产品专名、realtime/guardian 上游专用提示词（vendor 不走或涉安全语义，登记待评估）、TUI daemon 版本通知（fork 内嵌模式不可达）、memories 中 `api.openai.org` 脱敏示例（数据必须保留）、约 200 处测试夹具内占位符字符串（不用户可见，改动徒增快照翻新） |
| **系统技能的描述把 `Codex` 身份带进每个请求**(2026-11-27 修,用户报"模型自称 Codex")。内置系统技能由 `include_dir!` 编进二进制、启动时装到 `$CODEX_HOME/skills/.system`,技能目录(name + description + path)每次都进 system prompt 的 `### Available skills`。其中 `openai-docs` 的描述含 4 处 `Codex`,包括 `'You'/'this app' means Codex only`——模型据此把自己当 Codex;`skill-installer` 描述里还有 `$CODEX_HOME/skills`。实网抓包(`CODEX_RIG_REQUEST_CAPTURE_FILE`,MiMo/anthropic 线)确认基础提示词本体已是 `You are the <slug> model … in nuwax-harness`,system prompt 里只剩这 5 处 | ①删除 `codex-rs/skills/src/assets/samples/openai-docs/`(1604 行纯 OpenAI/Codex 产品与自知识文档;其 `fetch-codex-manual.mjs` 会去 `developers.openai.com` 拉 Codex 手册,触发后必然把 Codex 内容带进上下文);②`skill-installer/SKILL.md` 描述 `$CODEX_HOME/skills` → `~/.nuwax-harness/skills`(正文与脚本仍用真实 `$CODEX_HOME`,与 imagegen 既有文案一致);③`core/tests/suite/scenarios_skill_catalog_dedup.rs` 的 `skill_max_context_tokens` 172→150(少一个系统技能后 172 不再耗尽预算,`translation` 被包含,该测试前提失效) | **已修(2026-11-27)**:同一抓包中 system prompt 的 `codex` 归零(剩余的只来自用户工程自身的 `<cwd>`/AGENTS.md 内容,非代码);fork 内置技能剩 imagegen / review-agent / skill-creator / skill-installer,上游若把某功能挂在 openai-docs 上需重新评估。两处快照已按窄过滤器翻新(core `skill_catalog_dedup`;app-server `thread_sample` 此前已因 `apply_patch` 以 custom 工具暴露而过期,本次一并刷新) |

MCP OAuth 登录提示使用 `nuwax-harness mcp login --`，服务名以目标 shell 的单个字面参数
展示，Windows 指定 PowerShell。429 的媒体类型判定只检查 `Content-Type` 的类型部分，
`application/json` 和 `+json` 都保留结构化响应保护。

阶段 D（搜索结果持久化/pause_turn/混合轮）已立项：Spec 见
`my-docs/phase-d-spec.md`，Plan 见 `my-docs/phase-d-plan.md`（2026-10-01）。
