# 外联核查进度

- 本机为 macOS ARM64、OrbStack。默认工具权限访问 Docker socket 受限，批准的独立 Docker 调用成功。宿主 BPF 只允许 root，改为在无公网路由的 Linux 容器内抓 pcap 并记录网络系统调用。
- 核验 npm 发布元数据、OSS 平台制品和归档内三项 SHA256SUMS。抓包制品为 Linux ARM64 musl 0.18.79。
- TOML、环境变量与补充诊断/反馈场景已完成。环境变量入口另在非临时 home 复测。第一轮 TUI 被登录引导拦下，未计入成功对话。
- 已保存源码盘点、抓包复现代码、原始证据和部署建议。产品代码未改动。

方案评审准备完成。追加 Spec、Plan 与 Tasks。核对了独立 app-server、TUI 账号读取和 doctor 三条配置接线，以及本地反馈保存触发诊断的调用路径。
