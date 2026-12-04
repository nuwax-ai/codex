# Qwen4 关闭思考：根因、方案 v4 与实施清单

**状态**：方案定稿，待实施（2026-12-04）。P0 可在平台侧立即执行，不需要发版。
**范围**：引擎（`codex-rust-rig-bridge`）、ACP 适配器（`fork-codex-acp-ts`）、
Electron 客户端（`nuwax-client`）三处各一处改动；网关侧可选优先修复。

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
- ACP 侧（2026-12-04 已落库）：`NUWAX_THINKING_OFF`（JSON 模型→机制）解析校验后
  写进 gateway provider 的 `thinking_off`；`routeCanTurnOff` 统一放行四处档位入口
  （含 `applyModelChange` 不再把 `none` 静默换成默认档位）；非 chat/rig 组合启动即
  报错，`NUWAX_PATH` 自定义二进制仅告警；`NUWAX_THINKING_OFF` 未配置时按模型家族
  自动推导（`qwen4*` → `chat_template_kwargs`，Qwen3.x 仍发 `none`），因此平台既有的
  “关思考”参数即可生效，无需 Java 新增字段。测试：全套 2648+5 passed。
- 未做（下一步）：客户端 `request_rejected` 失败通道、平台按模型下发、P0 旧会话
  清除路径、以及 ACP 发版时把引擎依赖锁到带 `thinking_off` 的版本。
- 注意：旧引擎没有该字段且 `ModelProviderInfo` 不拒绝未知键，会**静默忽略**——
  启用前必须做 §7 的版本校验。

## 结论先行

1. **根因不是"词表不同"，是同一台网关的两层校验词表互斥**：外层请求校验只接受
   `none/minimal/low/medium/high/xhigh/max`，模型模板只接受 `xhigh/high/low/off`。
   两者交集 `{low, high, xhigh}` 里没有"关闭"，所以**这台部署不存在任何能表达
   关闭的 `reasoning_effort` 值**。
2. **因此不能靠 400 错误自愈**（我最初的 v1 方案已作废）：在两层错误之间来回，
   永远收敛不了。
3. **修复分三步**：P0 平台让该路由走 Vendor default（省略字段）；P1 引擎 + ACP
   增加窄版显式配置（仅 `chat_template_kwargs` 一种机制，仅 Qwen4 路由）；
   P2 网关若能改，优先修网关。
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

## 2. 根因链路

1. 平台下发 `NUWAX_DISABLE_THINKING=1`（`agent_config.env`）；
2. 客户端透传，并兼容 `CLAUDE_CODE_DISABLE_THINKING` 拼写
   （`acpClient.ts:1072-1082`）；
3. ACP 把关闭意图钉成 `"none"`
   （`CodexAcpClient.ts:1363`，`isThinkingDisabled() ? "none" : reasoningEffort`）；
4. 引擎 chat 分支把它原样写成顶层 `reasoning_effort`（`convert_request.rs:135-143`）；
5. 网关外层校验通过（`none` 合法），模板层拒绝（只认 `off`）→ 400。

ACP 的 Vendor default 哨兵在 `CodexAcpClient.ts:1521` 被转成 `null`，所以
"Vendor default" 到引擎是"未设置档位"，wire 上省略——这是 P0 成立的前提。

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
| P1a | 客户端先支持 `request_rejected` 判定（可选，若想错误当轮即失败） | client beta |
| P1b | ACP 发版：解析变量、写 provider、`canTurnOff`、终态 meta | adapter 版本 |
| P1c | 引擎发版：`thinking_off` 字段 + 编码 + 豁免 | harness 版本 |
| P2 | 网关把 `none`/关闭意图翻译成 `enable_thinking=false` 并去掉顶层 effort | 网关 |

回滚：字段未配置即旧行为，回滚只需撤掉平台的 `NUWAX_THINKING_OFF`；
引擎与 ACP 的改动对未配置路由零影响。

## 8. 风险与未决

1. **Java 模型注册表能否按模型下发 `NUWAX_THINKING_OFF`**：未验证，是唯一外部依赖。
   若不能，退化为"独立 `qwen4-vllm` provider"方案。
2. **`chat_template_kwargs` 是 vLLM/Qwen 专有**：只在显式配置时发送，禁止默认发送，
   避免其他 OpenAI 兼容网关因未知字段 400。
3. **`request_rejected` 的发布顺序**：若客户端未先支持，ACP 发版后这类错误仍会以
   文本形式出现，验收要按客户端版本分别判定。
4. **省略的语义**：P0 之后 qwen4 是"未要求关闭"而非"已确认关闭"；若将来该部署默认
   改为思考，需要 P1/P2 之一落地才能保证关闭。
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
