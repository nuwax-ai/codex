# 技能「主动加载」缺失分析与修复方案（v2，已按评审修正）

- 日期：2026-12-01
- 仓库：nuwax-ai/codex（fork of openai/codex），基线 `df6979ddbd`
- v1 曾错误地判断「B 只需放开 `tools_enabled`」，经评审在路由层证伪，见 §6

## 1. 现象

用 nuwax-harness 跑自定义 provider 的国产模型时，本地磁盘技能
（`.codex/skills/`、`~/.agents/skills/`）不会像 Claude Code 的 `Skill` 工具那样
被工具调用加载，而是模型自己用 `exec_command` 去 `cat` `SKILL.md`。

## 2. 实测证据

### 2.1 我方捕获（自定义 provider、项目级 `demo-skill`）

工具列表 13 个，**无任何 `skills.*`**：
```
exec_command, write_stdin, request_user_input, apply_patch, view_image,
multi_agent_v1__*, get_goal, create_goal
```

提示中的技能段落只有索引，无使用说明：
```
<skills_instructions>
## Skills
A skill is a set of local instructions to follow that is stored in a `SKILL.md` file.
### Skill roots
- `r0` = <cwd>/.codex/skills
- `r1` = ~/.agents/skills
- `r2` = $CODEX_HOME/skills/.system
### Available skills
- demo-skill: 演示技能… (file: r0/demo-skill/SKILL.md)
```
关键词检查：`Trigger rules` / `progressive disclosure` / `How to use` /
`skills.read` / `skills.list` 全部缺失。

### 2.2 评审方捕获（同一自定义 provider，三组对照）

| 配置 | 结果 |
|---|---|
| 默认（字段未设） | 只列技能索引 |
| 显式 `false` | 只列技能索引 |
| 通过 `model_catalog_json` 设为 `true` | 出现 `### How to use skills` 与 Trigger rules |

且 **`false` 时显式输入 `$skill` 仍会注入正文** —— 见 §4.2 的代码确认。

## 3. 根因

### 3.1 第一层：`skills.*` 工具对本地技能不可用（三重阻断）

不注册只是表象，路由层还有两道独立阻断。三处都需解决才谈得上「给本地技能一个读取工具」：

1. **注册条件**：`ext/skills/src/tools/mod.rs:69` 在 `!step_state.tools_enabled` 时直接
   返回空；`tools_enabled`（`ext/skills/src/preparation.rs:49`）只覆盖
   云技能 / 能力包（capability roots）/ discovery_v2。
2. **目录隔离**：`ext/skills/src/step_state.rs:14` 中 `catalog: SkillStepCatalog`
   （云 + executor 合并）与 `host_catalog: Option<SkillCatalog>` **分开存放**；
   工具的 list/read 面向前者。
3. **别名与来源**：
   - `ext/skills/src/aliases.rs:110` `SkillCatalogAliases::resolve` 对
     `SkillSourceKind::Host | Custom(_) | None` **直接返回 None** —— 提示里的
     `r0/...` 是给模型展开成文件路径用的，不是工具可解析的包定位符。
   - `ext/skills/src/tools/mod.rs:331` `SkillToolAuthority::from_authority` 对
     `SkillSourceKind::Host` 返回 `None`，即 Host 技能没有工具 authority；
     `ReadTool` 只有 Cloud / Executor 两条分发路径。
4. **provider 能力边界**：`ext/skills/src/provider/host.rs:51` 的 `read` 只接受
   `SkillReadContext::Host { host_snapshot }`，当前只认已发现技能的 `SKILL.md`。

> 注：`ext/skills/src/extension.rs:593` 确实已在生产接线
> `with_host_provider(HostSkillProvider)`，但该 provider 仅供目录渲染/正文注入的既有
> 路径使用，**不构成工具路由**。v1 把它误判为「B 几乎只改一个条件」。

### 3.2 第二层：技能使用说明默认不注入

- `ext/skills/src/world_state_catalogs.rs:113`：`include_usage =
  input.model_info.include_skills_usage_instructions`
- `protocol/src/openai_models.rs:455`：字段为 `#[serde(default)]` = **false**
  （对比 `include_apps_usage_instructions` 是 `default_true`）
- `ext/skills/src/catalog_delta.rs:339` 仅在 `include_usage == true` 时调用
  `AvailableSkillsInstructions::from_skill_lines(..., include_usage)`，把
  `SKILL_MODEL_USE`（Trigger rules / progressive disclosure / 不委托子 agent 等）拼进提示
- 生产代码中**没有任何位置**把它赋 `true`；`models-manager/src/vendor_catalog.rs:498`
  与 `models-manager/src/model_info.rs:290` 都是**显式 `false` 字面量**，因此
  「改 serde 反序列化默认值」**覆盖不到**这两条构造路径（v1 的备选方案错误，已删）
- 内置 `models-manager/models.json` 中 `gpt-5.5` 已是 `true`

### 3.3 归属

`tools_enabled` 的 step_store 版本来自上游 PR `9b865ab31e`（#55357），
`include_skills_usage_instructions` 默认 false 亦为上游现状。即 codex 原设计为
「详细技能指令按模型清单能力下发」，对官方模型无影响，对国产模型场景构成缺陷。

## 4. 方案（首期只做 A）

### 4.1 A：让目标模型收到技能使用说明

**推荐做法：用现有配置，不改代码默认值。**

通过 `model_catalog_json`（`config/src/config_toml.rs:467`，指向一份 JSON 模型目录，
启动时应用）为目标自定义 provider 的模型设置
`"include_skills_usage_instructions": true`。

理由：
- vendor / unknown 构造器是显式 `false` 字面量，改 serde 默认值无效
- 内置 `gpt-5.5` 已用同一机制设为 `true`，说明这是被支持的官方路径
- 作用域可控，不影响官方模型

若后续要「默认给国产模型开启」，再单独评估是否修改那两个构造器（影响面更大，
需与上游行为保持一致的讨论）。

### 4.2 A 的价值边界（重要）

代码确认（`ext/skills/src/host_prompt.rs:69` `load_skill_prompts`）：对**显式提及**的
技能（`$SkillName` 或纯文本点名 → `mentioned_skills`），直接读取 `contents` 并生成
含正文的 `SkillInstructions` fragment，**不依赖** `include_skills_usage_instructions`。

因此 A 补的是：
- **隐式选择**：任务匹配描述时该不该用技能（Trigger rules）
- **使用方式**：必须完整读 `SKILL.md`、references/ 挑选读、scripts/ 优先复用、
  不得把读取/总结委托给子 agent

**A 不保证**模型一定遵守；需要对照实测（见 §5）。

### 4.3 B：暂不做，若要做需按完整功能设计

初判「放开 `tools_enabled` 即可」已证伪：即使注册，别名解析与 authority 分发都会
把 Host 挡掉（§3.1 的 2/3/4）。要做需一并解决：

1. `tools/mod.rs:331` 增加 Host authority（并定义其 selector 语义）
2. `aliases.rs:110` 支持 Host 别名解析（或改用绝对路径入参）
3. `ReadTool` 增加 Host 分发路径，接到 `HostSkillProvider`
4. `step_state.rs` 的 `host_catalog` 与 `catalog` 统一到工具可见的数据视图
5. `provider/host.rs` 扩展读取范围（当前仅已发现技能的 `SKILL.md`）
6. 提示文案同步：短路径（`r0/...`）与绝对路径两种写法都要指向实际支持的读取方式
7. 文件访问边界与显式调用策略（安全面）

验收要求：**假模型发出真实工具调用并断言返回正文**，仅断言工具已注册不算通过。

## 5. 验证计划（A）

1. 配置层：为目标 provider 写 `model_catalog_json`，确认启动后该字段为 true
2. 请求层：同一自定义 provider 捕获请求，确认出现 `### How to use skills` 与 Trigger rules
3. 行为层（关键，两组任务对照）：
   - **匹配任务**（任务描述明显命中某技能）：观察模型是否先读 `SKILL.md` 再动手
   - **无关任务**：观察是否跳过读取（验证不会过度触发）
4. 回归：官方模型路径不受影响（未配置 `model_catalog_json` 时行为与现状一致）

## 6. 评审修正记录（v1 → v2）

| 项 | v1 判断 | 实际 | 修正 |
|---|---|---|---|
| B 成本 | 「host provider 已接线 + `SkillLocator` 支持 `r0`，只需改 `tools_enabled`」 | 别名解析、authority、ReadTool 分发三处独立阻断 | 删除「一行改动」结论；B 改为完整功能设计 |
| A 备选 | 「把 serde 默认值改 true」 | vendor/unknown 构造器显式 `false`，改默认值覆盖不到 | 删除该备选，改用 `model_catalog_json` |
| A 价值 | 表述为「让模型知道怎么用技能」 | 显式提及本就会注入正文；A 补的是隐式选择与读取指引 | 补充价值边界说明 |

**判断失误的方法论教训**：v1 只验证了「类型层能识别 Host」（`SkillLocator`）与
「provider 存在」（`HostSkillProvider`），未追工具的实际分发路径
（`SkillToolAuthority` → `ReadTool` match）与别名解析实现，把"类型支持"误当成
"路由支持"。后续评估工具可用性时，必须以「一次真实调用能否走通全链路」为准，
并优先用假模型发出真实工具调用来验收。
