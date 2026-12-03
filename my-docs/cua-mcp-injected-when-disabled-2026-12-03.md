# CUA 关闭后仍注入 cua MCP 工具（客户端 bug）

**状态**：已定位，未修。2026-12-03 排查 64k 窗口模型 `ran out of room` 时发现。

## 现象

设置里 **Computer Use 处于「已关闭」**，但会话仍收到 `cua` MCP 的 40 个工具：

```
mcpNames: [ 'chrome-devtools', 'nuwax-openui', 'ask-question', 'cua' ]
mcp:cua=40tools/195293B          ← 195 KB，≈48.8k tokens，占 64k 窗口 80%
```

工具注入进去但 CUA 服务是 `disabled`，**既撑爆上下文窗口、又无法实际执行**。

## 日志证据

```
17:08:23.760 › [Features] MCP entry cua: registered
17:08:23.760 › [Cua] Synced cua in mcp_local_config: enabled=true
```

对应源码 `main/features/computer-use/computerUse.ts` 的
`syncCuaMcpConfig(enabled)`：`enabled=false` 时会 `setLocalMcpServer(MCP_SERVER_ID, null)`
移除条目，逻辑本身正确。问题在**调用方传了 `true`**。

## 根因

`ensureCuaOnBootUnlocked`（computerUse.ts:1376-1384）：

```rust
if (explicitDisabled || !readEnabled()) {    // 用户关闭了 CUA
    await syncCuaMcpConfig(true);            // ← 应为 false
    appliedConfigRevision = desiredConfigRevision();
    publishService("disabled");              // ← 服务确实标记为关闭
    return;
}
```

同一分支里，服务状态说 `disabled`，MCP 却按 `enabled=true` 注入，自相矛盾。

## 其余三处调用的性质

| 行 | 场景 | 判断 |
|---|---|---|
| 1336 | 用户确认启用后 | 正确 |
| 1414 | boot 完成，服务 `ready` | 正确 |
| **1380** | **用户关闭，服务 `disabled`** | **错误，应为 `false`** |
| 1432 | 权限缺失，服务 `waitingPermission` | 待确认：可能是故意保留工具以触发授权流程 |

## 建议修法

1. 1380 改为 `syncCuaMcpConfig(false)`（与 `publishService("disabled")` 一致）。
2. 1432 需要产品确认：权限缺失时是否值得保留 195 KB 的工具定义。若要保留，也应评估
   小窗口模型的容量后果；若不保留，同样改 `false`。
3. 回归：关闭 CUA 启动后，`mcp_local_config` 里不应有 `cua` 条目，会话的
   `tool schema budget breakdown` 里不应出现 `mcp:cua`。
