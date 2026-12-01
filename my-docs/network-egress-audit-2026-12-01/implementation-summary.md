# 外联修复实施总结（供评审）

- 日期：2026-12-02
- 依据：[spec.md](spec.md) / [plan.md](plan.md) / [tasks.md](tasks.md) / [report.md](report.md)
- 源码基线：`c82c29f77c` → 本轮 HEAD `7952229c53`
- 状态：代码与文档已落库并推送（gitea + origin 一致）；**运行时抓包验收未做**（需候选制品）

## 提交清单

| 提交 | 内容 |
|---|---|
| `eaf71db116` | 诊断与更新默认本地化，收窄默认外联面（批次 1+2） |
| `ece59a31e1` | npm 运行期不再下载，下载收进安装阶段（批次 3） |
| `ad240649d9` | 档位门卫与技能开关改用同一份会话 `models.d` 快照（评审 P2/P3） |
| `7952229c53` | 新增 `doctor --probe <url>`（替代"坏配置猜公网目标"） |

## 一、模型路由：三个入口补齐 `NUWAX_*` 环境层

审计复现：只有 `NUWAX_*` 时 `exec` 走网关，另外三个入口落回默认 `openai`。

| 入口 | 原实现 | 现实现 |
|---|---|---|
| `doctor` | `load_config` → `config_builder`（只转发 CLI 覆盖） | `config_builder_from_parsed_overrides` + `model_cli_overrides` |
| 独立 app-server | `--print-startup-config` 算了环境层；真实启动只传 `LaunchOverrides::from_cli` | 抽出 `startup_config::nuwax_launch_overrides`，展示与启动共用 |
| TUI 内嵌 app-server | `ConfigManager::load_non_project_config` 漏传 `env_seed_overrides` | 补齐（另三条加载路径本就传了） |

`-m` / `-c` / `--oss` 优先级不变（复用同一解析器）。

## 二、doctor 默认本地化

| 检查项 | 默认 | `--network-only` | 说明 |
|---|---|---|---|
| config / routing / auth / sandbox / terminal / git / state / disk | 保留 | 保留 | 本地 |
| `network.env`（代理环境与 macOS 系统代理） | **保留** | 保留 | 只读环境变量，不建连接 |
| 远端 HTTP / WebSocket / MCP | 跳过 | 探测 | 报告标注 `skipped: pass --network-only …` |
| `provider_reachability` | 跳过 | 探测有效端点 | 坏配置时不再回退公网 |
| `updates`（npm） | 本地（仅读版本缓存） | 本地 | `--check-updates` 才查询 |
| `--feedback`（内部） | 本地 | 与联网参数互斥 | 反馈附件只能本地 |

关键删除：`default_reachability_plan()`——它硬编码
`ProviderAuthReachabilityMode::Chatgpt` + `https://chatgpt.com/backend-api/`，
配置不可用时也发起公网探测。

## 三、默认值

- `check_for_update_on_startup`：`unwrap_or(true)` → `unwrap_or(false)`
- `[feedback] enabled`：`unwrap_or(true)` → `unwrap_or(false)`

显式 `true` 与托管 requirements 仍生效；`nuwax-harness update`、`feedback/save` 不变。

## 四、npm 边界

- `ensureBinary()`（两个启动器共用）：只查本地缓存，缺件抛错并给出
  `npm rebuild -g @nuwax-ai/nuwax-harness`（联网）或预置归档（离线）
- 下载与原子发布移入 `installBundle()`，只由 `postinstall` 调用
- 契约测试按新边界重写，13 项全过

## 五、`doctor --probe <url>`

替代"坏配置猜目标"的做法：不读配置、只探用户点名的那一个 URL。

- 仅 http/https；3xx 原样返回并标注 `redirect: not followed`
  （`new_without_redirects_or_request_logging`）
- 与 `--network-only` / `--check-updates` 互斥
- 坏配置的 `provider_reachability` 跳过态带 remediation 指向该命令

## 六、评审 P2/P3 修复

- **P2**：技能开关读会话快照、Rig 档位门卫读进程全局值，同一请求可能混用两版
  `models.d`。修法：`apply_user_overlay` 同时把 `[effort.<slug>]` 写进
  `supported_reasoning_levels`，经 `ModelBridgeOptions` / `RigCallContext` 传到门卫，
  门卫优先用会话快照，全局仅兜底。
- **P3**：文档原写"`$技能名` 或纯文本都会注入正文"，实测只有 `$` 前缀会
  （`skills/src/mentions.rs`）。改为三种情况对照表。

## 七、验证

| 项 | 结果 |
|---|---|
| `cargo check --workspace --all-targets` | rc=0 |
| doctor 定向测试（逐名与基线对比） | 基线 13 失败 / 现在 13 失败 / **0 新增** |
| 那 13 个 | 品牌重命名遗留（`Codex Doctor` → `Nuwax Harness Doctor`、`Codex.app` → `Nuwax.app`），改动前就失败 |
| npm 契约测试 | 13 passed / 0 failed |
| `codex-models-manager` overlay 测试 | 11 passed（含新增 2 项一致性用例） |
| `doctor --probe` 实测 | 6 种输入（有效/坏配置/不可达/非法 URL/非 http scheme/302）均符合预期 |

## 八、未做与风险

1. **运行时抓包验收未做**。`tasks.md` 的验收矩阵要求用候选 release + 真实 npm 包装器跑
   `probe.py` 容器实验（DNS/连接尝试/pcap）。当前只有代码层与单元/契约测试证据。
   需要先发版产出候选制品。
2. **默认 `doctor` 的退出码语义变化**：provider 不可达不再算 fail（因为不探测），
   从 1 变 0。依赖退出码判断网关连通性的脚本需改用 `--network-only`。已写入测试与文档。
3. **npm 形态不再"首次运行自动补下载"**：依赖该行为的部署需预置 bundle。
4. **`--probe` 是新增参数**，未做跨平台手工验证（只在 macOS 跑过）。
5. 13 个品牌漂移测试**未修**（超出本次范围）。如需修，是独立的品牌清理任务。

## 九、待评审确认

1. `network.env`（代理环境检查）保留在默认模式是否正确？我认为它纯本地、且漏掉会掩盖
   代理误配，但请确认。
2. `--probe` 与 `--network-only` 互斥、且 `--probe` 不跑本地诊断，是否符合预期？
   （备选：`--probe` 也带上本地诊断）
3. 默认 doctor 退出码变化是否需要保留一个兼容开关（例如
   `--fail-on-unreachable`）？
