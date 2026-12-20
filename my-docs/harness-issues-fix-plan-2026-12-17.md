# nuwax-harness 遗留问题修复方案（2026-12-17）

状态：**部分实施（2026-12-17 晚，第二轮）**。已落地：NW-576 工具参数截断可恢复重试（引擎）、最终失败结构化错误码 + 适配器/客户端失败态与业务文案（三仓库）、后台进程工具卡不随 turn 失败被伪造 failed（适配器）。均未提交/未发版；纯文本自动续写、原生 Responses 恢复、NW-566 仍待做。
复核基线：引擎 `test@2955b560be`（0.18.90）、适配器 `dev@c7f5e594`（1.2.77）、客户端 `origin/release/v3.4.0@cc51694c`（3.4.0-beta.19）。

原始问题清单（已按 12-17 复核更新）：
`/Users/soddy/Downloads/nuwax-harness 问题汇总（12-01~12-14）.md`

| 问题 | 12-17 状态 | 本方案定位 |
|---|---|---|
| NW-536 上下文窗口 / max_tokens | 主体已修，剩优化 | §4 收尾，不再作为阻塞项 |
| NW-566 工具调用缺「开始」状态 | 未修 | §2，沿用 12-14 详细方案 |
| NW-576 截断仍报「运行完毕」 | **大部分修复（本地代码，未发版）** | §1；工具参数恢复 + 结构化失败态/文案已落地；纯文本续写/原生 Responses 待做；见 §7 |
| NW-579 思考混入正文 | 已修（12-15） | §4 关闭；模型侧残余与文案问题单列 |
| 技能目录不固定 | **暂不做（用户决定）** | 移出本轮范围，见 §3 |

## 0. 推荐顺序

1. **P0 · NW-576 先止血**：结构化错误码 + 正确失败态 + 去英文原文，避免“失败却打绿勾”；这是状态语义错误，改动面可控。
2. **P0 · NW-576 自动恢复**：引擎内做文本截断自动续写；工具参数被输出上限截断时保留可见正文、丢弃未确认调用，并把有界的 invalid tool error 反馈给模型让它拆小重试（nuwaxcode 同模型同网关已实证；比自动放大预算更优先）。任何情况下都不执行半截工具调用。
3. **P1 · NW-566**：按已有详细方案实现工具调用早开始态；跨桥、core、app-server、适配器，改动大但方案已成形。
4. **P2 · NW-536 工具定义瘦身**：先测量当前 token 占用，再决定是否做按需加载；不要为了旧结论引入高风险工具协议改动。

**不在本轮范围：技能目录**——用户 2026-12-17 明确决定先不做；不再安排 `NW_WORKSPACE` / `NW_SKILL_DIR` 的改动与模板清理。

---

## 1. NW-576：输出截断当成成功、英文原文、无续写

### 1.0 本地实盘复现（2026-12-17 15:44:46–15:49:56，2026-12-17 15:59 补入）

证据文件（只读核对）：

- 客户端主日志：`~/.nuwax-dev/logs/main.2026-12-17.log`（会话 `01a282f5-f21f-7373-b3ce-3da508d6927c`）
- 引擎日志：`~/.nuwax-dev/logs/nuwax-harness-acp-ts/engine.2026-12-17.log`
- app-server 日志：`~/.nuwax-dev/logs/nuwax-harness-acp-ts/app-server.2026-12-17.log`
- 会话 rollout：`~/.nuwax-dev/run/projects/6/1697089/nuwax-harness/home/.nuwax-harness/sessions/2026/12/17/rollout-2026-12-17T15-44-46-01a282f5-f21f-7373-b3ce-3da508d6927c.jsonl`
- **同题 nuwaxcode 1.17.16 对照实测（2026-12-17 16:12–16:19）**：见 [`nuwaxcode-pptx-comparison-2026-12-17.md`](nuwaxcode-pptx-comparison-2026-12-17.md)。关键结果已并入下方设计：同样 `max_tokens=8096`、同模型也发生 1 次 `finish_reason=length`，但 nuwaxcode 把非法工具参数作为模型可见工具错误反馈后分块完成（48 次请求、exit 0、15 页 PPTX）。

事实：

1. 模型 `qwen4-35b-a3b`，`NUWAX_WIRE_API=chat`，`NUWAX_MODEL_CONTEXT_WINDOW=64000`，**平台下发的 `NUWAX_MAX_OUTPUT_TOKENS=8096`**（不是客户端/引擎写死的 16384）。运行期用量事件显示有效窗口 `size=60800`。
2. 本轮从 15:44:46.205 发 prompt 到 15:49:56.923 返回，共 310,718ms（5 分 10.7 秒），界面显示 5 分 14 秒、58 次工具调用基本吻合。
3. 最后一个 sampling 的用量是 input **41,341**、output **8,096**（正好等于上限）、`reasoning_output_tokens=0`，合计 49,437；距离有效窗口 60,800 还剩 11,363 tokens（按同一输入重新请求时理论输出空间约 19,459 tokens，尚未扣新增指令/续写内容）。
4. 最后一个 sampling 真正显示给用户的助手正文只有 **150 个字符**（客户端 SSE 记录 36 个 chunk，07:48:40.038–07:48:40.401Z 即本地 15:48:40，约 0.36 秒内全部到齐）：`I'll use pptxgenjs directly ... Let me create the generation script.` 之后到 15:49:56.903 报错前，**约 76 秒没有任何可见事件**。
5. 输出 8,096 token 中可见正文只占极小部分，且 reasoning 计数为 0，绝大部分（约 8k token）是**没有显示出来的流式内容**。结合“Let me create the generation script”，高度怀疑是尚未确认的 `exec_command`/脚本写入工具调用参数被桥的延迟发布缓冲；现有日志按合同不记录未确认工具调用（`CapExhausted` 时直接丢弃），所以工具名和参数无法从日志直接证实。这正是 NW-566（参数生成期间无开始态）和 NW-576 同源的现场：76 秒沉默 + 最后爆 cap。
6. 错误链路完全复现了前面的源码结论：15:49:56.916 适配器发 `session_info_update(threadStatus=systemError)` 后又发 `agent_message_chunk("Output token limit reached; increase max_tokens before retrying")`；15:49:56.923 prompt 结果为 `stopReason:"end_turn"`，SSE `sessionPromptEnd.subType=end_turn`，客户端日志 `Prompt completed`。界面因此是「运行完毕 ✓」+ 英文原文。
7. rollout 只记录到上一轮已完成的消息（15:48:39 的 `item_completed`、`function_call`）和 15:49:56 的 `token_usage_record`/`token_count`/`task_complete`（error=`other`），**没有保存最后那段 150 字符的助手正文**，也没有保存未确认调用。下一轮模型不知道用户已经看过这段半成品——这正是“自动续写/手动继续需要先把可见正文纳入历史”的直接证据。
8. 另发现一个独立的工具状态问题：更早的 `exec_command`（`chatcmpl-tool-b77afff790745ec7`，15:46:08 启动 `find ... SKILL.md`）因为超时返回 `Process running with session ID 18987`，在引擎里是后台运行的 unified_exec 进程；turn cap 失败时（15:49:56.922）适配器把它标成 `failed: Tool call failed: the turn ended before it finished`；但该进程实际在 15:52:03 完成，随后又收到 `status:"completed"`（客户端 SSE 已在 15:49:56 关闭，later update still generated）。引擎日志也出现 `dropping turn-scoped item for unknown turn id ... item_id=...b77aff...`。这说明 **turn 结束/失败 与 后台工具进程结束 被混在一起**，会导致工具卡片状态前后矛盾、完成结果无法挂回原 turn。

对本方案的直接影响：

- 这例不是“纯文本被截断”，单纯做正文 `continue` 续写解决不了；**工具参数截断的恢复要作为 P0 主路径**，不能只放第二阶段。
- 不能简单把全局 `max_tokens` 调到 20k：此刻输入已 41k，60.8k 有效窗口下 20k 输出放不下，必须先看剩余空间。需要“按剩余上下文决定重试预算/或让模型拆小工具调用”。
- 76 秒沉默正是 NW-566 的用户感知来源；即使做了 NW-576 的自动续写，也仍需 NW-566 的早开始态，否则重试期间依旧黑盒。
- 这个现场还暴露后台 `unified_exec` 工具卡状态错乱，应与 NW-576 的错误收尾一起修。

### 1.1 目标（验收口径）

- 截断最终未恢复时，界面必须是**非成功态**（错误/输出超限），不得显示「运行完毕 ✓」。
- 用户看到的文案由平台/前端按错误码做 i18n，不得直接把 `Output token limit reached; increase max_tokens before retrying` 这类 provider 英文原文当正文。
- 对“纯文本被输出上限截断”默认**自动从中断处续写**，不要求用户手动发“继续”，且不重复已生成内容。
- 对本次实盘的“**正文已显示、工具调用参数在后台生成时被截断**”：保留已显示正文；未确认工具调用绝不执行；在上下文允许时自动按更大预算重试/重发该工具调用，或在预算不允许时让模型拆成多个较小的工具调用分步完成；最终成功时一次工具卡片出现并执行一次，失败时结构化提示。
- 无论何时，**不执行参数不完整的工具调用**；自动续写也不能把截断的工具参数补成可执行调用。
- 原有已完成的工具调用结果保留在会话历史中；再次继续不会重复执行它们。
- 后台仍在运行的工具进程不因为“本轮失败/结束”被误标失败；其真实完成/取消要能正确挂回原会话（修复本次的 failed→completed 反转）。

### 1.2 分层设计

#### A. 引擎：结构化错误码

1. 保留内部 `ApiError::CapExhausted` / `CodexErrorDetails::CapExhausted`（用量记账、日志、partial 诊断都依赖它）。
2. 在协议层新增一个 fork 扩展 `CodexErrorInfo` 变体，例如 `OutputLimitExceeded`；由 `CapExhausted` 映射，不再落到 `Other`。旧客户端不认识的变体仍按现有 `Other` 兜底，保证向后兼容。
3. 该错误需带至少两个信息：`cause: text | tool_arguments`（是否截在工具参数中）与 `partial: true`（有已输出正文）；可选带上续写次数/上限。`CapPartialEvent` 继续只做诊断，不拿来当续写输入或模型指令——其文档明确它不承诺可执行内容。
4. 修改 `CodexErrorInfo` 后重新生成 app-server schema/TypeScript 类型与适配器类型，这是适配器适配的前置。

#### B. 引擎：自动续写状态机（核心在 `core`，不在桥/客户端）

推荐放 core 的 turn 循环，而不是 rig 桥或适配器：

- 桥只看单次 HTTP 流，不知道整段会话、工具安全边界和总预算；适配器/客户端重试会造成额外用户消息、重复正文、丢失工具上下文。
- core 已经掌握模型输出 item、工具调用缓冲、token 记账与 turn 生命周期，可以把多次 sampling 当成同一轮内的内部续写。

流程建议：

1. 流结束于 `FinishReason::Length` / `CapExhausted` 时，检查本轮真正流给客户端的助手输出（来自流式组装器，不是 `CapPartial` 诊断）。
2. **纯文本截断**：
   - 把已显示的助手正文作为当前轮上下文中的 assistant 片段保留下来，不丢、不回滚；
   - 追加一条**对用户不可见的内部续写指令**（大意：从上一次中断处继续，不要重复已输出内容；保持格式与代码块不重开）；
   - 再发起同一 assistant item 的续写采样，公开流继续吐文本，UI 上表现为同一段回答继续增长，**不新增用户气泡、不新增第二张回答卡片**。
   - 建议默认最多自动续写 **2 次**（即一轮最多 3 次采样），通过配置控制，默认开。可新增 `model_output_continuation_attempts`（环境变量 `NUWAX_OUTPUT_CONTINUATION_ATTEMPTS`，0 可关）；具体名字与默认值待拍板。
   - 每次续写都要重新计算可用输出上限/剩余上下文；放不下时停止并转结构化失败，不能死循环。
   - 中间成功续写不向客户端发错误通知/不产生失败态；最终成功仍是一次正常 turn completed。可以额外记录续写次数到日志或 metadata，供观测与成本核算。
3. **工具参数截断**（输出里有未确认的 function/custom tool call；本次实盘主场景）：
   - 当前合同是不发布、不执行未确认工具调用，必须保持；
   - 已显示的正文（本次 150 字符）继续保留，不撤回；未确认调用参数整体丢弃，绝不拼接执行，也不把半截工具调用写入历史。
   - **主路径 C（推荐；nuwaxcode 同模型同网关实测成功）**：把被截断的未确认工具调用当作一次**可恢复的工具输入错误**反馈给模型，而不是终止 turn。参考 `nuwaxcode`（AI SDK/OpenCode）在 16:14 请求 `024` 的处理：截断的 `write` 未执行，下一次请求把该工具调用归一成 `function.name="invalid"` 的错误记录 + 一条匹配的 `role=tool` 错误结果（说明 JSON 不完整、参数无效），模型随即回复“脚本太长，需要分块写入”，改为更小的 `write` 与多轮追加，最终成功。Harness 对应实现：`FinishReason::Length` 且有未确认工具调用时，保留原调用名/id、生成一条有界错误记录/工具错误结果（说明“因输出上限被截断，未执行；请拆成多个较小工具调用分步完成”），置 `needs_follow_up=true` 在同一 turn 继续采样；**原半截调用绝不执行、也不在用户界面显示**。错误结果不必把 23k 原始参数全量塞回（会推高上下文且增加成本），保留工具名、截断字节数/简短尾信号即可，需用同模型实测确认模型能据此稳定拆小。自动恢复尝试上限建议 2 次，超限走结构化失败。
   - **备选 A（放宽重试预算）**：如果模型多次忽略 C 的反馈，且模型/provider 声明上限与窗口剩余空间允许，可按 `min(model/provider output limit, effective_window - 新输入估算 - 安全余量)` 计算一次更大的重试上限，把“已显示正文”作为 assistant 历史 + 一条对用户不可见的继续指令，让模型只重新发出完整工具调用。即使平台 `NUWAX_MAX_OUTPUT_TOKENS=8096` 是初始预算，要产品/平台明确“自动重试是否可临时超出该值”；不允许超出就不能走这条。**由于 nuwaxcode 已在同样 8096 下靠 C 完成，A 不再是主方案。**
   - **兜底 B（严格尊重硬上限时显式拆小）**：若 C 重试后仍截断且不能放宽预算，给模型一条不可见恢复指令：上次工具参数被输出上限截断且未执行，请拆成多个每次不超过 N tokens 的较小工具调用分步完成（分块写/追加）。不允许把一个大调用拆给工具层执行半截。达到尝试上限仍截断则结构化失败。
   - 最终失败时返回 `OutputLimitExceeded(cause=tool_arguments)`，前端文案说明“工具调用参数达到输出上限，未执行，已完成的工作保留”，并允许重新发送/继续；不能显示绿勾。已完成的前置工具不受影响。
4. **截断时同时有正文和未完成工具调用**（本次实盘就是这一形态）：正文保留并展示；丢弃未确认工具调用参数；按第 3 点 C（主）/A/B（备选）自动恢复。C 的错误反馈只对模型可见，不新增面向用户的英文错误正文或第二份前言；新工具调用成功时只显示一张卡片并执行一次。若恢复失败，正文保留、结构化报错。
5. **失败后的历史**：最终仍截断时，已流出的正文也应进入会话历史（标记为不完整/partial），这样用户再发“继续”时模型知道已写内容；不能让下一轮只看到错误而不知道半成品。需要补一轮持久化/恢复测试，尤其是断开重连与重新打开会话。
6. **后台工具进程与 turn 生命周期解耦**：turn 因输出上限/取消而结束时，仍在运行的 unified_exec / `terminate=true` 之外的后台进程不能被适配器一律标 failed。适配器应只把**本轮真正未完成的参数缓冲**标为未执行/中断；已经进入后台运行的工具卡保持 `in_progress`，直到收到真实 `item/completed`/取消才转终态，并确保该终态能在原 turn 结束后被 app-server/客户端接收并持久化（本次直到 15:52:03 才完成，app-server 以 unknown turn id 丢弃 turn-scoped item）。如果产品决定 turn 失败必须杀掉后台进程，则应真正终止进程并明确标失败，不能“标记失败但进程继续跑完”。

#### C. 适配器：输出超限不再伪装成正文

当前 `CodexEventHandler` legacy 路径只对 `usageLimitExceeded`/认证错误设 `failure`，`CapExhausted` 落到 `Other` 后只渲染成 `agent_message_chunk`，最后 `stopReason:end_turn`。要改：

1. `sessionFailureKind` 识别 `OutputLimitExceeded`，归到 `kind="output_limit"`（category `limit`，severity `error`）；`actions` 可按是否仍有 partial/工具参数给 `["continue"]` 或 `["retry"]`，具体 action 词表需与客户端一起扩。
2. 对 legacy 客户端：
   - `createErrorEvent` 对 `output_limit` **不要**再发英文 `agent_message_chunk`；
   - 按现有 `_meta.codex.sessionFailure` 通道，把 `kind/category/actions/message` 挂到 prompt 结果上（当前 `legacyContextExhaustionMeta` 只放行 `context_exhausted` 和 `input_too_large`，需要扩展）。
   - 意外兜底的 provider 原始 message 只进日志/诊断，不进用户正文。
3. 对 AIR/typed 客户端：走现有 session failure update，并扩 `SessionFailureAction`/生成 TS 类型；旧版 AIR 客户端不认识新 kind 时仍退回通用错误，不崩。
4. 若引擎自动续写成功，适配器看不到中间 `CapExhausted`，无需改动；只有最终失败才收到 `OutputLimitExceeded`。
5. **不要用 `finishOutstanding` 把仍在后台运行的工具一律标失败**：本次 `b77aff...`（unified_exec 返回 `Process running`）在 15:49:56 被适配器随 turn 失败改成 `failed`，15:52:03 进程真实结束后又收到 `completed`。需要区分“本轮未确认参数缓冲（未执行，必须失败/丢弃）”与“已启动的后台进程（仍在运行，不随 turn 结束伪造失败）”；保持后者 `in_progress` 并允许其 `item/completed` 在 turn 结束后挂回/落库，或按明确取消策略真正停止进程。该修复同时影响 NW-576 的收尾与适配器/客户端的工具状态一致性。

#### D. 客户端 / 平台 / Web：失败态与前端文案

1. `acpSessionFailure.ts`：`shouldFailTurn` 把 `kind="output_limit"` 判为失败（但不要求换会话）；`requestsNewSession` 为 false。
2. `AcpEngine`：
   - `reportSessionFailureSignal` 保留 `kind` 并透传；
   - 失败时 `computer:promptEnd` 带 machine code（如 `errorCode: "output_limit"`）与非成功 reason；
   - 不要把英文 raw message 当最终用户文案；普通 `session.error` 仍可用于日志/自动化。
3. `eventForwarders` → Java `SandboxAgentClient` 的 `sessionPromptEnd` error 分支：读取 `errorCode`，映射到 `I18nUtil` 的对应文案，并使用非成功完成消息（尽量沿用 `ERROR` 状态；若产品要求独立样式，再在 Java/Web 增加 `OUTPUT_LIMIT`/partial 状态，不能复用完成态样式）。
4. Web：
   - 现有 `ERROR` 样式先作为止血，文案由 i18n 按错误码给出，例如「输出达到长度上限，回答未完整生成」；不要展示 provider 英文原文或 `increase max_tokens` 这种面向开发者的指令。
   - 若要区分「输出超限/中断」与普通错误，可在收到 errorCode 后渲染专用提示块（图标/标题/操作按钮）；至少保证不是绿勾/运行完毕。
   - 「继续生成」按钮：
     - 引擎自动续写成功后通常不出现；仅最终失败时出现。
     - 最小实现可发一条普通提示让模型继续（回答 partial 已入历史）；体验更好的方案是新增内部 continuation 请求元数据（`_meta.codex.continue` 或独立 RPC），不显示用户气泡。建议放进第二阶段，不与止血版本捆绑。
5. 平台消费端（Java）没有收到 error 时仍按原逻辑；本次只在 `sessionPromptEnd` 非成功分支加 `errorCode` 映射和 `ERROR` 收尾，避免动到正常完成路径。

### 1.3 实施步骤

- **T1 引擎协议**：新增 `OutputLimitExceeded` 错误变体与映射、schema/TS 重生成；补单测确认 `CapExhausted` → 新 code，旧 `Other` 兼容。
- **T2 引擎止血**：最终截断时错误事件带新 code；现有“不执行未确认工具”保持不变；补 `CapPartial` 与新错误并存的测试。
- **T3 适配器止血**：识别新 code；legacy 返回 `_meta.codex.sessionFailure(kind=output_limit)`、不再发 raw error chunk、`stopReason` 不表示成功；补 legacy + typed 两端测试。
- **T4 客户端/Java 止血**：`shouldFailTurn`、`errorCode` 透传、Java 映射 i18n，非成功态；补 `acpSessionFailure`/prompt failure 测试与 Java 侧分支测试（若有）。
- **T5 自动续写（两形态）**：core turn 内文本续写状态机 + **工具参数截断的可恢复错误反馈（主路径 C，按 nuwaxcode 实证）**：保留可见正文、丢弃未确认调用、向模型追加有界的 invalid tool call/工具错误结果并继续同一 turn，让模型拆小重试；A 放宽预算与 B 强制拆小保留为备选兜底。上限配置、partial 历史保存、自动压缩衔接、无重复展示；补 Chat/Anthropic/Responses 三线桥接单元测试与假模型端到端。**工具参数截断是 P0 主路径，不得只做文本续写；不要默认突破 8096。**
- **T7 后台工具状态解耦**：适配器 `finishOutstanding` 不把仍在运行的 unified_exec/后台进程当失败；app-server/rollout 接受 turn 结束后的真实完成并挂回原会话。补“后台任务跨 turn 失败后完成”的适配器与客户端日志/状态测试。
- **T6 手动继续/独立 UI（可选）**：内部 continue 请求或按钮 + 专用状态样式；产品确认后再做。

### 1.4 测试与验收

引擎单测（建议新增）：

- `FinishReason::Length` 且只有正文：自动续写 1 次成功，公开事件只有一条连续 assistant item，最终 completed；中间无 Error 通知。
- 连续截断到上限：返回 `OutputLimitExceeded(cause=text, partial=true, attempts=N)`，不无限续写。
- 截在当前工具参数中：工具不执行、不发布 completed 工具调用；先按第 3 点 C 把有界 invalid 工具错误反馈给模型并继续同一 turn，模型改发较小调用后成功；若多轮仍截断才走 A/B 兜底或返回 `cause=tool_arguments`。
- 正文 + 半截工具参数：正文完整可见，工具不执行，失败错误结构化。
- **按本次实盘构造用例**：可见正文约 150 字符 + 8,096 token 输出上限 + 大半输出在未确认工具参数中；C 路径下错误反馈不暴露原始 23k 参数/英文给用户，模型下一轮改发较小 `write` 并分块完成，原半截调用从未执行，可见前言不重复；连续多次仍截断才转 A/B 或结构化失败。参考 nuwaxcode 抓包请求 `024`/`025` 建 fixture。
- **按 nuwaxcode 实盘构造边界用例**：截断后的错误反馈把上下文推到约 55k/60.8k，自动压缩必须能触发并在下一轮用摘要继续；验证 harness core 现有压缩路径在该场景不丢未确认调用错误/不重复执行。
- **后台工具进程用例**：工具调用在前台返回 `Process running with session ID` 后进入跨 turn 后台运行；本轮因输出上限失败时该工具卡仍在 `in_progress`，进程稍后完成能更新为 `completed`（或按取消策略变 `cancelled`），不能出现 `failed` 后又被迟到的 `completed` 覆盖。
- 0 次续写配置：行为等价于止血版本。
- 三种 wire（Chat / Anthropic / Responses）各至少一条 length 用例；Chat 现有 `FinishReason::Length` 双测不能删，更新断言为最终失败语义。
- 重新加载/恢复会话时 partial 正文仍在历史，下一轮“继续”能看到。

适配器测试：

- legacy `output_limit`：无 `agent_message_chunk` 英文原文；结果带 `_meta.codex.sessionFailure.kind=output_limit`；客户端能判失败。
- typed 客户端：session failure update 正确，旧 schema 客户端不崩。
- 自动续写成功的 turn 不被适配器当成失败。

端到端（假网关/ACP）：让首轮返回 length + 半截 HTML，续写返回后半段 → 最终成功且文件/文本连续；让始终 length → UI 显示非成功输出超限 + i18n 文案，无绿勾，提供重试/继续。验收必须覆盖 Web 下方真实完成态渲染，不能只看适配器单测。

### 1.5 风险与边界

- **成本**：默认续写/重试 2 次意味着一轮最多约 3 次采样输出上限；本次实盘单次输入已 41,341 tokens，一次重试会再发约 4 万输入 token（本轮累计输入已达 2,340,028），重试成本不仅是输出。要监控用量并允许配置关闭（建议默认 2，平台不接受则改为 1 或 0）。
- **重复**：模型可能重复已输出内容；内部续写指令 + 同 item 拼接需测试；严重重复时可退化为展示分段“已续写”提示。工具参数重试要确保已显示的前言不重复。
- **工具安全**：绝不释放半截参数给工具层；工具参数截断先丢弃未确认调用，恢复重试/拆小都只能产出新的完整调用；是否可临时超过平台显式 `max_tokens` 必须由产品/平台拍板，不允许就只做拆小或结构化失败。
- **预算边界**：本次有效窗口 60,800、输入已 41,341；若全局调大 `max_tokens` 到 20k 会直接超窗。重试上限必须每轮按 `window - 新输入估算 - 余量` 重算，放不下时优先拆小/压缩/失败，不能硬发。
- **后台进程**：明确 turn 结束时后台 unified_exec 进程的语义——保留继续运行（自然选择）还是终止；两种都要状态一致，不能适配器标 failed 但进程继续跑。
- **历史一致性**：partial 入历史后，后续轮次应把它视为正常 assistant 文本，不把内部续写指令展示给用户。
- **跨协议差异**：Responses 原生 `incomplete` 与 Chat/Anthropic `length` 都归一为同一内部错误；不要只在 rig 桥修而漏原生 Responses。

---

## 2. NW-566：工具调用缺「开始」状态

**详细方案已存在：** [`tool-call-start-state-plan-2026-12-14.md`](tool-call-start-state-plan-2026-12-14.md)（v1，待评审，未开工）。该方案对当前 `test@2955b560be` 的代码仍然成立；本次复核发现桥仍未发早信号、core 的 `ToolCallInputDelta` 只喂 diff 消费者，与文档一致。

建议直接按该文档实施，不另起炉灶。摘要与需确认点：

1. **桥**（`codex-rust-rig-bridge`）：工具名一到即发一个无参数“开始信号”，不进现有“等终帧再发布”的工具参数缓冲；发出的请求字节不变，参数值仍只在流成功终帧后确认。
2. **core**：登记早开始信号，保证每个开始都有终态（完成/失败/取消）；输出两条 app-server 通知（早开始 + 原终态），临时不产出条目的工具也要中性收尾，避免悬挂卡片。
3. **适配器**：把早信号转成带 `toolCallId` 的提前 `tool_call in_progress` 卡片；终态到来后按同一 id 合并更新。早卡片只对声明 AIR 契约的客户端开放；rig 线使用桥分段 id 并由适配器做别名映射。
4. **客户端**：现有 `insertToolCallBlock` 已按 `toolCallId` 合并，预计不改 UI 代码；验收时确认工具卡片从“调用中”原地替换为完成态，不新增第二张，并确认 30 秒「仍在执行」计时符合预期（若由前端实现需补一项）。
5. **沿用旧方案的推荐决策**：只对 AIR 契约客户端提前建卡；不加环境变量开关；TUI/`codex exec` 第一版只忽略开始通知不显示；内置无卡片工具（`update_plan`/`request_user_input`）接受一闪而过的“已调用”或由适配器按白名单屏蔽（旧方案列了决策表，开工时按建议执行即可）。
6. **开工前必须确认**：平台转发层是否声明 AIR `_meta.jetbrains.air`（旧方案 §6.3）；以及旧版客户端看到新通知是否安全（未知方法应忽略）。确认后再做 T1–T5；测试清单用旧方案 §5，不在这里重复。

工作量参考：引擎+协议+适配器+测试约 3–5 个工作日（旧方案含完整拆解，按实际评审调整）。**不包含**把 `backup/legacy-subagent-wait-hold` 的 legacy 子代理等待改动合入，两件事无关。

---

## 3. 技能目录不固定（暂不做）

用户 2026-12-17 决定本轮先不处理技能目录问题。不实施 `NW_WORKSPACE` / `NW_SKILL_DIR` 注入，也不清理技能模板硬编码路径；原方案（注入 `NW_WORKSPACE`、后续再考虑 `NW_SKILLS_ROOTS`/`NW_SKILL_DIR` 与技能模板扫描）仅留作以后重启时的参考。该事项**不阻塞** NW-576 / NW-566 / 后台工具状态修复。

---

## 4. NW-536 与 NW-579 的收尾

### NW-536

- 当前引擎已无 `0.475` 推导：上限按“请求 → provider → 模型目录 `limit.output` → 窗口一半”取值，发送前按本轮输入估算剩余空间收紧（`wire_budget.rs`），下限 32；平台写入的 `NUWAX_MAX_OUTPUT_TOKENS` 键名正确。**核心 bug 可关闭**。
- 若线上仍复现 31129/首轮爆窗：先核对线上平台版本（是否还跑旧引擎/旧下发代码）以及平台模型配置的 `maxTokens` 是否显式配成了 31129；不要先改引擎默认。12-03 的空格键名 `" ":"4096"` 当前仓库找不到来源，保留为线上环境待查项。
- **工具定义瘦身**：单独优化项，默认不做。先用当前 0.18.90 实测 system+tools 的 token 占用；若仍占 1/4 输入，再评估按需加载或精简描述（涉及工具可见性与缓存键，需单独方案与回归）。不要复活已回退的 `tool_search` 补丁。
- 如线上暴露的是“显式配置 8192 但输出长 HTML 被截断”，由 NW-576 的自动续写/工具参数截断处理，不要把预算上限硬调大当根治。

### NW-579

- 12-15 已修：Chat/Anthropic 工具定义移除 `strict:false`；`NUWAX_DISABLE_THINKING` 引擎/适配器三线统一；`thinking_inline` 仅在实际带思考档位时强制拆分。测试通过（`strict_false...`、3 条 `thinking_config`、适配器 119 用例）。可从未修清单移除。
- **已修复，根因确认就是 `strict` 参数**（用户 2026-12-17 确认此前测试修改过）：Chat/Anthropic 不再向模型回填 `strict:false`，NW-579 关闭；模型偶发把规划文字直接写进 `content` 属于另一类模型侧行为，不等于本 bug 回归。
- 另开小项：原截图工具状态文案串行（「编辑了文件 编辑文件ing files」）属于 UI/i18n 文案拼接，不是思考分桶；需在 Web/适配器文案层复现排查。不阻塞 NW-576/566。

---

## 5. 待拍板

1. **NW-576 自动续写默认值与开关**：建议默认 2 次、可配置 0 关闭；平台是否接受最高约 3 倍输出 token 成本？
2. **NW-576 工具参数截断（本次实盘主路径）**：nuwaxcode 同模型同 8096 已通过“invalid tool error 反馈给模型 → 模型拆小”完成，建议 harness 第一版直接采用该主路径，**不默认突破平台 `NUWAX_MAX_OUTPUT_TOKENS=8096`**。仅当多次反馈后模型仍不拆小、且上下文有余量时，是否允许再走 A（自动提高重试预算，可能再发 ~41k 输入）？需平台/产品确认。
3. **NW-576 手动「继续生成」**：是否要求第一版就提供，还是先由自动续写覆盖、按钮列为增强？若要求，需要确认前端按钮调用方式（普通用户消息 vs 内部 continuation 请求）。
4. **NW-566**：沿用 `tool-call-start-state-plan-2026-12-14.md` 的建议决策与 AIR/别名方案，是否直接开工？需平台确认 AIR 声明。
5. **NW-536 工具定义瘦身**：是否列为后续性能项；本轮按已修关闭。
6. **后台工具进程策略**：turn 因输出上限/取消结束时，已启动的 unified_exec 后台进程是继续运行并在完成后更新卡片（推荐，符合本次实际行为），还是必须立即终止并标 cancelled？需与产品确认。

**已关闭/暂缓：** 技能目录暂不做（用户决定）；NW-579 已修（strict 参数根因确认）；NW-536 核心已修（剩工具定义瘦身为可选性能项）。

## 6. 附：本轮复核测试记录

- 引擎 `cargo nextest`（在 `codex-rs` 下）：bridge 6 条（严格 false 移除、工具事件终帧前为空、未成功终态不发布工具、paused final flush、剩余空间预算 2 条）+ core 3 条（全局输出上限填充、provider 优先级、partial 工具不可执行诊断）+ model-provider-info 3 条（thinking_inline/空 thinking_off 校验）全部通过。
- 适配器：`npx vitest run src/__tests__/thinkingConfig.test.ts src/__tests__/CodexEnvConfig.test.ts` 119/119 通过；`auth-error-events.test.ts -t 'reads the legacy error text'` 通过；临时新增的 legacy `CapExhausted` 模拟测试实测返回 `stopReason:"end_turn"` + 英文 `agent_message_chunk`，测试文件已删除，仓库未留改动。
- 工作区：上述复核阶段未改业务代码，临时适配器测试文件已删除；当晚的实施改动与测试见 §7。
- 本地实盘日志复核（2026-12-17 15:59）：客户端 `~/.nuwax-dev/logs/main.2026-12-17.log`、引擎/ `app-server.2026-12-17.log`、rollout `01a282f5-...jsonl`；关键数字与事件见 §1.0（8,096 输出上限、41,341 输入、150 字符可见正文、76 秒静默、`stopReason:end_turn`、150 字符 partial 未入 rollout、后台工具 `b77aff...` 15:49:56 failed → 15:52:03 completed）。只读分析，未改业务代码。
- nuwaxcode 同题对照（2026-12-17 16:12–16:19）：`nuwaxcode 1.17.16`，同 `qwen4-35b-a3b`、同提示词、`max_tokens=8096`、`context=64000`；通过本地抓包代理记录 1 次冒烟 + 48 次任务请求。exit 0，生成 `/tmp/opencode/output.pptx`（9,144,015 字节、15 页、zip 校验通过）；48 次请求中 1 次 `finish_reason=length`（请求 024，写 `write` 工具参数被截成 22,969 字符半截 JSON），nuwaxcode 将非法调用作为工具错误反馈给模型，模型改分块写并完成；请求 025 prompt 55,357 后自动压缩（026），027 恢复。详细证据见 `nuwaxcode-pptx-comparison-2026-12-17.md`。业务代码未改动；抓包为本轮唯一新增外部请求，测试产物在 `/tmp`。

## 7. 实施记录（2026-12-17 晚，未发版）

### 7.1 已落地：工具参数截断可恢复错误反馈（NW-576 最近路径）

改动仅在引擎仓库工作区（`test` 分支，未提交）：

- `codex-rs/protocol/src/models.rs`：新增合成工具常量 `TRUNCATED_TOOL_CALL_NAME = "invalid"` 与 `TRUNCATED_TOOL_CALL_MARKER = "_nuwax_truncated_tool_call"`。
- `codex-rs/codex-rust-rig-bridge/src/response_tools.rs`：`PendingTools` 记录被 `Length` 截断的工具名、调用 ID、已收参数字节数；新增 `has_cut_tools()` / `take_for_length_terminal()`：取出并清空本采样所有缓冲调用（半截与完整都不得执行），不保留原始参数。
- `codex-rs/codex-rust-rig-bridge/src/convert_response.rs`：`FinishReason::Length` 且存在 cut 工具时，不再抛 `CapExhausted`；先按正常路径收尾已流式文本/思考，再追加**单条**合成 `ResponseItem::FunctionCall{name:"invalid"}`（参数是合法 JSON 的 marker + 工具名列表 + 有界错误文案“参数被截断/未执行/请拆小重试”）和 `Completed{end_turn:false}`。没有 cut 工具的 Length（纯文本、或只有完整参数调用）仍走原 `CapExhausted`。
- `codex-rs/core/src/stream_events_utils.rs`：`handle_output_item_done` 在工具路由之前拦截带 marker 的合成调用，不调度工具、不产生工具卡片；记录该合成调用 + 匹配的 `FunctionCallOutput` 错误到模型历史，`needs_follow_up=true`。每次恢复计数 +1，**同 turn 最多 2 次**，再次截断返回 `CapExhausted` 终止错误。合成调用只对模型/历史可见，原始半截参数和英文 provider 错误不进用户正文。
- `codex-rs/core/src/session/turn.rs`：每 turn 持有一个 `Arc<AtomicU8>` 恢复计数器，跨 sampling/重试保留；传入 `HandleOutputCtx`。
- `FORK.md`：§7.x 新条目（2026-12-17 本地实现，未发版）记录行为与边界。

验证（全部通过，均按 `-j 1` 顺序跑避免并发测试栈/网络超时）：

- 桥 18 条 `stream_lifecycle_tests` + `response_tools_tests`（含新增 `length_terminal_with_cut_tool_becomes_recoverable_invalid_tool_error`）：cut 调用不发布为可执行工具；只发合成 invalid 调用+有界错误；`Completed{end_turn:false}`。
- core 单元 `truncated_tool_call_is_fed_back_to_model_without_dispatch_and_is_bounded`：合成调用不交给工具路由、不产生 tool_future；历史里是 `FunctionCall invalid` + 匹配 `FunctionCallOutput` 错误；第 3 次恢复调用按上限返回 `CapExhausted`。
- core 集成 `chat_capped_tool_call_recovers_with_model_visible_error`：真实 core turn 循环对 mock Chat 截断工具调用跑 2 次请求——第 1 次 Length+半截 `write` 不执行；第 2 次请求体带 `name:"invalid"` 与有界错误，模型正常返回后 turn 成功（posts=2，exec_begun=0，completed_tool_items 空）。
- 回归：`chat_output_cap_error_is_terminal_without_core_resampling`（现为纯文本/无 cut 场景）、`chat_cap_does_not_execute_a_tool_with_valid_json_arguments`、`anthropic_output_cap_error_is_terminal_without_core_resampling`、`responses_cap_with_half_streamed_tool_arguments_never_executes`、`cap_partial_emits_persists_and_the_rollout_resumes`(default/legacy) 均通过。
- `cargo check -p codex-core -p codex-rust-rig-bridge` 通过；改动文件已 rustfmt。
- 注：全量 `cargo nextest` 在默认高并发下曾出现大量 60s 超时（网络/栈资源，非断言失败），因此采用上述定向顺序验证；未宣称全量绿。顺序跑完整 `suite::rig_output_cap` 时 26/34 执行：25 通过，1 个已知负载敏感的既有用例 `chat_stalled_stream_after_length_chunk_costs_the_idle_budget` 在 25s 墙钟 deadline 超时失败（`my-docs/rig-production-completion-2026-10-10/results-followup-2026-10-11.md` 已记录同类 wall-clock 敏感性，与本改动路径无关），其余 8 个被 nextest fail-fast 跳过；上述与本改动直接相关的 8 条单元/集成用例均单独通过。

### 7.2 第二轮（2026-12-17 18:00–18:30）：结构化失败态、文案、后台工具卡

**引擎**（`fork-nuwax-codex` 工作区）：

- `protocol/src/protocol.rs` `CodexErrorInfo` 新增 fork 变体 `OutputLimitExceeded`；`protocol/src/error.rs` 把 `CapExhausted` 映射到它（原来是 `Other`）；`protocol/src/codex_error_info.rs` 线格式 `output_limit_exceeded`；`app-server-protocol/src/protocol/v2/shared.rs` V2 `CodexErrorInfo::OutputLimitExceeded`（camelCase `outputLimitExceeded`）。
- `ext/guardian-reviewer/src/retry.rs`：该错误不重试（恢复已耗尽，同样输入再采样只会再撞上限）。
- 重新生成 `app-server-protocol/schema/`（json/typescript/precomputed stable+experimental）与 `sdk/python` 生成物，diff 只含该枚举项。
- 测试：新增 `protocol cap_exhausted_reports_structured_output_limit_error`；`app-server-protocol core_error_info_converts_to_camel_case` 加断言；`codex-protocol` + `codex-app-server-protocol` + `codex-guardian-reviewer` 全套 769/769 通过（1 skipped）；core 6 条定向 cap/恢复用例通过。

**适配器**（`fork-codex-acp-ts` 工作区，`dev`）：

- `src/app-server/v2/CodexErrorInfo.ts` 加 `"outputLimitExceeded"`（已验证与引擎重生成的导出逐字节一致）。
- `src/CodexEventHandler.ts`：失败种类 `output_limit`（category `limit`、actions `["retry"]`、severity `error`）；legacy 客户端**不再收到英文 provider 原文的 agent_message_chunk**，只在 `_meta.codex.sessionFailure` 带 `{kind, category, actions}`；typed 客户端走现有 session failure update，title 用固定英文业务句（客户端按 kind 出本地化文案）。
- 后台工具卡（§1.2 B.6）：`src/CodexSessionToolCalls.ts` 新增 `isBackground` / `finishOutstandingExceptBackground` / `clearExceptBackground`；`turn/completed` 为 **`failed`** 时只对**前台**调用伪造 failed，带终端的后台 unified_exec 保持 `in_progress` 并继续被跟踪，直到引擎报告真实 `item/completed`；`interrupted`/`completed` 保持旧行为（全部关闭/清空——中断时客户端在拆掉这一轮，正常结束的 turn 不该被后续进程重启补判）；引擎进程退出时仍用 `finishOutstanding` 全部失败。
- 诊断结论：引擎侧 `thread_state.rs` 在 turn 终止后 `reset()` 内存历史，晚到的 `ExecCommandEnd` 只被内存变更集丢弃并记 WARN，但 rollout 照常持久化、实时 `item/completed` 照常发出——所以可见的 failed→completed 反转完全由适配器造成，引擎无需改。
- 测试：新增 `src/__tests__/CodexSessionToolCalls.test.ts`（2 条）；`auth-error-events.test.ts` 新增 legacy/typed 两条 output-limit 用例（断言 updates 为空、不含英文原文、meta 结构正确）；`tsc --noEmit` 通过；相关 4 个测试文件 88/88 通过。

**客户端**（`nuwax-client` 工作区，`release/v3.4.0`）：

- `acpSessionFailure.ts`：`shouldFailTurn` 把 `output_limit` 判为失败轮（不要求换会话）；新增 `outputLimitFailureMessage(lang)` 中文/英文业务文案。
- `acpEngine.ts`：`reportSessionFailureSignal` 透传 `kind`；失败抛错时 `output_limit` 用本地化文案，不再透出英文原文；`session_context_exhausted` 事件附带 `kind`。
- 测试：`acpSessionFailure.test.ts` 加 output_limit 断言（4/4）；`typecheck:main` 通过。

**未做（Java 侧）**：平台 `SandboxAgentClient` 对 `sessionPromptEnd` error 的 i18n 映射（§1.2 D.3）未改——客户端已在抛错前本地化文案，Java 收到的是中文 message，可直接沿用现有错误通道显示；是否需要独立 `OUTPUT_LIMIT` 状态/样式仍待产品确认。

### 7.3 第三轮（2026-12-17 18:40–19:40）：纯文本截断自动续写（`features.output_continuation`，默认关）

- 引擎：桥在 `Length` 且有已流式正文、无缓冲工具时发合成 developer 标记项（`_nuwax_output_continuation` + JSON `OutputContinuationPayload{response_id, reported_usage}`），**标记先于正文 Done**，再 `Completed{end_turn:false}`。core 拦截标记：不记录、不显示；开启特性且预算未耗尽时置 `continuation_pending`，下一次 `run_sampling_request` 把 `OUTPUT_CONTINUATION_INSTRUCTION` 作为临时 developer 项追加到该次请求（不进历史）；关闭/预算耗尽时在标记处返回带 response_id/usage 的 `CapExhausted`，并通过新增 `Session::account_cap_exhausted_sampling` 做与流错误相同的用量记账与 CapPartial 诊断。恢复计数统一为 `OutputRecovery`（工具截断 + 文本续写共享每 turn 2 次）。
- 新增 feature `output_continuation`（`features/src/lib.rs`、`feature_configs.rs`、`config/src/schema.rs`），**默认关**：每次续写是一次付费采样，默认值仍待 §5 第 1 条拍板。
- 文档：NUWAX-HARNESS.md §4 新增“输出被上限截断时的行为”；FORK.md §7.x 新增两节。
- 测试：桥新增 `length_terminal_with_text_only_finalizes_text_and_signals_continuation`（19/19）；core 单元新增 `text_continuation_marker_is_hidden_transient_and_bounded_when_enabled` / `..._fails_as_output_limit_when_disabled`；core 集成新增 `chat_capped_text_continues_in_the_same_turn_when_enabled`（2 次请求、两段正文按序可见、第二次请求含续写指令与截断正文、第一次请求不含指令）；`suite::rig_output_cap` 27 条顺序全通过（含之前失败的 `chat_output_cap_error_is_terminal_without_core_resampling` 的 response_id/用量记账断言）；`codex-features` + `codex-config` 487/487。
- 已知限制：续写文本是新的一段助手消息卡片（不新增用户气泡），不是同一卡片继续增长；需要客户端合并连续助手消息才可做到“同一段继续增长”。

### 7.3b 实网验证（2026-12-18，小米 MiMo mimo-v2.6-flash）

详见 FORK.md §7.x"2026-12-17 批次的实网验证"：三线冒烟通过；工具参数截断在同一 turn 内自动恢复并成功；
纯文本续写开启时按预算续写、耗尽后结构化结束；ACP 适配器在 Chat/Anthropic 两线均出现早建卡并正确并入同卡；
输出超限经适配器为 `_meta.codex.sessionFailure.kind=output_limit`，无英文正文。

### 7.4 尚未做（按方案继续）

1. ~~纯文本续写默认值~~ **已拍板（2026-12-18）：保持默认关**，新增 `NUWAX_OUTPUT_CONTINUATION=true|false` 供平台按需开启；与 nuwaxcode 对齐（其正文截断直接结束步骤，不续写；它少撞上限是因为默认 32k 而非 8096）。`max_tokens=8096` 未改。
2. ~~原生 Responses~~ **已做（第三轮）**：`codex-api/src/sse/responses.rs` 新增 `recover_max_output_tokens` / `process_responses_event_all`，`response.incomplete(max_output_tokens)` 的 `output` 最后一项为 cut 工具调用→合成 invalid 调用；为带正文 message→续写标记+正文 Done；其余仍 `CapExhausted`。SSE 与 WS 两个泵改用多事件版本。测试：`codex-api` 新增 3 条（含不可恢复形状仍报错）；core 集成 `responses_cut_tool_call_recovers_with_model_visible_error`（2 次请求、不执行、第二次含有界错误且不含半截参数）通过；既有 `responses_cap_with_half_streamed_tool_arguments_never_executes`（`output` 为空）仍终止。顺带更新 `api_bridge_tests` 中陈旧的 `CapExhausted→Other` 断言为 `OutputLimitExceeded`。
3. **NW-566** 工具早开始态：仍按 12-14 方案推进，未开工。
4. **Java 平台侧独立 OUTPUT_LIMIT 状态**（可选）：见 §7.2 末段。
5. **真实 qwen4 实网验证**：本次只跑了 mock 集成/单元；要把新引擎+适配器+客户端一起构建并用同一提示词再跑真机验证（建议先单独构建临时二进制，不动当前发布的 0.18.90 / 1.2.77 / beta.19）。技能目录按用户决定不做。

### 7.5 2026-12-18 Codex 复核修正

> §7.1–§7.4 中关于"合成 developer 标记 / marker 拦截"的记录是历史实现；最终实现见下，
> 以代码与 FORK.md §7.x 为准。

Codex 复核发现并已修：
1. **压缩会消费截断摘要**：`drain_to_completed`（主压缩和迁移压缩）与
   `compact_remote_v2::collect_compaction_output` 对 typed recovery 返回 `CapExhausted`
   并记账，不写半截 checkpoint；新增 `compaction_output_cap_does_not_replace_history`。
2. **未完成 `output_item.done` 提前进工具层**：decoder 对 `status:"incomplete"` 发
   `ResponseEvent::OutputItemIncomplete`，core 不把它当 Done（不 record、不 dispatch）；
   新增 core 集成 `responses_incomplete_item_done_never_executes_before_terminal`
   断言零执行、零半截调用入历史、早卡 `Unconfirmed`。
3. **恢复标记可伪造**：移除基于 marker 文本的识别，改为内部类型化
   `ResponseEvent::OutputCapRecovery(OutputCapRecovery::{TruncatedToolCalls,TextContinuation})`；
   synthetic `invalid` 调用只由 core 从可信事件构造，普通模型/工具输出无法触发恢复。
4. **工具恢复预算耗尽漏记 usage**：typed 事件携带 `response_id/reported_usage`，预算耗尽
   返回的 `CapExhausted` 保留它们；unit test 断言。
5. **纯文本续写指令在传输重试中丢失**：`run_sampling_request` 在本地标志中记住本次逻辑
   采样已消费 `continuation_pending`，重试重建 prompt 时继续携带指令；新增集成
   `continuation_instruction_survives_a_transport_retry`（3 次请求：截断 → 可重试失败 →
   成功续写）。
6. **适配器失败轮丢弃后台早卡别名**：`ToolCallStarts.release(sessionId, keepCallIds)` 保留
   存活后台调用的别名，`item/completed` 发完更新后 `releaseCall` 清理；session dispose 清理；
   新增 `tool-call-starts.test.ts` 用真实 `AcpClientDelivery` 包装回归。
7. **客户端 release/v3.5.0 回退**：`de6a903d` 覆盖 `a73b48d6` 的 `output_limit` 判失败与
   文案；已在基于 `origin/release/v3.5.0` 的最终树补回（`9dece29e`）。

## 8. 当前发布/分支状态（2026-12-18 复核后）

- 引擎主修复曾发 `0.18.92`；上述 1–5 项为本次复核后新提交，尚未发新版本。
- 适配器 `dev` 含后台别名修复，尚未发新版本。
- 客户端 `release/v3.5.0` 本地已 fast-forward/rebase 到 origin 并含依赖升级 + 失败判定修复；
  未推远端/未发 beta。

### 7.6 第二次 Codex 复核修正（2026-12-18 晚）

- 适配器后台别名不随 prompt dispose 清空：`CodexEventHandler.dispose` 移除全局 `clear`，
  `AcpClientDelivery.closeSession(sessionId)` 用 `releaseSession` 按会话强制释放；
  `turn/completed` 把存活后台项标 `longLived`（`ToolCallStarts.markBackground`），后续
  completed turn 也不会清其别名；`openToolCalls` 维持原 failed/其他清理语义（避免
  provider-restart 误判旧 turn 项）；真实 item/completed 或 failed 收尾时 `releaseCall`。
  新增 prompt 退出、下一轮成功结束、跨会话隔离三组回归。
- Responses 解码器把 `function_call/custom_tool_call/local_shell_call` 的 `in_progress`
  Done（以及所有 `incomplete`）转为 `OutputItemIncomplete`；缺省/`completed` 兼容不变。
- typed cap recovery 失败分支把 `account_cap_exhausted_sampling` 返回的 `TokenUsage` 写入
  `request_token_usage`，PostModelRequest 钩子拿到用量；在 Anthropic cap 钩子测试断言
  input=4/output=64。
- 停流测试 provider 重试数与只接受一次连接的 raw gateway 对齐（stream/request retries=0）；
  单跑 10.8s 通过，整组 39 条顺序执行 39/39 通过；-j4 高负载下 timing 用例仍可能触及 25s
  墙钟上限。

### 7.7 发布 `v0.18.93` / 适配器 `1.2.79`（2026-12-19）

- 引擎 `v0.18.93`（`dad5765540`，Gitea run 454）已发布到 npm `latest`，隔离安装
  `nuwax-harness --version` 返回 `0.18.93`，`gitHead=dad5765540`；run 454 六平台 +
  `verify artifacts` + `publish npm` 全部成功。
- Windows runner 已迁到 `192.168.31.54`（`windows-31-54`）。踩坑与修复：旧
  `C:\ci\run-runner-fixed.cmd` 是 LF 行尾，PATH 设置未生效，Git Bash 没覆盖 WindowsApps
  的 WSL bash 桩；改为 CRLF/明确 Git Bash PATH 后正常；另外新机需全局安装
  `nuwax-ossutil`（此前自定义 prefix 安装出的 `.cmd` 无执行位，workflow 的 `[ -x ]`
  检测失败）。
- 适配器 `dev@3ea833ee`（tag `v1.2.79`，GitHub Release 已创建，Actions run
  `50359187089` 三 job 全绿）已发布 npm `latest`；依赖锁定引擎 `0.18.93`，隔离安装
  同时拿到 `1.2.79` + `0.18.93`；完整 unit 2779/2779、`tsc --noEmit` 通过。
- 发布前全仓 `cargo check --workspace --tests` 通过；适配器依赖更新后全套单测通过。
  客户端仓库本轮未动（不在此 npm 发布范围）。

### 7.8 第三次 Codex 复核修正（2026-12-20，未发版）

- Responses WebSocket 截断恢复：`LastResponse` 增加 `continuation_allowed`，映射流遇到
  `OutputCapRecovery` / `OutputItemIncomplete` 即标 false；`prepare_websocket_request`
  返回 `NonIncrementalReason::UnconfirmedOutput`，恢复后的首个请求走完整历史、不带
  `previous_response_id`。新增 WS 回归用真实 `response.incomplete(max_output_tokens)`，
  复现旧问题（请求带 `previous_response_id=resp_ws_cut`、仅发合成 pair），修复后断言完整
  输入、无旧响应引用。
- 适配器 provider restart：`finishOutstandingToolCalls` 改为无条件收尾（失败轮已结束、
  无前台 turn 时也失败遗留后台 `openToolCalls`），每条终态发完 `releaseCall`；新增 ACP v1
  AIR 失败轮后台早卡回归（`providers/set`）断言按 `seg-bg` 发 `failed`、不泄漏 `call-bg`、
  别名已释放。适配器单测 2780/2780，`tsc` 通过。
- Done in_progress 过滤器加入 `tool_search_call`（客户端可调度的工具搜索），兼容测试扩展为
  4 类工具；codex-api 定向 4/4 通过。
- 引擎单测/编译：`websocket_continuation_reports_unavailable_response_state`、WS 恢复回归、
  原有正常增量 WS 用例单跑通过；全仓 `cargo check --workspace --tests` 通过。

### 7.9 第四次 Codex 复核修正（2026-12-20 下午，未发版）

- ACP 后台调用生命周期补齐：completed 轮结束不再 `clear()` 丢后台条目，与 failed 一样用
  `clearExceptBackground` 保留 `openToolCalls` 和早卡别名到真实完成/引擎退出/会话关闭；
  interrupted 语义保持全清。provider restart 仍对无前台会话清全部留存后台，但有前台
  turn 时只失败当前 turnId 的项，旧 D2「成功轮项不误伤」仍 16/16 通过。新增两个顺序回归：
  后台所在成功轮后直接重启、失败轮后另一轮成功结束再重启，均断言按原 `seg-bg` 收到
  `failed` 且 `call-bg` 别名释放；另加 v2 无早卡 completed-turn 后台项重启回归。
- ACP 参数生成期早卡：`ToolCallStarts.finishOutstanding(sessionId, message,
  hasTrackedItem)` 在 open 清理前遍历会话早卡，无对应 open 条目的未终态卡（含只发
  `turn/toolCall/started`、或 sent linked 尚无 `item/started`）直接按 `startId` 发
  `failed` 并清理 `byStart/startByCallId`；已接管的卡跳过以避免重复，由 item 清理通过
  别名发一次并 `releaseCall`。回归同时构造 orphan、linked-no-item、linked-with-item
  三张卡，重启后收到恰好 `seg-orphan/seg-linked/seg-taken` 三条 failed。
- WebSocket 预热夹具：`core/tests/common/responses.rs` 新增
  `start_websocket_server_with_prewarm`，服务器按请求 `generate:false` 路由到预热脚本且
 不消耗实际 `requests`；既有 `with_headers` 用空预热脚本保持原行为。新恢复用例改用该
  函数，按 `generate != false` 筛出实际截断/恢复请求，不再把预热包当首请求。验证：
  默认特性恢复回归 1/1、正常增量 1/1；`--features rust-rig` 重新编译恢复回归 1/1
  （Server request log 显示实际仅两请求）；`cargo check --workspace --tests` 通过；
  适配器全量 unit 2784/2784、`tsc --noEmit` 通过。当前 npm 仍为 0.18.93 / 1.2.79。

### 7.10 第五次 Codex 复核修正（2026-12-20 晚，未发版）

- `CodexSessionToolCalls` 把背景判定拆成独立 `background`（仅
  `commandExecution.processId` 为非空字符串；缺失/空/`null` 都按前台），不再用
  `hasTerminal` 代替。终端字段 `hasTerminal` 仍决定 `terminal_exit`。
  completed/failed 轮的 `clearExceptBackground` 保留真实后台；`processId:null` 的旧轮
  前台命令在轮结束清理，旧 D2 不误报测试仍通过。`finishOutstandingExceptBackground`
  对带终端前台项补 `_meta.terminal_exit`，新增单测覆盖。
- provider restart：`finishOutstandingToolCalls` 不再接收当前 `turnId`，直接
  `openToolCalls.finishOutstanding(message)` 失败所有仍留存项（旧轮带 processId 后台 +
  当前前台），并通过早卡别名和 `releaseCall` 收尾；已完成项已由 `item/completed` 删除。
  新增 v1 AIR 回归：旧轮 `seg-old` 后台 + 新轮 `work-new` 前台同时运行后 `providers/set`，
  断言两者都出现 `failed`，`seg-old` 使用原早卡 id，无 `call-old` 泄漏且别名清除。
- 失败轮拆分：新增 `finishFailedTurnToolCalls`（`finishOutstandingExceptBackground` +
  未接管早卡清理，文案 “the turn ended before it finished.”），替换
  `trackCodexTurnCompletion` 非 prompt 分支和 `sendIdle` prompt 分支的引擎退出清理。
  新增 v2 unowned 与 v2 prompt-owned 两条 `outputLimitExceeded` 回归，均让后台
  `bg-old`（processId 42）跨成功轮存活、下一轮失败时 `fg-fail` 变 failed，而 `bg-old`
  从未 failed、无 process-exited 文案，后续真实 `item/completed` 正常变为 completed。
- 最终验证：适配器完整 unit 2789/2789、`tsc --noEmit` 0；定向早期/失败/重启/compaction
  110/110（包含 subagent 与 collab 路由）。引擎、客户端本轮未动；npm 仍 `0.18.93` /
  `1.2.79`。

### 7.11 第六次 Codex 复核修正（2026-12-20 深夜，未发版）

- 后台判定去静态 processId：`commandProcessId` 只提取候选 PID；`CodexSessionToolCalls`
  通过 `applyConfirmedLiveProcesses(liveMap)` 以 `thread/backgroundTerminals/list` 的
  `itemId -> processId` 双匹配决定是否跨轮保留。`CodexBackgroundTerminalTasks` 新增
  `liveTerminals` 缓存，`handleNotification(turn/completed)` 对 AIR 会话 await 现有
  `reconcile`（复用一次列表查询，不增加异步任务调用数），非 AIR 会话用 raw
  `queryLiveTerminals` 抓取；真实 appServer 尚无缓存时返回空确认集，只有无
  `backgroundTerminalPages` 的纯单测 mock 才回退候选 processId。appServer 替换清缓存，
  列表失败置空确认集。`CodexEventHandler` 在 turn/completed 清理前应用确认结果。
- 自动 crashed 回调在 `activePrompts` 不含会话时调用 `finishOutstandingToolCalls`；
  活动 prompt 仍走 `finishPromptAfterAppServerLoss` 及其既有取消顺序。新增 idle v1 AIR
  自动崩溃测试（`recovery.test.ts`）。
- 更新/新增测试：所有真实后台保留回归显式 mock 背景终端列表；新增失败轮 `echo-fg`、
  完成轮 `echo-old`+重启、无 PID 匹配/空列表/回退单测、idle crash AIR 回归。适配器全量
  unit 2793/2793、`tsc --noEmit` 通过；引擎/客户端未动，npm 仍 `0.18.93` / `1.2.79`。

### 7.12 第七次 Codex 复核修正（2026-12-20 深夜，未发版）

- P1：`CodexSessionToolCalls.needsLiveConfirmation()`（仅未确认候选命令）；EventHandler
  在 `turn/completed` 把该值传给 `asyncTasks.handleNotification`。无候选且无 AIR
  tracked task 时不发 `thread/backgroundTerminals/list`，纯文本 v1/v2 轮次立即结束。
  有候选时 `queryLiveTerminals` 用 `withTimeout` 对整次分页读取限 1s；超时记日志、按
  未确认候选/已确认旧状态继续收尾（`background-terminal-liveness.test.ts` 验证）。
- P2#1：`applyConfirmedLiveProcesses` 改为单调晋升，确认后的 `background=true` 不会因
  RPC 失败/空列表被清除；`reconcile`/`captureLiveTerminals` 错误分支不再清空
  `liveTerminals`。迟到 `item/completed` 继续走早卡别名 `seg-review` 完成一次并释放
  别名；新增 error 与 empty 两种列表返回的重复终态回归。
- P2#2：`queryLiveTerminals` 捕获发起时的 `appServer`+generation，并将整段分页读取
  封装成受 timeout 约束的 promise；每页、成功出参、异常 catch 均走
  `isCurrentQuery`，旧代次的成功或失败都返回 `null` 且不写缓存。新增旧列表延迟
  reject、替换后新引擎 `command-new` 快照仍有效的 async-tasks 单测；另增无候选不查询
  （enabled true/false）与查询失败保留快照单测。
- 验证：适配器完整 unit 2802/2802、`tsc --noEmit` 通过；新文件 5/5、async-tasks 33/33、
  `CodexSessionToolCalls` 5/5 通过。引擎/客户端未动；npm 仍 `0.18.93` / `1.2.79`。
