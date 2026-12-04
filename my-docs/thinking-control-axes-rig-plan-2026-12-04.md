# 下一阶段规划：思考控制三轴分离 + rig 方言试点 + rig 0.47.1 升级（2026-12-04）

**状态**：规划稿，待拍板。前置：Qwen4 `thinking_off` 已落库（引擎 `8fc9e70f2a`，
ACP `0aa030c4`），引擎 **0.18.85 尚未发布**。
**来源**：codex 对 Qwen4 工作的复审建议（三轴分离、MiMo Chat 类型化试点、
`OutputCap::Legacy` 收窄旧注释）+ 用户要求一并规划 rig 0.47.1 升级。

## 实施进展（2026-12-04 晚）

- **M1 已完成**：rig 升到 **0.47.2**（不是 0.47.1）。`cargo update` 把 rig-derive/http/tungstenite
  带到 0.47.2 后，五个 crate 必须同线；实测 0.47.2 的 rig-core 源码与 0.47.1 `diff -r`
  **完全一致**（仅 Cargo.toml 版本号），rig-reqwest 同样零差异。两处 pin + live-tests 同步。
- **M2 已完成**：`reasoning_can_disable` 三态字段；`resolve_can_disable`（显式 > `thinking_off`
  机制 > 目录 `toggle` > false）每请求解析一次，Chat 档位门与 Anthropic `effort_spec` 共用；
  加载期拒绝 `false` + 非空 `thinking_off` 的矛盾配置；`reasoning_toggle_for()` 从厂商目录
  `reasoning_options` 读 toggle（DeepSeek/Kimi/MiMo 为 true，GLM-5.3 为 false，无行 ⇒ None）。
- 证据：桥 **296 passed / 1 skipped**（串行），provider-info + models-manager **153 passed**，
  config 439，core schema 3；受影响 crate `cargo check --tests` 通过；schema 夹具已重生成。
- **真实网关端到端（2026-12-04 晚，本地 debug 引擎 + 录包代理）**：

  | 网关 / 线 | 配置 | 线上 body | 结果 |
  |---|---|---|---|
  | Qwen4 chat | none，未配置 | `reasoning_effort:"none"` | 400（旧行为保留） |
  | Qwen4 chat | none + `thinking_off` | `chat_template_kwargs.enable_thinking=false`，无 effort | 200 |
  | Qwen4 chat | high + `thinking_off` | `reasoning_effort:"high"` | 200 |
  | Qwen4 chat | 工具回合 + 关闭 | 两条请求均带 ctk | 200 |
  | MiMo chat | none，未配置 | `reasoning_effort:"none"` | 200（目录 toggle 放行） |
  | MiMo chat | levels=[low,high] + none | `reasoning_effort:"none"` | 200（**三轴核心验证**） |
  | MiMo chat | levels + `can_disable=false` + none | — | 本地拒绝，0 出站 |
  | MiMo chat | levels=[low,high] + medium | — | 本地拒绝，0 出站 |
  | MiMo anthropic | none | `thinking:{type:"disabled"}` | 200 |
  | MiMo anthropic | levels + `can_disable=false` + none | — | rig 本地拒绝，0 出站 |
  | GLM-5.3-Flash chat | levels + none（占位 key） | — | 本地拒绝，0 出站（兼容行） |

  `max_tokens` 全程未被改名。MiMo 工具回合：默认思考时 assistant 的 `reasoning_content`
  正确回放，关闭时不带。

- **两条新实测事实**：(1) MiMo 的 chat 线对 `reasoning_effort:none`、
  `thinking.type=disabled`、`chat_template_kwargs.enable_thinking=false` **三种写法都关闭
  成功**，Responses 线 `reasoning.effort:none` 也关闭——MiMo 今天走默认路径即可关，
  **M4 方言试点价值下降**（只剩让 rig 把 Off 编成 `thinking.type=disabled` 的语义收益）。
  (2) MiMo 对 `reasoning_effort:low` 不识别为档位（reasoning 照常出现），与目录"只有 toggle"
  一致；`levels=[low,high]` 只是我们自己的门，网关本身不认。
- **ACP 引擎版本门禁已移除（用户决策 2026-12-04 晚）**：ACP 与 Harness 配套发版、ACP 锁定
  引擎版本，不按 UA 版本号拦截；且源码构建版本号恒为 `0.0.0`，门禁把本地开发构建全部拒掉
  （dev 客户端换入本地引擎后 Qwen4 关思考 0 出站，详见 `qwen4-thinking-off-2026-12-04.md`）。
- **codex/minimax 复审修复（2026-12-04 晚）**：
  - P1 目录快照落后：`vendor/catalog.json` 的 `_meta` 仍指向 rig-core **0.47.0**，而依赖已升
    0.47.2 → 已用 `scripts/refresh_vendor_catalog.py --rig <0.47.2 models.json>` 重生成
    （`rig_generated_at` 2026-11-18 → 2026-11-23，refreshed 93 / added 0，177KB）。
    rig 升级后此脚本是必跑项。
  - P1 `mimo-v2.6` 无目录行：用户更正——小米没有裸名 `mimo-v2.6`，之前发错，实际是
    **`mimo-v2.6-pro`**。目录里 `mimo-v2.6-flash` / `mimo-v2.6-pro` 都有 `toggle` 行，
    两个正确模型名都能走目录推断，**无需任何数据或配置改动**。
  - P2 `reasoning_can_disable = false` 单独设置是空操作（门只在声明档位时运行）→ 加载期
    拒绝并点名 `reasoning_effort_levels`；`true` 单独设置无害（只会放宽）。
  - P2 provider 级标量会整体覆盖目录按模型推断 → 文档明示只在单模型家族 provider 上声明。
  - P3 Qwen4-Max 归因错误（目录无 Qwen4 行）→ 注释、schema 描述、FORK.md 全部改正。
  - P3 `to_api_provider` 里注释挂错字段 → 已移回 `thinking_off` 上方。
  - `refresh_vendor_catalog.py` 默认版本选择（minimax 第二轮）：原 `sorted(glob)[-1]` 是字典序
    且不读 `Cargo.lock`（`0.5.x` 会排在 `0.47.x` 之后）。改为从 `Cargo.lock` 读 `rig-core`
    版本精确匹配；lock 有版本但未下载 → 报错提示 `cargo fetch`；无 lock（仓库外运行）→ 按
    数值版本取最高（`version_key`）。`RIG_CATALOG`/`--rig` 覆盖不变。重新生成只变
    `_meta.generated_at`，目录内容一致（已回退时间戳，不改产物）。
- 待办：发版（版本号 **≥ 0.18.86**，0.18.85 已发且不含 `thinking_off`）、ACP 接线读
  `reasoning_can_disable`、M4 试点降优先级。

## 0. 结论先行

| 项 | 建议 | 原因 |
|---|---|---|
| **rig 0.47.2** | **已完成（本地），随下个引擎版本发** | 0.47.1 与 0.47.2 对 rig-core 均只有目录刷新 + 版本号（源码 `diff -r` 一致）；CI 侧阻塞仍是每台 runner 的 vendor 刷新，脚本已修好 |
| **三轴分离** | 先做，是方言试点的前置 | 现在 `reasoning_effort_levels` 一配就隐含"始终思考"，`can_disable` 硬编码 `false`，会把"有档位也能关"的厂商（DeepSeek/Kimi/MiMo）误判 |
| **MiMo Chat 类型化试点** | **降优先级**（实测 MiMo 走默认路径已可关） | 关闭已由目录 toggle + 默认 `none` 覆盖；试点只剩"rig 把 Off 编成 `thinking.type=disabled`"的语义收益，且方言会连带 `parallel_tool_calls` 等字段的拒绝策略 |
| **Qwen4 模板开关** | 保留为桥侧独立机制，与方言无关 | rig 目录**没有** `qwen4-35b-a3b` 这一行（目录里的 Qwen 条目是 OpenCode/Venice 托管端的 API 词表，与自建 vLLM 的 `xhigh/high/low/off` 不同），且 rig **没有任何 chat 方言**会把 `Off` 编成 `chat_template_kwargs`（`Compat.thinking_off` 只被 Anthropic 线读取）。codex 实测：通用方言同时收到 `Off` 和模板开关时仍发顶层 `reasoning_effort:"none"`，这台部署 400。所以 `thinking_off` 是桥侧独立编码，不依赖、也不等待方言试点 |

## 1. rig 0.47.1 升级（建议第一个做）

### 1.1 变更面（本机 registry 两版 `diff -r` 实测）

| 文件 | 性质 |
|---|---|
| `catalog/models.json`、`generated_at`、`catalog/tests.rs` | 目录刷新 |
| `providers/gemini/options/tests.rs` | 仅测试（4-neon 也吃 `xhigh`） |
| `lib.rs` | **仅 crate 文档注释**两行 |

`rig-reqwest` 零改动。我们关心的 `deepseek` / `moonshot` / `xiaomimimo` 三条只改
`family` 标签，桥按模型 id 匹配（`nuwax_catalog()`），不读 `family`。

### 1.2 为什么现在做合适

- 2026-12-01 已在本机验证：`cargo check` 通过、桥 **282 passed / 1 skipped**；
- 阻塞点是 CI 离线 vendor，`sync-vendor.sh`（`mkdir -p`）和 `vendor-deps.sh --install`
  （缺 config 时 fail-fast）两个脚本缺陷当时已修；
- 与 **0.18.85 发版合并**：一次 vendor 刷新 + 一次 tag，省一轮 70 分钟 CI。
  0.18.85 本来就要发（带 `thinking_off`）。

### 1.3 步骤（照 `rig-upgrade-0.47.1-2026-12-01.md` §5）

1. 改 pin：`codex-rust-rig-bridge/Cargo.toml`（`=0.47`→`=0.47.1`）、`live-tests/Cargo.toml`，
   `cargo update -p rig-core -p rig-reqwest -p rig-derive -p rig-http -p rig-tungstenite`。
2. 本机：`cargo check -p codex-cli --bin codex` + 桥 nextest 串行（期望 294 passed，比 12-01 多
   的 12 条是本轮新增）。
3. 刷新**每台** runner 的 vendor（`.41` Linux 构建机 `/home/soddy/ci/cache/vendor/ci-vendor`；
   `.23` 的 `/data/nvme0/ci-cache/vendor/ci-vendor`），`CI_VENDOR_PROXY=http://192.168.31.7:8234`。
4. 校验 `$CARGO_HOME/config.toml` 含全部 9 个 `[source."git+…"]` 块。
5. 与 0.18.85 一起 tag → CI → npm。

### 1.4 风险

- vendor 刷新失败会让 CI 全平台红（12-01 的 `=0.47.1` 选择失败就是这一条）。缓解：
  先只改 pin 本地跑绿，再刷 vendor，再 tag；tag 失败按惯例 delete+重打。
- 目录 `family` 变化理论上影响 rig 自身 `xai`/`openai_chat` 的名字规则——我们不走
  OpenAI 自家方言，不受影响。

## 2. 三轴分离：允许哪些档位 / 能否关闭 / 怎么编码关闭

### 2.1 现状问题（已核对源码）

| 位置 | 问题 |
|---|---|
| `reasoning_effort.rs::effort_spec`（`:273`） | 只要声明了档位，`can_disable` 一律 `false` |
| `reasoning_effort.rs::check_declared`（`:172`） | `rig_effort()` 返回 `None` 的 effort（none/persistent/custom）一律按"始终思考"拒绝 |
| `rig_level`（`:196`） | 档位表里写 `none`/`off` 直接报错——"它们不是档位" |
| ACP `applyModelAndEffort` | 用"档位表里没有 `none`"推断"始终思考" |

后果：DeepSeek（toggle + low/high/max）、Kimi K2.6（toggle）、MiMo（toggle）这类
**既能关又有档位**的模型，今天在 chat 线上只能二选一：要么不声明档位（失去档位门），
要么声明档位（关不了）。codex 实测矩阵里 MiMo 用 `thinking.type=disabled` 可关，
但我们没有配置入口表达它。

### 2.2 设计：三个独立事实，一个 provider 字段组

```toml
[model_providers.mimo-chat]
wire_api = "chat"
# 轴 1：允许哪些正数档位（已有字段，语义不变：空=不校验）
reasoning_effort_levels = ["low", "high"]        # 可省略
# 轴 2：能否关闭 + 怎么编码关闭（本轮已有 thinking_off 表达"怎么编码"，
#       这里补"能否"的显式声明）
reasoning_can_disable = true                     # 新字段，三态：true/false/未声明
# 轴 3：怎么编码关闭（已落库）
thinking_off = { "mimo-v2.6-flash" = "chat_template_kwargs" }   # v1 唯一机制
```

**语义规则**（引擎 `validate()` 加载期）：

| `reasoning_can_disable` | `thinking_off` | 结果 |
|---|---|---|
| `true` | 有 | 合法：关闭走该机制 |
| `true` | 无 | 合法但 chat 线发 `reasoning_effort:"none"`（现状），**记 warn**：未声明机制 |
| `false` | 有 | **冲突，拒绝**：说不能关却配了关闭机制 |
| 未声明 | 有 | 推断为 `true`（机制存在即可关） |
| 未声明 | 无 | 有目录行且 `reasoning_options` 含 `toggle` ⇒ 推断 `true`（§2.3.1）；否则**保持现状**：有档位 ⇒ 视为始终思考（GLM-5.3 行为不变） |

- `check_declared`：把"`rig_effort()==None` ⇒ 拒绝"改成"`can_disable==false` ⇒ 拒绝"；
  `can_disable` 由上表解析，不再从"是否声明了档位"推断。
- `effort_spec`（Anthropic）：`can_disable` 读同一解析结果，不再硬编码 `false`。
- ACP：`routeCanTurnOff` 改读 `can_disable`（含磁盘层），不再用"档位表无 `none`"推断。
- `rig_level` 仍拒绝 `none`/`off` 作为档位——轴 1 只放正数档位，这条不变。

### 2.3 为什么不直接用 rig 的 `ReasoningSupport::Listed{levels, can_disable}`

可以用，但 rig 的 `Listed` 要求 `levels` 非空才表达 `can_disable`，而我们要表达
"可关 + 不校验档位"。所以在 `ModelProviderInfo` 层用独立字段表达，组装 `ModelSpec`
时再合成 `Listed`/`Unknown`。

### 2.3.1 rig 目录本身就是三轴建模的（佐证）

rig 0.47.1 的 `catalog/models.json` 用 `reasoning_options` **数组**并列记录多种控制：
`qwen4-max`（opencode-go）= `toggle` + `effort[low,high,xhigh]` + `budget_tokens`；
`deepseek-v4-*` = `toggle` + `effort[low,high,max]`；`kimi-k2.6` = `toggle`。
这正是"能关"与"有哪些档位"彼此独立的数据形态——我们现在的"声明档位 ⇒ 始终思考"
比 rig 目录自己表达的能力还窄。

**未声明 `reasoning_can_disable` 时的推断顺序**（只用于有目录行的模型）：

1. rig 目录该模型 `reasoning_options` 含 `toggle` ⇒ 推断 `true`；
2. 否则保持兼容行"视为始终思考"（GLM-5.3 只有 `effort[low,high,max]`，无 toggle）。

自建部署（`qwen4-35b-a3b` 等无目录行）永远走第 2 步，直到显式声明——不按名字猜。
`thinking_off` 的存在本身已隐含 `true`（§2.2 表第 4 行），两者不冲突。

### 2.4 改动面

| 文件 | 改动 |
|---|---|
| `model-provider-info/src/lib.rs` | `reasoning_can_disable: Option<bool>` + 上表校验 |
| `codex-client/src/provider.rs` | `Provider.reasoning_can_disable` |
| `reasoning_effort.rs` | `resolve_can_disable()`；`check_declared`/`effort_spec` 改用它 |
| `config.schema.json` | 重新生成 |
| ACP `CodexAcpClient.routeCanTurnOff` | 读 `can_disable`（env/gateway/磁盘三处） |
| FORK.md / NUWAX-HARNESS.md / ACP 文档 | 字段说明 |

测试：上表 5 行各一条；GLM-5.3（档位 + 未声明 can_disable + 无机制）仍 0 请求拒绝
（回归）；DeepSeek（档位 + can_disable=true + 无机制）关闭时发 `none` 并 warn。

## 3. MiMo Chat 类型化试点（三轴之后）

### 3.1 codex 实测到的事实（已核对 rig 0.47.0 源码）

- `OpenAIConfig::with_key(&XIAOMIMIMO, key).with_base_url(custom)` 可**同时**保留方言与
  自定义 base URL（`wire.rs:641`、`:756`）；`with_base_url` 不重置方言。
- `XIAOMIMIMO` 方言 `quirks = Quirks::openai()` + `reasoning_field: Some("reasoning_content")`
  （`dialects.rs:471`），`output_cap` 默认 **`Legacy`**（`wire.rs:450`）——即不会触发
  `OutputCapRename`，`max_tokens` 保留。**旧注释"绑定 facts 就会改名"的前提对这条方言
  不成立**，可以收窄。
- 方言的 `xiaomimimo()` 选项映射（`options.rs:1216`）：`Off` → `thinking:{type:"disabled"}`；
  **其它任何 effort → `Unsupported`**（"MiMo takes only thinking enabled or disabled"）；
  `parallel_tool_calls` → `Unsupported`；思考时 `top_p` → `Unsupported`。

### 3.2 试点方案（只开 MiMo）

1. 新增 provider 字段 `chat_dialect = "xiaomimimo"`（枚举，v1 只允许 `xiaomimimo`；
   与 `wire_api=chat` + rig 桥绑定，其它组合加载期拒绝——照 `thinking_off` 的守卫模式）。
2. `build_chat_model` 按 `chat_dialect` 选 `OpenAIConfig::with_key(&dialect, key).with_base_url(base_url)`。
3. **只把 reasoning 交给类型化通道**：`completion.options.reasoning = rig_reasoning(effort)`，
   并设 `OnUnsupported::Ignore`——否则 `parallel_tool_calls:true`（我们每条 chat 请求都发）
   和 `store:false`、`prompt_cache_key` 会被方言拒绝。`Ignore` 下 rig 只 warn 并跳过。
4. 因该方言 `output_cap=Legacy`，**不需要**绑 `ModelFacts`，`OutputCapRename` 不会触发；
   `check_declared` 继续在桥侧做（与 `can_disable` 三轴联动）。
5. Qwen4 模板开关保持独立：`thinking_off` 命中时由桥侧直接编码、不走类型化 `Off`——rig 无此模型
   元数据、chat 方言也无模板开关映射（§0），且 codex 实测通用方言会同时发 `reasoning_effort:"none"`。

### 3.3 验收（必须真实网关，codex 已有基线）

| 项 | 判据 |
|---|---|
| MiMo 关闭 | body 有 `thinking.type=disabled`，无 `reasoning_effort`，响应无推理（对照 §1.3 的"仍有推理"行） |
| MiMo 开启（默认） | body 无 `thinking`，行为与今天一致 |
| 档位 | 选 `low`/`high` → 加载期/请求前拒绝，点名"MiMo 只支持开/关"（今天是静默发 `reasoning_effort` 被网关忽略） |
| `max_tokens` | 仍为 `max_tokens`，未被改名 |
| 工具回合 | 一次工具调用 + 结果回传完整（`reasoning_content` 回放） |
| 回归 | 不配 `chat_dialect` 的 chat 路由请求体逐字节不变 |

### 3.4 后续厂商（不在本试点）

DeepSeek / Moonshot / MiniMax 的 rig 方言映射都存在（`TYPED_OPTIONS.md:353/249/237`），
但各自有额外约束（DeepSeek strict tools、Moonshot 缓存参数、MiniMax `adaptive`），
**逐个做"请求体 + 工具回合"对照后再开**，每个厂商一条 `chat_dialect` 枚举值。

## 4. 执行顺序与里程碑

```
M1  rig 0.47.1 pin + 本地验证 ──┐
M2  三轴分离（引擎 + ACP + 文档）┤→ 0.18.85 发版（vendor 刷新一次）
M3  ACP 锁 0.18.85，Qwen4 真实抓包验收
M4  MiMo chat_dialect 试点 → 0.18.86
M5  （按需）DeepSeek/Kimi 方言
```

M1 与 M2 互不依赖，可并行；合并进同一个发版是为省一次 vendor 刷新与 CI。

## 5. 待拍板

1. `reasoning_can_disable` 的三态是否接受（尤其"未声明 + 无机制 ⇒ 仍视为始终思考"的
   向后兼容行）；替代方案是要求所有声明档位的 provider 同时声明 can_disable，会破坏现有
   GLM 配置的默认行为。
2. MiMo 试点用 `OnUnsupported::Ignore` 会把 `parallel_tool_calls` 静默跳过（有 warn 日志）；
   是否接受，还是把 `parallel_tool_calls` 从"每条 chat 都发"改为按需发。
3. rig 0.47.1 是否与 0.18.85 合并发版（推荐），还是单独先发一版。

## 6. 参考

- 三轴问题定位：`reasoning_effort.rs:172-200, 273-287`；ACP `CodexAcpServer.ts` `routeCanTurnOff`。
- rig 方言：`providers/openai/wire.rs:538-558`（`gateway`/`with_quirks`）、`:641`（`with_key`）、
  `:756`（`with_base_url`）、`:450`（`output_cap: Legacy`）；`dialects.rs:471`（`XIAOMIMIMO`）；
  `options.rs:499-548`（方言分派）、`:1216`（MiMo 映射）。
- 0.47.1 差异：本机 `~/.cargo/registry/src/index.crates.io-*/rig-core-0.47.{0,1}` `diff -r`。
- 旧注释收窄位置：`codex-rust-rig-bridge/src/client.rs:342-390`。
