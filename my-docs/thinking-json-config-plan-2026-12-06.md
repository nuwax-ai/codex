# 统一 Thinking JSON 配置实施方案

日期 2026-12-06。状态：**T1（引擎/CLI）与 T2（ACP）已实施**；T3（平台下发与界面）属 nuwax-client / 平台侧，
本仓库只提供 CLI 与 ACP 两个入口（Electron 的 `config.env` 透传已能承载该变量）。审查基线为 Harness `test@e2ce1cff7c` 和 ACP `dev@597b8796`。

实施记录（2026-12-06）：
- 引擎：解析器 `codex-rs/model-provider-info/src/thinking_config.rs`（`deny_unknown_fields`、`null` 拒绝、
  路径点名、交叉校验、`validate_against` 走 provider 层规则）；`nuwax_env.rs` 按字段与单用途变量合并
  （相同幂等、冲突点名两边），provider 字段附着到启动组 / `-c`（内置拒绝），种子层跑 wire/bridge 校验；
  `config_override.rs` 的 `default_effort` / `force_off` 与 `model_reasoning_effort` 种子合并只应用一次
  （显式 `-c` 优先）；`env_group_isolation` 白名单加两个字段。测试：provider-info 67、utils-cli 99+1、
  CLI 集成 3；真机：完整启动组（Qwen4 → 模板开关）、`-c` 附着（MiMo → adaptive + output_config:high）、
  冲突点名两边。
- ACP（`61e95b40`）：`src/thinkingConfig.ts` 与引擎逐条对齐（25 条用例一一对应）；三个回归用例先红后绿
  （孤儿变量剥离、同部署保留 thinking 字段、换地址不继承）；意图走 `fallbackEffort` / `createModelId`；
  `providers/set` 可用 `_meta.thinking` 携带同一对象。全套 2695 passed。
- 未做：T3 平台界面；会话恢复时"用户选择 vs 部署默认"的来源标记（当前恢复沿用已保存的档位，
  部署默认只在没有用户选择时生效）。
现有协议、兼容行为和网关实测见 [思考控制方案](reasoning-control-env-plan-2026-12-04.md)。

## 1. 规范

新增一个环境变量 `NUWAX_THINKING_CONFIG`。一个 JSON 对象描述当前部署的默认档位、可选档位、
关闭能力和出站写法。平台按部署保存对象，在生成 `agent_config.env` 时序列化为字符串。
CLI 与 ACP 支持同一契约。发布后，新配置入口优先用于新增部署，旧变量继续兼容。

部署由已有的 provider ID、实际 Base URL、wire 和 bridge 确定。模型 ID 只在当前 provider 的
`thinking_off` 表内匹配。例如，两个环境都用 `qwen3.8-27b` 时，一个部署可声明模板开关，
另一个部署可声明 `none`。按各自实测结果配置。JSON 里不放路由地址、密钥或任意请求体字段。
首版沿用已支持的编码，不增加 Rig 方言或新的关闭写法。

### 字段

| 字段 | 取值 | 生效范围 |
|---|---|---|
| `default_effort` | `"vendor_default"`、`"none"` 或现有合法档位 | 当前部署在会话没有显式档位时使用。`vendor_default` 在内部清除显式档位，实际编码保留各协议原义。 |
| `force_off` | 布尔值，默认 `false` | `true` 固定当前部署的 Off **意图**，用户不能在本次启用该策略的会话中改选其他档位。兼容旧 `NUWAX_DISABLE_THINKING=1` 的用途。 |
| `reasoning_effort_levels` | 非空 JSON 字符串数组，例如 `["low", "high"]` | rig Chat / Anthropic 的允许档位。复用 Rig 档位词表和现有协议校验。配置这个字段不选择首档。 |
| `reasoning_can_disable` | 布尔值，缺省沿用当前协议行为 | rig Chat / Anthropic 的 provider 级能力。`false` 在模型请求前拒绝 Off。`true` 声明可关，具体写法仍由协议和配置决定。 |
| `thinking_off` | 精确模型 ID 到 `"chat_template_kwargs"` 或 `"none"` 的对象 | 仅 rig Chat。前者发送 `chat_template_kwargs.enable_thinking=false`，后者发送 `reasoning_effort:"none"`。 |
| `thinking_effort_style` | `"adaptive"` 或 `"output_config"` | 仅 rig Anthropic，控制正档位发 `thinking.type=adaptive` 加 `output_config.effort`，或只发 `output_config.effort`。 |

`default_effort` 和 `force_off` 是意图字段，通过当前路由的会话／请求设置传给引擎。
其余四项映射到现有 provider 字段。Responses 继续使用原有请求编码。同一 provider 内若不同模型
需要不同的 provider 级样式或档位表，分别配置 provider。

### 行为和校验

1. 意图优先级为 `force_off`、用户显式选择、部署 `default_effort`、现有配置或厂商默认。
   用户明确选择 Vendor default 时算一次显式选择，走现有清除线程档位的路径。恢复会话应区分
   已保存的用户选择和上次套用的部署默认值。切换部署沿用现有轮次边界，当前轮继续使用已有
   快照，下一轮按目标重新计算。旧部署的默认值不带过去。用户显式档位在目标部署不合法时
   返回清晰错误。
2. Chat 的 Off 沿用现有决策。已知不可关时拒绝，精确模型配置了机制时按声明编码，
   没有机制时省略并发 `reasoningControl` 通知。`force_off` 固定的是意图，因此遇到未知
   写法仍可能走厂商默认，界面必须显示实际回退。旧策略解除后保留用户原来的档位选择。
3. 提供 JSON 时按对象解析。拒绝未知字段、`null`、字段类型错误、空档位表、模型 ID 前后空白、
   非法取值以及 wire 或 bridge 不匹配。空对象是有效的空配置。错误点名变量和字段路径，
   例如 `NUWAX_THINKING_CONFIG.thinking_off["qwen4-35b-a3b"]`。
4. `force_off=true` 与显式正档位冲突。`reasoning_can_disable=false` 与默认 Off、强制 Off
   或非空 `thinking_off` 冲突。保留现有 `false` 需要档位表的约束。已声明允许档位时，
   正的默认档位须符合有效校验，Off 走单独的能力判断。
5. ACP 可校验 JSON 结构和范围，最终能力校验仍由引擎执行。两端共享验收数据，复用已有解析
   函数，避免各自维护一套厂商档位或网关规则。

### 示例

Qwen4 vLLM，走 rig Chat。当前会话默认 Off，可以手动选择其他已支持的档位。

```bash
export NUWAX_THINKING_CONFIG='{"default_effort":"none","thinking_off":{"qwen4-35b-a3b":"chat_template_kwargs"}}'
```

MiMo 的 Anthropic 部署，已验证对应档位与 adaptive 写法。

```bash
export NUWAX_THINKING_CONFIG='{"default_effort":"high","thinking_effort_style":"adaptive"}'
```

这两项都随已有网关启动组或明确选中的自定义 provider 使用。样例中的字段针对所示部署，
SGLang 和其他 vLLM 模板按实际端点验收后配置。

## 2. 新旧入口兼容

| 旧环境变量 | 归一到 JSON 字段 |
|---|---|
| `NUWAX_MODEL_REASONING_EFFORT` 和既有 `CODEX_` 别名 | `default_effort` |
| ACP 的 `NUWAX_DISABLE_THINKING` 和既有 `CODEX_` 别名 | `force_off` |
| `NUWAX_REASONING_EFFORT_LEVELS` | `reasoning_effort_levels` |
| `NUWAX_THINKING_OFF_STYLE`、ACP 兼容别名 `NUWAX_THINKING_OFF` | `thinking_off` |

新旧入口先分别验证，再按字段合并。不同字段可并存。同一字段归一后相同则幂等，冲突同时点名
JSON 路径与旧变量。档位列表按集合比较，映射按精确模型键与值比较。两个旧关闭方式变量继续
保留现有的 JSON 内容比较规则。旧变量单独使用时保留既有意图语义。已知的 ACP 档位表孤儿
变量和路由继承问题按下节修复。JSON 与旧变量合用时适用本方案的交叉校验，迁移前应清掉冲突的
旧值。

文件 provider 的定义作为相同部署的基础配置，目标部署的环境字段覆盖同名 thinking 字段，
使用现有层顺序让显式 `-c` 和托管约束继续生效。显式高层 `thinking_off` 映射替换整张映射；
不跨层回填被删除的模型条目。入口处理后保留实际有效配置及来源，供界面区分厂商默认、部署
默认和本次用户选择。UI 只读取这些非敏感字段。

## 3. 实施步骤

### T1 引擎和 CLI

- 在 `codex-rs/utils/cli/src/nuwax_env.rs` 增加 JSON 解析与绑定。支持完整启动组和
  `-c model_provider=<custom-id>`。仅通过 profile 或磁盘间接选中时点名报错并提示在对应
  provider 中配置。删除该新入口的逐表猜测，不把种子附着到内置 provider。
- 查 `config_override.rs` 的现有 effort seed，确保旧变量归一后只应用一次。provider 字段走
  正确的 `EnvSeed` 层，补 `env_group_isolation.rs` 白名单，解析后核对最终有效 provider。
  四个 provider 字段复用 `ModelProviderInfo::validate`。只在完成 wire、bridge 和策略
  组合校验后产生运行时配置。
- `default_effort` 走已有会话档位设置和 Vendor default 清除路径。`force_off` 固定最终
  选择，覆盖回合请求和同轮工具续步。以当前选择的路由为作用域，独立模型任务保有自身设置。
  若需保存默认来源或关闭锁，写 session 配置状态，避免把一次应用的默认值记成用户偏好。
- 保留 bridge 的 Chat `resolve_off_decision` 和 Anthropic 的 Rig `ModelFacts`
  `adaptive_thinking` 接线。重生成 `codex-rs/core/config.schema.json`，同步已有字段说明。

### T2 ACP 和部署切换

- 在 `CodexEnvConfig.ts` 的 `readGatewayConfigFromEnv` 复用结构化解析结果，同时消费
  旧 `NUWAX_REASONING_EFFORT_LEVELS`。归一后的 provider 字段写入环境 gateway 定义，
  `childProcessEnv()` 一次剥离所有已消费的 thinking 变量和别名。显式选择仍通过现有
  线程请求传给 Harness，避免第二份环境默认覆盖它。
- 修 `CodexAcpClient.ts::mergeGatewayConfig` 对同 ID 定义的整表替换。对可确认的同一部署
  只合并方案列出的 thinking 字段，路由和鉴权保留现有来源规则。同 ID 换地址时只使用目标
  部署提供的策略。磁盘 provider 读取完整有效的 thinking 字段，供 `routeIsRigChat`、
  `offDecision` 和会话选项共用。
- `prepareProvider` 与 gateway 认证路径以本次目标配置构造 provider。复用现有 `_meta`
  扩展承载可选的 `thinking_config` 对象，采用相同校验。环境启动配置只绑定当次选中的部署，
  gateway 重配时停用旧部署的环境策略。目标未下发时使用目标 provider 的配置或厂商默认。
  对同一会话验证切换后的首个请求和切回行为。

### T3 平台下发与界面

- 平台按部署保存同一 JSON 形状，选择模型服务时将对象序列化为 `agent_config.env` 中的
  单个字符串。Electron 现有 `config.env` 透传可复用。目标部署没有配置时，不继承上个
  部署的 thinking 环境值。
- 若本次有部署配置界面，表单按 wire 展示默认档位、允许档位、强制关闭和适用的编码方式。
  JSON 作为序列化格式。联调时验证实际生效值和本轮回退提示。沿用现有非助手提示链路。

## 4. 验收与发布

| 验收项 | 完成标准 |
|---|---|
| 两端解析 | 同一批 JSON 用例验证字段、wire、旧变量同值或冲突、允许档位和强制关闭。失败点名设置项。覆盖高层空 `thinking_off` 映射清除低层映射。 |
| CLI 真正加载 | 完整启动组、自定义 `-c`、无有效目标、内置 ID 四条路径覆盖。验证 seed 层和实际 provider；默认值及显式覆盖都在首请求体现。 |
| ACP 真正启动 | 带档位表启动 ACP 子进程并建立会话。断言子进程没有孤儿变量，实际 provider 含档位表。同 ID 的有效 Anthropic style 保留。 |
| Chat 请求体 | 回环断言 Qwen4 只发模板开关，已验证 `none` 的路线只发顶层 `none`。无机制时省略并提示；不可关时模型请求数为零。 |
| Anthropic 请求体 | `adaptive` 和 `output_config` 分别检查最终 HTTP body。Off 仍按原线规则。Responses 和未使用新配置的旧用法做回归。 |
| 按部署隔离 | 同一模型 ID 开两个不同 Base URL 的 mock。经新建、认证、`providers/set`、恢复或重选路由分别验证。切换后的第一请求只采用目标配置；切回 Vendor default 后首请求恢复原协议的默认发送行为。 |
| 会话意图 | 默认高档位可改为低档位，明确 Vendor default 可清掉已保存档位。强制 Off 不被工具续步或会话恢复改写。回退在 Electron 每轮只提示一次。 |
| 制品验收 | 用候选引擎与 ACP 的真实配套产物，抓包核对 m10092 Chat、已验证 `none` 的独立端点和一条 Anthropic adaptive 路由。发布前记录端点、协议、精确模型 ID、最终请求体与可观察效果。 |

先完成引擎和 ACP 配套联调，再发布引擎。ACP 锁到明确包含本功能的版本，再由平台开启新变量
下发。回滚平台配置时允许恢复此前可用的旧变量。含 Anthropic style 的部署回滚前需确认 provider
仍显式声明该写法。实现时同步更新 `FORK.md`、`NUWAX-HARNESS.md` 与无凭据样例。

## 5. 开发 agent 交接提示

> 按本方案实施 T1 到 T3。先加回归用例复现 ACP 子进程的孤儿档位变量、同 ID provider 覆盖
> thinking 字段以及换地址继承旧写法，再接入 `NUWAX_THINKING_CONFIG`。沿用 Rig 的现有
> 编码和 provider 字段。用 nextest 与 ACP 定向测试覆盖配置加载、请求体、恢复及换部署，
> 报告三个源码 SHA、实际运行的引擎与 ACP 版本、测试证据和剩余真实网关验收。
