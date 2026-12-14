# rig Chat 与无元数据模型兼容修复方案

状态：已独立复核，首批 §3 的 A、B 已实施并真网关联调（2026-12-14，未发版），记录见 [rig-chat-small-model-2026-12-14/README.md](rig-chat-small-model-2026-12-14/README.md)。复核修正：实施基线为 `test@dc18f03ba6`（§4"JSON 契约"行已由 `5b3cf0aabd` 完成，只需验证）；§2.3 片段的 `nuwax_catalog()` 为 `pub(crate)`、0.47.2 需写 `Reasoning::Effort(Effort::High)`。方言迁移单独验收。

## 1. 先做什么

1. 修复两个可独立交付的引擎问题。仅声明允许档位时保留“未选择”，明确发出关闭开关时禁止把正常答案当成预填思考。
2. 修正 ACP / Electron 通知和失败判定、启动组透传、CLI JSON 配置一致性。客户端与引擎分提交，分别保留回归用例。
3. 在已验证的路由上复用 rig 方言。给严格的兼容网关提供可选的精简请求策略，先做对照再启用。默认安装继续支持未知 ID，不要求建目录或探测模型才可聊天。

**约束**：不维护模型名、域名或 URL 命中表，不根据 400 文案猜参数重发，不自动改写用户显式选择。首批不升级 rig，不修改 vLLM、SGLang 或 Java 平台。已有 Anthropic、Responses、native、genai 线路纳入回归。保留先前的 [JSON 配置契约](thinking-json-config-plan-2026-12-06.md)。旧方案中曾提出的自动推导、内置路由表和首档回填均不再作为依据。

## 2. 复核基线和证据

| 对象 | 本轮依据 |
|---|---|
| 引擎 | test@bbfd40e6db，macOS ARM 正式版 0.18.88，二进制 SHA-256 为 d10f216212f149002c9c2561e35fe0ba88d5bc63b53370405579383832b17b44。与发布提交 f0a81ea88f 间的 Rust 差异仅在 Windows 沙箱 |
| ACP | 1.2.74，发版提交 f4350823，复核时 dev 已到 c3f151bf（指南更新） |
| Electron | nuwax-client@7fdcff6e，按源码构造 ACP 握手，未驱动桌面 UI |
| rig | Cargo.lock 与桥接 crate 均锁定 rig-core 0.47.2。相邻 rig 仓库 tag v0.47.2 为 681638ff4d，当前 main 为 bb47539f9（0.48.0-rc.2）。已核对下面五个核心文件与 Cargo 缓存的 0.47.2 逐字节一致 |
| opencode | 相邻 opencode 仓库 dev@ff800c7e5a，参考其本地发现、变体选择和协议编码 |

### 2.1 实际网关

Chat，`https://m10092.nuwax.com/v1`，`qwen4-35b-a3b`，使用占位凭据。三类证据分开看。

| 验证入口 | 实测结果 |
|---|---|
| 直连 SSE | 省略 effort 与模板开关、仅发模板开关 false 均 200。顶层 effort 为 none 返回 400。high 返回 200，content 含孤立闭标签。200 只代表接受，关闭效果还要看正文、原生思考、usage 及对照 |
| Harness CLI 与 ACP | 仅声明 low,high 发 low，倒序发 high，显式 vendor_default 仍发 low。把 medium 放首位触发 400。ACP 同会话 high → none → default → high 的四个用户请求实际为 high → 模板 false → low → high |
| 关闭 + 强制拆分 | ACP 三轮全部 end_turn，正文长度 0。前两轮网关答案正确，进入 thought。独立 CLI 使用 TOML 重现，问 9×9，网关返回 81，进程退出 0 却没有 agent_message。改为 thinking_inline=false 后正常 |
| 工具 | 关闭思考并用只读工具取临时文件，CLI 与 ACP 均成功，首请求和工具续步都保留模板 false。high 有一次模型重复请求相同读取，抓包显示两次独立工具调用 |
| 精简直连探针 | 仅 model、messages、stream、max_tokens、store=false 的算术请求成功。再加 tools 和模板 false，模拟 lookup_id 调用及回填均 200，最终答案正确。三次均没有 usage。这是直连探针，尚需验证完整 Harness 的预算、历史和工具协议 |

既有 bridge 的 inline_think、off_decision、reasoning_effort 共 99 条测试通过，未覆盖以上全部跨层组合。不要将标题生成、提示建议等辅助线程计入用户请求序列。

### 2.2 源码对照

在工作区根目录的同级仓库使用 `git -C ../rig show v0.47.2:crates/rig-core/src/providers/openai/options.rs` 读取锁定版本。下表中 rig 路径相对其 `crates/rig-core/src/`，opencode 路径相对其 `packages/`。

| 源码入口 | 对实现的约束 |
|---|---|
| rig `providers/openai/options.rs:23,303,511,698,1216` | typed 选项按 dialect.name 分派。OpenAI 的模型判断会查目录，也可能使用名称规则。未注册方言没有通用 typed reasoning 映射。最终 body 还有有限的校验，不能据此保证任意网关接受所有键 |
| rig `providers/openai/wire.rs:427,482,538,641,744` | 可以用 Dialect::gateway、with_quirks、without_stream_usage。with_dialect 会重建配置。应先选方言，再 with_base_url，复核 auth、路径、头和请求 ID。修改过的 Dialect 序列化有限制，只在运行时构建 |
| rig `providers/openai/wire/chat.rs:767–820`、`completion/options/merge.rs:861–902,935` | 原始 additional_params 后合并，之后还有输出上限改名、流式 usage 等 rewrite。仅从原始 map 删除字段无法禁止后续自动插入。输出字段改名有方言、模型 ID 和推理能力条件 |
| rig `catalog/facts.rs:99` | 绑定的 spec 需要匹配 vendor 和 ID，另有 declared vendor 规则。没有绑定也会查目录。未知模型不能据此断言支持某个部署开关 |
| rig `driver.rs:102–158,408` | Model::check 可离线报告 typed 选项拒绝原因。它替换实际消息并以 Unary 编码。适合配置测试和方言验收，不能代替流式请求、工具历史和真实网关验证。正常发送已 prepare，无须逐轮重复编码 |
| opencode `core/src/plugin/provider/vllm.ts:14–34`、`core/src/plugin/provider/local.ts:66–90` | 发现得到 ID、上下文长度等有限信息。工具能力还依赖服务端解析器。借鉴信息边界，保留 Harness 现有工具可用性，避免按“无元数据”全关工具 |
| opencode `core/src/variant.ts:14–44,107,268` | 把 default 与可选变体分开，按协议生成可选项。不要把变体表首项写入会话 |
| opencode `ai/src/protocols/openai-chat.ts:813–879`、`open-responses.ts:901` | 根据实际选项和能力发送 effort、store、缓存键、并行调用、工具选择与流式用量。streamUsage 默认开启。借鉴条件化编码，不复制其厂商和域名分支 |

### 2.3 rig 0.47.2 离线编码实验

用本地编译的 rig_core 0.47.2、Harness 的 catalog_models.json、未绑定的 ModelFacts.with_catalog 构造 Chat，调用 Wire::encode(Mode::Streaming)。单条用户消息、上限 512、无 raw 参数、同一模拟 base URL 带路径前缀。以下是编码结果，未访问厂商。

| 方言与模型 | typed Off | typed High | 输出上限 |
|---|---|---|---|
| OPENAI / qwen4-35b-a3b | reasoning_effort=none，实测网关拒绝 | reasoning_effort=high | max_tokens |
| 自定义 gateway / 同模型，without_stream_usage | 本地拒绝未知映射 | 同左 | 不选档位时 max_tokens，无 stream_options |
| OPENAI / gpt-5-private（合成 ID） | 本地拒绝 | high | 即使不选档位也变成 max_completion_tokens。自定义 gateway 对照仍为 max_tokens |
| DEEPSEEK / deepseek-v4-pro | thinking.type=disabled | thinking.type=enabled 和 effort=high | max_tokens |
| XIAOMIMIMO / mimo-v2.6-flash | thinking.type=disabled | 本地拒绝，只支持开关 | max_tokens |

这些组合成功编码时均保留了模拟前缀下的 /chat/completions。仅切换方言无法解决 Qwen4。既有 MiMo 兼容代理使用 high 时，切换到原生 MiMo 方言会改变可用功能。先用 mock 重现上述表，再决定是否有适合迁移的真实路由。

下面的片段供复核 Agent 放进桥 crate 的临时单测，使用与本轮相同的编码入口。分别替换 dialect、model 和 reasoning，核对最终 body，测试不发网络请求。真实路径另需经过 driver 的 prepare 和 Harness 的 transport。

```rust
use rig_core::catalog::ModelFacts;
use rig_core::completion::{CompletionRequest, Reasoning};
use rig_core::providers::openai::wire::{Chat, OpenAIConfig, OPENAI};
use rig_core::wire::{Body, Mode, Wire};

let chat = Chat {
    provider: OpenAIConfig::with_key(&OPENAI, "placeholder")
        .with_base_url("https://local.invalid/prefix/v1"),
    model: "qwen4-35b-a3b".to_owned(),
    strict_tools: false,
    tool_result_array_content: false,
    facts: ModelFacts::default().with_catalog(crate::reasoning_effort::nuwax_catalog()),
};
let mut request = CompletionRequest::new("hi").max_tokens(512_u64);
request.options.reasoning = Some(Reasoning::Off);
let encoded = chat.encode(request, Mode::Streaming).unwrap();
assert_eq!(encoded.request.uri().path(), "/prefix/v1/chat/completions");
let Body::Bytes(bytes) = encoded.request.body() else { panic!("expected JSON") };
let body: serde_json::Value = serde_json::from_slice(bytes).unwrap();
assert_eq!(body["reasoning_effort"], "none"); // 锁定版 rig 的输出，m10092 会拒绝
assert_eq!(body["max_tokens"], 512);
```

## 3. 第一批，两个引擎修复

### A. 允许档位不能替用户选档

修改 [manager.rs](../codex-rs/models-manager/src/manager.rs) 的 effective_default_level，保持 apply_provider_effort_levels 与 apply_declared_effort_levels 共用规则。先在函数层、再在实际 HTTP body 层写失败用例。

| 进入函数时的模型默认值 | 收窄结果 | 返回值 |
|---|---|---|
| None | 任意 | None |
| Some(tier) | tier 仍在表中 | 原 tier |
| Some(tier) | 原 tier 被移除，仍有其它档位 | 沿用既有首个存活档位回退，限确实存在目录默认值的模型 |
| Some(tier) | 无交集 | None，不合成档位，显式非法选择按有效表报错 |

最小写法可先用 `let own_default = own_default?;`，再处理已有默认值。不要全局删除 [client.rs](../codex-rs/core/src/client.rs) 的 build_reasoning 回退。复核 [step_settings.rs](../codex-rs/core/src/session/step_settings.rs) 的 effective_reasoning_effort、[turn_context.rs](../codex-rs/core/src/session/turn_context.rs) 的 with_model、Plan/子代理和 [config_override.rs](../codex-rs/utils/cli/src/config_override.rs) 的优先级。

ACP 同步检查 `src/CodexAcpClient.ts:1519,1597,1732,1948,2171` 与 `src/CodexAcpServer.ts` 的 applyModelChange。协议要求填写的 defaultReasoningEffort 展示值不能回流成显式选择。缺省、用户清除、显式 none 和正档位分开处理。保留已存的真实用户选择，避免在恢复时看到档位恰好等于第一项就清空。

**验收**：选用无目录记录的模型，分别测试省略档位表、low/high、high/low、medium/high 四种配置。每一组都测未选档和显式 vendor_default，最终请求都没有 reasoning_effort 或模板开关。空数组仍按既有配置规则拒绝。显式 high 照发，声明表外的选项零 HTTP。保留既有 a_narrowed_default_resolves_inside_the_intersection 回归。检查标题和工具续步。

### B. 输出拆分跟随这一次真正发出的开关

[stream.rs](../codex-rs/codex-rust-rig-bridge/src/stream.rs) 在约 293 行已经计算 off_decision，并传给 [convert_request.rs](../codex-rs/codex-rust-rig-bridge/src/convert_request.rs) 编码。约 440 行却仅用 provider 配置和学习记录选择拆分方式。让同一个决策也用于这里。每次实际请求单独计算，避免写回 provider、会话或进程默认值。

| 条件，按顺序判断 | 处理 |
|---|---|
| 非 rig Chat | 沿用各自协议行为 |
| OffDecision::Refuse | 保留本地拒绝，零请求，解析配置不能绕过拒绝 |
| thinking_inline=false | 沿用 InlineThink::Off |
| 已实际发送 ChatTemplateKwargs(false) 或 EffortNone | 禁用预填假设及学习。建议以现有 Observe 配合 key=None 保留流首显式标签识别。显式 false 优先，原生 reasoning_content 照常处理 |
| VendorDefault（用户想关但没有编码） | 仍发回退提示。与无档位请求一样按实际参数自动判定，不能冒充已关闭 |
| 明确正档位 | 原有 true 强拆、false 直通、未声明自动学习 |

**另需复核的部署差异**：同一 provider 可能在 high 时预填、默认档位直接回答。若 true + 未选档位在该部署吞正文，建议将显式声明的作用域收窄到已验证会预填的条件，作为单独兼容变更评审。已有“默认也预填、true 从首轮就拆”契约需保留。首批不把所有无档位请求一概判为关闭。

避免用 rig_effort() 的 None 判断明确关闭。它还折叠了 Persistent 和 Custom。若后续方言把 typed 参数移出 additional_params，必须同步调整 [inline_think.rs](../codex-rs/codex-rust-rig-bridge/src/inline_think.rs) 的学习键，覆盖有效方言、typed 档位和实际思考配置，防止 high 与默认共用学习状态。

**验收**：模拟网关发纯文本 81，强制拆分 + 已编码关闭时必须有一个 agent_message，正文为 81，不能仅 turn.completed。ACP 三轮都有正文。high → none → default → high 要逐轮检查请求体、实际消息与 thought 通道。工具回合对第一请求及续步都检查，保留分片、原生 reasoning、错误流不学习和同键失配作废用例。

## 4. 第二批，统一配置与客户端行为

以下路径以各自仓库为根。Electron 文件在 `nuwa-electron-shell/crates/agent-electron-client/src/main/services/engines/acp/`。每项独立提交。

| 事项 | 已复现或已核对 | 修法与验收 |
|---|---|---|
| 关闭回退提示 | Electron 的 acpEngine.ts:945 只声明 terminal。相同请求实测 0 条通知，加 session.notices={} 后 1 条 | 通过真实 SDK 协商，确认序列化后仍带 notices。核对 ACP SessionNotice.ts 与 CodexEventHandler.ts:1005，再经 acpUpdateMapper.ts 到 session_notice。未知写法每轮一次，工具续步不重复，明确关闭成功时零提示。检查其它 notice 是否仍有消费者 |
| 网关 400 被当作回答 | 用客户端相同握手选择 medium，返回 end_turn、无 failure 元数据，原始错误 JSON 出现在 agent_message_chunk | 在协议边界保留 HTTP 状态和结构化错误类型，避免将含 thinking 的普通文本归类为错误。优先复用已协商的 sessionFailure；旧客户端只在协商后切走文本路径。同步 CodexEventHandler.ts:1318–1357、acpSessionFailure.ts、acpEngine.ts。验收为本轮失败、错误只展示一次、历史无错误助手消息、下一轮修正档位可继续。回归 401、429、超窗和正常正文含 JSON |
| 重试参数孤立 | 继承 NUWAX_REQUEST_MAX_RETRIES=0 和 NUWAX_STREAM_MAX_RETRIES=0 后，ACP 启动时引擎退出 1 | CodexEnvConfig.ts 的 childProcessEnv 剥除了启动组核心变量，却留下 CLI 专属重试参数。按现有指南优先剥离这两个变量及 NUWAX_STREAM_IDLE_TIMEOUT_MS，并给出一次清晰提示。若决定支持这些选项，则校验并映射到 gateway provider 后剥离。每个变量单测，包含合法 0、超时非法值、换部署和无网关。不可影响 CLI 直启 |
| JSON 契约 | ACP 接受 thinking_inline，CLI 报 unknown field，TOML 可用 | 对齐 model-provider-info/src/thinking_config.rs 的 Raw、ThinkingConfig、parse、provider_overrides、validate_against，检查 utils/cli/src/nuwax_env.rs 种子附着和 config/src/env_group_isolation.rs 白名单。true / false / 未给定三态，跨协议校验沿用已有 provider 契约。用双方共享输入做解析及有效配置断言 |

同步修正 FORK.md 约 668 行仍写“Qwen4 自动配置”、NUWAX-HARNESS.md 约 616 行仍写“首项 → medium”等旧说明，更新 ACP 使用指南。配置来源以当前有效 provider 为准。切换 URL、wire、bridge 或精确模型时重新求值。验收覆盖同一 URL 下两个模型，以及同一模型 ID 的两个部署。

## 5. 第三批，减少手写方言和不必要字段

### 5.1 先给现状建立请求体对照

真实 Harness 在自建 Qwen4 默认请求中还带有 `store:false`、`prompt_cache_key`、`parallel_tool_calls:true`、`tool_choice:auto`、`stream_options.include_usage:true`。这台网关接受这些字段。严格网关拒绝任一字段的情况用 mock 验证，不能把假设写成 Qwen4 实测故障。

按以下分工实施，避免出现第二份厂商规则。

- **模型元数据**：沿用 [vendor_catalog.rs](../codex-rs/models-manager/src/vendor_catalog.rs)、models.d 覆盖与 [reasoning_effort.rs](../codex-rs/codex-rust-rig-bridge/src/reasoning_effort.rs) 中 nuwax_catalog。目录负责可选能力，实际模型路由负责部署约束。继续用 `make update-model-catalog` 随锁定依赖刷新，单独审查生成文件。不要把某个 vLLM 模板的关闭写法作为同名模型的全球默认值。
- **请求意图**：沿用现有 OffDecision，正档位只来自真实选择或既有显式默认。声明的能力只约束请求。如果目标网关确实没有元数据，缺省时省略思考字段；显式选择仍由用户决定，已知冲突本地拒绝，未知能力不承诺一定可用。
- **线协议**：由 rig Chat 编码器生成消息、工具、历史、SSE 和已支持的 typed 参数。Harness 只补充部署声明的扩展、Codex 语义与 rig 尚未支持的差异。某字段只有一个写入方，禁止 raw 与 typed 双写。沿用 [transport.rs](../codex-rs/codex-rust-rig-bridge/src/transport.rs) 的既有能力，避免增加发出前的通用 JSON 删键器。

### 5.2 严格兼容网关的可选策略

**提案，尚未实现**：若严格网关确有需求，首选一个 provider 级 `chat_profile = "minimal"`，只接受 rig Chat，未配置保留现有协议行为。先用测试中的内部选择验证，再决定是否公开。首批 A/B 与第二批均不依赖这个新字段。不要增加每个参数一个环境变量，也不要将通用协议选项塞入 NUWAX_THINKING_CONFIG。

| 参数 | 精简策略 |
|---|---|
| model / messages / stream / max_tokens | 保留。通过 rig 的 gateway 方言固定 Legacy 上限，核对真实最终字段和值。预算与正文长度限制沿用 wire_budget、guard_stream_body |
| tools / tool_choice | 继续支持真实工具。以转换后实际可用工具为准，无工具时省略，默认 auto 在兼容性测试通过后省略。显式 required、指定函数、none 与工具历史配对按原约束保留，无法表达要报错 |
| parallel_tool_calls | 无工具时省略。默认允许时可省略；明确要求串行时保留 false 或使用已经验证的串行保障。不可将用户的串行要求放宽 |
| prompt_cache_key | 仅精简模式省略自动生成的缓存提示。先核对显式缓存键来源及会话亲和性要求，不能覆盖显式约束 |
| store | 实测最小请求仍带 false。优先保留明确的禁存储约束。删除此字段可能改变数据留存行为，严格服务不接受时明确报告冲突，不能因重试而静默去掉 |
| stream_options | 默认保留。严格模式可通过 Quirks::without_stream_usage 禁用。覆盖无 usage 的本地 token 估算、上下文压缩、费用展示和恢复回放。未知用量不能计为已知的零 |
| service_tier / verbosity / response_format / sampling | 未选择时不额外制造默认参数。显式结构化输出和其它用户约束要保留或在已知不支持时明确拒绝。不要把 JSON Schema 降级为普通文本 |

实现候选入口为 [client.rs 的 build_chat_model](../codex-rs/codex-rust-rig-bridge/src/client.rs) 和 [convert_request.rs](../codex-rs/codex-rust-rig-bridge/src/convert_request.rs)。使用 rig 自带 Dialect::gateway、Quirks 与 OpenAIConfig::with_key(...).with_base_url(...)，固定内部静态身份，运行时 URL 只走 with_base_url。自定义方言的 typed reasoning 在 0.47.2 会拒绝，保留该兼容路径已有的窄 raw 映射。验证请求 ID、实际鉴权头、代理路径、外部工具、流终止、缓存和图片预算。若公开 provider 字段，补 schema、Config 转换、配置校验及 ACP mergeGatewayConfig 同部署保留规则。多模型要求不同的部署可先拆 provider。

### 5.3 厂商方言试点

以 DeepSeek 的 mock 作为首个离线试点。仅在用户明确选定且已验证该路由与 rig 方言一致时开放。试点与 minimal 分开选取。先用 rig 的 Model::check 检查 typed 选项，再用实际 bridge + loopback 断言最终 JSON，保留 OnUnsupported::Error。生产请求无需重复预检。

1. 对照 Off、low、high、max、非法档位、默认、历史工具续步。检查 reasoning_content 的回放、认证、路径、输出上限和 SSE 使用量。禁止把任意用户 base URL 重置到内置厂商 URL。
2. 用 `CompletionRequest.options.reasoning` 表达 rig 已覆盖的语义，从 raw 层移除同义键。逐项审核 Minimal、Ultra、Persistent、Custom；当前 rig_effort 有合并和降档，不能直接用于要求原词透传的 Chat。
3. 现有代理若依赖 MiMo high 或特殊模板，继续走已验证的兼容编码。厂商方言不覆盖操作员声明。新方言若与配置冲突，启动时点名错误。先通过关键路由的差分测试，再删确实已由 rig 覆盖的手写分支。
4. 升级 rig 单独立项。以同一组输入对照锁定版和候选版，按语义比较最终请求和响应事件，列出增删字段及拒绝点。目录命中率无法替代这个对照。

## 6. 给实施 Agent 的验收清单

### 可直接使用的测试环境

在专用临时工作目录和独立 NUWAX_HOME 下运行，继承环境中先排除旧的 CODEX / NUWAX 路由和思考变量。只使用合成数据。以下是已可使用的 CLI 配置。

```bash
export NUWAX_BASE_URL='https://m10092.nuwax.com/v1'
export NUWAX_MODEL='qwen4-35b-a3b'
export NUWAX_WIRE_API='chat'
export NUWAX_BRIDGE='rig'
export NUWAX_API_KEY='placeholder'
export NUWAX_THINKING_CONFIG='{"default_effort":"none","thinking_off":{"qwen4-35b-a3b":"chat_template_kwargs"}}'
nuwax-harness exec --json --ephemeral --skip-git-repo-check --ignore-rules --sandbox read-only '9 乘 9，只输出数字'
```

复现 A 时依次换成 `{"reasoning_effort_levels":["low","high"]}`、倒序、显式 vendor_default。复现 B 时使用 ACP 在上面的关闭配置里增加 `"thinking_inline":true`。CLI 修复前通过同一 provider 的 TOML 声明 thinking_inline 和 thinking_off，避免 JSON 解析先行失败。测试候选时用绝对路径替换命令名，ACP 用 NUWAX_PATH 指向同一候选。留存 SHA-256、会话与请求序号、字段存在性、工具状态和输出断言。抓包只在受限临时目录使用，提交材料排除密钥、头部、思考原文和完整历史。

### 回归命令

从引擎的 codex-rs 目录按顺序执行。新增测试名若没有命中过滤器，单独运行并记录实际命中的用例数。

```bash
cargo nextest run -p codex-models-manager --lib
cargo nextest run -p codex-model-provider-info -p codex-utils-cli --lib
cargo nextest run -p codex-rust-rig-bridge -E 'test(inline_think) | test(off_decision) | test(reasoning_effort)' --test-threads=2 --no-fail-fast
RUST_MIN_STACK=33554432 cargo nextest run -p codex-core --lib -E 'test(force_off) | test(with_model)' --test-threads=1
```

在 ACP 仓库执行 `npm run typecheck` 和 `npm test`。Electron 侧按当前仓库脚本运行 ACP 测试、主进程类型检查和一次真实 SDK 握手。服务端模拟测试要实际检查出站键是否缺失，不能只断言内部 Option 为 None 或 HTTP 200。

### 提交和回滚

- A、B 各自先给出失败用例，再验证通过。先完成引擎与 ACP 同会话联调，再处理客户端。精简模式、方言试点分别提交，避免一次更新同时替换多个网关的默认编码。
- 每次回归包含未知 ID、已知目录、同名不同部署、无工具、有工具、工具续步、切档、恢复会话、标题辅助请求与收到错误后继续对话。非 Chat 线保持既有请求快照，按既有协议处理缺省值。
- 交接报告写清哪些来自源码、离线编码、mock、真实网关及客户端 UI。保留失败记录与基线。先审查再发布，发版时 ACP 锁定实际含修复的引擎。可选策略回滚用撤销显式配置，核心修复回滚要成对核对引擎和 ACP 行为。
