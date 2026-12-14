# rig Chat 无元数据模型兼容：首批（A/B）实施记录（2026-12-14）

方案：[rig-chat-small-model-plan-2026-12-14.md](../rig-chat-small-model-plan-2026-12-14.md)。实施基线 `test@dc18f03ba6`
（方案写的 `bbfd40e6db` 之后又进了 `5b3cf0aabd`——它已做完方案 §4 的"JSON 契约"行——和 `dc18f03ba6`）。未发版。

## 独立复核结论（实施前）

| 方案结论 | 复核方式 | 结果 |
|---|---|---|
| A：仅声明档位会选首项 | 读 `models-manager/src/manager.rs` `effective_default_level` | 属实：无自带默认时 `tiers.first()` |
| B：拆分不看本次发出的开关 | 读 `codex-rust-rig-bridge/src/stream.rs` 293 与 440 两处 | 属实：`off_decision` 只给编码器，`inline` 只看声明与学习 |
| rig 锁 0.47.2、本地 main 为 0.48.0-rc.2 | Cargo.lock / 桥 crate `=0.47.2`；相邻 rig 仓库 HEAD | 属实 |
| §2.3 离线编码表 | 桥 crate 内临时探针（已删除） | 复现：`qwen4-35b-a3b` Off → `reasoning_effort:"none"`，High → `"high"`，不选档位无该键，合成 `gpt-5-private` 不选档位改名为 `max_completion_tokens` |
| §2.3 Rust 片段 | 照抄编译 | 两处要改：`nuwax_catalog()` 是 `pub(crate)`；0.47.2 没有 `Reasoning::High`，要写 `Reasoning::Effort(Effort::High)` |

## 改动

| 文件 | 内容 |
|---|---|
| `codex-rs/models-manager/src/manager.rs` | A：`effective_default_level` 先 `own_default?`；有自带默认且在表中 → 保留；被剔除 → 首个存活档位；无自带默认 → `None` |
| `codex-rs/models-manager/src/manager_tests.rs` | 新增 `declared_levels_alone_never_choose_a_tier`（未知模型：省略 / low,high / high,low / medium,high 四种声明，默认都为 `None`）、`effective_default_level_follows_the_table`（函数层四态）；既有 `a_narrowed_default_resolves_inside_the_intersection` 前提修正——`glm-5.3-flash` 在厂商目录里**没有**自带默认，改用远程目录的 `gpt-5.5`（自带默认）验证"被剔除才退首个存活档位" |
| `codex-rs/codex-rust-rig-bridge/src/stream.rs` | B：`inline` 的选择顺序改为 非 Chat → `Off`；声明 `false` → `Off`；本次已编码关闭（`OffDecision::Mechanism`）→ `Observe`（不假设预填、不学习，显式 `<think>` 仍拆）；其余走原 `resolve`。`inline_key` 只在最后一档计算，已编码关闭的请求不进学习 |
| `codex-rs/codex-rust-rig-bridge/tests/wire/off_decision_tests.rs` | 新增 `an_encoded_off_disables_the_declared_prefill_assumption`（模板开关：网关直接答 `81` → 正文 `81`；随后显式 `<think>real</think> 81` 仍拆出 `real`）、`an_encoded_off_word_disables_the_declared_prefill_assumption`（`none` 词）、`declared_levels_with_no_choice_send_no_effort`（body 层：声明 low,high + 未选档 → 无档位字段）；`chat_round_trip` 增加 `effort` 参数 |
| `convert_response_tests.rs`、`lib.rs` | 仅 `cargo fmt` 对既有未格式化代码的整理，无逻辑变化 |
| `FORK.md` §5.6、`NUWAX-HARNESS.md` §3/§4/§5 | 两条规则、已知残余 |

未动：client.rs 的 `build_reasoning` 回退、step_settings / turn_context、ACP 与客户端代码、rig 版本、精简请求策略与方言迁移（按要求单独评估）。

## 测试证据（macOS arm64，rust 1.99.1；机器同时有另一会话在跑 clippy，负载 ~12）

| 项 | 修复前 | 修复后 |
|---|---|---|
| `declared_levels_alone_never_choose_a_tier` | FAIL：`Some(["low","high"]): nothing is chosen` 处默认为 `Some(Low)` | PASS |
| `effective_default_level_follows_the_table` | FAIL：`(None, [low,high])` → `Some(Low)` | PASS |
| `a_narrowed_default_resolves_inside_the_intersection` | PASS | PASS（前提已修正） |
| `an_encoded_off_disables_the_declared_prefill_assumption` | FAIL：正文 `""`，思考 `"81"` | PASS |
| `an_encoded_off_word_disables_the_declared_prefill_assumption` | FAIL：同上 | PASS |
| `-p codex-models-manager --lib` | — | 82 通过，18 超时；这 18 个（鉴权/远程缓存）在基线 `git stash` 复跑同样超时 |
| `-p codex-model-provider-info -p codex-utils-cli --lib` | — | 177/177 |
| 桥 `-E 'test(inline_think) \| test(off_decision) \| test(reasoning_effort)'` | — | 102/102（方案记 99，加本次 3） |
| `codex-core` `test(force_off) \| test(with_model)` | — | 4/4 |
| `cargo fmt --check` | — | 通过（两 crate） |

## 真网关（m10092，`qwen4-35b-a3b`，chat + rig，占位凭据；CLI 用候选 debug 构建，ACP 用适配器 1.2.74 @ `c3f151bf` 驱动同一候选）

每个请求的"档位字段"来自 `NUWAX_RIG_WIRE_CAPTURE_DIR` 抓到的最终 HTTP body。

| 用例 | 配置 | 旧版 0.18.88 发出 | 候选发出 | 候选结果 |
|---|---|---|---|---|
| A1 | 无声明 | — | 无档位字段 | 正文 `81` |
| A2 | `levels=[low,high]` | `reasoning_effort:"low"` | 无 | `81` |
| A3 | `levels=[high,low]` | — | 无 | 正文含一句自述后 `81`（模型自己写在 content 里，无标签） |
| A4 | `levels=[medium,high]` | `reasoning_effort:"medium"` → **400** `unsupported reasoning_effort value: 'medium'` | 无 | `81` |
| A5 | `default_effort=vendor_default` + `levels=[low,high]` | — | 无 | `81` |
| A6 | `default_effort=high` + `levels=[low,high]` | — | `reasoning_effort:"high"` | 思考 + `81` |
| B1 | `default_effort=none` + `thinking_off=chat_template_kwargs` + `thinking_inline=true` | — | `chat_template_kwargs.enable_thinking=false` | 正文 `81`（修复前为空） |
| B0 | 同 B1 但 `thinking_inline=false` | — | 同上 | 正文为模型直接写出的推理句（不拆分，按声明） |

ACP 同会话 `high → none → default → high`（`session/set_model` 切档）：

| 轮 | 发出 | 网关 content | 客户端收到 |
|---|---|---|---|
| 1 high | `reasoning_effort:"high"` | 预填思考 `</think>` 81 | thought 91 字 + message `81` |
| 2 none | `chat_template_kwargs.enable_thinking=false` | ` 64` | message `64`（修复前此轮正文为空） |
| 3 default | 无档位字段 | ` 49`（该部署默认档位**不预填**） | message 空、thought `49` ← **已知残余**，见下 |
| 4 high | `reasoning_effort:"high"` | 预填思考 | thought + message `49\n36` |
| 标题请求 | 无档位字段 | — | — |

工具回合（关闭 + `thinking_inline=true`，只读 `cat probe.txt`）：首请求与工具续步都带 `enable_thinking=false`，命令执行退出 0，正文 `4173`。
历史恢复：ACP `session/load` 载入上面的会话后追问，请求含 8 条历史消息并带关闭开关，正文列出四道算式。

## 未覆盖与残余风险

- **声明 `thinking_inline=true` 但本轮未选档位时仍强制拆分**：m10092 的 Qwen4 默认档位不预填，正文被吞进思考（上表第 3 轮真网关复现）。方案已标为另案评审；是否把 `true` 收窄到"已验证会预填"的条件待决定。
- `none` 词（`EffortNone`）在这台网关上 400，B 的这一半只有 mock 证据。
- 网关对 `enable_thinking=false` 的遵守不稳定：B1 直接给 `81`，B0 同一请求却给了一段推理句。引擎只按声明拆分，不猜测。
- `exec resume` 与 `NUWAX_*` 启动组配合有既有的 provider 守卫问题（带 `NUWAX_THINKING_CONFIG` 报"no provider was selected"，不带则 `no rollout found`，`-c model_provider=nuwax_env` 又报 provider name 为空），基线同样如此，与本次改动无关；历史恢复改用 ACP `session/load` 验证。
- Anthropic / Responses / native / genai 线未跑真网关，只有 §6 回归命令覆盖。
- 精简请求策略与 rig 方言迁移未实施，未做差分测试。

## 第二批（单独提交）：`thinking_inline = true` 的作用域（Codex 评审通过后实施）

**矩阵**（`stream.rs`，按顺序）：非 Chat → `Off`；声明 `false` → `Off`；已编码关闭 → `Observe`；声明 `true` 且本次带正档位 → `Split`；其余（未声明 / `true` 未选档位 / 想关但写法未知）→ 自动学习，`true` 未选档位与不声明共用学习键。判定依据是请求选中的档位。

**新增诊断**：`convert_response.rs` 在 `Split` 流闭标签后正文为空时向 stderr 记一行（网关只返回了思考；不回填、不重采样）。

| 用例 | 改前 | 改后 |
|---|---|---|
| `a_declared_true_without_a_tier_follows_the_automatic_mode` | FAIL（直接答案 ` 49` 被吞） | PASS |
| `high_none_default_high_follows_each_request` | FAIL（第三轮正文空） | PASS |
| `a_declared_true_with_an_unknown_off_encoding_falls_back_to_the_automatic_mode` | FAIL | PASS（正文 ` 81`，1 条回退通知） |
| `a_forced_split_leaves_what_the_automatic_mode_learned_alone`（改写自 `a_declared_request_leaves_...`） | — | PASS |
| `a_closed_tag_with_no_answer_leaves_the_answer_empty` | — | PASS（正文保持为空；stderr 行未在测试中断言） |
| 三个既有"声明 `true`"用例 | 按"><v>矩阵"补上正档位 | PASS |
| 桥 `inline_think \| off_decision \| reasoning_effort` | — | 106/106 |
| core `force_off \| with_model` | — | 4/4 |
| `cargo fmt --check` | — | 通过 |

真网关重跑（候选 `54f444279f967658`，适配器 1.2.74）同会话 `high → none → default → high`：

| 轮 | 发出 | 网关 content | 客户端收到 |
|---|---|---|---|
| 1 high | `reasoning_effort:"high"` | `… </think> 81` 预填 | thought + message `81` |
| 2 none | `enable_thinking=false` | ` 64` | message `64` |
| 3 default | 无档位字段 | ` 49` | **message `49`**（上一轮为空） |
| 4 high | `reasoning_effort:"high"` | 预填 | thought + message `36` |

`cargo clippy -p codex-rust-rig-bridge --all-targets` 在依赖 `codex-model-provider-info` 报一处 `redundant closure`，该 crate 本次未改（既有）。
