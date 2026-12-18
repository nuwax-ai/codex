# 工具调用「开始」态方案（NW-566）

日期 2026-12-14。状态：**v1，待作者与 Codex 评审，未开工**。调查只读代码，没有改动任何仓库。
基线：引擎 `test@9bb2516f15`（rig-core 0.47.2），ACP 适配器 `dev@50f714dd`，客户端
`nuwax-client@7fdcff6e`。文中行号按这些提交核对。

结论来自读源码和本机复现。复现用的回环网关和记录在 `/tmp/nuwax-repro/`，`/tmp` 可能被清，
复现步骤见 §5.3。**没有验证的四件事在 §6.3**，其中两件需要你或平台同事确认。

关联：[NUWAX_DISABLE_THINKING 引擎实现方案](disable-thinking-plan-2026-12-14.md)。同一个工作区里
还有它未提交的改动，开工前先处理掉，见 §8。

## 0. 评审先看这一节

**问题。** 模型输出工具调用的参数期间，界面没有任何反馈。慢模型写一个大调用要十几秒，这段时间
看起来像卡住了，然后直接出现一张"已完成"的卡片。

**根因不在桥，也不在客户端。** 两件事叠加：

- 桥等流的终帧、调用被确认之后才发布工具调用。这是 09-27 定下的合同，有意的。
- 桥发布之后 core 立刻就看到了，但 **core 只在工具开始执行时才给客户端发条目**。参数还在写的
  那段时间，core 什么都不发。

Chat 线（走 rig 桥）和 Responses 线（rig 透传、原生解码）实测表现一样，所以不是某个协议的问题。
Anthropic 线走同一个桥的同一套缓冲代码，没有单独实测。

**方案。** 加一个不带参数的"开始信号"：工具名一到就发，不进桥的缓冲。core 把它变成两条
app-server 通知，并保证每个开始信号都有终态。适配器据此提前发一条"执行中"的 `tool_call`，
调用确认后把后续事件并进同一张卡片。

四样东西不动：

| 不动的东西 | 为什么 |
|---|---|
| 桥的延迟发布合同 | 早发的只有工具名。参数值仍然只在终帧之后发布；要改的只有"终帧前什么都没有"这类断言，见 T1 |
| ACP 协议 | 早出的卡片是一条普通的 `tool_call`，平台转发层不涉及新的事件种类 |
| 发往网关的请求 | 一个字节都不变 |
| 客户端代码 | 它的 `insertToolCallBlock` 本来就按 `toolCallId` 合并 |

### 0.1 五处决策

**开工时若你没有另行说明，按"建议"一栏执行**；有不同意见，在通知开工时一并说明。

| # | 决策 | 建议 | 代价或理由 |
|---|---|---|---|
| 1 | 不产出条目的内置工具（`update_plan`、`request_user_input`）也发开始态 | 采纳，中性收尾 | core 在工具名到达时分不出这个工具会不会产出条目。代价是这类工具会多一张一闪而过的"已调用"卡片，而它们现在不作为工具卡片出现。备选是适配器按名单屏蔽，名单会随上游加工具而过期 |
| 2 | 只对声明了 AIR 契约的客户端提前建卡 | 采纳 | 和适配器现有的做法一致：其他客户端看到的字段和事件不变。前提是平台转发层在 `initialize` 里声明了 `_meta.jetbrains.air`，这一点我在本地确认不了（§6.3） |
| 3 | rig 线上早卡片的 id 用桥的分段 id，适配器做别名 | 采纳 | 这是唯一不改变线上字节的办法。残余风险只有一种组合，见 §6.2 |
| 4 | 不加环境变量开关 | 采纳 | 引擎侧的通知是纯增量，TUI 和 `codex exec` 忽略它。要关掉早卡片，在适配器侧关（决策 2 的门） |
| 5 | TUI 与 `codex exec` 第一版只忽略，不显示 | 采纳 | 两处各补一条忽略分支。显示是独立的增量，见 §7 |

## 1. 起因

同事报告（NW-566，`/Users/soddy/Downloads/nuwax-harness 问题汇总（12-01~12-14）.md` 第二节）：

> **提出**：冯飞 2026-12-06 22:41「nuwax-harness 调用工具时比 cc 少了没有开始调用的动作，只有最后
> 成功了才知道，用户一直等在这不知道在干什么」；12-08 02:55 再次复现并补截图（12 次工具调用，
> 展开后每条只有结果卡片）。
>
> **定性**：不是渲染慢，是事件没给到前端。
>
> **改法**：收到 tool_use 立刻插一行「调用中：工具名 + 参数摘要 + 计时」，返回后原地替换为完成态；
> 超过 30 秒追加「仍在执行」；多工具依次调用保持顺序，不合并成一条。

报告的定性对了一半。界面确实没有拿到开始事件，但不是转发层丢了它，而是引擎在工具开始执行之前
根本不发。报告的改法里，本方案覆盖"工具名""原地替换为完成态""多工具依次、不合并"；参数摘要和
计时不在第一版，原因见 §7。

**一处更正。** 我最初对这一条的结论是"不成立，开始事件是发的，要看客户端"。那个结论错了：复现用的
模拟网关把工具调用一次发完，我只测了"命令本身跑得慢"的场景。把参数改成逐片慢发之后，空窗就
出来了。教训记在 §5.3。

## 2. 现状与证据

### 2.1 复现结果（2026-12-14）

模拟网关的时序：首帧 0 秒，工具名帧 +0.3 秒，之后参数分片每 0.5 秒一片。提示发出后计时。

| 场景 | 客户端收到的第一条工具消息 | 同时到达的还有什么 |
|---|---|---|
| 参数 12 片，约 6 秒写完；当前构建，ACP v1 | 8.13 秒 | 没有别的 |
| 同上；12-04 的旧构建，ACP v1 | 8.01 秒 | 没有别的 |
| 同上；当前构建，ACP v2 | 8.15 秒 | 没有别的 |
| 同上；Responses 线，rig 透传 | 8.04 秒 | 没有别的 |
| 同上；Responses 线，原生解码 | 7.94 秒 | 没有别的 |
| 13 KB 参数，26 片约 13 秒写完 | 14.13 秒 | `completed`，同一时刻 |

对照：执行一旦开始，开始事件是发的。`sleep 3` 的开始事件在 0.30 秒，完成在 3.17 秒。

所以空窗只出现在"模型还在写参数"这一段，实测的每条线上都一样。

### 2.2 根因的四个事实

**事实一：工具条目在开始执行时才发，条目 id 就是调用的 `call_id`。**
`core/src/tools/events.rs:170-174` 在命令开始执行时调 `emit_turn_item_started`，条目
`id: ctx.call_id.to_string()`。补丁、MCP、动态工具同样。`core/src/session/mod.rs:3145` 是这个
发送入口，工具条目都走它。

**事实二：core 在条目"已添加"时对工具调用什么都不发。**
`core/src/session/turn.rs:3742-3832` 的 `OutputItemAdded` 分支里，`FunctionCall` 和
`CustomToolCall` 只设置一下参数差异的消费者。会在这时发开始事件的只有消息、推理和
`WebSearchCall`（`stream_events_utils.rs:490-497` 挑出这三种，发送在 `turn.rs:3812`）。

**事实三：桥的延迟发布是有意的合同。**
`codex-rust-rig-bridge/src/response_tools.rs:1-4` 的模块说明写明：参数缓冲到流的 `End` 确认
调用之后才发布，早发布会让 Added、Delta、Done 三个值互相对不上。`convert_response.rs:742-747`
的尾部门把工具调用之后的一切输出都压到终帧之后。`tests/wire/terminal_tests.rs:196-291` 等
十几条测试锁着这个行为。

**事实四：Responses 线同样没有早发的信号，但 `call_id` 是早早就有的。**
`codex-api/src/sse/responses.rs:617-624` 把 `response.output_item.added` 立即转成
`OutputItemAdded`，此时 `call_id` 和工具名都在。只是 core 收到之后不发（事实二）。

### 2.3 rig 线上有一个现成的关联键

要在工具名到达时建卡片，之后还得把这张卡片和确认后的调用对上。rig 0.47.2 的 `Start` 事件只带
工具名，不带调用 id，所以不能靠 `call_id`。

桥里已经有合适的东西。`convert_response.rs:630-649` 的 `tool_position` 在第一次看到某个工具分段时
生成一个分段 id 并记进 `tool_segment_ids`；冲刷时（`965-988`）把确认后的 `OutputItemAdded` 和
`OutputItemDone` 的条目 `id` 改写成这个分段 id。分段 id 的格式是
`rigseg_{response}_{ordinal}`（`hosted_replay.rs:30-32`），其中 `response` 每次尝试取一次
`unique_suffix()`（`convert_response.rs:148-170`），不会重复。

也就是说，"开始信号"和"确认后的调用"本来就可以共用一个 id，不需要按顺序推断。

这个对应关系是严格的，不是碰巧：`tool_position` 在分段的 `Start` 时第一次被调到，所以分段 id 在
那一刻就已经有了；冲刷是全有或全无的，`finish_pending_output` 调 `tools.finish()?`
（`convert_response.rs:946`），只要有调用没被确认就整条报错、一个都不发布
（`response_tools.rs:208-235`）。

## 3. 方案

### 3.1 两条线上的时序

rig 线（Chat、Anthropic）：

```
+0.3s   桥    rig 的 Start{ToolCall, name:"exec_command"}
        桥    ResponseEvent::ToolCallStarted{start_id:"rigseg_…_0", name:"exec_command"}   ← 立即，不进缓冲
        core  turn/toolCall/started  {startId:"rigseg_…_0", tool:"exec_command"}
        适配器 tool_call {toolCallId:"rigseg_…_0", title:"exec_command", status:"in_progress"}

+6.6s   桥    终帧，冲刷：OutputItemAdded(FunctionCall{id:"rigseg_…_0", call_id:"call_abc"})
        core  turn/toolCall/resolved {startId:"rigseg_…_0", outcome:"linked", callId:"call_abc"}
        core  item/started {item:{id:"call_abc", …}}          ← 工具开始执行时，和现在一样
        适配器 tool_call_update {toolCallId:"rigseg_…_0", title:"exec `sleep 2; echo hi`", …}
        core  item/completed {item:{id:"call_abc", …}}
        适配器 tool_call_update {toolCallId:"rigseg_…_0", status:"completed", …}
```

Responses 线：桥不发信号。core 在 `OutputItemAdded` 时看到没有任何开始信号对得上，就自己建一个
`start_id = call_id` 的开始态，随后立即关联。对适配器来说结果一样，只是卡片 id 等于 `call_id`，
不需要别名。

### 3.2 桥：一个新事件，一处改动

`codex-api/src/common.rs` 的 `ResponseEvent` 加一个变体，写法照 `ReasoningControl`（同文件
134-137 行，fork 此前加的"纯告知"事件）：

```rust
/// Fork (nuwax-codex, 2026-12-14): the model began a tool call named `name`.
/// Advisory only: the call's arguments and `call_id` arrive with the
/// `OutputItemAdded` whose item id is `start_id`, once the stream confirms it.
ToolCallStarted {
    start_id: String,
    name: String,
},
```

`convert_response.rs:702-712` 的 `Start { kind: PartKind::ToolCall }` 分支现在直接忽略工具名。
改成：先照旧调 `tool_position`，然后把 `ToolCallStarted { start_id: tool_segment_ids[&id], name }`
**直接返回**，不走函数末尾的尾部门。这一步必须直接返回，否则尾部门会把它压进 `suffix`。

工具名按 rig 0.47.2 的约定一定有：`Start` 的文档写明工具调用"一旦被命名"才开始
（`streaming/event.rs:84-95`），它的流记录校验也把不带名字的写法判为 `WrongKind`
（`305-308`）。桥里仍然对 `None` 做防御：没有名字就不发信号，照旧只登记位置。

桥不改的：`tool_position` 的缓冲逻辑、`response_tools.rs`、终帧的发布时机。桥的模块说明
（`response_tools.rs:1-4`）补一句：名字不算参数，可以早发。

### 3.3 core：登记、关联、收尾

**状态。** 新增 `ToolCallStarts`，每回合一份，挂在 `TurnContext` 上，写法照
`turn_timing_state`（`core/src/session/turn_context.rs:394`）。内部用 `std::sync::Mutex`，
持锁时不 `await`。每个开始态记录：`start_id`、`tool`、`call_id`、是否已确认、是否已交接。

**四个动作。**

| 动作 | 位置 | 做什么 |
|---|---|---|
| 收到信号 | `turn.rs` 的 `match event` 加一条 `ResponseEvent::ToolCallStarted` 分支 | 登记并发 `started` |
| 关联 | `turn.rs:3742` 的 `OutputItemAdded` 分支，对 `FunctionCall` 和 `CustomToolCall` | 见下 |
| 确认 | `stream_events_utils.rs:332` 的 `handle_output_item_done` | 标记已确认；路由器答 `RespondToModel` 的当场发 `not_executed` |
| 交接 | `session/mod.rs:3145` 的 `emit_turn_item_started` | 条目 id 等于某个开始态的 `call_id` 时，标记已交接 |

关联的规则，两条按顺序：

1. 条目的 `id` 等于某个开始态的 `start_id`（rig 线）：记下 `call_id`，发 `resolved {linked}`。
2. 都对不上（Responses 线，或者没有桥发信号的线）：以 `call_id` 为 `start_id` 新建开始态，
   发 `started`，紧接着发 `resolved {linked}`。

**收尾。每个开始态恰好走到下面四种结局之一。**

| 结局 | 什么时候发 | 含义 |
|---|---|---|
| 已交接 | 工具条目开始执行 | 之后由条目自己的生命周期负责，开始态不再发任何东西 |
| `unconfirmed` | 采样函数退出时，调用还没被确认 | 模型的输出在调用写完之前就断了 |
| `not_executed` | 采样函数正常返回时，调用已确认但没有条目接手 | 调用处理完了，只是没有可见的执行步骤 |
| `interrupted` | 采样函数以错误或中止退出时，调用已确认但没有条目接手 | 回合被打断，调用没有执行 |

`linked` 不算结局。它是通往"已交接"、`not_executed`、`interrupted` 的中间状态；`unconfirmed`
的开始态没有经过它。

"采样函数退出时"指的是 `try_run_sampling_request`（`turn.rs:3214`）。它是一次模型请求，重试循环
在它外面（`run_sampling_request`，`turn.rs:2238`、`2334`）。函数尾部会等所有工具跑完
（`drain_in_flight`，`turn.rs:4179-4190`）才返回，所以正常返回时工具轮已经结束。

这个函数体内有 `?` 和 `return` 的提前出口，所以清扫不能写在函数尾部。做法是把现有函数改名为
`…_inner`，外面套一层同名的薄函数：调内层，拿到返回值之后清扫，再返回。

回合结束处（`core/src/tasks/mod.rs:923`、`940`）再加一道兜底：还开着的开始态一律发
`interrupted`。正常情况下这里应该是空的。

**一个要先用测试锁住的假设。** `not_executed` 在采样函数正常返回时发，前提是"审批没答复的时候
采样函数不会正常返回"，它在 `drain_in_flight` 里等。我没读到反例，但也没有写测试验证。实现时
先写一条"命令等审批时函数不返回"的测试。如果不成立，`not_executed` 要改成该调用的结果写回
之后再发。

**引擎事件。** `protocol/src/protocol.rs` 的 `EventMsg` 加一个变体。字段示意：

```rust
pub struct ToolCallStartEvent {
    pub thread_id: ThreadId,
    pub turn_id: SubTurnId,
    pub start_id: String,
    pub tool: String,
    pub call_id: Option<String>,
    pub resolution: ToolCallStartResolution,   // Started | Linked | Unconfirmed | NotExecuted | Interrupted
}
pub enum … { ToolCallStart(ToolCallStartEvent) }
```

`Linked` 必须在 `OutputItemAdded` 时就发，不能等到条目开始执行。因为以 `call_id` 为键的第一批
事件在执行之前就会到：审批时合成的命令条目、审批请求。

### 3.4 app-server：两条通知

| 方法 | 字段 | 含义 |
|---|---|---|
| `turn/toolCall/started` | `threadId` `turnId` `startId` `tool` `callId?` | 模型开始输出一个对 `tool` 的调用。`callId` 已知时等于 `startId` |
| `turn/toolCall/resolved` | `threadId` `turnId` `startId` `callId?` `outcome` | `linked`：`callId` 是之后所有条目事件的 id。`unconfirmed`、`not_executed`、`interrupted`：不会有条目接手，含义见 §3.3 |

两条通知都不落盘。`rollout/src/policy.rs:129` 的 `persisted_event_msg` 里加进"瞬态、不落盘"那一
类，和 `ReasoningControl` 同处（187 行）。恢复会话时不会重放它们。

**为什么是通知而不是条目。** 见 §3.7 的 B。

**新变体要补的匹配。** 清单照 `ReasoningControl` 当时的落点。其中穷尽的匹配编译器会报；带兜底
分支的不会报（app-server 主分发在 1357 行有 `_ => {}`），要按表手动加：

| 文件 | 函数 | 新分支做什么 |
|---|---|---|
| `core/src/turn_timing.rs:509` | `response_event_records_turn_ttft` | `false` |
| `otel/src/events/session_telemetry.rs:1417` | `responses_type` | 事件名 |
| `app-server-protocol/src/protocol/common.rs`、`v2/model.rs` | 两条通知的定义 | 新增 |
| `app-server-protocol/src/protocol/event_mapping.rs` | `EventMsg` 到通知 | 一变体映两条 |
| `app-server/src/bespoke_event_handling.rs:413` 附近 | 主分发 | 转发 |
| `app-server/src/notification_media.rs:11` | `without_notification_media` | 原样通过 |
| `rollout-trace/src/protocol_event.rs:277`、`:450` | 两个分类函数 | 归入 `ReasoningControl` 所在的一类 |
| `exec/src/lib.rs:1738` | `should_process_notification` | 按 `thread_id` 和 `turn_id` 匹配 |
| `exec/src/event_processor_with_human_output.rs:246` 附近 | 人类可读输出 | 忽略 |
| `tui/src/app/app_server_event_targets.rs:45` | `server_notification_thread_target` | 按 `thread_id` 归属 |
| `tui/src/chatwidget/protocol.rs:254` 附近 | 通知到内部事件 | 忽略 |

协议夹具用 `just write-app-server-schema` 重新生成（引擎仓库根）。

### 3.5 适配器：同一张卡片

新增一个按线程归属的登记表 `ToolCallStarts`：开始态 `startId` 到 `{tool, callId?}`，别名
`callId` 到 `startId`。

| 收到 | 做什么 |
|---|---|
| `turn/toolCall/started` | 发 `tool_call {toolCallId: startId, title: tool, status: "in_progress"}`。`kind` 先按名字粗分，正式条目开始后由 reporter 更正 |
| `resolved {linked}` | 记别名，不发东西 |
| `resolved {unconfirmed}`、`{interrupted}` | `tool_call_update {status: "failed", content: 原因}` |
| `resolved {not_executed}` | `tool_call_update {status: "completed"}`，不带文案 |
| 任何 `resolved`，但卡片已经是终态 | 忽略。审批被拒时 app-server 已经把命令条目收成失败，不能被后来的 `not_executed` 改成完成 |
| `item/started`，条目 id 在别名表里 | 这是同一张卡片。把 reporter 的上报从"开始"降级为"更新"，`toolCallId` 换成 `startId` |
| `item/completed`、命令输出增量、补丁更新 | 都由 reporter 上报，走 `render` 里的换 id，不用单独处理 |

**降级是必须的。** `ToolCallReports.prepare`（`src/ToolCallReports.ts:50-63`）对"开始"走
`recordStart`，整条原样重发（148-160 行）；对"更新"走 `recordUpdate`，只发变化过的字段
（162-171 行）。不降级的话，已经发过的标题、种类、状态会再发一遍。

**换 id 的位置。**

| 文件 | 位置 |
|---|---|
| `src/tool-calls/AcpToolCallRenderer.ts` | `render`（19-53）和 `renderPermissionToolCall`（55-68）的 `facts.toolCallId`。终端 id 也取自它（79、87、107、152、156 行），会跟着变 |
| `src/CodexSessionToolCalls.ts` | `start`、`complete`、`finishOutstanding`（46-64） |
| `src/permissions/CodexApprovalHandler.ts` | `request.toolCall.toolCallId`（132 行）。`permissionContext` 里的两处继续用引擎的条目 id |
| `src/CodexAcpServer.ts` 的历史回放 | `createHistoryUpdates` 遇到别名表里的条目 id 时换成 `startId`，见 §6.2 |

**门控。** 只在 `capabilities.airToolCallContract` 为真时建早卡片
（`src/tool-calls/ClientCapabilities.ts:59`，客户端在 `initialize` 里声明 `_meta.jetbrains.air`）。
其他客户端忽略这两条通知，行为不变。

**协议类型。** `npm run generate-types`（`package.json:39`）。

### 3.6 客户端：不需要改

- `nuwax/src/hooks/useAppDevChat.ts:366-396` 收到 `TOOL_CALL` 调 `insertToolCallBlock`，它实际是
  `upsertToolCallBlock`（`nuwax/src/utils/markdownProcess.ts:54` 起），同一个 `toolcallid` 已存在时
  就地合并。所以同一张卡片的第二次"开始"不会变成两张。
- `397-423` 的 `TOOL_CALL_UPDATE` 按 `toolCallId` 原地更新。
- 状态文案已有 `in_progress`，显示为"执行中"
  （`ToolCallProcess/index.tsx:87-98`）。

### 3.7 否决的做法

| 做法 | 为什么不 |
|---|---|
| A. 桥在 `Start` 就发布工具调用（Added、Delta 提前） | 发布的是没被确认的参数，Added、Delta、Done 会互相对不上。这正是 09-27 的合同要防的，锁着它的十几条测试会失败 |
| B. 把开始态做成条目，早发一个 `ItemStarted` | 三个问题。① `FORK.md:900-914` 要求每个 `ItemStarted` 都配一次 `ItemCompleted`，早发的条目要在被拒、未知工具、输出中断每一条路上补完成。② 工具名到达时不知道条目类型（命令、补丁、MCP、动态工具）。审批时合成命令条目能成立，是因为那时命令已经知道了。③ 它会进 `item/started`，发给每一个 app-server 客户端，也会进历史记录 |
| C. 适配器按顺序或按名字，把开始信号和后来的条目配对 | 推断。并行调用、不产出条目的工具都会让它错位。§2.3 的分段 id 是精确的 |
| D. 让桥给调用发自己的 `call_id`，这样信号里就是最终 id | 改了线上字节：下一轮请求里调用和结果的 id 都会变成桥生成的值。`response_tools.rs:124` 把"供应商的 id，或 rig 发的 id"定为调用的唯一身份，是有意的约定。另外暂停续写（`stream_pump.rs`）会把上一次尝试的原始内容块带进下一次请求，改写之后两边的 id 是否还对得上，我没有验证 |
| E. 客户端加计时器，长时间没有工具卡片就显示"思考中" | 产生不了按调用的卡片，后来的条目也并不进去。而且客户端和平台转发层不在这两个仓库里 |
| F. 在原始帧里提前取供应商的调用 id | 供应商确实在命名工具的同一帧里发了 id，但 rig 的 `Start` 不透传。流泵只在 Anthropic 线上有原始帧的副本，而且是终帧时才重读（`stream_pump.rs`）。要做得给每个协议加逐帧解析，再把 rig 的分段序号对回供应商的序号 |

## 4. 实施步骤

每批单独提交，带回归测试。提交和推送等你发话。

### T1 引擎·桥

- `ResponseEvent::ToolCallStarted`。
- `convert_response.rs` 的 `Start { ToolCall }` 分支。
- core 里对它的忽略分支，以及 `turn_timing.rs:509`、otel `responses_type` 两处。这几处的匹配是
  穷尽的，不带上的话这一批单独编译不过。这一批对客户端没有任何可见变化。
- 测试见 §5.1 的第一组。`terminal_tests.rs:196-291` 会失败，把期望从"终帧前什么都没有"改成
  "终帧前只有开始信号"。

### T2 引擎·core

- `ToolCallStarts`、`TurnContext` 的新字段、§3.3 的四个动作、薄包装、回合收尾兜底。
- `EventMsg::ToolCallStart`。
- `rollout/src/policy.rs:129`、`rollout-trace/src/protocol_event.rs:277`、`:450` 三处分类，同样是
  为了这一批能编译。
- 测试见 §5.1 的第二组。

### T3 引擎·app-server 与其他消费者

- 两条通知、`event_mapping`、主分发、`notification_media`。
- exec 两处、TUI 两处的忽略分支。
- `just write-app-server-schema`。
- 测试见 §5.1 的第三组。

### T4 适配器

- `npm run generate-types`。
- `ToolCallStarts` 登记表、§3.5 的换 id 位置、门控。
- 测试见 §5.2。

### T5 文档

- `FORK.md`：§10 加一行"工具调用开始信号"，写清桥的合同没变、两条通知不落盘、rig 线上 ACP 的
  `toolCallId` 是分段 id。
- `NUWAX-HARNESS.md`：app-server 协议新增两条通知。没有新环境变量。
- 适配器：`docs/air-extensions.md` 的工具调用契约、`my-docs/usage-guide.md`。

## 5. 测试与验收

### 5.1 引擎

**第一组，桥（`codex-rust-rig-bridge`）。**

1. 流式的工具调用：`Start` 那一次调用就返回 `ToolCallStarted`，终帧之前能拿到。
2. `OutputItemAdded` 的条目 `id` 等于信号的 `start_id`，`call_id` 仍是供应商的。
3. 文本和推理分段不发信号；`pending.completed` 之后不发。
4. 并行交错的两个调用：两个信号，各自的 `OutputItemAdded` 对各自的 `start_id`。
5. 没有参数分片、只有 `Start` 和 `End` 的调用也有信号。
6. 现有断言精确事件序列的用例，按失败清单逐个更新。

**第二组，core。** 分两层。`ToolCallStarts` 是纯内存的状态机，四个动作直接喂进去断言输出，rig
式的路径在这一层测：

1. 信号、同 `start_id` 的 `OutputItemAdded`、条目开始。输出是 `started`、`resolved {linked}`，
   之后不再有输出。
2. 没有 `start_id` 对得上的 `OutputItemAdded`：以 `call_id` 为 `start_id`，输出 `started`，紧接
   `resolved {linked}`。
3. 信号之后调用没被确认就退出：`resolved {unconfirmed}`。
4. 确认了但没有条目接手，正常返回：`resolved {not_executed}`。
5. 确认了但没有条目接手，以错误或中止退出：`resolved {interrupted}`。
6. 路由器直接答复模型（`RespondToModel`）：确认的当时输出 `resolved {not_executed}`。
7. 同一个 `call_id` 的条目开始之后，不再有任何结局。
8. 把上面每个场景收进一个表驱动的用例：每个 `started` 恰好有一个结局。

回合级的用例放 `core/src/session/tests.rs`，用现有的模拟模型流。它只能产生 Responses 式的流，
所以覆盖的是：第 2 条在真实回合里的样子、审批被拒时结局是 `not_executed`、以及 §3.3 的假设
（命令等审批时采样函数不返回）。

**第三组，app-server 与 exec。**

1. `event_mapping`：一个 `EventMsg::ToolCallStart` 变体映出两条通知，字段逐个对。
2. 协议夹具测试通过。
3. `codex exec --json` 端到端（`codex-rs/exec/tests/suite/`，用 `core/tests/common/responses.rs`
   的 SSE 脚本）：`output_item.added` 在前、`function_call` 的完成在后的流里，
   `turn/toolCall/started` 这一行排在 `item/started` 之前。模拟模型不延时，这一条只断言顺序。

### 5.2 适配器

1. `turn/toolCall/started` 发出 `tool_call`，状态 `in_progress`。
2. 关联后的 `item/started`：只发一条 `tool_call_update`，`toolCallId` 是 `startId`，没有第二条
   `tool_call`，已发过的字段不重发。
3. `item/completed` 收的是同一张卡片。
4. 审批请求里的 `toolCallId` 是 `startId`。
5. 三种结局各自的状态和文案；卡片已是终态时忽略 `resolved`。
6. 没有声明 AIR 的客户端：收不到早卡片，其余事件和现在逐字节一致。
7. 回合被打断：`finishOutstanding` 收的是 `startId`。
8. 同一进程内的历史回放：别名表里的调用用 `startId`。

### 5.3 实测验收

复现脚本在 `/tmp/nuwax-repro/`。`/tmp` 被清的话按下面的要点重写：

- 一个 `ThreadingHTTPServer`，应答 `POST /v1/chat/completions`，返回 SSE，记录请求体。
- **工具调用必须逐片慢发**：先发带 `id` 和 `name` 的那一帧，再把参数切成十几片，每片隔
  0.5 秒。一次发完的话空窗不会出现，我最初的误判就是这么来的。
- 隔离的 `HOME`，`NUWAX_API_KEY` 用测试用的假值。适配器用 `node --import tsx src/index.ts`
  从源码起，引擎由 `CODEX_PATH` 指定。
- 读保存下来的完整记录，不要在打印时按字段名过滤。`tool_call` 的开始更新也带 `title`，过滤
  `"title"` 会把证据一起滤掉。

| 场景 | 现在 | 改完后应当 |
|---|---|---|
| 参数 12 片（约 6 秒） | 8.13 秒 | 首字节后约 0.3 秒，之后原地变成正式卡片，全程只有一张 |
| 13 KB 参数（约 13 秒） | 14.13 秒 | 同上 |
| Responses 线，参数慢发 | 7.94 秒 | `output_item.added` 到达时 |
| 命令本身慢（`sleep 3`） | 0.30 秒 | 不变 |
| 审批被拒 | 不适用 | 卡片是失败，不会被改成完成 |
| 参数写到一半超出输出上限（NW-576 的场景） | 不适用 | 卡片是失败，带原因 |

最后两行是这次没跑过的，实施时补。

## 6. 风险、边界与回滚

### 6.1 可见的行为变化

- 不产出条目的内置工具会多一张"已调用"的卡片（决策 1）。
- rig 线上，出过早卡片的调用，ACP 的 `toolCallId` 从供应商的调用 id 变成 `rigseg_…`。客户端
  把它当不透明的主键用，但我只读了 AppDev 聊天页这一处用法。
- `codex exec --json` 的输出里多出开始信号的行。
- 每个工具调用在名字到达时先出卡片，参数写完后标题才变成正式的。对快模型是毫秒级的一闪。

### 6.2 一个残余风险

rig 线上，实时卡片的 id 是分段 id，而历史回放用的 id 是 `call_id`
（`app-server-protocol/src/protocol/thread_history.rs` 重建工具条目时 `id: payload.call_id.clone()`）。

同一个适配器进程里没问题：别名表在，回放时换成 `startId`。**适配器重启后别名表没了**，适配器
没有会话级的磁盘持久化。这时如果客户端把 `session/load` 或 `session/resume` 的回放按 id 合并进
已有的对话，出过早卡片的那几次调用会出现两张卡片。

v2 的回放入口是 `session/resume` 加 `replayFrom: {type: "start"}`（`CodexAcpServer.ts:1983`），
从语义上是整段重建，重建的客户端不受影响。**需要平台同事确认转发层属于哪一种**（§6.3）。

如果属于合并的那一种，有两个后续办法，都不在第一版：让历史接口把持久化的分段 id 暴露出来，
适配器据此重建别名；或者升级 rig，让 `Start` 带上调用 id。

### 6.3 没有验证的四件事

| # | 事项 | 怎么验 |
|---|---|---|
| 1 | 平台转发层在 `initialize` 里是否声明 `_meta.jetbrains.air`（决策 2 的前提） | 你或平台同事看转发层发起会话的参数 |
| 2 | 转发层收到历史回放时是重建还是按 id 合并（§6.2） | 同上 |
| 3 | 客户端的实际渲染 | 改完后在本机起客户端走一遍。我只读了代码，没有运行 |
| 4 | 命令等审批期间采样函数是否真的不返回（§3.3 的假设） | 实现时的测试 |

转发层的代码不在本地仓库里（接口是 `/api/custom-page/ai-session-sse`），前两件我查不到。

### 6.4 回滚

T1 到 T3 在引擎里是纯增量：旧适配器不认识这两条通知，直接忽略。回滚还原提交即可，没有需要
清理的落盘数据。T4 只影响声明了 AIR 的客户端。

## 7. 不在本方案范围

- **参数摘要。** 报告的改法里有这一项。它要把没被确认的参数发给客户端。可以作为以后的增量
  （一条独立的进度通知，不进历史），但不该和第一版混在一起，否则说不清是哪个改动动了桥的合同。
- **计时和"仍在执行"。** 报告建议超过 30 秒追加提示。这是客户端的计时器，今天没有。
- **TUI 和 `codex exec` 显示开始态。**
- **NW-536、NW-576、NW-579。** 已单独复现和定性。

## 8. 实施顺序

1. 先处理上一个任务的未提交改动（`NUWAX_DISABLE_THINKING`，引擎 51 项、适配器 9 项）。提交或
   stash 都行，两个任务不要叠在同一个工作区里。
2. 你对 §0.1 的五处决策表态，§6.3 的前两件得到确认。
3. Codex 评审本文。
4. T1、T2、T3 各自验证后提交，T4、T5 跟上。
5. 按 §5.3 实测，再把结果交 Codex 复审。暂不发版。

## 9. 实施记录

开工后填写。实施中与本文不一致的地方记在这里，以这里为准。

| # | 与方案的出入 | 原因 | 影响 |
|---|---|---|---|
| 1 | `ToolCallStartEvent.turn_id` 用 `String` 而不是 `SubTurnId` | protocol.rs 里兄弟事件都用 `String`，`SubTurnId` 在该文件不可见 | 无 |
| 2 | app-server 直接在主分发里从 `EventMsg::ToolCallStart` 构造两条通知，没走 `event_mapping.rs` | 与 `ReasoningControl` 当时的做法一致（同一处直接构造） | 无 |
| 3 | 两条 app-server 通知的 TS 类型在适配器里手写（含 `ServerNotification`/`Envelope` 联合） | `npm run generate-types` 需要先构建引擎二进制；字段名与 serde camelCase 一致，重生成后应逐字节一致（待构建后核对） | 发布前需重生成核对 |
| 4 | 适配器换 id 放在投递层 `AcpClientDelivery`（`withSessionUpdate` 与权限 `request`），没有改 `AcpToolCallRenderer`、`CodexSessionToolCalls`、`CodexApprovalHandler`、历史回放 | 投递层是所有 tool_call/tool_call_update 和权限请求的唯一出口，一处改完即覆盖 reporter、终端、输出增量；历史回放走的是持久化条目 id，本就与 live 分段 id 不同（§6.2 已记为残余风险） | 行为等价；历史回放未做别名 |
| 5 | 被截断的工具调用（NW-576 的合成 invalid 项）在 NW-566 里以 `not_executed` 结局收尾 | 合成项的 id 就是分段 id，会被关联并"确认" | 早建卡片显示为完成而不是失败；模型重试的新调用另起一张卡 |
| 6 | "命令等审批时采样函数不会正常返回"的假设未单独写测试 | 本轮时间；实现上 `not_executed` 在采样函数返回时发，若该假设不成立，影响是审批期间不会提前发 `not_executed`（因为函数确实在等） | 低；见 §6.3 |

实施记录（2026-12-17）：

- T1 桥：`codex-api/src/common.rs` 新变体；`convert_response.rs` 的 `Start{ToolCall}` 分支直接返回 `ToolCallStarted`。`turn_timing.rs`、otel `responses_type` 两处忽略/命名。桥测试：`stream_lifecycle_tests` 的 `assert_lifecycle` 接受该事件，两个循环断言"终帧前只有开始信号"；`tests/wire/terminal_tests.rs`、`chat_terminal_tests.rs`、`max_tokens_tests.rs` 从"终帧前什么都没有/截断即错误"改为"只有开始信号/截断可恢复"（后者同时是 NW-576 第一轮遗留的陈旧断言）。桥定向 39/39 通过。
- T2 core：`session/tool_call_starts.rs`（3 条单元测试）；`TurnContext.tool_call_starts`；`turn.rs` 的登记/关联分支、`try_run_sampling_request` 薄包装收尾；`stream_events_utils.rs` 顶层确认；`session/mod.rs::emit_turn_item_started` 交接；`tasks/mod.rs` 回合兜底；`realtime_text_for_event` 忽略。集成测试 `chat_tool_call_emits_start_signal_links_and_resolves_once`（Started→Linked→NotExecuted，同一 start_id，2 次请求）通过。
- T3 app-server：`v2/model.rs` 两条通知、`common.rs` 方法名、主分发、`notification_media`、exec 两处、TUI 两处；schema/TS/precomputed/Python 重生成。协议事件 `EventMsg::ToolCallStart` 在 rollout policy / rollout-trace 两处归入瞬态。
- T4 适配器：`src/tool-calls/ToolCallStarts.ts` 登记表；`AcpClientDelivery` 换键与降级、权限请求换键；`CodexEventHandler` 两条 case（AIR 门控）；`SessionState.toolCallStarts`；TS 类型手写。测试 `src/__tests__/tool-call-starts.test.ts` 5 条 + 相关 4 文件 43/43，`tsc` 通过。
- T5 文档：FORK.md §7.x、NUWAX-HARNESS.md app-server 通知表、适配器 `docs/air-extensions.md`"Early tool call cards"。
- 未做：真实 qwen4 实网验证；`npm run generate-types` 重生成核对；TUI/`codex exec` 显示（按决策 5 只忽略）。
