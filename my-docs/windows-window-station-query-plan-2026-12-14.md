# Windows 私有桌面窗口站查询改进方案

状态为已实施、未发版，待 Codex 复审。优先级 P3。评审基线为 test 分支 dac48eacf2，相关实现随 f0a81ea88f 发布于 0.18.88。
实施记录与证据见 [windows-window-station-query-2026-12-14/](windows-window-station-query-2026-12-14/)。

## 目标与边界

仅维护 fork 在 Windows 私有桌面启动路径引入的窗口站名称查询。正常调用仍使用当前进程实际窗口站，缓冲区不足时恢复查询，最终失败时提供可定位的诊断。保留 0.18.88 的 WinSta0 兼容回退，避免本次小修扩大启动失败的影响面。这项取舍仍有局限，非交互会话里回退到 WinSta0 可能导致子进程初始化失败。

按用户决定，上游继承问题跟随上游。排除只读与 workspace-write 删除权限、令牌和 ACL、elevated 账号与管道、默认沙箱策略、Linux userns。无须改动模型、ACP、安装程序或发布配置。

## 现状与设计依据

- [desktop.rs](../codex-rs/windows-sandbox-rs/src/desktop.rs) 中的 current_window_station_name 使用 256 个 u16。读取失败统一返回 None，launch_desktop_name 随即使用 WinSta0。当前没有长名称导致故障的真机证据，本项属于边界加固。
- [GetProcessWindowStation](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getprocesswindowstation) 返回空句柄表示调用失败，不能据此推断进程处于交互桌面。
- [GetUserObjectInformationW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getuserobjectinformationw) 的 nLength 和 lpnLengthNeeded 都以字节计。容量不足时调用失败，返回所需字节数。

## 实施步骤

1. 在 desktop.rs 内将查询结果改成可保留错误上下文的 Result。分别标识获取窗口站、读取 UOI_NAME 和校验返回值三个阶段。Win32 调用失败后立即保存错误码，再做格式化或日志操作。窗口站句柄由系统管理。保持现有 FFI 范围和私有桌面句柄的 RAII 生命周期。
2. 保留首次 256 个 u16 的读取。失败且所需字节数确实大于当前容量时，校验长度后按需扩容，使用同一窗口站句柄再读一次。第二次失败直接进入诊断路径。长度换算和分配要可失败，异常长度不得触发无限重试、整数截断或无界分配。成功时只解析有效范围内的 UTF-16 名称，校验终止符和空名称。
3. 让 LaunchDesktop::prepare 和 open_private 共用同一套查询与回退处理。查询成功时使用实际名称拼接 lpDesktop，保留私有桌面名校验和末尾 NUL。最终失败时仅记录一次警告，再沿用 WinSta0 与同一个私有桌面名。不得改用默认桌面、空 lpDesktop 或无沙箱执行。
4. 诊断包含失败阶段、可用的 Win32 错误码、已提供和所需字节数、回退目标。避免输出命令、完整环境、用户名或凭据。优先复用 [logging.rs](../codex-rs/windows-sandbox-rs/src/logging.rs)。注意 open_private 没有日志目录参数，需验证这条路径的警告确实可见。避免把日志写到协议 stdout。无需新增环境变量或公共配置。
5. 更新 [FORK.md](../FORK.md) §10 的当前行为，§8 保留 0.18.88 的历史记录。若增加用户可见的排查说明，同步 [NUWAX-HARNESS.md](../NUWAX-HARNESS.md) §6。只描述已完成验证的场景。

## 验收

在 [desktop_tests.rs](../codex-rs/windows-sandbox-rs/src/desktop_tests.rs) 保留现有实际桌面测试。读取与扩容部分做成可注入读取结果的小函数（`station_name_with`），覆盖下表。模拟长名称即可，避免为单元测试改动真实窗口站。

| 场景 | 预期结果 |
|---|---|
| WinSta0、服务窗口站、合法 Unicode 名称 | 原样拼接，正常路径仅查询一次，无警告 |
| 首次需要超过 512 字节，第二次成功 | 容量单位正确，完整名称，恰好两次读取，无回退 |
| 空句柄、访问拒绝、第二次仍失败 | 错误阶段与错误码可核对，只有一次回退警告 |
| 异常长度、空名称、缺少终止符 | 无 panic、无越界、有限次查询，诊断可识别 |
| 创建和重新打开同一私有桌面 | 两入口生成相同的、以 NUL 结尾的启动名称 |

在 Windows 原生 Rust 环境进入 codex-rs，先跑定向测试，再跑整个 crate。确认定向过滤器命中了实际测试，保留完整套件的失败清单并用基线复核。

~~~powershell
cargo nextest run -p codex-windows-sandbox --lib -E 'test(desktop)'
cargo nextest run -p codex-windows-sandbox --lib
cargo fmt -p codex-windows-sandbox -- --check
~~~

真机使用本次构建的候选引擎，对照 0.18.88。记录提交、二进制路径、SHA-256、Windows build、会话 ID 与退出码。使用用户目录下的独立临时工作区和配置目录，两个 HOME 别名如同时设置须指向同一路径。仅使用 unelevated 后端，配置如下。

~~~toml
approval_policy = "never"
sandbox_mode = "read-only"

[windows]
sandbox = "unelevated"
~~~

- Windows 10 和 11 的 SSH 会话各验证 PowerShell、cmd.exe 和 whoami，至少补一次交互式桌面对照。要求实际退出码为 0、输出标记正确。默认 shell 工具回合以工具完成事件和实际输出为准，可用本地模拟模型。
- 用自建临时文件验证读取成功、新建和覆盖受限，并从沙箱外核对结果。只对这三种操作作结论。测试结束清理本次创建的目录。
- 交付时列出改动文件、测试结果、基线差异、未覆盖的场景与剩余回退风险。macOS 编译或旧版二进制运行不能替代候选版本的 Windows 实测。
