# 思考控制：Chat 环境变量与按路由编码方案（2026-12-04）

**状态**：实施方案。源码前置包含按模型声明的 `thinking_off`、三态 `reasoning_can_disable`、
rig 0.47.2 和刷新后的目录快照。ACP `1.2.72` 已使用旧变量 `NUWAX_THINKING_OFF`，
其锁定的 Harness `0.18.85` 没有 `thinking_off` 支持。以下为 M5 的目标契约，现行用法见
[NUWAX-HARNESS.md](../NUWAX-HARNESS.md)。早期方案中的关闭编码，以本文 §2.0 为准。

**输入**：Qwen4 真机矩阵、nuwaxcode / opencode 抓包、上游 `variant.ts` 方言设计，
以及用户关于自定义模型默认使用厂商设置、显式配置关闭方式的决定。

## 实施进展（2026-12-05：M5a + M5c 已落库；同日复查撤掉内置表、词表加 `none`）

- **引擎 M5a 完成，复查后定稿**：`OffDecision` **四步**决策（`reasoning_effort::resolve_off_decision`），
  **不内置任何按端点/模型名的表**（12-05 曾按探测结果加入 `VERIFIED_ROUTES`：MiMo flash/pro
  `none`、GLM-5.3-Flash 禁止、qwen3.8-27b `none`，当天撤回——自建部署的关闭写法是模板/启动
  参数属性，不是模型属性，见 §2.0）；
  显式 Off 在 `stream.rs` 先于档位门分流，编码按声明（`chat_template_kwargs` / `none` / 省略）；
  `ThinkingOff` 词表加入 `EffortNone`（配置值 `"none"`），让"发 `reasoning_effort:"none"`"
  成为用户的显式声明而不是引擎的猜测；
  回退通知 `ResponseEvent::ReasoningControl` → core 每轮一次 → app-server
  `reasoningControl`（瞬态，不进历史；TUI 不渲染）。
- `NUWAX_THINKING_OFF_STYLE` 引擎种子：完整启动组 / `-c model_provider=<自定义 id>`；
  间接选中与内置 provider 均报错点名；`thinking_off` 入 `env_group_isolation` 白名单。
- **测试**：桥 lib **299 passed / 1 skipped**（+3 单测：五步决策、端点匹配、拒绝文案）；
  桥 wire **+5**（最终 HTTP body：Vendor default 省略、模板开关无 effort、`false` 零请求、
  未知路由回退且只报一次、正档位不受影响）；`codex-utils-cli` **+6**（种子/附着/内置拒绝/
  无 provider 拒绝/非法 JSON/显式 CLI provider）；`codex-config` 隔离 fixture 含 `thinking_off`；
  `nuwax_env_group_isolation` smoke 2/2。protocol/rollout/trace/otel/tui/app-server 编译通过。
  `record_context_updates_…persists_split_file_system_policy_to_rollout` 在 HEAD 基线上同样失败
  （已 stash 验证），与本改动无关。
- **M5c 完成（2026-12-05 上午）**：
  - ACP `619ed753`：撤掉 `verifiedThinkingOff`；`NUWAX_THINKING_OFF_STYLE` 正名、旧名
    `NUWAX_THINKING_OFF` 别名（解析后相同放行并提示弃用，不同点名两者报错；两名在启动
    子进程前剥离）；`fallbackEffort` 不再取档位表首项；Off 前置校验改为 `OffDecision`
    （Mechanism/Refused/NotChat/Unknown，仅 rig Chat 路由）；选项列表只在路由声明机制时追加
    "Turn thinking off"（否则会改变所有 Chat 会话的 configOptions 帧，重启回放多一帧——
    `provider-restart-turn-tracking` 测试抓到）；`reasoningControl` 转发到
    `session_info_update._meta.codex`（带 turnId，仅协商 notices 的宿主，绝不作为助手消息）；
    app-server 类型从本地引擎重新生成（新增 reasoningControl 三个文件）。全套 **2661 passed**。
  - Electron `6996002b`：mapper 读 `_meta.codex.reasoningControl` → `computer:progress`
    { `agentSessionUpdate` / `session_notice` / `kind=reasoning_control_vendor_default` }，
    按 `sessionId+turnId` 去重；仅 title 的更新保持原形状。**必须走 `computer:progress`**：
    这是 HTTP forwarder 唯一推到 web 前端 SSE 的通道（`pushSseEvent`），
    `session.*` 事件只到 Electron 渲染进程。main typecheck 0 错，mapper 4 条测试。
  - 前端 nuwax `1cdb9d9ff99`（分支 `codex/reasoning-control-notice`，客户端 gitlink 已指向）：
    `SESSION_NOTICE` 子类型 + `useAppDevChat` 用 `message.info` 提示一次 + 五语言文案；
    `check-types` 门通过。
- **本地 nuwax-harness 真机回归（2026-12-05 晚，debug 引擎 HEAD `728a147f65` + rig 自带
  wire capture 直连各厂商，不经过代理）**：

  | 路由 / 线 | default | 显式 Off | 正档位 | can_disable=false |
  |---|---|---|---|---|
  | Qwen3.8-27b nuwao link（模板默认开） | 有 reasoning ✅ | 未声明：省略 + 通知（**仍思考**，reasoning_tokens 37）；声明 `none`：`reasoning_effort:none`，reasoning_tokens 0 ✅；声明模板开关同样 0 ✅ | `low` ✅（`high` 被网关拒） | — |
  | Qwen4 m10092（自建 vLLM） | 省略 ✅ | 未配：省略 + 通知 1 条 ✅；配 style：模板开关 ✅ | `reasoning_effort:high` ✅ | 零请求拒绝 ✅ |
  | MiMo Token Plan flash/pro chat（已验证 none） | 有 reasoning ✅ | `reasoning_effort:none`，响应无 reasoning ✅；配 style → 模板开关 ✅ | `high` ✅ | 零请求拒绝 ✅ |
  | MiMo anthropic | 有 reasoning ✅ | `thinking:disabled`，无 reasoning ✅ | — | — |
  | GLM-5.3-Flash chat | 有 reasoning ✅ | 未声明：省略 + 通知（网关不拒，仍思考）；`can_disable=false` → 零请求拒绝 ✅ | `low` ✅ | 零请求拒绝 ✅ |
  | GLM-5.3-Flash anthropic | 有 reasoning ✅ | `can_disable=false` → rig 本地拒绝 ✅ | — | — |
  | Kimi k3 / k3.1-pro chat | 有 reasoning ✅ | 未配：省略 + 通知 ✅（`thinking.type=disabled` 未取证，不入表） | `low` ✅ | — |
  | Kimi k3 anthropic | 无 reasoning | `thinking:disabled` ✅ | — | — |
  | MiniMax M3.1-Flash / M3 chat | 有 reasoning ✅ | 省略，响应无 reasoning ✅ | `high` ✅ | — |
  | MiniMax anthropic | 有 reasoning ✅ | M3：`thinking:disabled` ✅；**M3.1-Flash：网关 400**（要求 adaptive thinking，0.18.85 基线同样 400） | — | 零请求拒绝 ✅ |

  工具回合（MiMo 默认思考 / Qwen4 off）：两条请求编码一致，`reasoning_content` 回放正确。
  `NUWAX_THINKING_OFF_STYLE` 种子：启动组 / `-c model_provider=<自定义>` 均生效；内置 `openai` 报错点名。
  app-server stdio 探针：未知路由 Off → `reasoningControl` 通知恰好 1 条（`vendor_default` /
  `off_encoding_unknown`）；显式 style → 0 条。
  代码复查修正：ACP 非 Chat 线保留基线的 DISABLE_THINKING 拒绝规则（`85a10683`）；
  桥 wire 测试 `a_declared_tier_list_gates_the_chat_wire` 跟进新契约（`728a147f65`）。
  预存失败（与本次无关）：`dropping_parent_stream_cancels_continuation_waiting_for_headers`
  在 M5a 之前的 `e03b6f609a` 同样失败。
- **本机测试配置（`~/.nuwax-harness/config.toml`，2026-12-05）**：新增 `model_providers.qwen4-vllm`
  （m10092，`thinking_off = { "qwen4-35b-a3b" = "chat_template_kwargs" }`）与 `model_providers.qwen38-vllm`
  （nuwao link，`max_model_len=65536`，`thinking_off = { "qwen3.8-27b" = "none" }` 显式声明）；profile 文件 `qwen4.config.toml` / `qwen38.config.toml`
  （v2 机制：`--profile <name>` 叠加 `<name>.config.toml`，旧 `[profiles.*]` 已被引擎拒绝）。
  用法：`nuwax-harness --profile qwen4` / `--profile qwen38`，Off 用 `-c model_reasoning_effort="none"`
  或 `NUWAX_MODEL_REASONING_EFFORT=none`。三条路径均经 rig wire capture 验证。
- **M5e：Anthropic 线正档位的写法（2026-12-06）**。真机对照发现正档位**静默失效**：
  网关对 `output_config.effort` 单发、`thinking:adaptive + output_config`、`thinking:enabled+budget`
  都回 200 却只执行一种——GLM-5.3 只认单发（low→0 / high→359 chars）；MiMo、MiniMax 只认
  adaptive 并发（单发时 low/high 差异在噪声内）；Kimi k3 四种写法都无效（网关侧，文档记录）。
  rig 由目录行 `compat.adaptive_thinking` 决定形状，网关自有模型 id 无目录行 → 默认单发 →
  用户选 `high` 发出去 200 却不执行。处置与 `thinking_off` 同一模式：
  `model_providers.<id>.thinking_effort_style = "adaptive" | "output_config"` 用户按部署声明，
  桥写进 `ModelSpec.compat.adaptive_thinking` 覆盖行/默认；未设保持单发；仅 anthropic + rig
  读取，其它线/genai/未知值在加载期报错点名。显式 Off 不受影响（仍 `thinking:disabled`）。
  真机：MiMo/MiniMax low/high 都按声明发出 adaptive + output_config；GLM 声明 output_config
  保持有效；Chat 线配 style → 加载期拒绝；本机 `mimo`/`minimax` 两个 Messages provider 已声明。
  MiniMax M3.1-Flash 关闭是已知例外：网关要求 adaptive 且拒绝 `effort:none`（`allowed: low,
  medium, high, xhigh, max`），用 `reasoning_can_disable=false` 本地拒绝。
  wire 测试 5 条（`effort_style_tests.rs`，最终 body）。
- **待办**：发版顺序——引擎先发（含 M5a + M5e，≥0.18.86）→ ACP 锁版本联调 → 客户端 beta。
  MiniMax M3.1-Flash anthropic 的关闭需 `thinking:adaptive + output_config.effort` 组合，
  留 M6（rig minimax 方言）。
  联调验收：Qwen4 不配/配 `THINKING_OFF_STYLE` 两种路径的真机抓包；GLM 已知路线零请求拒绝；
  同会话切回 Vendor default 首请求省略；未知路由的回退提示在 UI 只出现一次且下一轮不继承。

## 0. 结论先行

| 发现 / 决策 | 要点 |
|---|---|
| **m10092 的两层词表没有共同的关闭值** | 对 `qwen4-35b-a3b`，外层 schema 拒绝 `off`，模型模板拒绝 `none`。显式关闭使用已实测的 `chat_template_kwargs.enable_thinking=false`。 |
| **省略由部署决定** | nuwaxcode 和 opencode 抓包均省略了思考参数，m10092 使用当时的部署默认。HTTP 200 本身只证明请求被接受。 |
| **首版只改 rig Chat** | 未选档位走厂商默认；显式 Off 按 §2.0 决策。Anthropic 和 Responses 保持现有语义。 |
| **新增一个配置入口** | 新名 `NUWAX_THINKING_OFF_STYLE` 表达“怎么关”，`NUWAX_DISABLE_THINKING` 表达“要关”。ACP 兼容旧名 `NUWAX_THINKING_OFF`，provider 字段沿用 `thinking_off`。 |
| **目录记录能力，实测记录编码** | 目录档位和 toggle 可辅助判断能力。发送某种关闭编码需要显式声明或匹配到已验证路由。 |
| **M5a 与 M5c 联合验收** | 覆盖首个请求的实际字段、同会话切换和 Electron 回退提示。`thinking_type`、失败通道和 rig 方言试点各自交付。 |

## 1. 抓包证据（同一路由 `m10092/v1` + `qwen4-35b-a3b`）

| 引擎 | 关闭意图 | 实际出站 body | 结果 |
|---|---|---|---|
| nuwaxcode 1.17.11 | `CLAUDE_CODE_DISABLE_THINKING=1` | `model, max_tokens:32000, stream, stream_options, top_p`（+`tools/tool_choice`）——**无 reasoning 字段** | 200，默认关 |
| opencode dev `b2f1864f33` | 无 | `model, stream, stream_options`（+`max_completion_tokens:32000`）——**无 reasoning 字段** | 200，默认关 |
| harness（旧） | `NUWAX_DISABLE_THINKING=1` | `reasoning_effort:"none"` | **400** |
| harness（新，`thinking_off`） | 同上 | `chat_template_kwargs.enable_thinking=false`，无 effort | 200，**显式关** |

上游对 `openai-compatible` 的处理链：`variants()`（旧版 `id.includes("qwen") → {}`；新版
`openaiCompatible → openaiChat`，仅 `support.type==="effort"` 才发 `reasoning_effort`）
→ `options()` 不加 reasoning 字段 → SDK 把 `undefined` 省略 → **不发**。
新版 `nvidiaChat` 的 `toggleOnly("qwen") ⇒ templateToggle("enable_thinking")` 只对
`providerID==="nvidia"` 生效，自定义路由拿不到。

m10092 的 tokenizer 对照使用根路径 `/tokenize`（200），`/v1/tokenize` 返回 404。

## 2. 环境变量面板（调研后收敛）

### 2.0 Chat 行为契约

本节是 rig Chat 线路的编码与状态验收基准。Anthropic 继续使用 rig 类型化的思考参数，Responses
继续使用现有序列化行为。Vendor default 对应未指定档位，显式 Off 对应
`Some(ReasoningEffort::None)`。

| 用户意图 | 实际路由 | 行为 |
|---|---|---|
| 未选档位（Vendor default） | 任意 | 省略 `reasoning_effort` 和思考开关。仅声明 `NUWAX_REASONING_EFFORT_LEVELS` 时也不选首档。 |
| 选择正档位 | 档位经现有规则校验 | 保留现有档位编码和校验。M5 的关闭机制只参与显式 Off。 |
| 明确 Off | provider 声明 `reasoning_can_disable = false` | 本地拒绝，零模型请求，文案点名旋钮与档位表。 |
| 明确 Off | provider 为当前精确模型声明了 `thinking_off` 机制 | **按声明编码**：`chat_template_kwargs` → 只发模板开关、省略 effort（Qwen4 m10092）；`none` → 只发 `reasoning_effort:"none"`（qwen3.8-27b nuwao link、MiMo Token Plan 实测可用）。 |
| 明确 Off | 其余（能力未知，或 `=true` 但未声明写法） | 本轮使用厂商默认：省略档位和开关，提示"当前路由未配置可用的关闭方式，本轮使用厂商默认"。**省略后是否仍思考取决于部署的模板默认。** |

**决策顺序（显式 Off，首条命中即止；2026-12-05 复查后定稿，四步）。**

1. `reasoning_can_disable = false` → **本地拒绝，零请求**。它与非空 `thinking_off` 同配在
   配置加载期报错；当前代码还要求 `false` 必须与 `reasoning_effort_levels` 同配（档位门只在
   声明档位时运行，单独 `false` 会被接受却永不查询），配置示例须体现这条约束。
2. 命中**精确模型**的 `thinking_off` 条目 → 按声明编码（`chat_template_kwargs` / `none`）。
3. `reasoning_can_disable = true` → 只声明"能关"，不提供写法，直接落到第 4 步。
4. 其余 → 厂商默认 + 提示（`reason` 区分 `off_encoding_unknown` 与 `capability_without_encoding`）。

**分流位置**：Chat 的显式 Off（`Some(ReasoningEffort::None)`）**先于**档位门 `check_declared`
进入本决策；否则未知模型一旦声明了档位，`none` 会在旧的档位拒绝分支被提前拒掉。正档位仍走
`check_declared`。必测回归：`true` + 未声明写法 → 回退并提示，且**不得**按端点或模型名推断。

**引擎不内置任何按端点/模型名的表（2026-12-05 用户决策，取代 12-04 的决策 B）。** 12-04
曾决定保留一张窄表（按规范化 Base URL + wire + 精确模型 ID 三元组），12-05 按探测结果加入
MiMo flash/pro → `none`、GLM-5.3-Flash Coding Plan → 禁止、qwen3.8-27b → `none`，**当天撤回**：

- 自建 vLLM/sglang 接受哪种"关闭"写法，取决于其**模板与启动参数**（`--chat-template`、
  `--reasoning-effort`、reasonness-parser），不是模型属性；部署一变，表就静默过期——引擎
  发出的词"用户配了什么"与"线上发了什么"不一致，只能从抓包反推。
- 它与决策 (a)"无元数据默认省略、只有显式配置才改写"直接冲突：任何默认开思考的自建模型
  都能用同样理由要求入表，表就不再是窄表。
- opencode 的做法（`packages/core/src/variant.ts`）：`openai-compatible` 自定义模型没有
  reasoning 声明 → **不生成 Off 变体、不发任何 reasoning 字段**；方言只挂在厂商专属
  provider 包上（用户选了那个 provider 即为显式声明）。我们与之一致，并多一层"回退时通知"。

**代价与处置**：qwen3.8-27b（nuwao link）模板默认开，省略回退会让它从旧版的"关"变成"不关"。
处置是**显式声明**：provider 加 `thinking_off = { "qwen3.8-27b" = "none" }`（本机已配，
`~/.nuwax-harness/config.toml` 的 `qwen38-vllm`），文档写明"省略后是否仍思考取决于部署，
用抓包或 `/tokenize` 探测后声明"。显式 `none` 与旧行为线上一致，且是用户的选择而不是引擎的
猜测。为此 `ThinkingOff` 词表加入 `EffortNone`（配置值 `"none"`），引擎/ACP 启动期按词表校验。

各网关的实测记录见 §7.1，只作文档，不入代码。参见
[MiMo 关闭实测](thinking-control-axes-rig-plan-2026-12-04.md)和
[按网关记录的 Chat 对照](qwen4-thinking-off-2026-12-04.md#13-按网关记录-chat-实测结果)。

**回退提示。** 引擎进入厂商默认分支时送出带 `threadId`、`turnId` 的结构化通知。
同一轮重试和工具续步合计只提示一次。CLI/TUI 通过各自的提示渠道显示。ACP 在对应会话的
`session_info_update._meta.codex.reasoningControl` 中传递 `turnId`、`requested: "off"`、
`effective: "vendor_default"`、`reason: "off_encoding_unknown"`。
Electron 的 ACP 映射器（当前 `session_info_update` 只映射 `title`）和会话界面在 M5c 加入
消费：读取 `_meta.codex.reasoningControl`，按 **`sessionId + turnId` 去重**，走非助手提示，
并验证**下一轮不继承上一轮**的提示。
本轮正常完成，提示不写入助手历史，也不改写会话保存的 Off 选择。验收覆盖真实 Electron
入口，普通引擎日志或 ACP legacy warning 的助手文本兜底不足以通过。

### 2.1 其它 agent 的参数对比

| agent | 怎么表达"关思考" | 怎么表达"怎么关" | 启发 |
|---|---|---|---|
| **opencode（上游）** | 用户选 `variant`（`none`/`low`/`high`/`thinking`…），**没有环境变量** | 按 provider 包名 + 模型 id 的**方言表**决定写法（`packages/core/src/variant.ts`）；配置文件可按模型声明 `capabilities.reasoning: {supported, toggle, effort[], budget}` | "能力声明"与"写法"分离；写法由**方言表**而非用户决定；自定义 `openai-compatible` 路由无方言 ⇒ **不发** |
| **nuwaxcode** | 无（不读任何关闭变量） | 无 | 不发字段；靠部署默认 |
| **claude-code** | `CLAUDE_CODE_DISABLE_THINKING`、`MAX_THINKING_TOKENS` | 固定 Anthropic 写法 | 意图变量只有开关与预算，不暴露写法 |
| **codex CLI（上游）** | `CODEX_MODEL_REASONING_EFFORT` | 固定 OpenAI 写法 | 同上 |
| **Harness / ACP（现状）** | ACP `NUWAX_DISABLE_THINKING`，或显式 `NUWAX_MODEL_REASONING_EFFORT=none` | provider `thinking_off`，ACP 已有 `NUWAX_THINKING_OFF` | 按模型补充兼容网关的关闭编码 |

Harness 的多厂商路由需要明确关闭编码。新增面收敛到 `NUWAX_THINKING_OFF_STYLE`。
能力覆盖沿用 provider 的 `reasoning_can_disable`。省略行为由 §2.0 矩阵决定，
因此无需另加 `omit` 机制或 `NUWAX_CHAT_REASONING_MODE`。

### 2.2 最终清单

| 变量 | 取值 | 回答的问题 | 未设置时 |
|---|---|---|---|
| `NUWAX_THINKING_OFF_STYLE`（新名，补引擎侧种子） | JSON `{ "<model>": "<mechanism>" }`。M5a 支持 `chat_template_kwargs`，M5b 再加 `thinking_type` | 当前 provider 的精确模型如何关闭 | 按 §2.0 决策 |
| `NUWAX_DISABLE_THINKING`（ACP 已有） | `1/true/yes/on` | 是否把 ACP 的意图固定为 Off | 保留显式档位或 Vendor default |
| `NUWAX_MODEL_REASONING_EFFORT`（已有） | 档位词或 `none` | 要哪个档位，或是否明确 Off | 没有其它显式选择时走 Vendor default |
| `NUWAX_REASONING_EFFORT_LEVELS`（已有） | 逗号分隔档位表 | 哪些档位可通过校验 | 沿用现有目录及档位校验行为 |

**引擎接线。** `nuwax_env.rs` 将映射种入完整启动组的 provider，或附着到由
`-c model_provider=<id>` 显式选中的**自定义** provider。若仅通过 `config.toml` 或 profile
间接选中，启动时报错点名变量，并提示改写目标 provider 的 `thinking_off`。附着时禁止扫描
配置表猜选 provider。附着目标是**内置 provider**（`openai` 等）时同样报错——
`merge_configured_model_providers` 对内置 provider 有特殊合并，不支持的字段会被静默丢弃，
变量看似生效实则没有；需用完整配置加载测试覆盖。`env_group_isolation` 的
`ENV_GROUP_SEED_KEYS` 加入 `thinking_off`，加载期校验保留 Chat + rig、机制词表和冲突检查。

**（已撤销）内置窄表**：12-04 原计划放桥接层常量；12-05 撤销，引擎不再持有任何端点/模型名
记录。真机取证只保留在 §7.1 作文档。

**ACP 兼容。** 读新名 `NUWAX_THINKING_OFF_STYLE` 与已发版的旧名 `NUWAX_THINKING_OFF`。
逐个解析并校验 JSON，再比较映射内容。同值幂等，冲突点名两个变量，解析错误点名实际拼写。
ACP 将结果写进其构造的 gateway provider，并在启动引擎子进程时剥离两个名字，避免重复种入。
首版引擎直接读取新名。磁盘 provider 仍可直接声明 `thinking_off`，ACP 的档位入口读取
实际选中 provider 的有效配置。首版映射入口只使用上面两种 `NUWAX_` 拼写，已有环境变量
各自沿用现行别名。

### 2.3 厂商差异调研

下表汇总上游方言与本机对照，供选取验证路线。表中的写法及默认值适用于对应部署，
上线前以实际 Base URL、wire 和精确模型 ID 的证据为准。

| 厂商 / 路由 | 关 | 正档位 | 默认行为 | 备注 |
|---|---|---|---|---|
| **OpenAI** | 支持关闭的模型可使用 `reasoning_effort:"none"` | `reasoning_effort` | 按模型默认 | 是否支持需查对应模型 |
| **Qwen（m10092 vLLM）** | `chat_template_kwargs.enable_thinking:false` | `reasoning_effort`（两层共同接受 `low/high/xhigh`） | 实测默认关闭 | `none`、`off` 各被一层拒绝 |
| **Qwen（DashScope/alibaba 托管）** | 顶层 `enable_thinking:false` | `enable_thinking:true` + `reasoning_effort` | 托管默认开 | 托管与自建**写法不同**：托管用顶层 `enable_thinking`，自建用 `chat_template_kwargs` |
| **DeepSeek（官方 Chat）** | `thinking:{type:"disabled"}` 或省略 `thinking` 时发送 `reasoning_effort:"none"` | `reasoning_effort` | 默认开 | rig 0.47.2 的 DeepSeek 方言可将正档位与 `thinking:enabled` 同发 |
| **GLM / Z.AI** | `thinking:{type:"disabled"}`；GLM-5.3/5.4/coding-plan **不可关** | `thinking:{enabled,clear_thinking:false}` + `reasoning_effort` | 默认开 | **按版本分叉**：≤5.2 可 toggle，≥5.3 只档位；`clear_thinking:false` 回放必需 |
| **Kimi / Moonshot** | `thinking:{type:"disabled"}`（K2.5/K2.6） | `reasoning_effort`（low/high/max） | 默认开 | K2-thinking / K2.7-code **固定开**，不认任何开关 |
| **MiniMax** | M3：`chat_template_kwargs.thinking_mode:"disabled"`（NVIDIA 托管）或 `thinking:{type:"disabled"}`（官方） | M3.1-Flash：`thinking:adaptive` + `reasoning_effort` | 默认开 | M2 系固定开；**同一模型在 NVIDIA 与官方端点写法不同** |
| **MiMo（小米 Token Plan，V2.6 Flash）** | `thinking:{type:"disabled"}`、`reasoning_effort:"none"` 或模板开关 | 实测 `low` 未改变档位 | 实测默认开 | 三种关闭写法均有实测，Pro 需独立验证 |
| **Google / Gemini** | `thinkingConfig.thinkingBudget:0`（2.5 Flash） | `thinkingLevel` | — | 2.5 Pro / Gemini 3 **不可关**，`minimal` 不是关 |
| **Anthropic / Claude** | `thinking:{type:"disabled"}` | `thinking:adaptive` + `output_config.effort` | 省略=按模型默认 | Sonnet 5.5 要 `between_tools`；Opus 5.5 / Fable 一律 400 |

**结论：差异最大的三类**，也是 `THINKING_OFF_STYLE` 最需要覆盖的对象：

1. **自建 vLLM/sglang**：端点可能要求顶层 `enable_thinking`、`thinking.type` 或模板参数，
   开关的默认值也可随部署变化。显式配置前按实际线路对照。
2. **按版本分叉的家族**（GLM 5.2 vs 5.3+、Kimi K2.6 vs K2-thinking/K3）：关闭可用性随小版本变，
   以具体路由和模型确认，结合目录能力及 provider 显式声明。
3. **"档位与开关成对"的写法**（GLM、MiniMax Flash 的部分端点；DeepSeek 官方**不要求**）：
   rig 0.47.2 的类型化方言已能生成"档位 + 开关"组合——M6 改为**独立 rig 方言试点**复用它，
   不在 harness 手写。具体路由的能力限制（如 GLM-5.3-Flash Coding Plan 禁止关闭）仍由 harness 保留。

opencode 给用户的配置面（`Config.ModelOverlays`）只有三层：`settings`（SDK 选项）、`body`（原始
请求体键）、`headers`。它**不暴露**"选哪种方言"——方言由 provider 包名决定；用户只在配置文件里
按模型声明 `capabilities.reasoning`。我们的 `THINKING_OFF_STYLE`（按模型选写法）对应它的 `body`
overlay，`REASONING_EFFORT_LEVELS` 对应它的 `effort[]`。

### 2.3.1 `THINKING_OFF_STYLE` 机制词表

| 机制值 | 实际请求字段 | 开放范围 |
|---|---|---|
| `chat_template_kwargs`（已有，M5a 接线） | `chat_template_kwargs: {"enable_thinking": false}` | 已验证且显式配置的路由，如 m10092 的 `qwen4-35b-a3b` |
| `thinking_type`（M5b 新增） | `thinking: {"type": "disabled"}` | 已验证且显式配置的 Chat 路由，如 MiMo Token Plan V2.6 Flash |
| `enable_thinking`（预留） | 顶层 `enable_thinking:false` | 部分 DashScope / 阿里云路线，待实际需求与验证 |
| `thinking_mode`（预留） | `chat_template_kwargs.thinking_mode:"disabled"` | MiniMax-M3 on NVIDIA，待实际需求与验证 |

预留值在当前阶段触发配置校验错误。`none` 兼容记录属于 §2.0 的已验证路由分支。

## 3. 引擎实现

沿用 `ThinkingOff` 和 `Provider.thinking_off` 的按模型映射。Chat 在请求组包前使用实际
provider、模型、wire 和原始 effort 得出 §2.0 的决策，再由档位校验和编码共用该结果。
`rig_effort()` 对 `persistent` 和自定义档位也可能返回空值，所以显式 Off 必须用原始
`Some(ReasoningEffort::None)` 判断。正档位继续走现有校验及编码。

M5a 复用现有 `ChatTemplateKwargs` 变体和普通 Chat 传输，保持 `max_tokens` 等字段的写法。
M5b 增加 `ThinkingOff::ThinkingType` 一个变体，仅在显式 Off 命中配置时编码
`thinking.type=disabled`，省略顶层 effort。正档位所需的方言参数留给 M6 试点。

### 3.1 rig 支持边界（rig-core 0.47.2 源码核对，2026-12-04）

方案对 rig 的依赖分三档；**首版（M5a/M5b）只建在第 ① 档上**。

| 档 | rig 提供什么 | 0.47.2 现状 | 本方案如何使用 |
|---|---|---|---|
| **① 原始 body 透传** | `CompletionRequest.additional_params` 经 `deep_merge` 进最终 body（`completion/options/merge.rs:865`）；openai 方言不校验未知键 | ✅ 稳定 | **`thinking_off` 的全部编码都在这一档**：`chat_template_kwargs` / `thinking:{type:disabled}` 都是往 `additional_params` 写一个键，rig 原样发出。Qwen4 真机抓包已验证：模板开关到达、无 `reasoning_effort`、`max_tokens` 未改名 |
| **② 按方言的类型化映射** | `Reasoning::Off` → 厂商写法，由 `Dialect` 决定：DeepSeek `thinking.disabled`（`openai/options.rs:703`）、MiMo `thinking.disabled`（`:1222`）、Z.AI、MiniMax M3 同形 | ✅ 存在，但**只在选中该方言时生效** | 我们走 openai 方言 + 自定义 base_url，**不触发**这层。方言的 OptionMap 处理的是**类型化选项**；桥把 `parallel_tool_calls` / `store` / `prompt_cache_key` 放在 `additional_params` 原始层，两层分开，切方言不会拒绝它们。真正的代价是 `with_dialect()` 会用新方言的默认配置**重建客户端**（地址、鉴权、字段、输出上限），试点时须逐项实测。**留给 M6 独立试点**，且限定"独立选一条已验证路由" |
| **③ rig 目录 / `ModelFacts` 推断** | 用 `ReasoningSupport::can_disable` 判 Off 是否合法 | ⚠️ 对自建模型无目录行；绑 facts 即触发改名 | **不用于自建模型**。方案里的"目录 toggle"只作为我们自己三轴解析（`resolve_can_disable`）的输入，不交给 rig 裁决 |

**对 Qwen4-35b-a3b 的具体结论**：rig 目录无此行（`models.json` 里 qwen4 仅 `qwen4-max`，且是 OpenCode 托管词表）；rig 没有任何 chat 方言会编码 `chat_template_kwargs`（`grep providers/` 仅出现在 llamacpp/together 的 extension 字段）；`can_disable()` 对它返回 `None`。因此 **Qwen4 的关闭完全是 harness 自己的逻辑，rig 只是管道**——rig 目录描述的是托管端点，对自建部署没有话语权；正因如此，这个写法只能由用户在该 provider 上**显式声明**，引擎不替任何部署猜。

**rig 0.47.0 → 0.47.2 对本方案的影响**：无。三档接口（`additional_params` 合并、`Dialect::with_key` / `OpenAIConfig::with_dialect`、`ModelFacts`）均未变动——0.47.0→0.47.1 只刷目录 + 两个测试文件，0.47.1→0.47.2 rig-core 源码 `diff -r` 一致。目录快照刷新脚本已改为按 `Cargo.lock` 选 rig 版本。

## 4. ACP 与会话状态

移除 `verifiedThinkingOff` 按精确模型名自动推导的路径。ACP 的模型选择、档位选择、快捷
命令及回合启动共享当前目标路由的有效配置和 §2.0 决策，确保明确禁止的 Off 可以拒绝，
编码未知的 Off 可以进入受提示的回退。ACP 前置校验只用当前 provider 的明确禁止或引擎返回的
路由能力，实际请求由引擎裁决。切模型或 provider 后，下一轮按目标路由重新判断。

`fallbackEffort()` 是**共享入口**（Anthropic / Responses 也走）：删除档位表首项回填、调整
Off 前置校验时，**按实际 rig Chat 路由门控**，不改变其它 wire 的默认档位行为。依赖原先
首项行为的部署可显式设置 `NUWAX_MODEL_REASONING_EFFORT`。同会话切回 Vendor default 时沿用已验证的
线程档位清除路径，验收切换后的首个请求，覆盖已有线程保存了 `none` 或正档位的情况。
这组用例用界面或会话配置来选择 Off，测试进程不设置会固定 Off 的 `NUWAX_DISABLE_THINKING`。

m10092 的配置示例

- **使用厂商默认。** ACP 不设置关闭开关或显式档位。在现有部署上省略得到 200，界面显示
  Vendor default。
- **显式关闭。** 设置 `NUWAX_THINKING_OFF_STYLE='{"qwen4-35b-a3b":"chat_template_kwargs"}'`，
  ACP 用 `NUWAX_DISABLE_THINKING=1` 表达意图，CLI 直连用
  `NUWAX_MODEL_REASONING_EFFORT=none`。两者出站均只带嵌套模板开关作为思考控制参数。

config.toml 写法（三轴独立；`reasoning_can_disable=false` **必须**与档位表同配）：

```toml
[model_providers.qwen4-vllm]
wire_api = "chat"
thinking_off = { "qwen4-35b-a3b" = "chat_template_kwargs" }   # 精确模型：怎么关

[model_providers.glm-coding-plan]
wire_api = "chat"
reasoning_effort_levels = ["low", "high", "max"]            # 门只在这里运行
reasoning_can_disable = false                               # 禁止 Off；不得与非空 thinking_off 并存
```

## 5. 失败通道（M5d）

本地明确拒绝使用专用的结构化错误，建议 `ReasoningControlRejected { model, refused, hint }`，
app-server 暴露对应的协议变体。网关 400 仅在明确的参数路径、厂商错误码或已验证的窄结构
能归因于思考控制参数时分类。`thinking` 文案也会出现在历史回放错误中，关键词命中
不足以归类。无法归因时延续现有错误分类。

ACP 将可归因的错误映射为 `sessionFailure.kind=request_rejected`，同时覆盖 Electron
读取的 legacy 终态 `_meta.codex.sessionFailure`。客户端 `shouldFailTurn` 将本轮标为
失败，保留会话，通过非助手错误渠道呈现。验收断言原始网关 body 和错误助手文本均未写入历史。
§2.0 的成功回退走独立提示，结果仍为成功。

## 6. 实施与验收

| 阶段 | 内容 | 可复验结果 |
|---|---|---|
| **M5a（引擎）** | 桥接层先算一次 Off 决策，校验与编码共用；实现 §2.0 四步决策（无内置表）和结构化回退通知；新名种子、provider 附着与隔离校验 | **断言放在最终 HTTP body**（rig 合并 `additional_params` 后仍跑 rewrite 与最终校验，`merge.rs:855`）：首请求与**工具续步**都覆盖；输出上限字段（`max_tokens`）与改动前一致。用例：Vendor default 省略；显式模板开关；显式 `none` 只发该词；`can_disable=false` 零请求拒绝；`true` 无写法 → 回退提示；**MiMo/GLM/Qwen3.8 的真实端点与模型名在未声明时一律回退**（不推断）；未知模型声明档位 + Off 不被旧门拒。非法配置（`false` 无档位、`false`+`thinking_off`、附着内置 `openai`、机制值不在词表）与 Anthropic / Responses 回归。 |
| **M5c（ACP + Electron）** | 按 §2.2 兼容旧名并消费变量，移除自动推导和首项回填，统一会话入口，完成回退通知消费 | 验证新旧名的 JSON 等价和冲突。同会话切模型再切回 Vendor default，检查首个请求。未知路由的重试和工具续步合计只有一条非助手提示，本轮仍成功，历史无该提示。 |
| **配套发布** | M5a 和 M5c 用候选引擎、ACP 和 Electron 联调。先发布通过验证的引擎，再由 ACP 锁到实际含功能的版本，与支持回退提示的客户端配套交付 | 录包验收真实 m10092 的首个请求，对比开关与省略。确认运行的是候选产物。自定义 `NUWAX_PATH` 同样抓包验证，允许源码构建报告 `0.0.0`。 |
| **M5b** | 新增 `thinking_type`，按实际端点验证后开放 | MiMo Chat 显式配置命中，出站 `thinking.type=disabled`，无顶层 `reasoning_effort`。 |
| **M5d** | 完成 §5 的引擎、ACP 和客户端失败通道 | 分别覆盖本地拒绝、可归因 400、其他 400 和历史回放报错。失败后会话可继续，历史无错误助手文本。 |
| **M6** | 独立选一条已验证路由试用 rig 0.47.2 类型化方言，按实际协议选配 | 校验 Base URL、请求路径、鉴权、`max_tokens` 上限以及工具续步，抓包对照 Off 和正档位。符合路由契约后逐条推广。 |

M6 按路由绑定方言。DeepSeek 官方 Chat API 在省略 `thinking` 时支持用
`reasoning_effort:"none"` 关闭。验证 rig 方言时同时检查路径、鉴权及输出上限的默认值，
需要 legacy 上限字段的兼容网关显式保留该字段。
[DeepSeek Chat API](https://api-docs.deepseek.com/api/create-chat-completion/)

## 7. 兼容和维护

1. **未知编码的升级行为——发版验收项。** 原来依赖隐式 `none` 的私有路由，若没有已验证的
   路由证据或显式机制，会按 §2.0 提示并使用厂商默认。**上线前逐条取证下表**，决定"入内置
   窄表 / 要求显式配置 / 保持回退"：

   | 路由 | 现有证据 | 还缺什么 | 处置 |
   |---|---|---|---|
   | MiMo Token Plan `https://token-plan-cn.xiaomimimo.com/v1` + Chat + `mimo-v2.6-flash` | **关闭对照已做**：`reasoning_effort:"none"` / `thinking.type=disabled` / 模板开关三种均 `reasoning_chars=0` | — | **首条 `none` 兼容记录**，入表 |
   | 同端点 + `mimo-v2.6-pro` | 三协议通过的只是**默认请求**；关闭未对照 | 在该端点对 pro 做 Off 对照（none / thinking_type / 模板开关） | 取证后再决定入表或要求显式配置 |
   | Qwen3.8-27b（nuwao link `https://505fa7696d4844e6963414c4b68f6538-link.nuwao.com/v1`） | **2026-12-05 已取证**：模板默认思考开（`/tokenize` 裸 `<think>` 预填 53 token；省略时 reasoning_tokens 18–96）；`reasoning_effort:"none"` 与 `chat_template_kwargs.enable_thinking=false` 均 reasoning_tokens 0；`thinking.type=disabled` 被忽略；`off`/`high` 网关 400（只认 xhigh/medium/low） | — | **显式声明 `none`**（本机 provider 已配）；省略回退会让它继续思考，所以文档写明"探测后声明"，引擎不入表 |

   未完成取证的路由不上线"已验证"记录，保持 §2.0 末行回退并提示。
2. **配置持久化。** 目录与 `models.d` 负责档位等模型元数据，关闭机制放在实际 provider，
   实测兼容记录绑定端点、协议和模型，避免同名模型继承不同端点的编码。
3. **发布说明。** `0.18.85` 的引擎缺少 `thinking_off`，可能静默忽略此字段。以实际包含
   M5a 并完成联调的发布制品为准。ACP 保留旧变量兼容，去掉首项回填与自动推导的变化须
   同步 `FORK.md`、`NUWAX-HARNESS.md` 和发布说明。

## 8. 参考

- 抓包：`/tmp/e2e/nc-qwen4/bodies.jsonl`（nuwaxcode 7 条）、`/tmp/e2e/oc-qwen4/bodies.jsonl`
  （opencode dev 2 条）；复现代码 `proxy2.py`。
- 上游：`/Volumes/zhitai/git_workspace/opencode/packages/core/src/variant.ts`（Overlay 三层：
  `settings`/`body`/`headers`；`templateToggle`、`thinkingBody`、`chatTemplate`）。
- 引擎：`utils/cli/src/nuwax_env.rs`（启动组）、`convert_request.rs`（编码）、
  `reasoning_effort.rs`（轴）、`model-provider-info/src/lib.rs`（`validate()`）。
- 已落库方案：`thinking-control-axes-rig-plan-2026-12-04.md`、`qwen4-thinking-off-2026-12-04.md`。
