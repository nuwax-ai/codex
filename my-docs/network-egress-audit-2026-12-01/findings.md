# 外联核查记录

- 自定义 provider 的正常对话链未发现向 OpenAI 发独立 moderation 请求。Analytics 缺省关闭，Statsig 导出在 fork 中被禁用。Guardian 的非第一方审核默认用活跃模型。
- 正常 npm 形态 TUI 的版本检查会发起 npm 域名查询，关启动更新只覆盖 TUI。完整 doctor 仍查询 npm，配置错误或 NUWAX 环境 provider 未正确进入 doctor 时会探测 ChatGPT。
- 用户明确提交反馈时，默认会尝试 Sentry 上传。`[feedback] enabled = false` 会拒绝上传。
- 详细触发条件、隔离实验、差异与部署基线见 [report.md](report.md)。
