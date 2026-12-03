# 让 tool_search 对自定义网关模型可用（结论：chat 协议下不可行）

**状态**：已定位到根因，**该路不通**。2026-12-03 排查 64k 窗口模型 `ran out of room` 时发现。

## 结论先行

`tool_search` 是 **hosted tool**（`ToolSpec::ToolSearch` 序列化为 `"type": "tool_search"`），
而 chat 协议的桥接层只把 `"function"` / `"custom"` 转成工具定义：

```rust
// codex-rust-rig-bridge/src/request_tools.rs:217
if !matches!(tool["type"].as_str(), Some("function") | Some("custom")) {
    // hosted tool：chat 协议不发送
    return Ok(());
}
```

所以走 `wire_api = "chat"` 的网关（vLLM / 多数国内模型）**根本收不到 tool_search 工具**，
被延迟的工具既不在请求里、也无法被发现——**开启后工具会静默消失**。

Responses / Anthropic 协议不受影响（hosted tools 有其通道）。

## 排查过程（供后人省时间）

1. `supports_search_tool` 对未知模型硬编码 `false`（`models-manager/src/model_info.rs:319`、
   `vendor_catalog.rs:593`），与同文件里图像能力的乐观默认（`supports_image_detail_original: true`）
   不一致。
2. `NUWAX_TOOL_SEARCH=true` 静默无效：`to_models_manager_config` 传的是
   `(!self.tool_search_enabled).then_some(false)`，**"显式 true" 与 "未设置" 都变成 `None`**，
   下游只处理 `Some(false)`。
3. 允许显式开启后，`search_exposure` 的三个条件**全部满足**：
   ```
   supports_search=true  policy_allows=true
   deferred_with_search_info=["multi_agent_v1spawn_agent", ...]
   ```
4. `tool_search` 成功注册且 `exposure=Direct`：
   ```
   tool search appended to registry  registered=true  exposure=Some("Direct")
   ```
5. 最终 spec 列表里也有它：
   ```
   model visible specs  spec_count=8  has_tool_search=true
   ```
6. **但实际请求只有 7 个工具**——卡在第 5 步之后的协议转换，即上面那段代码。

## `Stage::Removed` 的真实含义

`Feature::ToolSearch` 标 `Removed` 只影响实验菜单展示，不阻止启用。真正的原因是：
**在 chat 协议上这条链路不完整**。

## 现状与替代方案

当前工具占用（cua 关闭后）：`total_tools=50  total_tool_bytes=60150`（约 15k tokens）。

| 方案 | 可行性 |
|---|---|
| tool_search（按需加载） | ✗ chat 协议不支持 |
| **`enabled_tools` / `disabled_tools` 过滤 MCP 工具** | ✓ 代码已支持（`codex-mcp/src/tools.rs:73`），需确认 ACP 是否透传 |
| 减少 MCP 数量 | ✓ 立即可用 |
| 换大窗口模型 | ✓ 立即可用 |
| **分块写大文件提示词** | ✓ 已实现（见 `prompt-large-files.md`），解决输出截断 |

## 如果将来要做

前提是先解决协议层：让 chat 桥把 `tool_search` 作为 **function 工具**发送
（而不是 hosted tool），并为延迟工具生成可被 BM25 搜索的元数据。这是产品级改动，
需要同时验证模型能否正确调用它。在此之前不建议打开 `supports_search_tool`。
