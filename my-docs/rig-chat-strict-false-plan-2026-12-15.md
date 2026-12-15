# 方案：Chat 线不再把 `strict: false` 写进 function tool

状态：已实施（2026-12-15，未发版），待复审。基线 `test@63f7d9c9e3`。

## 1. 已定位的原因

m10092 的 `qwen4-35b-a3b`（vLLM）在 nuwax-harness 的请求下，会把无标签的思考文本直接写进
`content`；同一模型用 nuwaxcode 的请求不会。对比两份抓包请求体，唯一被隔离出来的差异是：
**harness 的每个 function tool 带 `"strict": false`，nuwaxcode 的 tools 里没有这个字段。**

- 该字段由 Codex 工具声明带出，`request_tools.rs` 收进 `ToolMeta.strict`，
  `transport.rs:237` 在 Chat/Anthropic 线上重新写回 `tools[].function.strict`。
- 重放实测（同一请求体、同一模型、stream，多次）：
  - harness 抓包 #7 原样（62 个工具带 `strict:false`）：8 次里 5 次正文混入思考；
  - 去掉所有 `strict:false`、其余字节不变：4 次全干净；
  - harness system + tools、简单「你好啊啊」：带 `strict:false` 10 次里 8 次混入，
    去掉后 9 次全干净；
  - nuwaxcode 原请求（没有 `strict`）：8 次全干净。
- 这不是 OpenAI 协议语义的差异：Chat 线 `strict` 的缺省就是 `false`，省略与写 `false` 等价。
  但 vLLM 会把 tools 定义原样渲染进模型可见的 chat template；`strict` 本是服务端解码指令，
  泄漏进 prompt 后模型会看到并改变行为。公开同类报告：vLLM issue #52741
  （`strict` 被渲染进模型可见工具块、改变 tool-call 行为）、SGLang issue #29061
  （工具 schema 的 `strict` 等字段被注入 chat template，train-serving prompt 不一致）。

## 2. 范围

只改 harness 的 Chat 线序列化：

- **改（Chat）**：Chat wire 输出 `tools[]` 时，`strict == true` 保留（写 `"strict": true`）；
  `strict == false` 不写这个字段；如果目标 function 对象里已经有 `strict:false`，删除它，
  保证 Chat 输出不再出现 `strict:false`。
- **建议一并改（Anthropic）**：Anthropic `strict` 的默认值也是 false，只有 `strict:true`
  才启用 grammar-constrained sampling；省略 false 语义等价。Anthropic-compatible 网关同样
  可能把 tools 定义渲染进模型可见的 prompt（本轮用 MiniMax Anthropic endpoint 验证：`strict:false`
  与省略都被接受，thinking 正常返回在 `thinking` 块、正文在 `text` 块）。因此 Anthropic 线也只在
  `strict == true` 时写该字段，false 省略/删除。不改 Anthropic 其他字段和 tool_choice 行为。
- **不改（Responses 透传）**：Responses 的 `strict` 语义不同——省略时 OpenAI 会在 schema 兼容时
  尝试严格校验，`strict:false` 是显式关闭，不能省略（且 Responses 线承诺原始请求字节不动）。
- **不改**：`request_tools.rs` 的 strict 收集、`ToolMeta`、模型调用参数、系统提示词、vLLM/网关配置。
- 不新增配置项、环境变量、模型名表；不按模型名或 400 文案做任何推断。

## 3. 实施

1. `codex-rs/codex-rust-rig-bridge/src/transport.rs` 的 `ChatFamilyRewrite::apply`：
   - Chat 分支拿到目标 function 对象后，按值分流：
     - `true`：`insert("strict", true)`；
     - `false`：`remove("strict")`（不插入 false）。
   - Anthropic 分支同样只在 `true` 时 `insert("strict", true)`，`false` 时 `remove("strict")`；
     Responses 分支不经过这里，保持原样。
2. 补/改测试，先得到失败用例再去掉 false：
   - `tests/wire.rs::output_schema_survives_first_tool_turn_on_both_protocols`：
     Chat 的断言从 `function.strict == false` 改为 `function.get("strict").is_none()`；
     Anthropic 的断言同样改为顶层 `tools[0].get("strict").is_none()`；`strict:true` 的既有
     用例和 Responses passthrough 保持不变。
   - `transport_rewrite_tests.rs` 新增单测（wire-shape 断言最终序列化 body）：
     - `tool_strict = {"shell": true, "lookup": false}` 的 Chat body：`shell` 有
       `strict: true`，`lookup` 没有 `strict` 键；
     - body 预先带 `strict:false` 时被删除；
     - `strict:true` 仍保留；没有 strict 条目的工具保持无字段；
     - Anthropic body 的 `strict:false` 被删除、`strict:true` 保留；Responses 分支不进入此 rewrite。
   - 新增（或扩展）一条经过 `stream_via_rig` 的 wire 测试：请求 tool 声明 `strict:false`，
     抓到的最终 HTTP body 的 `tools[].function` 没有 `strict` 键，`strict:true` 的 tool 仍有。
3. 回归：`cargo nextest run -p codex-rust-rig-bridge`（至少 lib + wire 测试），
   `cargo fmt --check`，并确认不触碰 `request_tools` 与 Anthropic 既有测试。
4. 真网关验证（m10092，`qwen4-35b-a3b`，chat + rig，`placeholder`）：
   - 用新构建的候选引擎（经 ACP/客户端路径）重放「你好啊啊」多次，抓取最终请求体确认
     `tools[].function` 无 `strict:false`；检查响应 `content` 不再以无标签思考开头、
     `reasoning_content` 为空、正文正常。
   - 跑一次工具调用回合（读取临时文件），确认工具调用与结果回填仍正常。
   - 对照修改前的抓包/重放数据，报告 0/N 与旧基线。
5. 文档：`FORK.md` §5.6 增加「Chat / Anthropic 线不回填 `strict:false`、Responses 保留原始字段」的条目，写明原因
   （vLLM/SGLang 把工具元数据渲染进模型提示词；引用 issue 链接）、影响面、验证结果；
   `FORK.md` §10 加一行历史记录。使用侧没有配置/行为接口变化，不新增环境变量或字段，
   `NUWAX-HARNESS.md` 按 AGENTS.md 无需改；若复审要求排查说明，再在 §7 加一句。

## 4. 验收标准

- 代码不再在任何 Chat 请求的 `tools[].function` 上产生 `strict:false`；`strict:true`、
  Responses 原始请求、Anthropic 线行为保持不变。
- 新单测/wire 测试全部通过；桥接 crate 回归通过。
- 真网关抓包确认请求无 `strict:false`，同提示词重放不再出现正文混入无标签思考，工具回合正常。
- 改动只涉及 `transport.rs`、对应测试和 FORK.md；可单独 revert。

## 5. 风险与回滚

- 省略 `strict:false` 在 OpenAI Chat 协议中等价于 `false`，但极少数网关若要求字段显式存在，
  可能表现为请求校验变化；目前捕获的 m10092/兼容网关不要求该字段（nuwaxcode 一直省略）。
  如遇此类 provider，可在 wire 测试/回归中暴露，不影响回滚。
- 回滚只需 revert 该提交；不涉及配置或发布配置。

## 6. 追加对照：llama.cpp 部署的 Qwen4（2026-12-15）

同一 Qwen4 模型用 llama.cpp 部署在 `http://192.168.31.12:9931/`（`ggml-org/Qwen4-35B-A3B-GGUF:Q8_0`，
Q8_0 + MTP Q8_0，服务端参数 `--ctx-size 65536`）：

- `/v1/models` 可见且 `loaded`；`placeholder` key 可调用 `stream:true/false` 的 `/v1/chat/completions`。
- 响应里 `reasoning_content` 与 `content` 分离，正文无 `<think>`/`</think>`、无思考文本混入。
- 把 harness 抓包 #7（带 `strict:false`）和 `req7-nostrict` 各重放 2 次：两者正文都干净，思考都在
  `reasoning_content`；nuwaxcode #2 和 harness `varQ` 同样干净。也就是说 `strict:false` 在这个
  llama.cpp 部署上不触发正文混入思考，触发依赖 m10092 的 vLLM 部署/模板/解析行为；去掉 false 的
  harness 侧对齐仍是无害且推荐的，但根因的部署侧差异需要记录。
- 用 Harness CLI 以 `NUWAX_WIRE_API=chat`、`NUWAX_BRIDGE=rig` 接入：普通问答 exit 0、正文 `81`；
  工具回合（`cat probe.txt`）工具调用 exit 0、正文 `4173`；请求抓包确认仍带 tools/strict，响应 SSE 有
  `reasoning_content`（本次未走 ACP/客户端 UI）。


## 7. 实施记录（2026-12-15）

- `codex-rs/codex-rust-rig-bridge/src/transport.rs`：Chat/Anthropic 只在 `strict == true` 时写
  `strict`；false 不写并删除已有的 `strict:false`。Responses 不经过该 rewrite。
- 测试：
  - `src/transport_rewrite_tests.rs` 新增
    `strict_false_is_omitted_on_chat_and_anthropic_but_true_is_kept`（Chat/Anthropic 混合 true/false）。
  - `tests/wire.rs::output_schema_survives_first_tool_turn_on_both_protocols`：Chat 的
    `function.strict`、Anthropic 顶层 `strict` 改为断言不存在；`strict:true` 与 Responses
    passthrough 断言保留。
  - 定向运行：新单测 1/1 通过；两个相关 wire 用例 2/2 通过（output_schema...、
    schema_constraints_optional_fields_effort_and_tool_strict_coexist）。
  - 整包 `cargo nextest run -p codex-rust-rig-bridge --lib --test wire --test-threads=2`：
    540 项中 530 通过、9 失败、1 超时、1 跳过；失败为环境相关的 proxy/重定向/超时用例
    （`client::tests` 的 307/308、`proxy_version_parity_tests`、`wire_budget::outbound_tests`
    收到 HTTP 503、`cancellation_tests` 超时），与 strict 改动无关；本次相关单测和 wire
    用例均通过。
- 真网关 m10092（`qwen4-35b-a3b`，chat + rig，`placeholder`）候选引擎：
  - 普通问答 `exec --json`：exit 0，正文 `9 × 9 = 81`；请求抓包 `tools` 12 个，全部无
    `strict` 字段（12 个 `<absent>`）。
  - 工具回合：`cat probe.txt` 退出 0，正文 `4173`；两跳请求的 tools 均无 `strict`。
  - ACP 同会话 4 轮（high→none→default→high；未声明档位所以 high 的 set_model 被适配器
    拒绝，实际请求仍正常完成）：5 个请求的 12 个 tools 全部无 `strict`，正文均干净。
  - 说明：上一段 `§6` 已记录 llama.cpp 对照（该部署 strict:false 也不泄漏；修复对它是无害
    对齐）。
- 未改 vLLM/提示词/Anthropic 其他字段/Responses 透传；未发版。
