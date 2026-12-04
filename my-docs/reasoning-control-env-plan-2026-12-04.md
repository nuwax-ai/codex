# 思考控制：环境变量面板 + body 层 Overlay 泛化方案（2026-12-04）

**状态**：方案稿，待拍板。前置已落库（引擎 `69a40a790d`，ACP `0aa030c4`+）：
`thinking_off`（按模型声明关闭机制）、`reasoning_can_disable`（三轴分离）、rig 0.47.2、
目录快照刷新。**均未发版**（下个引擎版本 ≥ 0.18.86）。
**输入**：Qwen4 真机矩阵、nuwaxcode / opencode 上游抓包、上游 `variant.ts` 表驱动设计、
用户要求"多暴露环境变量，给懂配置的用户选择"。

## 0. 结论先行

| 发现 / 决策 | 要点 |
|---|---|
| **nuwaxcode / opencode 都不是"做对了"，是"没发"** | 抓包实证：两者对自定义 `openai-compatible` 的 qwen4 **均不发任何 reasoning 字段**，`CLAUDE_CODE_DISABLE_THINKING` / `NUWAX_DISABLE_THINKING` 被**完全忽略**；模型能答是因为 m10092 **默认关**。若部署默认改为开，两者会静默开始思考。 |
| **harness 的问题只有一个词** | `reasoning_effort:"none"` 是 OpenAI 私有词表；没有其它厂商用它表达关闭（上游方言表也印证：DeepSeek `thinking.disabled`、GLM `chat_template_kwargs.enable_thinking`、MiniMax `thinking_mode`、Kimi `thinking`）。 |
| **用户决策（2026-12-04）** | (a) **无元数据的模型默认省略**，不做任何参数设置——否则 agent 无法正常使用模型；只有用户**显式设置环境变量**才改写请求。(b) **不新增 `omit` 模式**（省略就是默认行为，不需要一个变量来表达）。(c) 新环境变量必须有明确设计理由、含义不重叠；先调研其它 agent 的参数再定（§2 调研、§2.1 最终清单）。 |
| **改名（用户决策）** | `NUWAX_THINKING_OFF_STYLE` → **`NUWAX_THINKING_OFF_STYLE`**：中心词从"动作"变"样式"，与 `NUWAX_DISABLE_THINKING`（开关）形成"关 / 怎么关"配对；ACP 旧名保留为 deprecated 别名（`resolveEnvAlias` 冲突即报错）；provider 字段 `thinking_off` 不改。 |
| **codex 复审修正（2026-12-04 晚）** | (a) "默认省略"**首版只限 Chat 线**——codex 回环实测：Anthropic 显式 Off 发 `thinking.type=disabled`、Responses 默认序列化出 `reasoning:null`，与 Chat 语义不同，其它协议保留原义。(b) "有档位声明 ⇒ 发 `none`"**不成立**为通用规则：档位声明不能推出能关，也不能推出该发 `none`；MiMo 的"已验证接受 `none`"作为**路由事实**保留，不作为推断。(c) `/tokenize` 返回 200（404 的是 `/v1/tokenize`），前文路径笔误已改。(d) M5a 的种子附着：支持完整启动组与 `-c model_provider=<id>`；仅由 config.toml/profile 间接选中时报错点名变量，**不从配置表任选一项**；`thinking_off` 须加入 `env_group_isolation` 白名单。(e) DeepSeek 官方契约：省略 `thinking` 时模式由 `reasoning_effort` 决定且支持 `none`——"档位与开关成对"**不是通用修复**，M6 改为独立 rig 方言试点。 |
| **方案：三层** | ① 环境变量面板（**收敛为 1 个新增**：`NUWAX_THINKING_OFF_STYLE`；`CAN_DISABLE` 与 `CHAT_REASONING_MODE` 不做，理由见 §2.1）；② `thinking_off` 泛化为 **body 层 Overlay**（一套编码支持多家拼写）；③ ACP 侧**停止自动推导**，无元数据 ⇒ 省略。 |
| **上游可借鉴的是抽象，不是数据** | 上游 qwen 的模板开关只在厂商专属 provider（nvidia 等）生效，`openai-compatible` 自定义路由拿不到；我们用的是**同一 Overlay 思路**，但面向自定义网关。 |

## 1. 抓包证据（同一路由 `m10092/v1` + `qwen4-35b-a3b`）

| 引擎 | 关闭意图 | 实际出站 body | 结果 |
|---|---|---|---|
| nuwaxcode 1.17.11 | `CLAUDE_CODE_DISABLE_THINKING=1`（**忽略**） | `model, max_tokens:32000, stream, stream_options, top_p`（+`tools/tool_choice`）——**无 reasoning 字段** | 200，默认关 |
| opencode dev `b2f1864f33` | 无 | `model, stream, stream_options`（+`max_completion_tokens:32000`）——**无 reasoning 字段** | 200，默认关 |
| harness（旧） | `NUWAX_DISABLE_THINKING=1` | `reasoning_effort:"none"` | **400** |
| harness（新，`thinking_off`） | 同上 | `chat_template_kwargs.enable_thinking=false`，无 effort | 200，**显式关** |

上游对 `openai-compatible` 的处理链：`variants()`（旧版 `id.includes("qwen") → {}`；新版
`openaiCompatible → openaiChat`，仅 `support.type==="effort"` 才发 `reasoning_effort`）
→ `options()` 不加 reasoning 字段 → SDK 把 `undefined` 省略 → **不发**。
新版 `nvidiaChat` 的 `toggleOnly("qwen") ⇒ templateToggle("enable_thinking")` 只对
`providerID==="nvidia"` 生效，自定义路由拿不到。

## 2. 环境变量面板（调研后收敛）

### 2.0 设计原则（用户要求）

1. **默认不干预（首版限 Chat 线）**：没有元数据的模型，引擎**一个 reasoning 字段都不发**（与
   opencode / nuwaxcode 一致），保证任何模型开箱能用；只有用户显式设置变量才改写。
   Anthropic / Responses 线保留原义（Anthropic 显式 Off 发 `thinking.type=disabled` 由 rig
   类型化通道回答；Responses 为透传），不在本次"省略"规则内。

   **Chat 线：用户意图 × 路由能力 矩阵**（M5a 的验收表）：

   | 用户意图 | 路由能力 | 行为 |
   |---|---|---|
   | 未选档位（Vendor default） | 任意 | 省略档位与开关。**仅声明 `EFFORT_LEVELS` 时也不替用户选首档**（ACP `fallbackEffort` 的"首项回填"要改，或明确标为兼容行为） |
   | 明确 Off | 有 `THINKING_OFF_STYLE` 条目 | 按声明编码；Qwen4 只发模板开关、不发 effort |
   | 明确 Off | 已验证接受 `none`（MiMo 路由） | 保留旧编码 `reasoning_effort:"none"` |
   | 明确 Off | 已确认不可关（`reasoning_can_disable=false` / 目录无 toggle 且有档位门） | 本地拒绝，零模型请求 |
   | 明确 Off | 能力未知（无元数据） | **回退厂商默认 + 提示本次未能明确关闭**；界面须反映真实结果，不把 200 显示成"已关闭" |
2. **一个变量只回答一个问题**，变量之间不重叠；每个变量能说清"没有它时会怎样"。
3. **非法值 fail-fast 点名变量**；`NUWAX_` 正名、`CODEX_` 别名沿用现有规则。

### 2.1 其它 agent 的参数对比

| agent | 怎么表达"关思考" | 怎么表达"怎么关" | 启发 |
|---|---|---|---|
| **opencode（上游）** | 用户选 `variant`（`none`/`low`/`high`/`thinking`…），**没有环境变量** | 按 provider 包名 + 模型 id 的**方言表**决定写法（`packages/core/src/variant.ts`）；配置文件可按模型声明 `capabilities.reasoning: {supported, toggle, effort[], budget}` | "能力声明"与"写法"分离；写法由**方言表**而非用户决定；自定义 `openai-compatible` 路由无方言 ⇒ **不发** |
| **nuwaxcode** | 无（不读任何关闭变量） | 无 | 不发字段；靠部署默认 |
| **claude-code** | `CLAUDE_CODE_DISABLE_THINKING`、`MAX_THINKING_TOKENS` | 固定 Anthropic 写法 | 意图变量只有开关与预算，不暴露写法 |
| **codex CLI（上游）** | `CODEX_MODEL_REASONING_EFFORT` | 固定 OpenAI 写法 | 同上 |
| **harness（现状）** | `NUWAX_DISABLE_THINKING`（意图）、`NUWAX_MODEL_REASONING_EFFORT`、`NUWAX_REASONING_EFFORT_LEVELS`（档位门）、`NUWAX_THINKING_OFF_STYLE`（按模型写法，ACP） | — | 已经比同类多一个"写法"维度，因为它要服务多家兼容网关 |

结论：**其它 agent 都不暴露"写法"**，因为它们面向固定协议；harness 面向多家兼容网关，写法
维度是必要的那一个。但"能否关"（`CAN_DISABLE`）与"编码策略"（`CHAT_REASONING_MODE`）
与现有变量重叠，**不新增**：

| 原拟变量 | 不做的理由 | 由谁覆盖 |
|---|---|---|
| `NUWAX_REASONING_CAN_DISABLE` | "能否关"已由 `NUWAX_REASONING_EFFORT_LEVELS`（声明档位即启动门）+ 目录 toggle + `THINKING_OFF` 隐含 三者决定；再加一个布尔会让用户困惑"配了 LEVELS 还要不要配 CAN_DISABLE" | 保留 config.toml 的 provider 字段 `reasoning_can_disable`（给 config.toml 用户），**不做环境变量** |
| `NUWAX_CHAT_REASONING_MODE` | `template` 等价于对所有模型配 `THINKING_OFF`；`omit` 就是默认行为（用户决策 b）；`effort` 也是默认 | `NUWAX_THINKING_OFF_STYLE` 已能表达 |
| `omit` 模式 | 与默认行为重复，且制造"配了但没关"的模糊 | 默认即省略 |

### 2.2 最终清单（只新增/补齐 1 个）

| 变量 | 取值 | 回答的问题 | 未设置时 |
|---|---|---|---|
| **`NUWAX_THINKING_OFF_STYLE`**（原名 `NUWAX_THINKING_OFF_STYLE`，ACP 已发版用旧名；**补引擎侧种子**） | JSON `{ "<model>": "<mechanism>" }`，首版机制：`chat_template_kwargs`、`thinking_type` | 关闭时线上怎么写（按模型） | 无元数据 ⇒ **省略字段**；有目录档位 ⇒ 发 `reasoning_effort:"none"`（旧行为） |
| `NUWAX_DISABLE_THINKING`（已有） | `1/true/yes/on` | 意图：把 effort 钉成 `none` | 不关闭 |
| `NUWAX_MODEL_REASONING_EFFORT`（已有） | 档位词 / `none` | 本次要哪个档位 | 厂商默认 |
| `NUWAX_REASONING_EFFORT_LEVELS`（已有） | 逗号档位表 | 允许哪些正数档位（启动门） | 不校验 |

引擎侧接线：`nuwax_env.rs` 新增 `NUWAX_THINKING_OFF_STYLE` 种子 → provider `thinking_off`
（可附着显式选中的 provider 或随启动组），`validate()` 已校验机制词表与 chat+rig。
CLI 直跑由此获得与 ACP 相同的表达能力。

## 2.3 厂商差异调研：哪些模型最容易需要配置（来源：opencode `variant.ts` 方言表 + 本机实测）

opencode 为 **60+ provider 包**各写一个方言函数，其中与我们相关的国内/自建厂商差异如下
（"关"一列是该厂商**唯一**可行的关闭写法；"档位"列是正数档位的写法）：

| 厂商 / 路由 | 关 | 正数档位 | 不关时 | 备注（上游实测结论） |
|---|---|---|---|---|
| **OpenAI** | `reasoning_effort:"none"` | `reasoning_effort` | 省略 | 唯一用 `none` 的厂商；`-pro`/o 系/部分 GPT-6 收到 `none` 直接 400 |
| **Qwen（vLLM 自建）** | `chat_template_kwargs.enable_thinking:false` | `reasoning_effort`（模板接受 `low/high/xhigh`） | 省略=关（m10092 默认） | **最容易出差异**：schema 与模板词表互斥，`none`/`off` 各被一层拒；**只能**用模板开关 |
| **Qwen（DashScope/alibaba 托管）** | 顶层 `enable_thinking:false` | `enable_thinking:true` + `reasoning_effort` | 托管默认开 | 托管与自建**写法不同**：托管用顶层 `enable_thinking`，自建用 `chat_template_kwargs` |
| **DeepSeek** | `thinking:{type:"disabled"}`；**省略 `thinking` 时由 `reasoning_effort` 决定，支持 `none`**（官方 Chat 契约） | `reasoning_effort`（可省略 `thinking`） | 默认开 | codex 修正：成对发送**不是**通用要求；rig 0.47.2 的 deepseek 方言把 effort 与 `thinking:enabled` 同发只是其中一种写法 |
| **GLM / Z.AI** | `thinking:{type:"disabled"}`；GLM-5.3/5.4/coding-plan **不可关** | `thinking:{enabled,clear_thinking:false}` + `reasoning_effort` | 默认开 | **按版本分叉**：≤5.2 可 toggle，≥5.3 只档位；`clear_thinking:false` 回放必需 |
| **Kimi / Moonshot** | `thinking:{type:"disabled"}`（K2.5/K2.6） | `reasoning_effort`（low/high/max） | 默认开 | K2-thinking / K2.7-code **固定开**，不认任何开关 |
| **MiniMax** | M3：`chat_template_kwargs.thinking_mode:"disabled"`（NVIDIA 托管）或 `thinking:{type:"disabled"}`（官方） | M3.1-Flash：`thinking:adaptive` + `reasoning_effort` | 默认开 | M2 系固定开；**同一模型在 NVIDIA 与官方端点写法不同** |
| **MiMo（小米）** | `thinking:{type:"disabled"}`（也认 `reasoning_effort:"none"` 与模板开关） | 不认档位（只开/关） | 默认开 | 本机实测三种写法都关；档位 `low` 被忽略 |
| **Google / Gemini** | `thinkingConfig.thinkingBudget:0`（2.5 Flash） | `thinkingLevel` | — | 2.5 Pro / Gemini 3 **不可关**，`minimal` 不是关 |
| **Anthropic / Claude** | `thinking:{type:"disabled"}` | `thinking:adaptive` + `output_config.effort` | 省略=按模型默认 | Sonnet 5.5 要 `between_tools`；Opus 5.5 / Fable 一律 400 |

**结论：差异最大的三类**，也是 `THINKING_OFF_STYLE` 最需要覆盖的对象：

1. **自建 vLLM/sglang（Qwen/DeepSeek/GLM 开源权重）**：同一模型在托管端点和自建端点**写法不同**
   （托管 `enable_thinking` 顶层 / `thinking.type`；自建 `chat_template_kwargs`），且部署默认开/关不定——
   **用户必须能指定**，目录元数据描述的是托管端点。
2. **按版本分叉的家族**（GLM 5.2 vs 5.3+、Kimi K2.6 vs K2-thinking/K3）：关闭可用性随小版本变，
   名字规则不可靠，需要目录 `toggle` 行 + 用户覆写。
3. **"档位与开关成对"的写法**（GLM、MiniMax Flash 的部分端点；DeepSeek 官方**不要求**）：
   rig 0.47.2 的类型化方言已能生成"档位 + 开关"组合——M6 改为**独立 rig 方言试点**复用它，
   不在 harness 手写。具体路由的能力限制（如 GLM-5.3-Flash Coding Plan 禁止关闭）仍由 harness 保留。

opencode 给用户的配置面（`Config.ModelOverlays`）只有三层：`settings`（SDK 选项）、`body`（原始
请求体键）、`headers`。它**不暴露**"选哪种方言"——方言由 provider 包名决定；用户只在配置文件里
按模型声明 `capabilities.reasoning`。我们的 `THINKING_OFF_STYLE`（按模型选写法）对应它的 `body`
overlay，`REASONING_EFFORT_LEVELS` 对应它的 `effort[]`。

### 2.3.1 `THINKING_OFF_STYLE` 的机制词表（按上表收敛）

| 机制值 | 写法 | 覆盖 |
|---|---|---|
| `chat_template_kwargs`（已有） | `chat_template_kwargs.enable_thinking=false` | Qwen / 任意 vLLM、sglang 自建；NVIDIA 托管 |
| `thinking_type`（M5b 新增） | `thinking:{type:"disabled"}` | DeepSeek、GLM ≤5.2、Kimi K2.5/2.6、MiMo、MiniMax 官方、Claude 兼容端点 |
| `enable_thinking`（待需求） | 顶层 `enable_thinking:false` | DashScope / 阿里云托管 Qwen |
| `thinking_mode`（待需求） | `chat_template_kwargs.thinking_mode:"disabled"` | MiniMax-M3 on NVIDIA |

首版只开前两个（本机已实测）；后两个**等有真实路由再开**，避免"配置能过校验却没有实现"。

## 3. `thinking_off` 泛化：body 层 Overlay

现状 `ThinkingOff` 只有一个变体 `ChatTemplateKwargs`。上游 `variant.ts` 的启发是：
关闭/档位本质是**往请求的某一层写一个键**。泛化为：

```rust
pub enum ChatReasoningOverlay {
    /// chat_template_kwargs: {"enable_thinking": false}   —— vLLM / sglang / Qwen
    TemplateEnableThinking { enabled: bool },
    /// thinking: {"type": "disabled"}                      —— DeepSeek / Kimi / MiMo(anthropic 形)
    ThinkingType { ty: "disabled" | "enabled" },
    /// chat_template_kwargs: {"thinking": false}           —— DeepSeek 模板 / NVIDIA
    TemplateThinking { enabled: bool },
    /// chat_template_kwargs: {"thinking_mode": "disabled"} —— MiniMax-M3（NVIDIA）
    TemplateThinkingMode { mode: "disabled" | "enabled" },
}
```

编码规则（`convert_request.rs` chat 分支）：

| 触发 | 动作 |
|---|---|
| 显式关闭（`Some(None)`）+ 命中 overlay | 写 overlay，**不发** `reasoning_effort` |
| 显式关闭 + `mode=omit` | 不发任何字段 + `tracing::warn!("explicit off sent as omission; deployment default decides")` |
| 显式关闭 + 无 overlay / `mode=effort` | 发 `reasoning_effort:"none"`（旧行为） |
| 正数档位 | 照旧 `reasoning_effort`；若 overlay 是 `ThinkingType`，同时发 `thinking:{enabled}`（DeepSeek 要求"开 + 档位"成对）—— **v2 再做**，首版正数档位不动 |

配置值扩展（`thinking_off` 的 map 值）：`chat_template_kwargs`（兼容）、`thinking_type`、
`template_thinking`、`template_thinking_mode`。首版只新增 **`thinking_type`**（MiMo/DeepSeek/Kimi
三家都实测认），其余待有需求再开，避免"配置能过校验却没有实现"（minimax 复审原则）。

## 4. ACP 侧：停止自动推导（用户决策 a）

当前 `verifiedThinkingOff` 对精确 `qwen4-35b-a3b` 自动推导模板开关——**撤掉**。改为：

```
NUWAX_THINKING_OFF_STYLE 显式设置 → 写进 gateway provider（含磁盘 config.toml provider）
否则 → 不写任何 thinking_off；引擎按默认：无元数据省略 / 有档位发 none
```

Qwen4 m10092 的两种可用法：(1) **什么都不配**：`NUWAX_DISABLE_THINKING=1` + `THINKING_OFF_STYLE`
未设 → 无元数据 ⇒ **省略** → 200（部署默认关）；(2) 要**显式**关：`NUWAX_THINKING_OFF_STYLE=
'{"qwen4-35b-a3b":"chat_template_kwargs"}'` → 模板开关。两条路都通，且都是用户可见的行为。

注意（codex 修正）："有档位声明 ⇒ 发 `none`"**不是规则**。MiMo 发 `none` 能关是一条**路由事实**
（本机实测），由目录 `toggle` 行放行、编码器走默认 `reasoning_effort:"none"`；它不能推广为
"声明了档位就发 none"。能力未知的路由 + 明确 Off ⇒ 回退厂商默认并提示（见 §2.0 矩阵末行）。

## 5. 失败通道（仍未做，一起排）

引擎：`ApiError::InvalidRequest` 目前落到 `CodexErrorInfo::Other`。新增结构化变体
`CodexErrorDetails::ReasoningControlRejected { model, refused, hint }`，app-server 映射为
`reasoning_control_rejected`；ACP 识别后发 `sessionFailure.kind=request_rejected`、不发助手
文本；客户端 `shouldFailTurn` 认它。只对**本地拒绝**（档位门/轴）与网关 400 文案含
`reasoning_effort`/`thinking` 的情况分类，不按所有 400 猜。

## 6. 实施顺序（codex 复审后）

| M | 内容 | 验收（M5a+M5c 合并验证） |
|---|---|---|
| **M5a**（引擎） | ① `NUWAX_THINKING_OFF_STYLE` 种子：支持完整启动组与 `-c model_provider=<id>`；仅 config.toml/profile 间接选中 → **报错点名变量**，提示写到该 provider 的 `thinking_off`，不从配置表任选；② `thinking_off` 加入 `env_group_isolation` 白名单；③ **Chat 线**按 §2.0 矩阵实现"能力未知 + 明确 Off ⇒ 回退厂商默认 + 提示"（其它线不动） | 回环抓包：未选档位省略；显式 style 只发模板开关；未知模型回退并提示；GLM 零请求拒绝；**同会话切回 Vendor default 的首请求**省略 |
| **M5c**（ACP） | 撤掉 Qwen4 自动推导；新名 `NUWAX_THINKING_OFF_STYLE` 优先、旧名兼容（**两个 JSON 对象解析后不同才报冲突**）；`canTurnOff` 读 `reasoning_can_disable`；`fallbackEffort` 的"首项回填"按 §2.0 改掉或标兼容 | 与 M5a 同一批用例 |
| **发版** | 引擎先发（含 `thinking_off`/三轴/M5a）→ ACP **锁定实际含功能的版本**并联调（UA 门禁已移除；`NUWAX_PATH` 用真实抓包确认能力，源码二进制可保持 0.0.0） | 真机 Qwen4 全链路 |
| **M5b** | `ThinkingOff` 加 `thinking_type` 变体即可（不做通用 body Overlay）；MiMo Chat 对照 | 真机 MiMo：`thinking.type=disabled`、无 `reasoning_effort` |
| **M5d** | 失败通道：本地档位拒绝 → 专门错误类型；网关 400 **按参数路径/错误码/已验证的窄形态**识别，不按文案含 `thinking` 猜（推理历史回放错误也会提到这个词）；Electron 未声明 typed failure，验收覆盖它实际读取的终态元数据 | 本轮失败、会话保留、**无 `agent_message` 错误文本进历史** |
| **M6** | 独立 rig 方言试点：复用 rig 0.47.2 的 DeepSeek/Z.AI/MiniMax/MiMo 类型化映射生成"档位 + 开关"组合 | 真机对照 |

## 7. 风险与边界

1. **默认省略的语义**：无元数据模型不发字段，关不关由部署默认决定（与 opencode 一致）；
   文档明示"要显式关就配 `NUWAX_THINKING_OFF_STYLE`"。
2. **有档位声明但无机制仍发 `none`**：MiMo 实测可关；Qwen4 这类若用户声明了档位又没配机制
   会 400——拒绝文案已点名 `THINKING_OFF`/`reasoning_can_disable`，属配置不完整而非引擎问题。
3. **`thinking_type` 与 `reasoning_effort` 的互斥**：命中 overlay 时**绝不**同时发 effort
   （Qwen4 实测同时发会 400）。
4. **环境变量数量**：新增 0 个（`THINKING_OFF` 已存在于 ACP，本次只补引擎种子）；
   `reasoning_can_disable` 保留为 config.toml 专用字段。
5. **ACP 版本门槛**：仍需 ≥ 0.18.86 的引擎；旧引擎会静默忽略新 provider 字段。
6. **ACP 首项回填**：`fallbackEffort()` 把 `REASONING_EFFORT_LEVELS[0]` 当默认档位——与"声明档位
   只做校验、不替用户选档"的分工冲突，M5c 必须处理。
7. **改名兼容**：ACP 1.2.72+ 已用 `NUWAX_THINKING_OFF_STYLE` 发版；新名 `NUWAX_THINKING_OFF_STYLE`
   优先、旧名 deprecated 别名，两者同时设不同值即报错（沿用 `resolveEnvAlias`）。引擎侧
   （未发版）直接只认新名。

## 8. 参考

- 抓包：`/tmp/e2e/nc-qwen4/bodies.jsonl`（nuwaxcode 7 条）、`/tmp/e2e/oc-qwen4/bodies.jsonl`
  （opencode dev 2 条）；复现代码 `proxy2.py`。
- 上游：`/Volumes/zhitai/git_workspace/opencode/packages/core/src/variant.ts`（Overlay 三层：
  `settings`/`body`/`headers`；`templateToggle`、`thinkingBody`、`chatTemplate`）。
- 引擎：`utils/cli/src/nuwax_env.rs`（启动组）、`convert_request.rs`（编码）、
  `reasoning_effort.rs`（轴）、`model-provider-info/src/lib.rs`（`validate()`）。
- 已落库方案：`thinking-control-axes-rig-plan-2026-12-04.md`、`qwen4-thinking-off-2026-12-04.md`。
