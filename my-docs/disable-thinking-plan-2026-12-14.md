# `NUWAX_DISABLE_THINKING` 引擎实现方案

日期 2026-12-14。状态：**v4，实施完成，待 Codex 复审**。Codex 三轮评审已通过，同日开工；T1–T4 的
代码、测试、文档已写完并分批验证通过，2026-12-15 按批提交到引擎 `test` 和适配器 `dev`，未推送、
未发版。实施中与本文不一致的地方记在 §0.4（共 11 条），
以 §0.4 为准。**其中第 10 条是方案之外的行为变化，三轮评审都没提到，需要作者点头或否决。**
基线：引擎 `test@9bb2516f15`（rig-core 0.47.2），ACP `dev@c3f151bf`。小模型方案的 A、B 两项在
`8ebddd0899` 落地，`thinking_inline` 作用域收窄（T0.1）在 `9bb2516f15` 落地。

文中行号按 `8ebddd0899` 核对。`stream.rs` 在 T0.1 之后又有变动，T2 实施时按符号名重新定位，
不要照抄行号。

方案的结论来自读源码、重算目录数据和 Codex 的进程间抓包。各阶段的实测结果记在 §0.4。

关联：[rig Chat 与无元数据模型兼容修复方案](rig-chat-small-model-plan-2026-12-14.md)（同日，
下称"小模型方案"，其 A、B 两项已在 `8ebddd0899` 落地）、
[思考控制方案](reasoning-control-env-plan-2026-12-04.md)、
[统一 Thinking JSON 配置方案](thinking-json-config-plan-2026-12-06.md)。

## 0. 评审先看这一节

**先说预期。** 日志里那条路径（ACP、Chat 线、目录未收录的 `qwen4-35b-a3b`）现在的行为已经符合
"认识就关、不认识就不传"：按代码推断，适配器处理开关，引擎在 Chat 线上不发任何 reasoning 参数。
本方案补的是四处：

- 直接跑 TUI、`codex exec`、独立 app-server 时，引擎不读这个变量，开关被静默忽略。
  `NUWAX-HARNESS.md:403` 还在让直连用户用它。
- Anthropic 线对未知模型发 `thinking: disabled`，对目录标明始终思考的模型整轮报错。
- Responses 透传线原样发 `effort: none`。
- **ACP 路径上引擎的主线程没有关闭锁。** 适配器靠每次 `turn/start` 发 `effort = none` 维持关闭，
  引擎内部的角色覆盖、轮内设置更新、子代理没有锁的保护。

后两处里，Anthropic 和 Responses 的参数可能让网关返回 400。

### 0.1 四处决策

四处 Codex 都建议采纳，作者也同意。**开工时若你没有另行说明，按本节的建议执行**；
有不同意见，在通知开工时一并说明。

| # | 决策 | 建议 | 代价或理由 |
|---|---|---|---|
| 1 | 目录命中不再决定"发不发关闭参数" | 采纳 | 现在 Anthropic 线上靠目录 `toggle` 零配置关掉思考的模型，升级后要加一行 `reasoning_can_disable = true`，否则变成不传、每轮一条通知。这是行为变化 |
| 2 | ACP 适配器保持"解析并剥离"，不透传 | 采纳 | 关闭意图是部署级属性，环境变量是进程级的 |
| 3 | 不建厂商关闭写法表 | 采纳 | 推翻你此前"可以加"的批准，理由见 §3.4 |
| 4 | 其余按一致意见 | 采纳 | 不加第三种通知原因；目录明确记着不思考的模型不发通知；native 和 genai 保持各自的编码并补测试 |

第 1 处的依据：`kimi-k3` 在 alibaba、ollama-cloud 下标了 `toggle`，在 moonshotai 下没有；
目录解析在上下文窗口相同时取排在前面的那家，所以在 Moonshot 自己的端点上也会被当成可关。
Chat 线早就是只认显式声明（`FORK.md` 700–707 行，测试 `no_endpoint_or_model_name_inference`）。

第 2 处的依据：适配器的关闭意图（`CodexAcpClient.ts:1545` 的 `deploymentIntent()`）被会话
模型选择、档位菜单、`session/set_config_option` 校验、标题和建议两条辅助线程使用。直接透传会把
一个部署的锁带给同一进程里的其他部署。

环境变量首尾空白的比较保持现有全局规则，不为这一个变量开特例。

### 0.2 v4 相对 v3 改了什么

| Codex 第三轮的意见 | 核对结果 | 处理 |
|---|---|---|
| P1 ACP 主线程没有把关闭锁传给引擎 | 属实。注入 `model_reasoning_force_off` 的只有 `TitleGenerator.ts:172` 和 `PromptSuggestionGenerator.ts:111`；主线程的 `createSessionConfig`（`CodexAcpClient.ts:1225–1283`）不带 | T3 新增，见 §6 |
| `Omit` 与 `thinking_inline = true` 同时出现会把正文吞进 thinking | 属实 | 另一位 Agent 正在改（T0.1），作为 T2 的前置 |
| TUI 直接忽略回退通知 | 属实。`tui/src/chatwidget/protocol.rs:252` 是空分支，`exec` 没有任何处理 | T4 补提示，见 §3.3 |
| daemon 环境变量隔离同批完成 | 属实。名单里没有任何思考相关的变量 | 从"不在范围"移进 T1 |

Codex 用 ACP 1.2.74 和 Harness 0.18.88 录了两个进程间的 JSON-RPC：app-server 子进程没有继承
关闭变量；主线程 `thread/start` 不带锁；主线程 `turn/start` 带 `effort: none`；辅助线程
`thread/start` 带锁。这与读代码的结论一致。

### 0.3 前两轮已处理的意见

留作对照，细节见各节。

| 意见 | 处理 |
|---|---|
| `reasoning = None` 仍会发 `"reasoning": null` | 序列化投影，验收断言字段缺失（§4 T2 第 4 条） |
| 按模型名查目录决定编码不可靠 | §0.1 第 1 处 |
| 适配器透传会破坏部署隔离 | §0.1 第 2 处 |
| 空数组不代表模型不思考 | 改用目录的 `reasoning` 字段（§3.3） |
| 通知可以复用现有解码通道 | 前置事件入口（§4 T2 第 5 条） |
| 开关的锁会到达 genai 和 native | 改正表述，补测试（§8） |
| `force_off` 缺省和显式 `false` 分不开 | 改三态（§4 T1 第 2 条） |
| `thinking_off: {}` 提前返回，跳过交叉校验 | 现有漏洞，T1 第 1 条修复 |
| T2 没写"显式关闭"这个前置条件 | §3.2 重写 |
| "Chat 声明了档位却没有 `none` 就拒绝"说错了 | 已删除；显式关闭先于档位门分流（`stream.rs:613–630`） |
| `reasons` 缺失或格式异常会变成 `false` | 三态（§3.3） |
| 两端对非法值的处理不一致 | 非法值校验移入 T3（§6） |

### 0.4 实施记录（2026-12-14，以本节为准）

基线：引擎 `test@9bb2516f15`（开工时另一位 Agent 的 T0.1 已提交），ACP `dev@50f714dd`。
2026-12-15 按批提交，未推送、未发版。提交是把同一个已验证的工作区按批次拆出来的：最终内容与
验证时逐字节一致（按 tree 对象核对过），但中间的提交没有逐个重新构建。

- 引擎 `test`：`660b35c3ad` schema 夹具、`3f0f3725c4` 解析器修复、`e7382beeef` T1、`25b17af3ab` T2、
  `0052887601` 第 10 条、`875b9dcd7a` genai 用例、`a8a608186a` T4，文档是随后的一笔。
- 适配器 `dev`：`bf364460` T3、`dc2551b1` 第 10 条。

第 10 条在两边都是单独一笔。否决时还原 `0052887601` 和 `dc2551b1` 即可；适配器还原后的状态实测
通过（三个相关的测试文件 133 例），引擎那一侧没有重跑。

**与本文不一致的地方**

| # | 本文原计划 | 实际做法 | 原因 |
|---|---|---|---|
| 1 | daemon 子进程剥离所有思考相关的环境变量 | 只剥离开关的两种拼写；`NUWAX_THINKING_CONFIG`、`NUWAX_THINKING_OFF_STYLE`、`NUWAX_REASONING_EFFORT_LEVELS` 不剥离 | 后三者的 provider 级字段只在进程内模式下随启动参数传递（`env_seed_overrides` 只进 `InProcessStartArgs`），走共享 daemon 时靠的正是 daemon 继承环境变量；剥离会让启动 daemon 的那个客户端丢配置。要剥离得先把这些字段改成随请求传递。npm 单文件安装从不使用共享 daemon，§8 第 6 条的风险对 npm 用户不存在 |
| 2 | 新写"两个客户端先后连同一个共享 daemon"的用例 | 扩展现有的 `detached_children_do_not_capture_client_model_seeds` 与 `two_clients_with_different_temporary_credentials_do_not_leak_into_daemon_children` | 这份名单本来就有测试 |
| 3 | 两端各自枚举合并表的单测 | 共用一份夹具：`codex-rs/utils/cli/tests/thinking_merge_cases.json` 与适配器的 `src/__tests__/fixtures/thinking-merge-cases.json` 逐字节相同，各 16 行 | 一份表，不会漂 |
| 4 | 冲突时"启动报错点名两边" | 文案含 `conflicts with`，两边的名字与取值都在 | 适配器原有的断言靠 `/conflicts with\|disagree/` 匹配 |
| 5 | T2 只写了解析函数、编码器和通知 | 另加一道编码器护栏：带关闭意图却没有决策结果的请求直接 `InvalidRequest` | 没有它，编码器还留着一条"没人声明也把 `none` 发出去"的路径。`convert_request_tests.rs` 的 `an_unconfigured_route_still_sends_none` 锁的正是这条旧路径，已改写 |
| 6 | `Omit` 去掉整个 `reasoning` 字段 | 同上，`reasoning.summary` 随整个字段一起去掉 | "整个字段"按字面执行 |
| 7 | TUI 的两种运行方式各补一处 | 只改了一处 | TUI 的通知只有一个入口（`chatwidget/protocol.rs` 的 `handle_server_notification`），嵌入式与远程 app-server 都走它 |
| 8 | `exec` 给一行诊断 | 走现有的 `process_warning`：人工输出是 stderr 的 `warning: …`，JSONL 输出是与其他运行期告警相同的非致命 error item | `exec` 现在消费的是 app-server 的通知，不是 core 的 `EventMsg` |
| 9 | exec 端到端里有"做一次设置更新，第二个请求仍是关闭" | 没做这一步；写了四条：三条线的请求体都不带思考参数且 stderr 恰好一行提示、目录标明不思考的模型静默、`off` 不起作用、拼错时点名变量且零请求 | `codex exec` 是独立进程，测试无法注入轮内设置更新。锁的这部分由 core 的 `force_off` 用例覆盖，开关只是种下那个键 |
| 10 | 加载期"`reasoning_can_disable = false` 须与 `reasoning_effort_levels` 同配"这条规则，本文没提到，实施时先是原样保留 | **撤掉**：引擎的 provider 校验（`model-provider-info/src/lib.rs`）、引擎的 `NUWAX_THINKING_CONFIG` 解析器、适配器的解析器（`src/thinkingConfig.ts`）三处同步删除。两侧用例里对应的两条从"必须报错"移到"必须解析通过"，provider 层的 `reasoning_can_disable_false_needs_declared_tiers` 改写为 `reasoning_can_disable_false_stands_alone` | 这条规则的理由是"关闭闸门只在声明了档位时运行，单独的 `false` 配了也不会被查询"。§3.2 第 1 步之后三条线的关闭决策第一步就读 `false`，与档位无关，理由已不成立，报错文案在说一件假事。保留就得替它编一个理由，还会逼运营者为了过校验去声明一份并不了解的档位表，写错会让正档位被拒。纯放宽，原有合法配置不受影响。**这是方案之外的行为变化，三轮评审都没注意到，待作者确认；不同意就还原引擎 `0052887601`、适配器 `dc2551b1` 两笔** |
| 11 | T2 只写了解析函数、编码器和通知 | 档位门 `check_declared` 去掉关闭分支和 `can_disable` 参数：显式关闭到不了档位门（闸门在前），那条分支不可达，文案却还在说"这些网关始终思考"。现在 `none` 到这里一律放行，锁定旧行为的两条用例并成一条 | 与第 5 条同一个目的：不留"声明了档位就拒绝关闭"的路径 |

**读源码时发现的、本文没写到的事**

- Anthropic 线"未声明即发 `thinking: disabled`"的范围比 §2.2 写的宽：不只是未知模型，
  任何没有声明档位的模型都发（rig 对"一无所知"的模型一律放行 `Off`）。锁定它的两个用例
  已按新规则改写：`effort_style_tests.rs` 的 `an_explicit_off_is_untouched_by_the_style` 与
  `history_tests.rs` 的 `none_effort_disables_anthropic_thinking_and_default_tier_is_standard`
  （改名 `a_declared_capability_disables_anthropic_thinking_and_default_tier_is_standard`）。
  `wire.rs` 的 `a_declared_tier_list_gates_effort_before_the_request_is_sent` 里
  "声明了档位就拒绝关闭"的一段同样改写：现在只有显式 `reasoning_can_disable = false` 才拒绝。
- 拒绝文案此前写的是"设置 `reasoning_can_disable = true` 或声明 `thinking_off`"，但拒绝只在
  显式 `= false` 时发生，这时两种建议都不成立（与 `thinking_off` 并存在加载期就被拒）。文案改为
  说清是 provider 声明了 `false`，并点名要停掉的开关。
- `FORK.md` 668 行"ACP 按模型名自动写入 `chat_template_kwargs`"自适配器 `619ed753`（M5c）起
  就过期了，已订正。
- genai 桥的单元测试自 12-12 起编译不过（`resolver_tests.rs` 的夹具缺 `thinking_inline` 两个
  字段），与本次改动无关，顺手补齐后 35 例通过。
- §9 提到的两处注释小错：`off_decision_tests.rs` 里引用的测试名已改成现在的名字；
  `stream.rs` 那条已由 T0.1 重写。
- 字段说明过期，已订正：`ModelProviderInfo::reasoning_can_disable` 与 `reasoning_effort_levels`、
  `codex-client` 里对应的两个字段，还在描述被本次取代的推断（"不设就让目录按模型决定""声明了
  档位就意味着始终思考""未配置时仍发 `reasoning_effort: "none"`"）；档位表里写 `none` 的报错
  也说"这些网关始终思考"。`core/config.schema.json` 内嵌这些说明，已重新生成，差异只有三个
  字段的说明文字。
- 基线上 `core/config.schema.json` 已经过期：`9bb2516f15` 给 `thinking_inline` 的字段说明加了
  一段，没有重新生成夹具。已实跑确认：core 的 `config_schema_matches_fixture` 换回 HEAD 的
  夹具就失败（"doesn't match the fixture"），用重新生成的夹具通过。这次重新生成时一并带上了。
- `FORK.md` 决策顺序第 ③ 步原写"Chat 落到 ④/⑤"，实际代码在这一步直接出结果、不看 ④ 的
  静默规则，已改正。

**测试环境（影响结果解读）**

这台机器内存长期吃紧：64G 中约 63G 被占用（`fseventsd` 约 10G、OrbStack 约 7G、Cursor 约 4G），
交换区 10G 用了 9G 以上。在这种状态下全量跑桥 crate，大量与本改动无关的 HTTP 客户端
用例会在 60 秒被 nextest 终止；改为筛选子集并限制并发（`-j 4`、`CARGO_BUILD_JOBS=6`，一次只起
一个 cargo）后全部通过，此前"超时"的用例各用 16 秒通过。超时按 `.config/nextest.toml` 走
（默认 30 秒 × 2、重试 1 次），nextest 没有调整慢超时的环境变量。exec 端到端的四条另加了一条
覆盖规则（2 分钟 × 2）：四个用例同时起真实 `codex-exec` 子进程时，单个进程从约 7 秒涨到 25 秒以上，
三条线那条第一次越过 60 秒被终止、重试后 21.7 秒通过，而 CI 是 `--retries 0`。下面的结果都是
低并发下跑出来的。

**验证结果**

| 批次 | 范围 | 结果 |
|---|---|---|
| T1 | `codex-utils-cli` + `codex-model-provider-info` | 187 通过（首轮） |
| T1 | `codex-app-server-daemon` 里扩写的 2 例 | 通过。同 crate 另有 12 例失败（`prepare_install` 3、`update_loop` 9），撤掉本改动在基线上同样失败，是既有问题 |
| T3 | 适配器 `npm test` | 172 个文件 2776 例通过；`npm run typecheck` 通过 |
| T2 | `codex-api` + `codex-models-manager` 相关用例 | 21 通过（含目录锚点：257 行、54 行不思考） |
| T2 | 桥 crate 关闭决策相关 | 两批 62 + 56 通过；拒绝文案定稿后合并重跑 74 通过（`wire.rs` 里断言旧文案"always think"的一处同步改写）；档位门清理后再跑一遍，加上 `reasoning_effort`、`convert_request` 的单元用例，132 通过 |
| T2 | `codex-live-tests` 测试目标编译检查 | 通过（档位门清理与字段订正之后，对 `--tests` 目标又查了一次，通过；实网用例没有跑） |
| — | `codex-model-provider-info` 全 crate（撤掉同配规则、改写三条用例之后） | 72 通过 |
| — | `core/config.schema.json` | 用 `codex-write-config-schema` 重新生成，差异只有三个字段的说明文字 |
| T1 | `codex-utils-cli` 全 crate（撤掉同配规则之后复跑） | 115 通过、2 跳过 |
| T4 | genai 桥 | 35 通过 |
| T4 | 桥 crate 序列化投影 | 6 通过 |
| T4 | exec 提示（单元） | 2 通过（子进程 stderr 一行；JSONL 一条非致命告警项） |
| T4 | TUI 提示 | 1 通过（`live_app_server_reasoning_control_renders_the_fallback_notice`，重编约 10 分钟）。这一批编完之后才做档位门清理、撤掉同配规则、订正字段说明，TUI 测试二进制没有为这些改动重编；它们走的路径由用最终代码编的几批覆盖（桥 crate 132 例、`codex-model-provider-info` 72 例、exec 端到端 4 例） |
| T4 | core `force_off` 回归、schema 夹具 | 16 通过（`RUST_MIN_STACK=33554432`）：`force_off` 三条——`the_flag_travels_with_the_instance`、`an_in_turn_update_cannot_drop_the_lock`、`a_locked_deployment_resolves_every_step_to_off_whatever_the_session_says`；`config_schema_matches_fixture` 用重新生成的夹具通过 |
| T4 | exec 端到端（`codex-exec` 的 `all` 目标里四条） | 4 通过：三条线的请求体都不带思考参数且 stderr 恰好一行提示、`MiniMaxAI/MiniMax-M2.5` 静默、`off` 不起作用、拼错时点名变量且零请求。第一次跑时三条线那条越过默认的 60 秒被终止、重试后 21.7 秒通过；在 `.config/nextest.toml` 加了覆盖规则（2 分钟 × 2）之后再跑，4 通过、没有重试（三条线那条 42.6 秒） |
| T3 | 适配器撤掉同配规则之后 | `npm test` 172 个文件 2775 例通过（比首次少 1 例：那条"必须报错"的用例移进了"必须解析通过"的列表）；`npm run typecheck` 通过 |
| — | 最终代码下的编译检查 | 改过的 crate 的测试目标全部编过：`codex-tui`、`codex-app-server-daemon`、`codex-cli`、`codex-rust-genai-bridge`、`codex-api`、`codex-models-manager`、`codex-live-tests` 用 `cargo check --tests` 单独查过；桥 crate、`model-provider-info`、`utils-cli`、`codex-core`、`codex-exec` 的测试二进制本来就是用最终代码编的。`cargo fmt --check` 通过；编译告警都不在本次改动的文件里 |

实网对照（§5 末尾的最小矩阵）本轮没有跑：需要真实网关与额度，等作者安排。

## 1. 起因与决策

平台经 `agent_config.env` 下发 `NUWAX_DISABLE_THINKING=1`。引擎不读这个变量，只有 ACP 适配器认它。
用户不想为此配置 `NUWAX_THINKING_CONFIG` 的 JSON。

2026-12-14 用户决策：

1. 引擎实现这个开关，直接跑 TUI、`exec`、app-server 时也生效。
2. 开关尽力关闭思考。碰到无法确认写法的模型（自建小模型等），**不传参数**，避免参数导致模型报错。
   参照 opencode 的做法。
3. Responses 透传线在"关闭意图且无法确认"时允许去掉 `reasoning` 字段。
4. 可以加按厂商的内置关闭写法（§0.1 第 3 处请确认改为不建）。

## 2. 现状

### 2.1 客户端日志

`nuwax-client/logs/electron-dev.log` 记录的一次会话：

- 执行的是 `nuwax-harness-acp-ts`，即 ACP 路径。
- 下发的变量：`NUWAX_DISABLE_THINKING=1`、`NUWAX_WIRE_API=chat`、`NUWAX_API_PROTOCOL=openai`、
  `NUWAX_MODEL=qwen4-35b-a3b`、`NUWAX_MODEL_CONTEXT_WINDOW=64000`、`NUWAX_MAX_OUTPUT_TOKENS=8096`、
  `NUWAX_UPDATE_PLAN=true`。没有任何 `NUWAX_THINKING_*`。
- 结果：`end_turn`，输出 258 token，`thoughtTokens` 为 0，没有网关报错。

这一轮**不能证明是开关关掉了思考**。适配器源码里没有按模型 id 的内置推断，`FORK.md` 668–670 行
"ACP 对 `qwen4-35b-a3b` 自动写入 `chat_template_kwargs`"已过期。思考与否由部署的模板默认决定。

### 2.2 引擎三条线

显式关闭意图到达桥时是 `request.reasoning.effort = Some(ReasoningEffort::None)`。

| 情形 | Chat | Anthropic | Responses 透传 |
|---|---|---|---|
| 声明了 `thinking_off[模型]` | 按声明发，无通知 | 不适用（校验禁止） | 不适用 |
| 显式 `reasoning_can_disable = false` | 请求前拒绝 | rig 拒绝，整轮报错 | 原样发 `effort: none` |
| 显式 `reasoning_can_disable = true` | 省略并通知 | 发 `thinking: disabled` | 原样发 |
| 目录标明始终思考（如 GLM-5.3） | 省略并通知 | rig 拒绝，整轮报错 | 原样发 `effort: none` |
| 目录标了 `toggle`，或未知模型 | 省略并通知 | **发 `thinking: disabled`，可能 400** | **原样发，可能 400** |

Chat 线的决策已经是只认显式声明，不看目录。Anthropic 与 Responses 需要改。

实现位置：关闭决策只在 Chat 线计算（[stream.rs](../codex-rs/codex-rust-rig-bridge/src/stream.rs) 293–298），
通知也只在 Chat 线发（同文件 697 行）。Anthropic 线把关闭交给 rig 的类型化通道
（[convert_request.rs](../codex-rs/codex-rust-rig-bridge/src/convert_request.rs) 268 行）。Responses 线
克隆请求后从不触碰 `reasoning`（[responses.rs](../codex-rs/codex-rust-rig-bridge/src/responses.rs) 175–236）。

### 2.3 opencode 的做法

相邻仓库 `packages/core/src/variant.ts`：

- "关闭"变体只在目录为该模型声明 `toggle` 时才生成（`resolve`，31–43 行）。
- 通用 openai-compatible 端点不猜写法：只有 `effort` 才发 `reasoning_effort`，只有 `toggle` 的模型
  不生成任何变体（`openaiChat`，107–110 行）。
- 厂商方言按 provider id 挂在一张表里（`PROVIDER_API_PROTOCOLS`，607–634 行），只对专属 provider
  生效。MiMo、Step 没有方言，落到通用分支。
- Messages 线各家都用 `thinking: {type: "disabled"}` 作为关闭写法（325–400 行）。

opencode 的目录按 provider 加模型定位，所以它的 `toggle` 是绑定到端点的。本 fork 的桥只有模型名，
这是 §0.1 第 1 处不能照搬 opencode 的原因。

## 3. 规范

### 3.1 开关

| 项 | 规则 |
|---|---|
| 拼写 | `NUWAX_DISABLE_THINKING`，别名 `CODEX_DISABLE_THINKING`。沿用全局别名解析（[env_alias.rs](../codex-rs/utils/home-dir/src/env_alias.rs)）：只设一个就用它，同值幂等，异值报错点名两个。比较的是原始字符串，和其他种子一样 |
| 取值 | `true`、`1`、`yes`、`on` 为开；`false`、`0`、`no`、`off` 为关；不分大小写。与 `NUWAX-HARNESS.md:623` 给适配器写的取值一致。纯空白视为未设置 |
| 非法值 | 启动失败，点名变量并列出合法取值 |
| 语义 | 等价于 `NUWAX_THINKING_CONFIG.force_off = true`：整轮运行的关闭意图被锁定，`/model`、Plan 模式、轮内设置更新、切模型、子代理都不能把思考打开 |
| `false` | 不起作用，也不取消 JSON 里的 `force_off` |

选"锁"而不是"默认档位"的原因：TUI 的 Plan 模式预设把档位钉在 `medium` 且不受
`model_reasoning_effort` 影响（`NUWAX-HARNESS.md:500–503`），纯种子一进 Plan 模式思考就会重新打开。

与其他来源的合并，沿用现有规则。**这张表是引擎和适配器两端的共同契约**（§6）：

| 情况 | 结果 |
|---|---|
| 显式 `-c model_reasoning_effort=…` | `-c` 胜出，开关完全不生效，包括锁 |
| config.toml 的 `model_reasoning_effort` | 开关胜出 |
| `NUWAX_MODEL_REASONING_EFFORT=none` | 幂等 |
| `NUWAX_MODEL_REASONING_EFFORT=<正档位>` | 启动报错，点名两个变量 |
| `NUWAX_THINKING_CONFIG.force_off=true` | 幂等 |
| `NUWAX_THINKING_CONFIG.force_off=false`（显式写了） | 启动报错，点名两边。两个来源说法相反 |
| `NUWAX_THINKING_CONFIG.default_effort=<正档位>` | 启动报错，点名两边 |
| `NUWAX_THINKING_CONFIG.reasoning_can_disable=false` | 启动报错，和 `force_off` 的现有规则相同 |
| 其余冲突 | 沿用 `force_off` 的现有规则 |

**与 Codex 第二轮的一处不同**：Codex 曾建议引擎先去掉首尾空白再比较两种拼写，本方案不改。
全局别名解析是所有种子共用的一条规则。实际差别只在"两种拼写的值只差首尾空白"这种配置：
引擎会启动报错并点名两个变量，不会静默选一个。Codex 第三轮同意保持现状。

### 3.2 关闭意图的统一处理

**前置条件：只有显式关闭才进入决策。** 判断沿用 Chat 线现有的写法：

```rust
let explicit_off = matches!(
    request.reasoning.as_ref().and_then(|r| r.effort.as_ref()),
    Some(ReasoningEffort::None)
);
```

`explicit_off` 为假时三条线都走原有路径，**用户选的正档位（`high`、`low` 等）不受任何影响**。

决策结果四种，三条线共用：

| 结果 | 含义 | 各线的动作 |
|---|---|---|
| `Refuse` | 配置自相矛盾 | 请求发出前拒绝，零请求 |
| `Mechanism(ThinkingOff)` | 用户声明了写法 | Chat 按声明编码 |
| `ProtocolDefault` | 按当前协议的标准写法关闭 | Anthropic 发 `thinking: disabled`；Responses 原样发 |
| `Omit { notice }` | 不传参数 | `notice` 有值时发一次通知，为空时不发 |

"传不传参数"和"发不发通知"分开表达，两条省略路径不会走样。

按顺序取第一个命中：

| # | 条件 | 结果 | Chat | Anthropic | Responses |
|---|---|---|---|---|---|
| 1 | 显式 `reasoning_can_disable = false` | `Refuse` | 现状 | 请求前拒绝 | 请求前拒绝 |
| 2 | 声明了 `thinking_off[模型]` | `Mechanism` | 按声明编码（现状） | 不适用 | 不适用 |
| 3 | 显式 `reasoning_can_disable = true` | `ProtocolDefault` | 没有标准写法，落到第 5 步，通知原因是 `capability_without_encoding`（现状） | 发 `thinking: disabled` | 原样发 |
| 4 | 目录有该模型、明确记着 `reasoning = false`、且模型名只属于一家 | `Omit`，不发通知 | 新增 | 不出现 `thinking` | 去掉整个字段 |
| 5 | 其余，含只靠目录命中 `toggle` 的 | `Omit`，发通知 `off_encoding_unknown` | 现状 | 不出现 `thinking` | 去掉整个字段 |

三点说明：

- **Chat 线只新增第 4 步。** 它现有的四步决策（`FORK.md` 700–707 行）不变。
- **第 3 步在 Anthropic、Responses 线上的含义**：这两条线各只有一种标准关闭写法，所以声明
  "可关"就等于声明"接受标准写法"。自建兼容网关如果不接受，不要声明。
- **拒绝文案补上开关名。** 现在只提示设置 `reasoning_can_disable` 或 `thinking_off`，
  操作者看不到该关掉哪个变量。

档位表里不能写 `none`，解析器会拒绝（`thinking_config.rs:145–153`）。所以"声明了档位表但没有
`reasoning_can_disable`"不存在歧义，一律落到第 5 步。

**与输出拆分的关系。** Chat 线的内联拆分（`stream.rs` 里的 `off_encoded` 和 `positive_tier`）
只在实际发出关闭机制时才取消预填假设。此前 `thinking_inline = true` 加上 `Omit`（没发任何思考
参数）仍会强制拆分，把直接给出的正文吞进 thinking。小模型方案留了这项后续，另一位 Agent 正在改
（T0.1）：声明 `true` 只在正档位时生效，没有档位或关闭未编码时回到自动模式。T2 不改变这套规则，
只在 `OffDecision` 扩展后补一条测试钉住它：

| 本次请求 | 内联拆分 |
|---|---|
| `Mechanism` | 观察，不学习 |
| `Omit`，不论发不发通知 | 自动模式 |
| 正档位加 `thinking_inline = true` | 强制拆分 |
| `thinking_inline = false` | 全部关闭 |

### 3.3 通知

省略并发通知时发 `ReasoningControl`，每轮一次，成功发出写法时不发。沿用现有链路：
桥发 `ResponseEvent::ReasoningControl`，core 在 [turn.rs](../codex-rs/core/src/session/turn.rs) 3846–3863
做每轮一次的保护，app-server 转成 `reasoningControl` 通知。

**通知要让人看见。** T1 让直连路径开始尊重这个开关，但直连路径现在看不到回退：

- TUI 两种运行方式都不显示：经 app-server 的路径把它丢进空分支
  （`tui/src/chatwidget/protocol.rs:252`），进程内的路径没有任何引用。
- `exec` 里没有任何处理，仓库里引用这条事件的只有 core、app-server 和追踪用的两个 crate。

用户会以为思考已经关掉，实际由模型默认行为决定。T4 要补：TUI 显示一条简短的非助手提示；
`exec` 给一行可识别的诊断输出；ACP 沿用 `session_info_update`；Electron 补 `session.notices`
能力协商（这一项在小模型方案 §4 的范围内）。建议文案：

> 当前模型未声明关闭思考的方式，本轮使用模型默认设置。

**不新增通知原因**，沿用现有的两种：`off_encoding_unknown` 和 `capability_without_encoding`。

**第 4 步为什么静默。** 目录 257 行里有 54 行是 `reasoning = false`，这些模型不思考，
提示"关不掉"是误导。

**第 4 步的两个条件**：

- **只认明确的 `false`。** 现在的解析是 `model.get("reasoning").and_then(Value::as_bool).unwrap_or(false)`
  （`vendor_catalog.rs:400–402`），字段缺失或格式异常也会变成 `false`。要把这一项改成三态
  （`Some(true)`、`Some(false)`、`None`），只有 `Some(false)` 算数。今天的数据里这个字段每行都有，
  三态是为了防止以后的目录刷新把它弄丢。
- **模型名只属于一家。** 同名模型挂在多家下时，无法确认这次请求对应哪一行，照常发通知。
  `resolve_with`（`vendor_catalog.rs:444`）在这种情况下的选择是任意的。
  按今天的数据，54 行对应 53 个模型名，其中 52 个只属于一家；`qwen3-coder-plus` 同属
  alibaba 和 alibaba-coding-plan-cn，照常发通知。

目录只影响发不发通知，不参与任何参数编码。

### 3.4 厂商写法

**不建表**，两位评审意见一致。三个事实：

- **按模型名识别不可靠。** 目录 15 个 provider、181 个 slug，其中 45 个同时属于多家。
  开源权重模型在 vLLM 上同名部署很常见。
- **按域名识别要手工维护两套地址。** 目录把同一家的国际和国内端点记成不同的 provider：
  `zai-coding-plan` 是 `api.z.ai/api/coding/paas/v4`，`zhipuai` 是 `open.bigmodel.cn/api/paas/v4`，
  而 TUI 向导预置的 `glm-chat` 是 `open.bigmodel.cn/api/coding/paas/v4`，和两者都不同。
- **与同日的小模型方案冲突。** 其 §1 的约束写明"不维护模型名、域名或 URL 命中表"。

Chat 线的厂商写法按小模型方案 §5.3 的"厂商方言试点"推进：操作者显式选定路由的方言后，由 rig
编码。TUI 向导的厂商预置可以自动带入这个选择。可选的后续项是给 `thinking_off` 和
`NUWAX_THINKING_OFF_STYLE` 增加一个单值写法（整个 provider 一个机制），免 JSON。

## 4. 实施步骤

顺序见 §10。

### T1 开关接入和 daemon 隔离

范围包含 `model-provider-info`、`utils/cli`、`app-server-daemon` 三个 crate。

1. **修复解析器的提前返回，单独提交。** [thinking_config.rs](../codex-rs/model-provider-info/src/thinking_config.rs)
   156–162 行：`thinking_off` 是空映射时直接 `return Ok(config)`，跳过了后面的
   `thinking_effort_style` 校验和所有交叉校验。所以 `{"force_off": true, "default_effort": "high",
   "thinking_off": {}}` 能通过，而适配器会拒绝同样的输入。删掉这个返回，空映射自然跳过循环。
   "空映射表示清空"的语义不变。
2. **`force_off` 改三态。** `Raw.force_off`（81–82 行）和 `ThinkingConfig.force_off`（54 行）从
   `bool` 改成 `Option<bool>`：`None` 是没说，`Some(false)` 是显式说"不锁"。交叉校验改读
   `Some(true)`。`is_empty()` 不受影响。这个字段的使用方只有 `config_override.rs` 的 474、530 两处。
3. **接入开关**，在 [config_override.rs](../codex-rs/utils/cli/src/config_override.rs)：
   - 读两种拼写并解析取值。
   - 重排 `apply_env_effort_override`（435–497 行）。它现在的提前返回（467–469 行）在写锁
     （474–476 行）之前，所以"没有 JSON、也没有档位变量、只设了开关"时锁根本不会被种下。
     要先算出锁，再决定种子。
   - 在 `merge_effort_intent`（524–553 行）里按 §3.1 的表合并，冲突文案点名开关名。
4. 落下两个种子：`model_reasoning_effort = none` 和内部键 `model_reasoning_force_off = true`。
5. **daemon 子进程剥离名单**，[pid_start.rs](../codex-rs/app-server-daemon/src/backend/pid_start.rs)：
   只加入开关的两种拼写（`NUWAX_DISABLE_THINKING`、`CODEX_DISABLE_THINKING`），扩展现有的
   `pid_start_tests.rs`。

   实施时按"先确认再改"追了传递路径，结论与评审时的建议不同，所以范围缩小了：

   - **开关要剥离。** 它种下两个顶层键（档位和锁），客户端是经请求参数传自己那份的；独立的
     app-server 启动时又会自己读一遍环境变量，共享 daemon 一旦继承，就把第一个客户端的"关闭"
     烤进自己的基础配置。
   - **`NUWAX_THINKING_CONFIG`、`NUWAX_THINKING_OFF_STYLE`、`NUWAX_REASONING_EFFORT_LEVELS`
     不剥离。** 它们的 provider 级字段只在进程内模式下随启动参数传递（`app-server-client` 的
     `env_seed_overrides` 只进 `InProcessStartArgs`），走共享 daemon 时靠的正是 daemon 继承
     环境变量。现在剥离会让启动 daemon 的那个客户端丢掉配置。要剥离，得先把这些字段改成
     随请求传递，那是另一项改动。
   - npm 单文件安装从不使用共享 daemon（`tui/src/daemon_startup.rs` 的 `exclusion` 第一条），
     所以这一项对 npm 用户没有影响。

不改公开 schema。

### T2 三条线统一

T2 建立在 `8ebddd0899` 和 T0.1 之上。T0.1 正在改 `stream.rs` 的内联拆分，两处改动要分开提交，
避免同时动同一个文件。

1. [reasoning_effort.rs](../codex-rs/codex-rust-rig-bridge/src/reasoning_effort.rs)：把 `OffDecision`
   扩成 §3.2 的四种结果，解析函数对三条线可调用，入口先判断 `explicit_off`。第 1 到 3 步**不查目录**，
   第 4 步只读目录的 `reasons` 和同名记录数。
2. [convert_request.rs](../codex-rs/codex-rust-rig-bridge/src/convert_request.rs) 268 行：只在
   `explicit_off` 且结果为 `ProtocolDefault` 时设置 rig 的类型化 reasoning；结果为 `Omit` 时不设，
   请求里不出现 `thinking`。`explicit_off` 为假时这段代码不参与，正档位照旧。
3. [responses.rs](../codex-rs/codex-rust-rig-bridge/src/responses.rs)：同样只在 `explicit_off` 时介入。
   `Refuse` 时在发请求前返回 `InvalidRequest`；`Omit` 时（不管发不发通知）去掉整个 `reasoning` 字段。
4. **`reasoning` 必须整个字段缺失，不能发 `null`。** `ResponsesApiRequest.reasoning`
   （`codex-api/src/common.rs:300`）没有 `skip_serializing_if`，直接置 `None` 会序列化成
   `"reasoning": null`。做法是在透传路径加一个专用的序列化投影：
   - 对 16 个字段做穷尽解构，再序列化一个借用型的镜像结构，镜像的 `reasoning` 带 `skip_serializing_if`。
     穷尽解构保证上游给请求加字段时编译失败，不会被悄悄丢掉。
   - 只在需要省略时走镜像，其余情况用现有序列化路径。
   - 不把完整请求转成 `serde_json::Value` 再重建，原因见该文件 169–174 行的注释。
   - 不改 `ResponsesApiRequest` 本身，native 传输和 WebSocket 的序列化契约保持原样。
   - 两次序列化（236 行，以及 248 行收紧输出预算后）走同一个辅助函数。
5. **通知走现有解码通道的前置事件入口。** `codex-api/src/sse/responses.rs:101–126` 在消费 SSE
   之前已经会发送模型、限流等元数据事件。保留 `spawn_strict_response_stream()` 的公共签名
   （`codex-api/src/sse/responses_policy.rs:86`，现有四个调用方，包括离线回放
   `replay_responses_sse`），另加一个带可选前置通知的入口，在同一条任务里最先发送。
   通知只在 HTTP 请求成功之后才发。
6. 顺手改正 `resolve_can_disable` 的说明注释（`reasoning_effort.rs:103–117`）。它还写着
   "声明了档位的模型会继续拒绝显式关闭"，与 613–630 行的代码相反，容易让人把旧行为改回来。

### T3 ACP 适配器

另一仓库，见 §6。T1、T2 不依赖它，但**它是你那条生产路径上最要紧的一项**。

### T4 文档和可见性

见 §3.3 的通知可见性和 §7 的文档同步。`NUWAX-HARNESS.md` 里"首项 → medium"的说法已由
`8ebddd0899` 改掉，不用重复处理。

## 5. 测试与验收

**T1** 的单元测试：

- 解析器：`{"force_off": true, "default_effort": "high", "thinking_off": {}}` 被拒绝；
  `{"thinking_off": {}}` 单独仍然合法；`{}` 与 `{"force_off": false}` 能区分。
- [env_effort_tests.rs](../codex-rs/utils/cli/src/env_effort_tests.rs)，
  现有 `thinking_config_force_off_pins_the_off_and_seeds_the_runtime_lock` 是模板：
  四种真值与大小写、`false` 不产生种子、非法值报错、§3.1 合并表的每一行、显式 `-c` 胜出。
- **只设开关、没有 JSON、没有档位变量**：两个种子都要落下。现有逻辑依赖 JSON 对象存在。
- 未设置开关时输出与现在逐字相同。
- daemon：两个客户端先后连同一个共享 daemon，第二个的后台任务不带第一个的思考设置；
  第一个客户端自己的线程仍然带自己的选择。

**T2** 在桥 crate。现有的 `off_decision_tests.rs` 已覆盖 Chat 线，新增的是 Anthropic 和 Responses
（行号按工作区现状会变，按测试名找）：

- **正档位不受影响**：未声明 `reasoning_can_disable` 的模型选 `high`、`low`，两条线的请求体
  与改动前逐字节相同。这是"缺前置条件"那条意见的回归用例。
- Anthropic：未声明时不出现 `thinking`，并收到一次通知；显式 `true` 时发 `thinking: disabled`；
  目录标明始终思考的模型不再报错；显式 `false` 在发出请求前拒绝。
- Responses：未声明时**断言 `body.get("reasoning").is_none()`**，不是 `is_null()`；
  显式 `true` 时请求体逐字不变；显式 `false` 在发出请求前拒绝。
- 序列化投影：`reasoning` 有值时与原结构逐字节相同；可选字段全部有值、全部缺失各一例；
  工具 schema 带超大整数；输出预算收紧后的第二次序列化；静默省略和带通知的省略各一例。
- 通知：第 4 步不发、第 5 步发一次；同名模型即使 `reasoning = false` 也发通知。
- 内联拆分：§3.2 那张表每种情况各一例。
- 现有 `an_unconfigured_route_still_sends_none`（`convert_request_tests.rs:782`）直接调用转换函数并传
  `None`，锁的是 12-04 之前的形状，需要按新规则改写或删除。
- 实网用例 `scenario_anthropic_effort_none`（`live-tests/tests/bridge_live/anthropic_controls.rs:57`）
  现在不声明任何字段。新规则下它会静默通过而不发参数，要改成显式声明 `reasoning_can_disable = true`
  并断言请求里带了 `thinking`。

**T3** 在适配器：

- 部署带锁时，主线程的 `thread/start`、`thread/resume`、`thread/fork`、`session/load` 的配置都带
  `model_reasoning_force_off`；部署不带锁时都不带。
- 从带锁的部署切到不带锁的部署后，新线程不再带锁。
- `mergeThinkingSources()` 逐行覆盖 §3.1 的合并表；`NUWAX_DISABLE_THINKING=treu` 启动报错。

**native 和 genai**：各加一个测试，断言开关打开后各自发出的编码（native 是 `effort: "none"`，
genai 是 `ReasoningEffort::Zero`），把 §8 的边界钉住。

**端到端**放一条在 `exec/tests/suite/`，与现有 `nuwax_env*` 用例并列：带开关启动 `codex exec`，
对本地假服务器断言请求体，并断言 stderr 有那行诊断；再做一次设置更新，断言第二个请求仍是关闭的。
TUI 的提示用现有的 TUI 快照测试覆盖。

在 `codex-rs/` 下：

```bash
cargo nextest run -p codex-model-provider-info -p codex-utils-cli -p codex-app-server-daemon --lib
cargo nextest run -p codex-rust-rig-bridge -E 'test(off_) | test(reasoning) | test(responses)'
RUST_MIN_STACK=33554432 cargo nextest run -p codex-core --lib -E 'test(force_off)'
```

实网对照只做一轮最小矩阵：自建 vLLM 上未知模型名的 Chat 请求确认 200；GLM 的 Anthropic 线确认
始终思考的模型不再整轮报错；ACP 上重录一次 JSON-RPC，确认主线程带锁。

## 6. ACP 适配器配套

职责划分保持现状：

```text
NUWAX_DISABLE_THINKING
  ├─ 直接跑 CLI / TUI / exec → 引擎解析环境变量（T1）
  └─ ACP                  → 适配器解析并剥离环境变量，把意图挂在部署和会话上
                              ↓
                    引擎做统一的关闭决策（T2）→ rig 编码
```

适配器现在就按"消费并剥离"处理这个变量（`CodexEnvConfig.ts` 的 `CONSUMED_NUWAX_ENV_VARS`），
所以 ACP 路径上 T1 不生效，仍由适配器处理。这是有意的。

| 事项 | 现状 | 处理 |
|---|---|---|
| **主线程关闭锁** | 只有两条辅助线程带锁（`TitleGenerator.ts:172`、`PromptSuggestionGenerator.ts:111`）。主线程靠每次 `turn/start` 发 `effort = none` | 在主线程配置里按部署意图注入 `model_reasoning_force_off`，覆盖 `thread/start`、`thread/resume`、`thread/fork`、`session/load` 和切换模型服务后的线程重建。验证从带锁部署切到不带锁部署后锁能解除 |
| 冲突规则 | `mergeThinkingSources()`（`thinkingConfig.ts:253–311`）与 §3.1 的表不一致：开关加 JSON 的 `force_off: false` 时不锁定；开关加 `default_effort: high` 或环境档位 `high` 时静默改成 `none`；开关加 `reasoning_can_disable: false` 时合并通过、到发请求才报错 | 改为与引擎同一张表，启动期报错 |
| 非法值 | `isThinkingDisabled()`（`CodexEnvConfig.ts:507–513`）把真值以外的一切当成 `false`，`treu` 会被静默忽略 | 改为报错并点名变量 |
| 共同契约 | 两端各自实现 | §3.1 的合并表是两端的共同契约，两端各自枚举写单测，并注明以本文为准 |
| 显式 `reasoning_can_disable = false` 的拒绝 | `CodexAcpServer.ts` 3283–3308 只对这一种情况报错 | 不用改，与 §3.2 第 1 步一致 |
| 注释 | `CodexAcpServer.ts` 3291–3300 还写着"其他线档位表没有 `none` 就报错"，下面 3309–3316 表明这条规则 12-06 已删除 | 顺手改掉 |

## 7. 文档同步

- `NUWAX-HARNESS.md`：§2 变量表加一行（直连入口）；§4 第 403 行改成准确描述；§9 速查把它从
  "仅 ACP"挪到引擎侧，并补上 `CODEX_` 别名。
- `FORK.md`：§5.6 加一段记录本决策，**写明 Anthropic 线的行为变化**（目录标了 `toggle` 不再自动发
  `thinking: disabled`，需要显式声明）；§3.4 写明 Responses 透传新增的两条例外（去掉 `reasoning`、
  显式 `false` 时拒绝）；§10 里"Anthropic 线 `effort=none` 时发送 `thinking:disabled`"和
  "计划 `NUWAX_ANTHROPIC_THINKING_MODE`"两处已被本方案取代；668–670 行"ACP 自动写入
  `chat_template_kwargs`"的过期描述一并改掉。
- `AGENTS.md`"不在引擎里做黑盒兼容"一节不用改：本方案没有新增静默改写，省略和通知都是显式行为。

## 8. 风险、边界与回滚

**行为变化**（升级后用户能感觉到的）：

1. Anthropic 线上靠目录 `toggle` 零配置关闭思考的模型，改为不传并发通知，直到显式声明。
2. Anthropic 线上目录标明始终思考的模型，从整轮报错改为不传并发通知。
3. Responses 线在未声明时去掉 `reasoning`，显式 `false` 时从原样发送改为请求前拒绝。
4. T1 修复解析器后，此前被接受的矛盾 JSON（如 `force_off: true` 加正档位 `default_effort` 加
   `thinking_off: {}`）会在启动时报错。
5. ACP 主线程拿到引擎锁后，轮内设置更新和子代理不能再把思考打开。这是本意。
6. 共享 daemon 不再继承思考相关的环境变量。如果某个部署今天恰好依赖"daemon 继承第一个客户端的
   设置"，升级后会表现为设置丢失。T1 的 characterization 用例用来在动名单之前发现这种依赖。

**边界**：

- **native 传输和 genai 桥不在统一决策之内，但开关的锁会到达它们。** T1 写的是公共配置
  （`model_reasoning_effort = none` 加锁），两条路径都会收到关闭意图，并按各自的编码发出：
  native 原样发 `effort: "none"`，genai 把 `None` 映射成 `ReasoningEffort::Zero`
  （`codex-rust-genai-bridge/src/stream.rs:317`）。首版不改它们，用测试钉住现状，文档写明。
- 开关打开而模型始终思考时，每一轮都会有一条省略通知。
- ACP 路径的冲突规则和非法值处理在 T3 之前仍比引擎宽松。

**与"不传参数"相对的代价**：未知路由上开关不会真正关掉思考。要让自建部署真正关掉，目前需要
声明 `thinking_off`，或等 §3.4 的单值写法。

**回滚**：解析器修复、三态改造、开关接入、daemon 名单、三条线统一、主线程锁各自单独提交，
可分别 revert。未设置开关且没有显式关闭意图时，引擎侧的改动都不改变任何请求。

## 9. 不在本方案范围

- Chat 线的厂商方言试点（见小模型方案 §5.3）。
- `thinking_inline` 作用域收窄本身（T0.1，另一位 Agent 在做）。
- Electron 的 `session.notices` 能力协商（小模型方案 §4）。
- `session/new` 给客户端返回的模型列表只有 3 个 GPT 种子（`FORK.md` §7.2 的老问题）。
- `8ebddd0899` 留下的两处注释小错，T2 改到同一片代码时可以顺手改：`off_decision_tests.rs` 里
  一条注释引用了不存在的 `off_decision_follows_the_five_steps`（实际是 `reasoning_effort.rs:928` 的
  `off_decision_follows_the_four_steps`）；`stream.rs` 的一条注释里混进了 `it is not a关闭`。
  工作区里 T0.1 的未提交改动已经重写了 `stream.rs` 那段注释，开工时核对还剩哪一处。

## 10. 实施顺序

| 阶段 | 内容 | 依赖 |
|---|---|---|
| T0 | 小模型方案的 A、B 两项 | 已完成（`8ebddd0899`） |
| T0.1 | `thinking_inline = true` 作用域收窄 | 已完成（`9bb2516f15`） |
| T1 | 解析器修复、三态改造、接入开关、daemon 隔离（§4 T1） | 无 |
| T2 | 三条线的关闭决策、序列化投影、前置通知（§4 T2） | T0.1（两者都改 `stream.rs`） |
| T3 | ACP 主线程关闭锁、冲突规则、非法值校验（§6） | T1 的合并表定稿 |
| T4 | TUI 和 `exec` 的提示、两端共同契约的单测、真机回归、文档（§3.3、§5、§7） | T1–T3 |

每一批单独提交，带回归测试。全部完成后再交 Codex 复审，暂不发版。提交和推送都等你发话。

### 10.1 开工条件

你通知开工之前不改任何代码。通知之后，动手前先做这四项检查：

1. **工作区干净。** 另一位 Agent 和本方案的实施用的是同一个工作区。`git status` 里如果还有它
   未提交的改动，不要动它改过的文件，也不要动 `FORK.md` 和 `NUWAX-HARNESS.md`，否则会混进它的提交。
2. **重核基线。** HEAD 多半已不是 `8ebddd0899`。按新 HEAD 重核本文的行号和 T0.1 的落地情况，
   改动大时先更新本文再写代码。
3. **确认 §0.1 的四处。** 通知里没有另行说明，就按建议执行。
4. **编译负载。** 另一位 Agent 如果正在跑 cargo，先等它结束。图像相关测试限并行，见 `AGENTS.md`。
