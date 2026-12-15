# 删除 genai 备用桥方案

日期 2026-12-15。状态：**已开工（作者 2026-12-15 确认），执行记录见 §9**。基线：引擎
`test@d4a56c9448`，ACP 适配器 `dev@dc2551b1`。文中行号按这两个提交核对。

## 0. 评审先看这一节

**要删的。** `codex-rs/codex-rust-genai-bridge` 整个 crate，以及它在引擎和适配器里的全部
接线：配置值 `genai`、环境变量取值、cargo 特性、live-tests 的备用变体和回放夹具、生成物、
文档。

**它现在的地位。** fork 自己加的旧桥，2026-07-30 入库，8 个源文件约 2850 行。rig 桥早已是
所有 provider 的默认桥（`ChatBridge::Rig` 带 `#[default]`）。genai 只在显式选择时才用：
provider 的 `experimental_bridge = "genai"`、环境变量 `NUWAX_BRIDGE`（引擎只读这一个名字；ACP
适配器一侧拼作 `CODEX_BRIDGE`，由适配器自己拒绝，不传给引擎）取 `genai`、远端线程配置、适配器的
`_meta.bridge`。live-tests 里它早已"搁置"，只有设了
`LIVE_INCLUDE_GENAI=1` 才跑。

**所以没有显式写 `genai` 的用户，删后感知不到变化。**

**不动的。** rig 桥、`native` 传输、`rust-rig` 特性、`reqwest-rig` 依赖别名（rig 桥也在用）、
`my-docs` 里的历史记录。

### 0.1 三处决策

**开工时若你没有另行说明，按"建议"一栏执行。**

| # | 决策 | 建议 | 理由 |
|---|---|---|---|
| 1 | 仍然写着 `genai` 的配置怎么处理 | 删掉枚举值。加载期由现有的解析报错，见 §3 的第一条 | 报错点名字段和合法取值，符合"配置非法尽早报错"；不留一条只为报错而存在的代码。备选是留一个只为报错的值 |
| 2 | 24 个 `genai-*` 回放夹具 | 删 | 只有 A/B 对比用例和搁置的回放在读它们，git 历史里有 |
| 3 | 验证要跑 cargo | 请你点头。低并发、一次只起一个，见 §5 | 你定过不主动起 cargo。现在没有编译进程在跑，但交换区 13 GB 用了 12 GB |

## 1. 现状与依据

- 默认桥是 rig：`codex-rs/model-provider-info/src/lib.rs:164-181`。
- core 里 genai 是可选依赖，挂在特性 `rust-genai` 后面：`codex-rs/core/Cargo.toml:64,71,198`。
  启用它的是 `cli/Cargo.toml:48`、`app-server/Cargo.toml:46` 和 `codex-rs/core/BUILD.bazel:10-15`。
- 特性没启用时已经会报错，文案就是让用户去掉这个键：
  `codex-rs/core/src/client.rs:3844-3850`。
- 已搁置：`codex-rs/live-tests/src/bridge_turns.rs:85-90`、`tests/bridge_live.rs:7`、
  `tests/exec_live.rs:6-7`。

## 2. 删除范围

### 2.1 引擎

| 层 | 位置 | 做什么 |
|---|---|---|
| crate | `codex-rs/codex-rust-genai-bridge/` | 整个删除，连同它的 `BUILD.bazel` |
| 工作区 | `codex-rs/Cargo.toml:160,195,406` | 去掉成员、工作区依赖 `codex-rust-genai-bridge`、第三方库 `genai = "0.7.0"` |
| 特性 | `core/Cargo.toml`、`cli/Cargo.toml:48`、`app-server/Cargo.toml:46`、`core/BUILD.bazel:10-15`、根 `BUILD.bazel:3` | 去掉可选依赖和特性 `rust-genai`；`cli`、`app-server` 只启用 `rust-rig` |
| 配置值 | `model-provider-info/src/lib.rs:164-210,273-278,1273-1276` | 删 `ChatBridge::Genai`。显示、解析、`uses_model_bridge` 同步 |
| 环境变量 | `utils/cli/src/nuwax_env.rs:12,291-293` | `NUWAX_BRIDGE` 只收 `rig`、`native` |
| 远端线程配置 | `config/src/thread_config/remote.rs:198`、`proto/*.proto:57`、生成的 `.rs:96` | 去掉 `genai` 分支，落到已有的 `unknown experimental_bridge` 报错；两处注释同步 |
| core 路由 | `core/src/client.rs:1072-1074,2047,2973-3074,3808-3864` | 去掉按 `rust-genai` 的条件编译和 `Genai` 分支。1072 行那个条件只剩 `native_transport`。文案里不再提 genai |
| 溯源与诊断 | `core/src/model_output_projection.rs:32`、`history/src/lib.rs:164`、`cli/src/doctor.rs:2930-2937` | 去掉 `genai` 这个名字。doctor 对"Anthropic 线加 genai 桥"的端点特判删除 |
| live-tests | `Cargo.toml`、`src/lib.rs`、`src/bridge_turns.rs`、`src/error_probe.rs`、`src/binary_turns.rs:80,518`、`tests/bridge_live.rs`、`tests/exec_live.rs`、`tests/bridge_live/anthropic_controls.rs:102`、`tests/fixtures/{glm,mimo,step}/genai-*.json` | 去掉 `Bridge::Genai`、`LIVE_INCLUDE_GENAI`、genai 的场景与 A/B 对比用例、24 个夹具 |
| 生成物 | `codex-rs/Cargo.lock`、`core/config.schema.json`、`MODULE.bazel.lock:1378` | 重新生成，见 §5 |
| 注释 | `codex-api/src/bridge.rs:3,69,82`、`codex-rust-rig-bridge/src/lib.rs:7`、`reasoning.rs:14`、`stream.rs:2`、`stream_pump.rs:95`、`core/src/tools/flat_name_index.rs:10` | 同步 |
| 文档 | `FORK.md`（10 处）、`NUWAX-HARNESS.md`（7 处）、`.github/workflows/README.md:41` | 同步，见 §3 |

### 2.2 适配器

`src/CodexEnvConfig.ts`（类型 `EnvBridge`、`NUWAX_BRIDGE` 的解析、协议线与桥的组合检查）、
`src/CodexAcpClient.ts`（`_meta.bridge` 的取值）、`src/thinkingConfig.ts:226-243`（三个思考旋钮
要求 rig 桥的条件）、三个测试文件。文档六份和两个实网验证脚本同步。

## 3. 删后用户看到的变化

- 配置里写 `experimental_bridge = "genai"`：加载期报
  ``unknown variant `genai`, expected `rig` or `native` ``。这是 `Deserialize` 现成的写法
  （`model-provider-info/src/lib.rs:194-210`），只是合法值列表里少一项。
- `NUWAX_BRIDGE=genai`：现有的 `Invalid NUWAX_BRIDGE value` 报错，取值列表里少一项。
- 远端线程配置返回 `genai`：落进已有的分支，报
  `remote thread config returned unknown experimental_bridge: genai`。
- 编译少一个 crate 和第三方库 `genai 0.7.0`。
- `FORK.md` 里把 genai 桥当作 rig 的替代项、"genai 把 `None` 映射为 `Zero`"的段落删掉；
  `NUWAX-HARNESS.md` 的桥对照表去掉 genai 一行，`NUWAX_BRIDGE` 的取值改成两个。

## 4. 实施步骤

引擎的代码必须一次改完才能编译：删了 crate，依赖它的 core、live-tests、配置枚举同时失效；
`Cargo.lock` 和 `config.schema.json` 也要和源码同一个提交，否则 `--locked` 构建和夹具测试会
失败。所以按"能独立成立的单位"分：

| 批 | 内容 |
|---|---|
| G1 引擎代码 | §2.1 除"文档"一行的全部，连同测试和生成物。一笔提交 |
| G2 引擎文档 | `FORK.md`、`NUWAX-HARNESS.md`、`.github/workflows/README.md` |
| G3 适配器 | §2.2 的源码、测试、文档、脚本。一笔提交 |
| G4 收尾 | NW-566 方案里"Gemini 线的早发信号"一条随 genai 桥消失，删掉 |

昨天那笔只改 genai 测试的提交（`875b9dcd7a`）被 G1 覆盖，不用单独还原。

测试里借 `Genai` 当"另一个桥"的四处（`model_provider_info_tests.rs:1576,1628,1745`、
`thinking_config_tests.rs:254`）改用 `Native`。Chat 和 Anthropic 线上 `native` 能过加载期校验、
到请求时才被拒，所以"只有 rig 桥实现"的三条校验仍然测得到。

## 5. 验证

**引擎。** 低并发、一次只起一个 cargo。

- 编译检查：`cargo check --tests`，范围是启用过该特性的 `codex-cli`、`codex-app-server`，
  以及 `codex-core`（不带特性）、`codex-core --features rust-rig`、`codex-live-tests`、
  `codex-model-provider-info`、`codex-config`、`codex-utils-cli`。
- 重新生成 schema：`just write-config-schema`。差异应当只有枚举里少一个值和一处字段说明。
- 测试：`cargo nextest run` 跑 `codex-model-provider-info`、`codex-utils-cli` 全量；
  `codex-config`、`codex-cli`、`codex-core` 只跑与桥、环境分组、schema、输出投影相关的子集
  （core 需要 `RUST_MIN_STACK=33554432`）。
- `cargo fmt --check`。
- Bazel 锁文件：仓库没有记录更新它的命令。先试 `CARGO_BAZEL_REPIN=1 bazel sync --only=crate_index`
  （需要联网）；跑不通就在提交说明里写明锁文件没更新。

**适配器。** `npm test`、`npm run typecheck`。

**实测。** 三个入口各给一个 `genai`，确认报错文案；不写 `genai` 的配置行为不变。

## 6. 风险与回滚

- 还在用 `genai` 的配置升级后启动失败。这是有意的，文案点名怎么改。
- Bazel 锁文件的更新要联网，本机不一定跑得通。
- 回滚：还原提交。没有落盘数据要清理。

## 7. 不在本方案范围

- `my-docs` 里的历史文档不改。
- `.github/workflows/README.md:40-42` 说 fork 自己的 crate 不带 `BUILD.bazel`，但两个桥各有一个。
  这句与现状不符，不在这次处理；改第 41 行时会顺手提给作者。
- 特性 `rust-rig` 的名字不动。

## 8. 待你确认

§0.1 的三处。确认后我开工，按 G1 到 G4 的顺序，每批验证后提交，不推送、不发版。

## 9. 执行记录（2026-12-15）

### 9.1 提交

| 批 | 仓库 / 分支 | 提交 | 状态 |
|---|---|---|---|
| G1 引擎代码 | `fork-nuwax-codex` / `test` | `dbbe02b58d` | 已提交 |
| G2 引擎文档 | `fork-nuwax-codex` / `test` | 含本文件的提交 | 已提交 |
| G3 适配器 | `fork-codex-acp-ts` / `dev` | `c7ce0f7b` | 已提交 |
| G4 收尾 | 两个仓库 | — | 已完成，遗留见 §9.4 |

都没有推送。

### 9.2 与方案写法不同的地方

1. **live-tests 的 `Bridge` 枚举保留，只剩 `Rig` 一个值。** 要彻底去掉它得改约 90 处场景签名、
   日志上下文和调用点，超出"删除 genai"的范围。现在它仍作为场景参数，日志和夹具标签照旧带桥名，
   生成的测试名（`<vendor>_rig_<后缀>`）不变。`run_turn` 和 `turn_start_error` 不再需要桥参数，
   已去掉。A/B 对比用例 `ab_diff_fixtures` 连同它的常量一起删除。
2. **`doctor` 的 Anthropic 探测地址。** 原先只在 genai 桥上把探测地址改成 `<base>/messages`。
   rig 桥发的是 `<base>/v1/messages`，默认的探测计划本来就是它，所以这个覆盖块整段删除，
   而不是把条件改成 rig。
3. **适配器的 `checkThinkingFieldsAgainstWire` 去掉了 `bridge` 参数。** 它原先只在非 rig 桥上多拒
   一次。genai 删除后唯一的非 rig 传输是 `native`，而 `native` 只能配 Responses 线，这三个字段在
   Responses 线上已经被 wire 规则拒绝，桥的分支不再可达。环境网关里 `NUWAX_THINKING_OFF_STYLE`
   对 `native` 的同款检查同理删除。两个调用点都先过 `checkWireBridgeCombination`。
4. **proto 注释手工修改。** `config/src/thread_config/proto/` 里的 `.proto` 和生成的 `.rs` 各改一行
   注释，没有跑 `generate-proto.sh`（它会在系统盘的临时目录里从零构建 `codex-config`）。
5. **多改了一个文件。** `my-docs/codex-review-prompt.md` 的补丁面清单删掉 genai 一行，因为
   `FORK.md` 的维护说明要求两处同步。
6. **文档里补了一句旧 rollout 的说明。** 溯源里的 `bridge: "genai"` 只是一个字符串，与当前的
   `rig` 不同，跨桥复用时不透明载荷照旧丢弃；`model_output_projection_tests` 保留用 `genai`
   当"另一个桥"的用例，就是在钉这一点。

### 9.3 验证

**编译检查**（`cargo check --locked --tests`，`CARGO_BUILD_JOBS=6`，一次一个 cargo）：

| 范围 | 结果 |
|---|---|
| `codex-cli`、`codex-app-server` | 通过 |
| `codex-core --features rust-rig` | 通过 |
| `codex-core`（不带特性，走到"没有桥"的分支） | 通过 |
| `codex-live-tests`、`codex-model-provider-info`、`codex-config`、`codex-utils-cli`、`codex-history`、`codex-rust-rig-bridge`、`codex-api` | 通过 |

四种组合里，这次改过的文件都没有新增告警。

**生成物。** `Cargo.lock` 由 cargo 重写，只删 8 个包（crate 本体、`genai` 及其独占的 6 个传递依赖）。
`just write-config-schema` 重新生成，差异只有枚举少一个值和两处字段说明，与 §5 的预期一致。

**格式。** `cargo fmt --all --check` 在这次改过的文件上无差异。它整体仍报 5 处，都在这次没碰的
文件里，属于既有差异，没有动：`app-server/src/request_processors/config_processor.rs`、
`config/src/config_requirements.rs`、`core/src/guardian/review_session.rs`、
`core/src/mcp_tool_call_tests.rs`、`install-context/src/lib_tests.rs`。

**测试**（`cargo nextest run --locked`）：

| 范围 | 结果 |
|---|---|
| `codex-model-provider-info`、`codex-utils-cli` 全量，加 `codex-config` 的 `env_group_isolation` 与 `thread_config` | 206 例通过 |
| `codex-core --features rust-rig`：`client_bridge_tests` 3 例、`model_output_projection` 12 例 | 15 例通过 |
| 同上，集成套件 `rig_responses_bridge` 5 例 | **5 例超时失败，基线同样失败**，见下 |
| `codex-cli`：`doctor::model_config`、`nuwax_env_group_isolation` | 11 例通过 |
| `codex-live-tests`（没有配置厂商） | 150 例通过，1 例因前置条件失败，见下 |

`codex-live-tests` 失败的那一例在 `nuwax_env_budget_offline`：它要求 `codex-exec` 与当前源码一致，
而现有的二进制内嵌的源码版本是 `9bb2516f15bc`，被测试自己的新鲜度检查拒绝。为此要把 core 按另一套
特性再编一遍，没有做。其余用例里，`cassette_v2_roundtrip_offline` 的 8 例是真实经过 rig 桥的离线
回放；厂商场景因为没有配置而按设计跳过。

`rig_responses_bridge` 的 5 例都是同一个现象：`UserMessage` 之后 10 秒内没有下一个事件。并发和
逐个串行结果相同；系统代理对 `127.0.0.0/8` 是直连例外，不是代理。为定性，在改动前的 HEAD
（`d4a56c9448`）上用临时 worktree 跑了同一组：**3 例同样超时失败，另外 2 例通过但各用了 9.96 秒和
10.14 秒**，贴着 10 秒期限。也就是这台机器今天每个回合的事件本身就要等大约 10 秒，这组回环集成
测试在基线上就是靠运气过，不是这次改动引入的回归。

**适配器。** `npm test` 172 个文件 2765 例通过（39 例 e2e 按默认跳过），`npm run typecheck` 退出码 0，
`scripts/live-validation/test_native_responses_acceptance.py` 10 例通过。

**实测**（重建的调试版 `codex`，清空环境、一次性 HOME）：

| 入口 | 写 `genai` | 对照：写 `rig` |
|---|---|---|
| config.toml 的 `experimental_bridge` | 启动即报 `Error loading config.toml: unknown variant `genai`, expected `rig` or `native``，下一行点名 `experimental_bridge` | 正常加载，经 rig 桥发起请求 |
| `NUWAX_BRIDGE` | `Error parsing NUWAX_* environment: Invalid NUWAX_BRIDGE value; expected one of rig or native`，0 个请求 | 经本机 mock 网关完整跑完一个回合：退出码 0，1 个请求，5.8 秒 |
| 远端线程配置 | 没有手工触发，由单元测试 `remote_bridge_values_are_strict_and_roundtrip_with_identity` 覆盖（在上面 206 例里） | 同一用例里 `rig`、`native` 回环 |

`FORK.md` §3.2 和 `NUWAX-HARNESS.md` 引用的报错文案与实测一致。

**Bazel 锁文件。没有更新。** `CARGO_BAZEL_REPIN=1 bazel sync --only=crate_index` 没跑起来：本机
`~/.bazelrc` 把输出根目录指到 `/Volumes/soddy/...`，这个挂载名现在不存在，Bazel 在建目录时就被拒绝。
没有绕过这个配置。另外这个锁文件在本次改动之前就已经落后于 `Cargo.lock`：上次更新是 2026-11-06，
里面没有 12-04 升到的 rig-core 0.47。本次删掉的 8 个包在锁里各有一条 fact（`genai` 及其独占的
传递依赖），需要在能跑 Bazel 的机器上重新 repin。

### 9.4 没做的和遗留

- **`MODULE.bazel.lock` 落后于 `Cargo.lock`**，本次之前就是如此，见 §9.3。本机 Bazel 的输出根目录
  配置指向已不存在的挂载名，这是机器配置问题，没有动。
- **`rig_responses_bridge` 这组回环集成测试在本机今天每个回合要等约 10 秒**，原因没有查。基线上
  就有一半失败，不是本次引入。
- **rig 桥发往 `127.0.0.1` 的请求看起来经过了系统代理（推断）。** 实测的对照组里，请求
  `127.0.0.1:9` 收到的是 `502 Bad Gateway: http engine upstream error`。这句文案在仓库、rig-core
  和本机 cargo 缓存的全部 crate 源码里都搜不到，所以回复来自 Rust 这一侧之外的程序；本机开着
  系统代理，据此判断请求被它接管了。系统代理对 `127.0.0.0/8` 设了直连例外，rig 桥的 HTTP 客户端
  似乎没有用到它。与本次改动无关，没有处理，也没有验证它和上一条（回环测试慢）有没有关系；用
  本地网关（Ollama、vLLM 等）又开着系统代理的用户可能受影响，值得单独看。
- **没有跑的**：clippy；live-tests 对真实厂商的实网用例（需要厂商 Key）；不带桥特性那一版的
  `missing_bridge_features_reject_before_native_responses_dispatch`（编译检查通过，报错文案与断言
  逐字核对过，但运行它要把 core 再按无特性编一遍）。
- **既有的小缺陷，没有顺手改**：`model-provider-info/src/lib.rs` 里 `thinking_effort_style` 的报错
  文案中间有一长串空格（像是续行符丢了），改动前就是这样。
- `.github/workflows/README.md` 说 fork 自己的 crate 不带 `BUILD.bazel`，与现状不符（rig 桥和
  live-tests 各有一个），见 §7，没有动。
- NW-566 方案（`my-docs/tool-call-start-state-plan-2026-12-14.md`）删掉了"Gemini 线的早发信号"一条，
  文件仍未入库，等作者对那五处决策表态。

### 9.5 复查（2026-12-15，提交之后）

作者要求复查后再合并。复查分两路：自己逐段过一遍，加一个只读的独立子代理审一遍。结论是没有阻塞项。

**据此改的三处（`refactor(bridge)` 复查跟进一笔）：**

- `FORK.md` §3.2 把引擎的报错文案说成 `NUWAX_BRIDGE`/`CODEX_BRIDGE` 两个变量共用。引擎源码里
  没有任何地方读 `CODEX_BRIDGE`（`git grep` 0 处）；那是适配器一侧的拼写，由适配器自己拒绝。
  已改为按仓库分别说明。`dbbe02b58d` 的提交说明里也有同样的不精确，已入库的说明不改写。
- `codex-rust-rig-bridge` 的 `pub use client::protocol_for_base_url` 是 genai 时代给 live-tests
  用的别名，唯一的外部使用者随 genai 删除消失，成了死导出；连同函数和它的断言一并删除。
  剩下的 `RigProtocol::from_base_url` 仍在使用。
- `live-tests/src/binary_turns.rs` 一处注释仍写复数 "bridges"，改掉。

**两处发现只在既有代码里，没有改（保持本次范围）：**

- `.github/workflows/README.md:40-42` 说 fork 的 crate 不带 `BUILD.bazel`，与事实不符（§7 已记）。
- 适配器 `checkWireBridgeCombination` 的 `source.wire?: string` 从没被读过，属既有代码。

**验证补充：** 改动后用 `cargo check --locked --tests` 检查 `codex-rust-rig-bridge`、`codex-live-tests`、
`codex-utils-cli` 通过；nextest 跑 9 例通过；`cargo clippy --no-deps -p codex-live-tests --all-targets`
零发现；本工作区文件的 `rustfmt --check` 无差异。

**发现：CI 的 Format 与 Clippy 两步在这次改动之前就是红的。** `fork-cargo-pr.yml` 的
`cargo fmt --all --check` 在 5 个未触及文件上失败（11-24 至 12-06 的提交）；`cargo clippy -p
codex-rust-rig-bridge -p codex-live-tests -p codex-config -p codex-utils-cli --all-targets -- -D warnings`
在二十来处既有代码上失败（`rig-bridge` 的测试里 `redundant_clone`、`clone_on_copy`、`unused_parens`；
`utils-cli/src/nuwax_env.rs` 的两处；`config/src/loader/tests.rs` 一处；`models-manager/src/manager.rs`
两行文档注释；`model-provider-info/src/thinking_config.rs` 一处），全部来自 9 月至 12 月初已推送的
提交。今天两批提交新引入的 Clippy 告警有三处（`off_decision_all_wires_tests.rs:137,236` 的
`needless_borrows_for_generic_args`，`env_disable_thinking_tests.rs:199` 的 `type_complexity`），
另起一笔 `chore(lint)` 修掉。既有那批没有处理，等作者定；试跑时顺手改过的既有格式与 lint 已撤回。
