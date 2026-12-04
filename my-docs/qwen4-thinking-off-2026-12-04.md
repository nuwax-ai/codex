# Qwen4 关闭思考：根因、方案 v4 与实施清单

**状态**：引擎和 ACP 已实现，待用新版引擎联调发布（2026-12-04）。本部署的 vLLM 网关无法修改。
**范围**：引擎（`codex-rust-rig-bridge`）与 ACP 适配器（`fork-codex-acp-ts`）。
Electron 客户端的失败事件处理另行接入。

## 实施进展（2026-12-04，引擎侧已落地）

- `codex-client`：新增 `ThinkingOff`（v1 仅 `chat_template_kwargs`）与
  `Provider.thinking_off`（`HashMap<模型 id, ThinkingOff>`）。
- `codex-model-provider-info`：新增可选字段
  `thinking_off = { "<模型 id>" = "chat_template_kwargs" }`；
  `validate()` 在配置加载期校验词表（非法值点名模型与字段），
  `to_api_provider()` 解析成运行时表。
- 桥：`reasoning_effort::thinking_off_for(provider, model)` 按**本次请求的模型**
  查表；chat 编码在显式关闭（`Some(ReasoningEffort::None)`）时发
  `chat_template_kwargs: {"enable_thinking": false}` 且不发 `reasoning_effort`；
  `check_declared` 对已配置路由放过"显式关闭"，正数档位照旧校验。
- 配置加载期守卫：`validate()` 同时对非空映射要求 **chat wire + rig 桥**（其它
  组合直接拒绝），并校验机制词表；schema 夹具 `core/config.schema.json` 已用
  `just write-config-schema` 重新生成（schema 测试通过）。
- 证据：桥 `294 tests run: 294 passed, 1 skipped`（串行、无代理环境）；
  provider-info `57 passed`；新增 6 条定向测试（编码 3、档位门 1、配置映射 1、
  加载期校验 1）。
- ACP 的会话档位校验和请求配置使用同一份目标 provider 映射。未声明时按**精确模型 id**
  推导：网关服务 `qwen4-35b-a3b`（与部署地址无关）即写入 `chat_template_kwargs`；其它
  Qwen4 id 不推导（用户决策 2026-12-04：不做 `qwen4*` 家族推导），Qwen3.8 仍发 `none`。
  显式 `NUWAX_THINKING_OFF` 优先，`{}` 停用推导。Java/平台无需新增字段。
- **引擎版本门禁已移除（用户决策 2026-12-04 晚）**：原先发送显式关闭前按运行引擎
  user-agent 版本硬校验（≥0.18.85，含 `NUWAX_PATH`），并在旧引擎上回读原始配置层找声明。
  实测它把本地源码构建全部拒掉——workspace 版本恒为 `0.0.0`，只有发版 CI 盖 tag 号
  （dev 客户端换入本地引擎后，Qwen4 关思考的 prompt 在 5ms 内被拒、从未出站）。
  决策：ACP 与 Harness 配套发版且 ACP 锁定引擎版本，ACP 不做此拦截；顺带删掉只为门禁
  服务的原始配置层回读。磁盘 provider 现在只读引擎有效配置里的 typed `thinking_off`。
  回归测试：引擎 UA 报 `0.0.0` 时显式关闭的 prompt 直达 `sendPrompt`（对旧门禁必败）。
- ACP 会检查当前会话从用户或项目 `config.toml` 加载的 provider 的 `thinking_off` 声明。
- 选择 Vendor default 后，ACP 在下一次默认档位的 `turn/start` 里原子清除线程已保存的
  effort。已用 Harness `0.18.84` 和回环网关验证，先发 `none`，切回默认后的首请求省略该字段。
- 待接通客户端 `request_rejected` 失败通道，并将 ACP 依赖锁到支持 `thinking_off`
  的发布版引擎（平台下发已不需要：既有"关思考"参数 + 精确模型推导即可）。
- 注意：旧引擎没有该字段且 `ModelProviderInfo` 不拒绝未知键，会**静默忽略**。门禁
  移除后这由发版链保证：ACP 必须与含该字段的引擎版本一起发（0.18.85 已发且不含）。

## 结论先行

1. **同一台网关的两层校验对关闭值不一致**。外层请求校验只接受
   `none/minimal/low/medium/high/xhigh/max`，模型模板只接受 `xhigh/high/low/off`。
   两者交集 `{low, high, xhigh}` 里没有"关闭"，所以**这台部署不存在任何能表达
   关闭的 `reasoning_effort` 值**。
2. **因此不能靠 400 错误自愈**（我最初的 v1 方案已作废）：在两层错误之间来回，
   永远收敛不了。
3. **P0 可以让该路由走 Vendor default**。P1 由引擎和 ACP 在明确关闭时使用
   `chat_template_kwargs`，并按已实测的目标路由配置。
4. **不做的事**：不按模型名全局映射、不把"省略后 200"记成"已关闭"、不跨 vendor
   猜关闭机制、不给最终用户暴露配置项。

## 1. 证据

### 1.1 客户端抓包（`test-llm-proxy`，2026-12-04 06:32Z）

```
POST /api/proxy/model/chat/completions   model=qwen4-35b-a3b
body: {"model":"qwen4-35b-a3b", ..., "reasoning_effort":"none"}
← 400 {"error":{"message":"unsupported reasoning_effort value: 'none',
        expected one of ('xhigh', 'high', 'low', 'off')", ...}}
```

同一条客户端的同一条链路，对 `qwen3.8-27b` 发过 **442 条**带
`reasoning_effort:"none"` 的请求，全部 200。同一模型不带该字段的标题请求也是 200。

### 1.2 目标部署实测（`m10092.nuwax.com/v1`，占位 key）

| 请求 | 结果 |
|---|---|
| 省略 `reasoning_effort` | **200**，响应 `reasoning: null` |
| `reasoning_effort: "none"` | **400 模板层**：`unsupported reasoning_effort value: 'none', expected one of ('xhigh','high','low','off')` |
| `reasoning_effort: "off"` | **400 外层 pydantic**：`literal_error: Input should be 'none','minimal','low','medium','high','xhigh' or 'max'` |
| 顶层 `chat_template_kwargs: {"enable_thinking": false}` | **200** |

`/tokenize` 对照（codex 实测）：省略档位 38 个提示 token，`enable_thinking:false`
同样 38 个，末尾都预填闭合的 `<think></think>`；`enable_thinking:true` 为 37 个、
只预填 `<think>`。→ **这台部署当前默认关闭思考**，但"省略 = 关闭"只是该部署的模板
默认，不能推广为通用保证。

### 1.3 按网关记录 Chat 实测结果

以下结果来自 2026-12-04 的对照请求。`200 仍有推理` 表示响应中还有推理内容或推理标记。
结果绑定到 Base URL、Chat 协议和精确模型 ID，可用于选配置。

| Base URL | 实测模型 | 顶层 `enable_thinking: false` | 嵌套 `chat_template_kwargs.enable_thinking: false` |
|---|---|---|---|
| `https://m10092.nuwax.com/v1` | `qwen4-35b-a3b` | 顶层开关没有改变默认生成提示 | 200，关闭生效；`/tokenize` 与显式开启对照通过 |
| `https://token-plan-cn.xiaomimimo.com/v1` | `mimo-v2.6-flash` | 200，仍有推理 | 200，关闭生效；流式对照和 `thinking.type=disabled` 均通过 |
| `https://open.bigmodel.cn/api/coding/paas/v4` | `GLM-5.3-Flash` | 400，明确拒绝关闭 | 200，仍有推理 |
| `https://api.stepfun.com/step_plan/v1` | `step-5-preview`、`step-3.7-flash` | 200，仍有推理 | 200，仍有推理 |
| `https://api.kimi.com/coding/v1` | `kimi-k3`、`kimi-k3.1-pro` | 200，仍有推理 | 200，仍有推理 |
| `https://api.minimax.cn/v1` | `MiniMax-M3.1-Flash`、`MiniMax-M3` | 200，仍有推理 | 200，仍有推理 |

MiMo Pro 的实际模型 ID 是 `mimo-v2.6-pro`。上表的关闭参数对照针对 Flash；Pro 的三协议默认请求结果见 §1.4。

rig 目录缺少的模型通用信息可通过 `~/.nuwax-harness/models.d/*.toml` 覆盖。
`vendor/overlay.toml` 和用户 overlay 的 `[effort.<模型>]` 可记录已验证的档位。
和部署相关的关闭方式放在 provider 配置里。例如，Qwen4 直连路由可写为：

```toml
model = "qwen4-35b-a3b"
model_provider = "qwen4-vllm"

[model_providers.qwen4-vllm]
name = "Qwen4 vLLM"
base_url = "https://m10092.nuwax.com/v1"
wire_api = "chat"
experimental_bridge = "rig"
env_key = "NUWAX_API_KEY"
thinking_off = { "qwen4-35b-a3b" = "chat_template_kwargs" }
```

ACP 经代理地址访问同一个已验证后端时，可以在该路由的启动配置里显式设置
`NUWAX_THINKING_OFF='{"qwen4-35b-a3b":"chat_template_kwargs"}'`。

### 1.3b nuwaxcode / opencode 抓包（2026-12-04 晚，同一路由 `m10092/v1` + `qwen4-35b-a3b`）

| 引擎 | 关闭意图 | 出站 body | 结果 |
|---|---|---|---|
| nuwaxcode 1.17.11 | `CLAUDE_CODE_DISABLE_THINKING=1` + `NUWAX_DISABLE_THINKING=1`（**均被忽略**） | 7 条请求：`model, max_tokens:32000, stream, stream_options, top_p`（后 6 条 +`tools/tool_choice`），**无任何 reasoning 字段** | 200，部署默认关 |
| opencode dev `b2f1864f33` | 无 | 2 条请求：`model, stream, stream_options`（+`max_completion_tokens:32000`），**无任何 reasoning 字段** | 200，答"2" |

**结论**：两者都不是"会关闭思考"，而是"不发 + 部署默认关"。nuwaxcode 不读任何
关闭变量；上游的 qwen 模板开关只在厂商专属 provider（nvidia）生效，`openai-compatible`
自定义路由拿不到。若部署默认改为开，两者会静默开始思考。harness 的 `thinking_off`
是唯一**显式、可验证**的关闭。详见 [reasoning-control-env-plan-2026-12-04.md](reasoning-control-env-plan-2026-12-04.md)。

### 1.4 ACP 三协议回归

2026-12-04，使用修复后的 ACP 工作区和本地 Harness 候选二进制
（版本 `0.0.0`，SHA-256 前缀 `4f044198ef69`）对上述套餐地址发起真实会话。
GLM 的 Anthropic 和 Responses 地址分别为 `https://open.bigmodel.cn/api/anthropic`
与 `https://open.bigmodel.cn/api/v1`，Chat 地址见上表。

| 模型 | Chat | Anthropic | Responses |
|---|---|---|---|
| `mimo-v2.6-flash` | 通过 | 通过 | 通过 |
| `mimo-v2.6-pro` | 通过 | 通过 | 通过 |
| `GLM-5.3-Flash` | 通过 | 通过 | 通过 |
| `step-3.7-flash`、`step-5-preview` | 均通过 | 均通过 | 均通过 |
| `kimi-k3`、`kimi-k3.1-pro` | 均通过 | 均通过 | 均通过 |
| `MiniMax-M3.1-Flash`、`MiniMax-M3` | 均通过 | 均通过 | 均通过 |

按正确模型 ID 统计，27 个组合均返回正常答案。每项各发出一次模型请求，均未注入 Qwen4 的模板开关。
Step Responses 实测使用 Base URL `https://api.stepfun.com/step_plan/v1`。
首次用 `mimo-v2.6` 请求返回 `400 Unsupported model`，该 ID 不纳入组合统计。
GLM 的 Chat 显式 `low` 在前后两版均成功；Chat 和
Anthropic 显式关闭时，前后两版均在出站前拒绝，抓包为零请求。上述检查覆盖短提示的首轮。

## 2. 根因链路

1. 平台下发 `NUWAX_DISABLE_THINKING=1`（`agent_config.env`）；
2. 客户端透传，并兼容 `CLAUDE_CODE_DISABLE_THINKING` 拼写
   （`acpClient.ts:1072-1082`）；
3. ACP 把关闭意图钉成 `"none"`
   （`CodexAcpClient.ts:1363`，`isThinkingDisabled() ? "none" : reasoningEffort`）；
4. 引擎 chat 分支把它原样写成顶层 `reasoning_effort`（`convert_request.rs:135-143`）；
5. 网关外层校验通过（`none` 合法），模板层拒绝（只认 `off`）→ 400。

ACP 将 Vendor default 的顶层 `effort` 转成 `null`。顶层 `null` 继承线程档位，所以适配器
在需要清除旧档位时，同一条 `turn/start` 还发送 `collaborationMode.settings.reasoning_effort: null`。
回环验收以首条网关请求不带 `reasoning_effort` 为准。

## 3. 设计原则（吸收两轮 codex review）

| # | 原则 | 原因 |
|---|---|---|
| 1 | 字段未设置 = 旧行为 | `NUWAX_DISABLE_THINKING` 是明确意图；默认改 `omit` 会让 qwen3.8 这类接受 `none` 的路由静默退回厂商默认 |
| 2 | 首版只实现 `chat_template_kwargs` | 避免"配置能通过校验但没有实现"；`omit` / `thinking_disabled` 等有需求再开放 |
| 3 | 不猜词、不试错、不从 200 推断关闭 | 实测两层词表互斥；省略后的 200 不能证明思考已关 |
| 4 | 关闭方式绑定到精确模型 | 客户端无 provider id 时回落 `zhipu-glm-5`（`acpClient.ts:1072`），标量配置会作用到同 provider 的多个模型 |
| 5 | 判断入口统一 | 切模型、切档位、恢复会话、平台注入四处各自有校验，必须共用同一个"目标路由能否关闭"判据 |

## 4. 行为契约

| 意图 / 路由配置 | Chat 线上的行为 |
|---|---|
| Vendor default（未选档位） | 省略 `reasoning_effort` |
| 明确关闭，路由**未配置** `thinking_off` | 保持现状：发 `reasoning_effort:"none"`，走现有校验 |
| 明确关闭，路由配置 `chat_template_kwargs` | 发 `chat_template_kwargs:{"enable_thinking":false}`，**不发**顶层 effort |
| 明确关闭，路由确认不支持 | 本地报错，零 HTTP 请求 |
| 明确配置 `omit`（后续开放） | 不发字段，界面按 Vendor default 表达 |

"明确关闭"在引擎里是 `Some(ReasoningEffort::None)`；`Option::None`（未设置档位）
永远不触发关闭逻辑。不能用 `rig_effort()` 的返回值判断意图——它把 `none` /
`persistent` / 未知自定义档位都映射成"无级别"（`reasoning_effort.rs:70-90`）。

## 5. 实施

### 5.1 传输与客户端

- 变量：`NUWAX_THINKING_OFF`，值是 JSON 映射，绑定精确模型：
  `{"qwen4-35b-a3b":"chat_template_kwargs"}`。
- 平台 `agent_config.agent_server.env` 是 `map<string,string>`
  （rcoder `shared_types_grpc/src/grpc/agent.rs:455`），可以直接承载；
  `model_env_bindings`（同文件 `:502`）只支持 api_key/base_url/model/provider
  四种来源，不适用。
- 客户端 `acpClient.ts:960` 已把 `config.env` 整体合并进子进程环境，**无需白名单
  改动**；只需确认删掉 `NUWAX_DISABLE_THINKING` 后不会再被
  `CLAUDE_CODE_DISABLE_THINKING` 补回来（同一处 `:1072-1082`）。

### 5.2 ACP

- 解析并校验 `NUWAX_THINKING_OFF`：只接受 `chat_template_kwargs`，非法值
  fail-fast 点名变量（照 `getEnvMaxOutputTokens` 的模式，`CodexEnvConfig.ts:210`）。
- 按**当前会话模型**写入 gateway provider config：`mergeGatewayConfig`
  （`CodexAcpClient.ts:2033`）会用 ACP 构造的 provider 覆盖同 ID 配置，所以只加
  Rust 字段或只设环境变量都不生效。
- 抽 `canTurnOff(route, model)` 谓词，四处入口统一调用：
  - `applyModelChange`（`CodexAcpServer.ts:3052-3063`）——**额外缺陷**：现在
    `findSupportedEffort(...) ?? model.defaultReasoningEffort`，在
    `NUWAX_DISABLE_THINKING=1` 时切模型会把 `none` 静默换成默认档位，思考被重新打开；
  - `applyReasoningEffortChange`（`:3107-3124`，`findSupportedEffort` 拒绝 `none`）；
  - `unstable_setSessionModel`（`:3127-3160`，`findSupportedEffort` 先行拒绝）；
  - `applyResumedModels`（`:3127` 之前）与会话恢复路径。
- 切模型后重算并保证**下一轮第一条请求**就用新配置。

### 5.3 引擎

- `model-provider-info` 新增可选字段 `thinking_off`（serde 默认未设置 = 旧行为）。
- `convert_request.rs` chat 分支：`Some(ReasoningEffort::None)` 且
  `api_provider.thinking_off == ChatTemplateKwargs` 时插入
  `chat_template_kwargs:{"enable_thinking":false}` 并跳过 `reasoning_effort`；
  其余情况保持现状。
- `reasoning_effort.rs::check_declared`（`:163-181`）：路由已配置 `thinking_off` 时
  放过 always-think 分支；正数档位的合法性校验保持不变。
- `client.rs` 不动（保持 unbound facts，避开 `OutputCapRename` 把 `max_tokens`
  改名 `max_completion_tokens` 的坑）。

### 5.4 失败通道

- 现状：Electron 握手只声明 `terminal`（`acpEngine.ts:942`），走 legacy 路径；
  `CodexEventHandler.ts:1298` 把终态错误渲染成 `agent_message` 文本；客户端只读
  `_meta.codex.sessionFailure`，且只认 `context_exhausted` / `input_too_large`
  （`acpSessionFailure.ts:27-60`）。
- 改动：ACP 为这类请求错误新增 `sessionFailure.kind = "request_rejected"`
  （`actions: []`），终态挂 meta、**不发**助手文本；客户端 `shouldFailTurn` 认它
  → 本轮标失败、保留会话、不写助手历史。
- 只改引擎错误文案达不到验收，必须走这条通道。

### 5.5 改动文件清单

| 仓库 | 文件 | 改动 |
|---|---|---|
| codex | `codex-rs/model-provider-info/src/lib.rs` | 新增 `thinking_off` 字段 |
| codex | `codex-rs/codex-rust-rig-bridge/src/convert_request.rs` | 按配置生成 chat thinking 字段 |
| codex | `codex-rs/codex-rust-rig-bridge/src/reasoning_effort.rs` | `check_declared` 豁免 |
| codex | `FORK.md` §10 / `NUWAX-HARNESS.md` | 行为与配置说明（AGENTS.md 要求） |
| acp | `src/CodexEnvConfig.ts` | 解析/校验 `NUWAX_THINKING_OFF` |
| acp | `src/CodexAcpClient.ts` | 按模型写入 gateway config、切模型重算 |
| acp | `src/CodexAcpServer.ts` | `canTurnOff` 统一四处入口 |
| acp | `src/CodexEventHandler.ts` | `request_rejected` 终态 meta、不发文本 |
| client | `src/main/services/engines/acp/acpSessionFailure.ts` | `shouldFailTurn` 认新 kind |
| client | `src/main/services/engines/acp/acpClient.ts` | 确认 `NUWAX_THINKING_OFF` 透传与关闭拼写来源 |

## 6. 测试与验收

**以请求抓包为判定依据：**

1. qwen4 + 关闭意图 → 首请求 200；body 有
   `chat_template_kwargs.enable_thinking=false`，**无**顶层 `reasoning_effort`。
2. 同一会话 `Qwen4 → Qwen3.8 → Qwen4`：切回后下一轮首条请求即用新配置；
   qwen3.8 仍发 `reasoning_effort:"none"`（不回归）。
3. 未配置 `thinking_off` 的路由：请求体与今天逐字节一致（回归测试）。
4. GLM 路由（已确认不可关闭）+ 关闭意图 + 未配置 → 本地报错、**0 次 HTTP**。
5. 400 类请求错误 → ACP 终态 `request_rejected`，客户端本轮失败、会话保留、
   助手历史无原始 JSON。
6. 会话恢复（resume）与运行时切模型两条路径都覆盖。

**单测/集成测试：**

- `convert_request_tests`：配置 `chat_template_kwargs` 时 body 正确；
  未配置时行为不变；`Some(None)` 与 `Option::None` 不混淆。
- `reasoning_effort` 单测：已配置路由豁免 always-think；未配置路由保持拒绝。
- ACP 单测：`canTurnOff` 四个入口一致；切模型后配置重算。
- 客户端单测：`shouldFailTurn` 认 `request_rejected`，`requestsNewSession` 为 false。

## 7. 发布顺序与回滚

| 阶段 | 动作 | 发版 |
|---|---|---|
| P0 | 平台对该路由去掉 `NUWAX_DISABLE_THINKING`（并清掉 `CLAUDE_CODE_DISABLE_THINKING` 来源），走 Vendor default | 不需要 |
| P1a | 引擎发版，提供 `thinking_off` 字段和编码 | Harness |
| P1b | ACP 锁定新版引擎，在已验证路由做抓包验收 | ACP |
| 后续 | 接通 `request_rejected` | 按链路验证后发布 |

回滚时先恢复 P0 的 Vendor default 策略，再用 `NUWAX_THINKING_OFF={}` 停用自动映射。
只撤映射且仍请求关闭时，当前网关会再次收到 `reasoning_effort: "none"` 并返回 400。

## 8. 风险与未决

1. **Java 模型注册表能否按模型下发 `NUWAX_THINKING_OFF`**：未验证，是唯一外部依赖。
   若不能，退化为"独立 `qwen4-vllm` provider"方案。
2. **`chat_template_kwargs` 是网关扩展**：Qwen4 vLLM 和 MiMo Flash 的指定路由已实测生效。
   其他路由的行为以各自的验证结果为准。
3. **`request_rejected` 的发布顺序**：若客户端未先支持，ACP 发版后这类错误仍会以
   文本形式出现，验收要按客户端版本分别判定。
4. **省略的语义**：P0 之后由网关默认决定。若部署默认改为思考，需要启用 P1 才能明确关闭。
5. **目录推断不参与**：v1 不用 rig 目录决定关闭机制（DeepSeek/Kimi/MiMo 等的
   `thinking.type` 形态留待有实测需求时再开）。

## 9. 参考

- 抓包：`nuwax-client/logs/model-capture.log`，块 `#465`（400）与 `#466`（200）。
- 引擎：`codex-rust-rig-bridge/src/convert_request.rs:135-143`、
  `reasoning_effort.rs:70-90,163-181`、`client.rs:370-386`。
- ACP：`CodexAcpClient.ts:1363,1521,2033`、`CodexAcpServer.ts:3052-3160`、
  `CodexEnvConfig.ts:210`、`CodexEventHandler.ts:1298`。
- 客户端：`acpClient.ts:960,1072`、`acpEngine.ts:942`、`acpSessionFailure.ts:27-60`。
- 平台协议：`rcoder/crates/shared_types_grpc/src/grpc/agent.rs:455`（env map）、
  `:502`（model_env_bindings）。
