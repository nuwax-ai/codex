# 当前收尾路线图（2026-10-23 正式发布收口）

目标：通过环境变量使用国内/自定义模型，支持 OpenAI Chat、OpenAI Responses、
Anthropic Messages，并保留绕过 rig 的上游原生 Responses 入口。
日常路径是 Linux/容器 app-server + ACP；Windows 已按用户决定纳入支持范围，
其 legacy 删除限制按“B+警告”接受，不重新立项重写 Windows 沙箱。

源码差异索引：[FORK.md](FORK.md)。连续事实台账：
[§6.55 起](rig-production-completion-2026-10-10/claude-rig-final-acceptance-2026-10-18.md)。
本轮复审：[晚间复审](rig-production-completion-2026-10-10/codex-review-2026-10-22-late-audit.md)。
此表取代旧路线图中“尚未push/进行中/待拍板”等过期状态，历史收据仍保留。

组织包安装入口：`npm install -g @nuwax-ai/nuwax-harness`；当前 `latest`＝**0.18.17**、
`beta`＝**0.18.18-beta.1**（2026-10-23 双通道发布并隔离安装实测，`--version` 只输出
裸版本号）。0.18.16/0.18.17-beta.1 曾带托管守护安装解析缺陷，已由 0.18.17 修复取代；
分诊与收据见台账 §6.61。
[组织包记录](rig-production-completion-2026-10-10/nuwax-harness-npm-scope-2026-10-23.md)。

## 1. 已完成的核心能力

| 使用路径 | 配置 | 状态 |
| --- | --- | --- |
| 国内/自定义 OpenAI Chat | `NUWAX_WIRE_API=chat`，默认 rig | 已实现，有真实工具/图片/取消/恢复证据 |
| 国内/自定义 Anthropic | `NUWAX_WIRE_API=anthropic`，默认 rig | 已实现，实际能力仍取决于模型/网关 |
| 自定义 Responses 经 rig | `NUWAX_WIRE_API=responses`，默认 rig | 已实现，同协议透传及 cap/usage 合同在册 |
| 官方兼容 GPT/中转站走原生 Responses | `NUWAX_WIRE_API=responses` + `NUWAX_BRIDGE=native` | 已实现；真实子进程 fixture 已证明绕过桥，不是待开发开关 |

四条路径共同配置 `NUWAX_BASE_URL`、`NUWAX_API_KEY`、`NUWAX_MODEL`；
原生模式只允许 Responses，`native + chat/anthropic` 启动失败，不静默忽略。
显式 CLI/config provider 优先于 NUWAX 临时 provider；ACP 自有 CODEX_* 入口边界见下。

main@342ed69a1 已通过 merge a5b25b043 集成并随晚间批次推送。
复审输入 origin/test=850a87390；Rust1.99.1、V8152.2.0、rig0.44.0、genai0.7.0。
验收期间冻结这些版本，不再同步新的 main 或升级 rig。
（注：以上是 2026-10-23 收口快照。其后 2026-10-26 已解冻并升到 rig 0.45.0、
2026-11-03 又并入 origin/main@7ee5efad4a 的 529 个提交；当前版本以 Cargo.lock 与
[FORK.md](../FORK.md) 为准。）

已完成证据包括：三协议实网9用例、ACP工作流12/12、rcoder容器3/3；
这些二进制绑定 a5b25b043，不扩大为后续全部提交/全部厂商均已实网。
前轮1350协议等合同、365运行时/存储、晚间215定向合同分别以各自源码/参数为准。
215轮使用 justfile 的Unix 8MiB测试栈，不能把标准配方复跑写成默认2MiB也全过。

## 2. 收尾验收状态

1. **Codex复审修复已推送。** `8ed1cbfbd` 修正provider字段、doctor、V8缓存、
   Linux隔离退化、Rust1.99 lint及TUI旧接口。定向证据见晚间复审记录，不再安排同一轮开发。
2. **ACP部署入口已补齐并验收。** `CODEX_BRIDGE=rig|native|genai` 进入实际provider
   config；默认仍由Codex选择rig。标题隐藏线程遗漏provider定义的真实缺陷已修，
   保留wire/bridge/headers/query及活动模型。四组真实ACP子进程fixture **28/28**，
   包括三协议默认rig及native Responses；每组标题、工具图片、usage、取消、压缩、冷恢复通过。
   三rig组各9条capture与实际HTTP body逐字节相等，native组9次HTTP/0条rig capture。
3. **GLM原生Responses实网已通过。** 用户选择现有GLM；`GLM-5.3-Flash` 四场景
   **4/4**（文本、真实工具、跨进程恢复、ACP取消后继续），共 **7/16** 次请求，
   denied/active/rig capture均为0，所有owned进程清理通过。未把GLM扩大为官方GPT已验。
4. **旧 Core CI 已结束，Bazel 成功、三条 nextest 红，保留真实红项。**
   [run39774635523](https://github.com/nuwax-ai/codex/actions/runs/39774635523) 绑定 `8ed1cbfbd`：
   Ubuntu `23518 run / 23515 passed / 3 failed / 49 skipped`；Windows
   `22296 run / 22286 passed / 9 failed / 1 timed out / 138 skipped`；macOS
   `23452 run / 23448 passed (30 slow) / 3 failed / 1 timed out / 72 skipped`。
   TUI 显式无沙箱 profile 绕过确认是真实产品回归，`15283cc98` 修复，权限模块 49/49；
   child 场景的 recorder 污染与 cleanup 缺少 MCP ready 前置由 `5191723db` 修 fixture，
   相关 6/6；共享支持库最终 54/54，后续 Matrix64 + cap1 本机 65/65，无重试。
   本机结果不冒称 Windows Rust 已跑，未把其余 Windows 首败统称环境问题。
   macOS board 的2vs3与原fixture缺少final处理屏障一致，`105fb7f9a`保留原断言加精确栅栏，单次2/2；
   PTY红停在高fd前置EMFILE，未到fallback断言，原码本机1/1不反推host确切cap；
   daemon外层60s超时仍未定。strict-review的Win终态等待失败没有执行HTTP模型字段断言，
   Ubuntu/Mac通过不抵销Win失败。旧CI红不被定向绿覆盖。
   test-only 跟进 `519d43824`、`105fb7f9a`位于发布tag之后，不改变其源码绑定。
5. **v0.18.14 已正式发布。** 原 v0.18.13 Release 主动取消、从未发布，tag 保留；
   正式 tag 绑定 `f82730975`，
   [Release39792664843](https://github.com/nuwax-ai/codex/actions/runs/39792664843) attempt1 **10/10 jobs success**。
   GitHub 七归档公开、OSS7/7、npm `nuwax-codex@0.18.14` / latest 均已验证。
   Mac ARM默认/显式home、Linux和Windows显式CODEX_HOME的隔离安装与实际App Server RPC通过；
   Intel CI制品经
   Rosetta实际V8/stdio/home RPC通过，不冒称物理Intel宿主。Mac正式host stdio1/1，
   正式npm主程序绑定的ACP四协议/桥路径 **28/28**。
   完整制品/首败边界见[0.18.14记录](rig-production-completion-2026-10-10/nuwax-harness-release-0.18.14.md)。
   [最终机器收据](rig-production-completion-2026-10-10/receipts/2026-10-23-harness-release.json)保留各平台范围与实际绑定。

6. **v0.18.16/v0.18.17-beta.1 与 --version 消费方回归已分诊修复(2026-10-23)。**
   用户指令 `--version` 只输出裸版本号后,tag v0.18.16/v0.18.17-beta.1 指向 `1f4693238`。
   CI run `39907762742` 分诊:断言回归与 daemon `parse_codex_version` 由
   `2cab1f686`/`d25311302` 修复(sandbox_cloud_config、app_server_daemon_package 4腿、
   prompt_cache_key 2腿,均有本机红转绿收据);subagent_notifications 2腿为 5191723db
   记录隔离暴露的存量 masked matcher(v1 命名空间无收件信封,内容判别不可行),
   登记为已知红待 fixture 原语;Windows 腿为 rustc 编译期 OOM,非测试红。
   **0.18.16/0.18.17-beta.1 制品的托管守护安装路径已知失败**(裸版本号+旧解析器),
   TUI 自启守护不受影响;由含 `d25311302` 的后续 tag supersede。详见台账 §6.61。

详见[收尾记录](rig-production-completion-2026-10-10/codex-core-closure-2026-10-22.md)。
模型接入能力已经收敛；本轮发现的确认回归已修，不再安排一轮泛化开发。
正式交付已完成，剩余仅按真实需求维护已登记的平台边界；
未定性项保持可见，不扩大为重写平台后端。未来换成官方GPT或具体中转站时，用该端点补窄验收，
无需为尚未提供的端点继续实现一套传输。

## 3. 构建与平台边界

- **#24已完成主要配方**：预取脚本、清单校验、Linux断网暖缓存release构建8m28s、
  Windows目标的archive/binding校验与env落盘均已有收据。action共用脚本是可选维护项，
  不作为模型接入收口门。本轮补共享缓存并发、相对路径及shell导出回归，8/8通过。
- **#53已结束**：旧head29e7e59d5的M1 mac job119602236907于05:48:01Z成功。
  不因旧“执行次数0”再发一手，不把旧成功用于新main。
- **Linux O2/O3/O4**：O3仅在fresh netns+fresh proc时按窄静态名单判缺席。
  d88ffb3d4已把/proc/self、thread-self、net及后代deny统一改为明确Fatal；
  这关闭的是静默失效，不能称实现了任意per-pid路径的可运行拒绝。
  O2晚轮只证明初始缺席，复审发现可重建、挂载覆盖与宿主devpts实例可见，现已
  以恶意重建及hostPTY sentinel生产helper探针复验修正。仅特殊deny分支禁用新PTY，
  普通私有PTY与授权shm写入仍可用；不能沿用“241/241所以安全等价”的旧理由。
- **Windows**：proxy/TLS两包及本轮TUI测试接口定向编译已通过；UDS实机10/10，runner需后续CI。
  三个legacy慢腿实机亚秒级通过。write-delete限制已接受并加WARNING，测试保持红，
  不放宽断言；elevated runner pipe没有解决，但按用户范围不继续扩修。
  本手 hosted CI 的十项非通过见发布记录；不在个人 Windows 验机追加全 workspace 测试。
- 用户已于2026-10-22授权正式tag/CI/npm发布；本次交付主名nuwax-harness、
  默认数据.nuwax-harness（无旧目录兼容/迁移），npm组织包改为@nuwax-ai/nuwax-harness。
  发布前home12/12、npm安装合同12/12、七目标打包合同4/4、改名后ACP14/14通过，
  最终发布状态以tag/Release工作流/npm registry实际结果为准。
  不为收尾新增Files/PDF、多模态输出或泛化厂商私有API支持。

## 3.1 暂缓事项

- **rig 0.47.1 升级**（2026-12-01 决定暂缓）：代码侧已验证安全（桥 282 项测试通过），
  阻塞点是 CI 每台 runner 的离线 vendor 目录需要先按新 lockfile 刷新。评估、验证证据、
  两个顺带修掉的 CI 脚本缺陷和重启步骤见
  [rig-upgrade-0.47.1-2026-12-01.md](rig-upgrade-0.47.1-2026-12-01.md)。

## 3.2 进行中：Qwen4 关闭思考（2026-12-04 定稿）

- **背景**：`qwen4-35b-a3b` 报 `unsupported reasoning_effort value: 'none'`。同
  部署两层校验词表互斥（外层只认 none/minimal/…，模型模板只认 xhigh/high/low/off），
  没有任何 `reasoning_effort` 值能表达"关闭"。
- **方案**：P0 平台走 Vendor default（省略字段，不发版）；P1 引擎 + ACP 增加
  `thinking_off`（首版只支持 `chat_template_kwargs`，按模型绑定）；P2 网关若能改优先修。
  不做 400 自愈、不按模型名全局映射、不把"省略后 200"记成已关闭。
- 完整行为契约、实施清单、验收判据与发布顺序见
  [qwen4-thinking-off-2026-12-04.md](qwen4-thinking-off-2026-12-04.md)。

## 3.3 下一阶段规划：思考控制三轴分离 + rig 方言试点 + rig 0.47.1（2026-12-04）

- **rig 0.47.2（2026-12-04 已本地完成）**：0.47.1/0.47.2 对 rig-core 仅目录刷新 + 版本号
  （源码 `diff -r` 一致）；随下个引擎版本（≥0.18.86）发布，CI 侧需先刷各 runner vendor。
- **三轴分离（2026-12-04 引擎侧已完成）**：`reasoning_effort_levels`（允许档位）/
  `reasoning_can_disable`（能否关）/ `thinking_off`（怎么编码关闭）三个独立事实；
  解析顺序 显式 > 机制 > 目录 toggle > false。待 ACP 接线。
- **MiMo Chat 类型化试点**：降优先级——2026-12-04 真实网关实测 MiMo 走默认路径
  （目录 toggle + `reasoning_effort:"none"`）已可关闭，三种关闭写法均生效；试点只剩语义收益。
  若做：`chat_dialect = "xiaomimimo"`，只把 reasoning 交给 rig 类型化通道；该方言
  `output_cap=Legacy`，不触发 `OutputCapRename`。
- **三轴分离已真实验证**：Qwen4 / MiMo（chat + anthropic）/ GLM 回归共 11 个用例，
  矩阵见规划文档"实施进展"。
- 方案、改动面、验收与待拍板项见
  [thinking-control-axes-rig-plan-2026-12-04.md](thinking-control-axes-rig-plan-2026-12-04.md)。

## 3.4 规划：思考控制环境变量面板 + body 层 Overlay 泛化（2026-12-04）

- 抓包实证 nuwaxcode / opencode 对自定义 qwen 路由均**不发 reasoning 字段**、忽略关闭变量，
  "能用"靠部署默认关；harness 的 `thinking_off` 是唯一显式关闭。
- 用户决策：**无元数据的模型默认省略**（不做任何参数设置），只有显式环境变量才改写；
  不新增 `omit`/`CAN_DISABLE`/`CHAT_REASONING_MODE`（与现有变量重叠），只补
  `NUWAX_THINKING_OFF_STYLE`（原 `NUWAX_THINKING_OFF`，改名）的引擎侧种子；`thinking_off` 泛化为 body 层 Overlay（首版加
  `thinking_type`）；ACP 撤掉自动推导。
  见 [reasoning-control-env-plan-2026-12-04.md](reasoning-control-env-plan-2026-12-04.md)。

## 4. 收工条件

核心模型能力、实际部署入口与 v0.18.14 正式发布均已完成；公开包已在 Mac ARM、Linux、
Windows 隔离安装并执行真实初始化，发布制品ACP28/28。达到本轮交付收工条件，不再安排新一轮主线开发。
旧完整 workspace 三条 nextest 未全绿与 Windows/协议限制继续明示，后续按真实复现维护。
不把缓存优化、尚无需求的供应商扩展或已接受的平台局限重新包装为一长串必做任务。
