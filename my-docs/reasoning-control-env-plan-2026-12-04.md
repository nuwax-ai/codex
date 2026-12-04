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
| **方案：三层** | ① 环境变量面板（用户可显式选写法/档位/能否关）；② `thinking_off` 泛化为 **body 层 Overlay**（一套编码支持多家拼写）；③ ACP 侧"能力缺失 ⇒ 降级"规则替代精确 id 白名单。 |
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

## 2. 环境变量面板（新增，全部可选，未设置 = 旧行为）

设计原则：**懂的人能精确表达；不懂的人零配置不变**。非法值一律 fail-fast 点名变量。
`NUWAX_` 为正名，`CODEX_` 为别名（沿用现有别名规则：两种拼写冲突即报错）。

| 变量 | 取值 | 作用 | 落点 |
|---|---|---|---|
| **`NUWAX_THINKING_OFF`**（已有，ACP 侧） | JSON `{ "<model>": "<mechanism>" }`，机制见 §3 | 按模型声明关闭写法；`{}` 停用自动推导 | provider `thinking_off` |
| **`NUWAX_REASONING_CAN_DISABLE`**（新） | `true` / `false` | 显式声明"能否关"（三态轴的显式态）；`false` 须与 `NUWAX_REASONING_EFFORT_LEVELS` 同配 | provider `reasoning_can_disable` |
| **`NUWAX_REASONING_EFFORT_LEVELS`**（已有） | 逗号档位表 | 允许哪些正数档位 | provider `reasoning_effort_levels` |
| **`NUWAX_MODEL_REASONING_EFFORT`**（已有） | 档位词 / `none` | 本次请求的档位 / 关闭意图 | `model_reasoning_effort` |
| **`NUWAX_DISABLE_THINKING`**（已有） | `1/true/yes/on` | 把 effort 固定为 `none`（**意图**） | ACP → `effort=none` |
| **`NUWAX_CHAT_REASONING_MODE`**（新） | `effort`（默认）/ `template` / `omit` | **chat 线编码策略**：`effort`=发 `reasoning_effort`（旧行为）；`template`=显式关闭时改发 `chat_template_kwargs.enable_thinking=false`（等价于对**所有**模型配 `thinking_off`，适合 vLLM/sglang 自建部署）；`omit`=显式关闭时**省略**字段（依赖部署默认关，与 nuwaxcode 行为一致，并打 warn） | 桥编码分支 |

### 2.1 为什么要 `NUWAX_CHAT_REASONING_MODE`

`thinking_off` 是按模型 map，适合"一个 provider 多模型"；但自建部署用户通常**整条路由**
都是同一种网关（vLLM/sglang 全部吃模板开关），让他为每个模型 id 写一遍 map 很烦。
`NUWAX_CHAT_REASONING_MODE=template` 一个变量覆盖整条路由，`thinking_off` 的按模型
条目仍可叠加（map 优先于 mode）。`omit` 给"我知道这台默认关、就想跟 nuwaxcode 一样"
的用户一个**显式**选择，并记录 warn（不把"省略后的 200"当已关闭）。

### 2.2 引擎侧接线（`utils/cli/src/nuwax_env.rs`）

现有机制：`NUWAX_*` 启动组 → `nuwax_env_overrides()` → 种进 `model_providers.nuwax-env.*`。
新增两个种子，照 `reasoning_effort_levels` 的模式（可附着到显式选中的 provider，或随组）：

- `NUWAX_THINKING_OFF`：解析 JSON → `thinking_off = { "<model>" = "<mechanism>" }`（引擎
  `validate()` 已校验机制词表与 chat+rig 约束；这里只做形状解析，与 ACP 侧解析器**同一语法**）。
- `NUWAX_REASONING_CAN_DISABLE`：解析 `true/false` → `reasoning_can_disable`。
- `NUWAX_CHAT_REASONING_MODE`：新 provider 字段 `chat_reasoning_mode`（枚举，默认 `effort`），
  `validate()`：`template`/`omit` 要求 chat + rig（同 `thinking_off` 的守卫）。

CLI 直跑（不经 ACP）的用户由此获得与 ACP 相同的表达能力；ACP 侧继续把它消费进 gateway
provider（已做 `NUWAX_THINKING_OFF`，补 `CAN_DISABLE` 与 `MODE` 两项即可）。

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

## 4. ACP 侧：能力缺失 ⇒ 降级（替代精确 id 白名单）

当前：`verifiedThinkingOff` 对精确 `qwen4-35b-a3b` 推导模板开关。改为**规则**：

```
若 NUWAX_CHAT_REASONING_MODE 显式设置 → 用它（用户说了算）
否则若模型在目录有 toggle 行且用户未声明档位 → 推导 thinking_type（DeepSeek/Kimi/MiMo 族）
否则若模型无目录行（自建）且 provider 为 chat+rig → 推导 chat_template_kwargs，
     并 warn "unlisted model on a self-hosted route: derived the template switch; set
     NUWAX_THINKING_OFF='{}' to opt out"
否则 → 不推导（旧行为，发 none）
```

这样 Qwen4 自建零配置可用（比 nuwaxcode 多一步**显式关**），DeepSeek/Kimi/MiMo 自动走
正确拼写，GLM（目录无 toggle）保持拒绝；任何一步用户都可用环境变量覆盖或关掉。

## 5. 失败通道（仍未做，一起排）

引擎：`ApiError::InvalidRequest` 目前落到 `CodexErrorInfo::Other`。新增结构化变体
`CodexErrorDetails::ReasoningControlRejected { model, refused, hint }`，app-server 映射为
`reasoning_control_rejected`；ACP 识别后发 `sessionFailure.kind=request_rejected`、不发助手
文本；客户端 `shouldFailTurn` 认它。只对**本地拒绝**（档位门/轴）与网关 400 文案含
`reasoning_effort`/`thinking` 的情况分类，不按所有 400 猜。

## 6. 实施顺序

| M | 内容 | 验收 |
|---|---|---|
| **M5a** | 引擎：`NUWAX_CHAT_REASONING_MODE` + `NUWAX_REASONING_CAN_DISABLE` + `NUWAX_THINKING_OFF` 种子；`chat_reasoning_mode` 字段；`omit` 分支 + warn | 单测：三模式 × 显式关闭/正数档位；真机 Qwen4 三模式抓包 |
| **M5b** | 引擎：`ChatReasoningOverlay` + `thinking_type` 变体；`validate()` 词表扩展 | 真机 MiMo chat：`thinking_type` 关闭生效、无 `reasoning_effort` |
| **M5c** | ACP：消费三个变量；降级规则替代白名单；`canTurnOff` 读 `reasoning_can_disable` | ACP 单测 + Qwen4/DeepSeek/GLM 三路由 e2e |
| **M5d** | 失败通道（引擎变体 → ACP kind → 客户端判定） | 400/本地拒绝均标失败、不进历史 |
| M6 | DeepSeek "开 + 档位"成对编码（正数档位叠加 `thinking:enabled`） | DeepSeek 真机 |

M5a–c 可合并进 **0.18.86**（与已落库的 `thinking_off` / 三轴一起发）；M5d 涉及客户端，另排。

## 7. 风险与边界

1. **`omit` 的语义**：只是"不发"，不保证关；warn 必须可见。文档明示"依赖部署默认"。
2. **推导的误伤面**：无目录行的自建模型一律推导模板开关，若某网关拒收未知字段会 400——
   这是上游 nvidia 分支同样的赌注；逃生口 `{}` 一行即可，且日志可见。
3. **`thinking_type` 与 `reasoning_effort` 的互斥**：命中 overlay 时**绝不**同时发 effort
   （Qwen4 实测同时发会 400）。
4. **环境变量数量**：新增 2 个（`CAN_DISABLE`、`CHAT_REASONING_MODE`），都有默认值，
   未设置 = 旧行为；文档集中在 NUWAX-HARNESS.md 一张表。
5. **ACP 版本门槛**：仍需 ≥ 0.18.86 的引擎；旧引擎会静默忽略新 provider 字段。

## 8. 参考

- 抓包：`/tmp/e2e/nc-qwen4/bodies.jsonl`（nuwaxcode 7 条）、`/tmp/e2e/oc-qwen4/bodies.jsonl`
  （opencode dev 2 条）；复现代码 `proxy2.py`。
- 上游：`/Volumes/zhitai/git_workspace/opencode/packages/core/src/variant.ts`（Overlay 三层：
  `settings`/`body`/`headers`；`templateToggle`、`thinkingBody`、`chatTemplate`）。
- 引擎：`utils/cli/src/nuwax_env.rs`（启动组）、`convert_request.rs`（编码）、
  `reasoning_effort.rs`（轴）、`model-provider-info/src/lib.rs`（`validate()`）。
- 已落库方案：`thinking-control-axes-rig-plan-2026-12-04.md`、`qwen4-thinking-off-2026-12-04.md`。
