# 让 tool_search 对自定义网关模型可用（待开发）

**状态**：已定位，未开始。2026-12-03 排查 64k 窗口模型报 `ran out of room` 时发现。

## 背景

`qwen3.8-27b`（64k 窗口，自定义 vLLM 网关）在第一句话就失败。根因不是配置也不是压缩：

```
tool schema budget breakdown
  total_tools=90  total_tool_bytes=255443
  mcp:cua=40tools/195293B      ← 单个 MCP 占 195 KB ≈ 48.8k tokens
  mcp:chrome_devtools=30tools/25382B
  builtin=16tools/18877B
  mcp:nuwax_openui=3tools/11648B
  mcp:ask_question=1tools/4243B

wire request exceeded the model context budget
  estimate_tokens=76925  wire_bytes=307700  context_window_tokens=Some(60800)
```

90 个工具的完整 schema 是 255 KB，超过 60.8k 可用窗口。`tool_search`（按需加载工具）本来
就是为这种场景设计的，但对自定义模型不生效。

## 为什么现在不生效

### 1. 能力位硬编码，且与同类默认不一致

`models-manager/src/model_info.rs:319`（未知模型兜底）与
`models-manager/src/vendor_catalog.rs:593`（vendor 目录）都是：

```rust
supports_search_tool: false,
```

同一结构体上方 10 行，图像能力却是乐观默认，并写明了理由：

```rust
// Fork (nuwax-codex): an unknown model is treated as image-capable,
// ... instead of hiding the capability behind a catalog entry the user
// cannot write for a vendor model.
supports_image_detail_original: true,
```

同样的"未知模型"场景用了相反的默认值，`supports_search_tool` 一侧没有说明。

### 2. `NUWAX_TOOL_SEARCH=true` 静默无效

- `resolve_tool_search_enabled` 默认 `true`
- `to_models_manager_config` 传的是 `(!self.tool_search_enabled).then_some(false)`，
  即显式 `false` 才传 `Some(false)`，**"显式 true" 与 "未设置" 无法区分**（都是 `None`）
- `model_info.rs` 只处理 `Some(false)`，于是"开启"没有任何效果，也没有告警

这违反 `AGENTS.md` 的 Fail Fast 约定。

### 3. 放开能力位后链路断在注册处（实测）

试过 `match config.tool_search_enabled { Some(v) => model.supports_search_tool = v }`：

```
未设置            → tools=12
TOOL_SEARCH=true  → tools=7     ← 5 个工具变 Deferred 从请求中消失
```

`tool_search` 工具本身**没有注册**，模型既看不到那 5 个工具、也无法搜索发现它们。
加了 `tool_search_registerable`（模型声明 + policy 允许才 defer）仍无效，说明断点在
`core/src/tools/spec_plan.rs` 的 `search_exposure` 注册链路，尚未定位完。

## 开发清单

| # | 内容 | 位置 |
|---|---|---|
| 1 | 放开默认值：未知模型可配置（参照 `supports_image_detail_original` 的先例） | `models-manager/src/model_info.rs`、`vendor_catalog.rs` |
| 2 | 让 `tool_search_enabled` 的"显式 true"能传下去（保留显式性，别只传 `Some(false)`） | `core/src/config/mod.rs::to_models_manager_config` |
| 3 | 修通 `search_exposure` → `append_tool_search_executor` 的注册（工具变 Deferred 时 `tool_search` 必须存在） | `core/src/tools/spec_plan.rs` |
| 4 | 加保护：`tool_search` 不可注册时**不得**把工具标为 Deferred（否则工具静默消失） | 同上 |
| 5 | 端到端验证：模型经 `tool_search` 搜到 cua 工具并成功调用 | 复验脚本 |
| 6 | 不支持时给出明确告警，替代当前的静默 | `models-manager/src/model_info.rs` |

## 参考：`search_info` 不需要额外元数据

`ToolExecutor::search_info()` 有默认实现，从 name/description/parameters 自动派生：

```rust
fn search_info(&self) -> Option<ToolSearchInfo> {
    self.spec().into()   // from_tool_spec
}
```

`multi_agent` 等工具还显式提供了带关键词的实现。所以"自定义 MCP 缺元数据"这一条不成立。

## 与 `Stage::Removed` 的关系

`tool_search` 与 `tool_search_always_defer_mcp_tools` 都标了 `Stage::Removed`。该标记只影响
实验菜单是否展示，**不阻止启用**。真实原因是上面三条：默认值、显式性、注册链路。
这意味着它是"没做完所以标移除"，而不是"决定不要"。
