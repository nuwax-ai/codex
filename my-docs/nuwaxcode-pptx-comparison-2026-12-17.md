# nuwaxcode 同题对照实测：qwen4-35b-a3b + PPT 重设计（2026-12-17）

目的：回答「harness 的失败是不是请求参数导致；nuwaxcode 用相同提示词和模型能否完成任务」。

## 1. 测试条件

- 运行器：客户端随包 `nuwaxcode 1.17.16`：
  `/Volumes/zhitai/git_workspace/nuwax-client/nuwa-electron-shell/crates/agent-electron-client/resources/nuwaxcode/darwin-arm64/bin/nuwaxcode`
- 隔离环境：独立临时 `HOME` / XDG 目录 / workspace（`/tmp/nuwaxcode-pptx-test-20261217/`），不碰用户的客户端配置与会话数据库。
- 提示词（与 harness 实盘会话最终的可见用户提示词一致，直接从 rollout 提取，114 字符）：
  ```
  https://agent.nuwax.com/static/file-preview.html?sk=1aac1cebeff243778e26532000c6337f&dl=1
  重新设计PPT，线条少、留白、高级感，去除AI味
  ```
- 模型：`qwen4-35b-a3b`；`OPENCODE_MODEL=openai-compatible/qwen4-35b-a3b`
- 限制：**`OPENCODE_MAX_CONTEXT_TOKENS=64000`、`OPENCODE_MAX_OUTPUT_TOKENS=8096`**（与 harness 实盘同值）
- 网关：同一 `https://test-llm-proxy.nuwax.com/api/proxy/model`；为了抓包，将 `OPENCODE_OPENAI_API_BASE` 指向本地反向代理 `http://127.0.0.1:18444/api/proxy/model`，代理把请求原样流式转发到上述测试网关，并保存请求体/响应体；Authorization 头只转发、不落盘。测试结束代理已停止。
- 非交互模式加了 `--dangerously-skip-permissions`；环境里 `OPENCODE_CONFIG_CONTENT={"permission":{"*":"allow"}}`，避免审批等待。系统提示/工具集与 harness 不同（nuwaxcode 为 10 个工具：`bash/edit/glob/grep/read/skill/task/todowrite/webfetch/write`），这是对照实验的已知差异，不是同一 harness 工具集。
- 原始抓包（临时版，49 个 HTTP 尝试：1 次冒烟 + 48 次完整任务）：`/tmp/nuwaxcode-wire-20261217/requests/NNN_request.json` / `NNN_response.bin` / `NNN_request_meta.json`；运行事件 `/tmp/nuwaxcode-pptx-test-20261217/run.jsonl`。
- 说明：**本次实测只抓到了 nuwaxcode 的线上请求体；harness 15:44 那次失败运行没有开启 wire capture，因而没有保留 harness 的完整请求体**。harness 侧的 `max_tokens=8096`、Chat 协议、输出用量 8,096 来自其环境变量、日志和 token usage，源码对照见下方；不能声称逐字段对比过 harness 的完整 HTTP body。

### 1.1 冒烟请求

`001`：短提示「只回复 OK 两个字母，不要调用任何工具」。成功返回 `stop`，输出 2 tokens，`finish_reason=stop`；确认模型路由、抓包代理和 `max_tokens=8096` 生效。该请求不计入下面完整任务统计。

## 2. 完整任务结果：成功

- `nuwaxcode run` 退出码 **0**，stderr 为空。
- 任务实际输出：`/tmp/opencode/output.pptx`，**9,144,015 字节（约 8.7 MiB）**，`unzip -t` 全通过，共 **15 张幻灯片**（`ppt/slides/slide1..15.xml`）。模型报告 13.333×7.5in；QuickLook 可正常生成封面缩略图。
- 模型同时留下 `/tmp/opencode/gen_pptx.py`（23,440 字节）、原始下载 `/tmp/opencode/source.pptx`（29 MiB）等测试产物。**产物落在 `/tmp/opencode`，不在我们传入的隔离 `workspace` 目录**；这是模型自己选择的写入路径（运行请求的系统提示明确给出 Working directory 是隔离 workspace），不是 CLI 丢失文件。若产品要求产物必须落在会话工作区，还需要校验收尾/提示模型输出到 workspace。
- 从首个任务请求到最后一个响应：16:12:50 → 16:18:45（本地），wire 请求耗时合计约 349.3 秒；`run.jsonl` 的第一步到最后一步约 358.8 秒（含本地工具与编排）。
- 完整任务 wire 统计（请求 002–049，**48 次 HTTP 请求**，全部 HTTP 200，无代理错误/重试）：
  - `finish_reason`：`tool_calls` 45、`length` 1、`stop` 2（其中一次 stop 是自动压缩摘要请求）。
  - token 累计：prompt **976,854**、completion **26,696**，合计 **1,003,550**。
  - 单次最大 prompt **55,357**（发生截断后的下一次请求）；单次最大 completion **8,096**（即截断那次）。
  - 模型实际调用过的工具：`bash` 32 次、`todowrite` 6 次、`write` 3 次（含截断的那一次）、`read` 2 次、`webfetch` 2 次、`edit` 1 次（按响应中出现的工具名统计）。
- 最终输出摘要（模型）：下载/解析原 15 页 PPT（文字、图片、表格、图表等），重新用暖白底、近黑字、金色细线/大量留白重排，输出 15 页新 PPTX，结构校验通过；环境无 LibreOffice 所以未生成渲染截图。

## 3. 请求参数抓包结论

所有 48 次任务请求的公共参数（`002` 完整任务首个请求）：JSON keys
`max_tokens, messages, model, stream, stream_options, tool_choice, tools, top_p`。

| 字段 | nuwaxcode 抓包值 | 说明 |
|---|---|---|
| `model` | `qwen4-35b-a3b` | 与 harness 同模型 |
| `max_tokens` | **8096** | 48/48 次都是 8096，来自 `OPENCODE_MAX_OUTPUT_TOKENS`；与 harness 本次环境 `NUWAX_MAX_OUTPUT_TOKENS=8096` 相同 |
| `stream` | `true` | SSE 流式 |
| `stream_options` | `{"include_usage":true}` | 让终帧带 usage |
| `tool_choice` | `auto` | 工具自动选择 |
| `top_p` | `1` | harness rig 桥没有显式设置 top_p；这个差异不是造成截断差异的决定因素——两者都截断了 |
| `tools` | 10 个：`bash/edit/glob/grep/read/skill/task/todowrite/webfetch/write` | 无 `strict:false`（nuwaxcode/AI SDK 不会发该字段）；与 harness 工具集不同 |
| `messages` | system 9,591 字符 + 用户 114 字符（首轮） | 系统提示与工具定义和 harness 不同 |
| 温度等其它采样 | 未出现 `temperature`、`max_completion_tokens`、`reasoning_effort` 等字段 | 请求体实际键即上表列表 |

**所以请求参数与截断的关系是：** `max_tokens=8096` 是共同且直接相关的上限，nuwaxcode 同样撞上了这个上限并出现 `finish_reason=length`；并不是 harness 某个独有参数把模型“逼坏”。但 **nuwaxcode 没有因此失败**，差别在于后续处理，而不是它避开了截断。harness 完整请求体未留存，不能排除其它次要字段/工具定义对模型单次输出长度的影响（实际上工具集和系统提示明显不同），但现有证据已经足够说明：单靠调整 `max_tokens` 或复制 nuwaxcode 的 `top_p=1` 不会消除问题，必须学 nuwaxcode 的截断恢复/反馈链路。

## 4. 决定性事件：nuwaxcode 也截断了一次，然后自愈

定位到唯一一次 `finish_reason=length`，请求 `024`：

- 时间 16:14:06 +0800；messages 46，tools 10，`max_tokens=8096`。
- 响应耗时 **106,763 ms**；`prompt_tokens=38,441`，`completion_tokens=8,096`（正好到上限），`finish_reason=length`。
- 可见 content 为 0 字符；流式返回了一个 `write` 工具调用，原始 arguments 共 **22,969 字符**，在 Python 字符串/列表中截断（末尾 `segments = [ ('研发与团队', 65, C_GOLD.`），JSON 不完整。
- 该工具调用**没有执行**。nuwaxcode（AI SDK/OpenCode）把非法调用归一成一条特殊的 assistant 工具记录：`tool_calls[0].function.name = "invalid"`，arguments 是包含 `{"tool":"write","error":"Invalid input for tool write: JSON parsing failed: ... Error message: JSON parse error: Unterminated string"}` 的错误信息；紧接着追加一条 `role=tool` 的错误结果（`The arguments provided to the tool are invalid: ...`），调用 id 仍是 `chatcmpl-tool-af3508ccc31c4de3`。
- 下一次请求 `025`（16:15:53，messages 48，prompt_tokens **55,357**）把上述错误完整反馈给模型。模型输出：
  `The script is too long for a single write. Let me break it into parts.`
  随即发出一个合法的较小 `write` 调用：`/tmp/opencode/gen_pptx.py`，content 3,053 字符。之后通过多轮 `bash` heredoc 追加/继续生成完整脚本（请求 035–039 等，单次输出 1,326/1,424/1,531/1,397/1,821 tokens，均低于 8,096），最终脚本 23,440 字节并执行成功。
- 截断后的巨大错误上下文让上下文逼近窗口（请求 025 prompt 55,357 / 有效窗口约 60,800）；OpenCode 自动触发一次摘要压缩请求 `026`（16:16:13，messages 49，tools 0，prompt 20,863，completion 1,010，`finish_reason=stop`），随后请求 `027` 以压缩摘要重启上下文（messages 6，prompt 9,705），继续完成。全程 HTTP 200，无重试错误。
- 最终请求 `049`（16:18:45）`finish_reason=stop`，输出最终交付说明。

**结论：nuwaxcode 不是没有截断；它靠“把截断的非法工具参数当成一次可恢复的工具错误反馈给模型 → 模型改成分块写 → 上下文压缩后继续”完成了任务。** 且截断时的可见正文为 0、错误反馈是模型可见的，不是给用户的英文报错；最终用户看到完成结果。

## 5. 对 harness 修复方案的直接推导

1. **主修复路径改为复用 nuwaxcode 已验证的机制**：当 `FinishReason::Length` 时若有未确认的工具调用参数：
   - 不执行半截参数；把它表示为一条**模型可见的 invalid tool call + tool error result**（工具名、调用 id、原因：输出上限截断、未执行、请把内容拆成多个较小工具调用）。
   - 错误结果文本保持有界（不要把 23k 原始半截参数全量塞回，避免 token 成本；可带工具名/字节数与短尾片段，是否足够让模型重新分块需实测），对用户界面不展示英文原文。
   - core 设置 `needs_follow_up=true` 在同一 turn 内继续下一次 sampling；模型看到错误后自行拆小（nuwaxcode 同模型同网关实证）。给自动恢复次数设上限（建议 2），仍失败转结构化 `OutputLimitExceeded`（非成功态）。
2. **不需要默认突破 `max_tokens=8096`**：nuwaxcode 在同样 8096 下通过分块完成。原先方案 A（自动放大重试预算/超过平台上限）降为可选兜底，不作为第一版主路径；如模型多次忽略反馈，再考虑自动放大或要求用户继续。
3. **上下文压缩要接上**：截断错误反馈会显著增加上下文（nuwaxcode 达 55,357），core 应触发/允许自动压缩后继续，不能因下一次采样输入超窗直接失败。验证 harness 现有自动压缩路径在此场景可用。
4. **纯文本截断另走正文续写**（原 §1.2 B 第 2 点）；工具参数截断走本节的错误反馈。两者共用错误码/重试上限/最终结构化失败。
5. **仍需保留 NW-566**：nuwaxcode 请求 024 在 106 秒里对用户没有任何可见输出（content 0），模型在后台生成 23k 字符 `write` 参数；harness 现场同理沉默 76 秒。早开始态仍需做。
6. **请求参数对照**：不用去模仿 nuwaxcode 的 `top_p=1` 或删工具；要修的是 `finish_reason=length` 后的工具错误反馈和上下文处理。工具集/系统提示差异可解释模型写作策略不同（nuwaxcode 有 `write` 工具、提示不同），但不改变共同截断事实。

原始请求体如需复核：`/tmp/nuwaxcode-wire-20261217/requests/024_request.json`（截断前请求）、`025_request.json`（含 invalid tool call/error 的下一次请求）、`025_response.bin`（模型决定拆小）；抓包目录为临时目录，后续可能被系统清理。
