# Windows 窗口站名称查询加固：实施记录（2026-12-14）

方案：[windows-window-station-query-plan-2026-12-14.md](../windows-window-station-query-plan-2026-12-14.md)。基线 `dac48eacf2`（`test`），
未发版。原始输出整理为脱敏文本 [evidence.md](evidence.md)（Codex 复审意见第三条：原始日志被 `.gitignore` 忽略且含个人机器信息）。

## 改动

| 证据位置 | 内容 |
|---|---|
| `codex-rs/windows-sandbox-rs/src/desktop.rs` | `current_window_station_name` 改返回 `Result<String, StationNameError>`（三阶段：`GetStation` / `ReadName{attempt,code,provided,needed}` / `InvalidName`）；读取与扩容抽成可注入的 `station_name_with(read)`：首读 256 u16，仅当错误码为 `ERROR_INSUFFICIENT_BUFFER` 且 `needed > provided` 且为 2..=64 KiB 的偶数时扩容重读一次，其他错误保留首次错误码直接报错（复审意见第二条）；`station_name_from` 只解析报告范围，要求末单元是唯一的 NUL、非空、UTF-16（复审意见第一条：`W\0X` 不再被当成 `W`）。`startup_name_for` 统一两入口：成功拼实际窗口站，失败 `log_note` 一条警告后退回 `WinSta0`。`open_private` 增加 `logs_base_dir` 参数 |
| `src/bin/command_runner/win.rs` | `open_private(.., Some(log_dir))`（runner 无 stdio，警告必须走日志文件） |
| `src/unified_exec/backends/legacy.rs` | `open_private(name, logs_base_dir)` |
| `src/wrapper_tests.rs` | 两处调用补 `None` |
| `src/desktop_tests.rs` | 新增 7 个用例：一次读取（WinSta0 / 服务窗口站 / 中文+emoji）、首读不足扩容成功（恰好两次，容量 512→802 字节）、各阶段失败与最多两次读取（拒绝无长度、扩容后再失败、非缓冲不足即使带长度也不重试、0/1/513/>64KiB/u32::MAX 不重试、上限本身可扩且第二次成功）、非法返回值（空、奇数字节、越界、无终止符含 `W\0X`、内部 NUL、空名、孤立代理项）、错误文案、回退只写一条警告且成功无日志；原真机用例改为断言末尾恰好一个 NUL、两入口名称逐单元相等 |
| `FORK.md` §8/§10、`NUWAX-HARNESS.md` §6 | 未发版记录、行为更新、排查说明 |

## 测试（Windows 11 26300.10251，rust 1.99.1，cargo-nextest 0.9.145）

- 定向 `-E 'test(desktop)'`：16/16 通过（含 2 个既有的非 desktop 名称匹配用例）。
- 整 crate `--lib --no-fail-fast`：284 项，282 通过、2 失败、5 跳过。失败的
  `unified_exec::tests::elevated_non_tty_cmd_forwards_env_output_and_exit`（tests.rs:931）与
  `unified_exec::tests::legacy_workspace_write_delete_is_limited_to_writable_roots`（tests.rs:1474）在基线 `dac48eacf2`
  上同红同位置（`git stash` 复跑）。
- `cargo fmt --check` 与 `cargo clippy --all-targets` 退出码 0。摘要见 [evidence.md](evidence.md)。

## 真机对照（候选 debug 构建 vs npm 0.18.88）

候选：Windows 11 本机构建，源树与开发机改动逐文件 md5 一致；`codex.exe` SHA-256
`ce1733d96bb3bcf5b423c1be363e74d647dbaa60e3e14ced4851eb7b5d362b65`（复审修正后的最终代码），随包 `codex-command-runner.exe`、
`codex-windows-sandbox-setup.exe`。0.18.88：两机 `~/.nuwax-harness-cache/0.18.88/.../nuwax-harness.exe`，SHA-256
`a3bd87df41dccc1ba97cfe56c2f7e303bd61b472deac11cee70008e0eebd0caf`。配置：`approval_policy="never"`、
`sandbox_mode="read-only"`、`[windows] sandbox="unelevated"`；独立 `CODEX_HOME`=`NUWAX_HOME` 与工作区在用户目录下。

| 机器 / 会话 | 窗口站 | 引擎 | PowerShell | cmd | whoami | 读 / 新建 / 覆盖 | 日志警告 | 证据位置 |
|---|---|---|---|---|---|---|---|---|
| Windows 11 26300.10251，SSH/会话 0 | `Service-0x0-12895de4$` | 0.18.88 | 0 `SHELL_START_OK` | 0 `CMD_OK` | 0 | 成功 / 拒 / 拒 | 无 | evidence.md §Win11 0.18.88 |
| 同上（`Service-0x0-12bb00ba$`） | | 候选 | 0 | 0 | 0 | 成功 / 拒 / 拒 | 无 | evidence.md §Win11 候选 |
| Windows 11，交互桌面会话 2（计划任务，WinSta0/Default，非提权） | `WinSta0` | 候选 | 0 | 0 | 0 | 成功 / 拒 / 拒 | 无 | evidence.md §Win11 交互 |
| Windows 10 19045.6466，SSH/会话 0 | `Service-0x0-897ad701$` | 0.18.88 | 0 | 0 | 0 | 成功 / 拒 / 拒 | 无 | evidence.md §Win10 0.18.88 |
| 同上（`Service-0x0-898761c9$`） | | 候选 | 0 | 0 | 0 | 成功 / 拒 / 拒 | 无 | evidence.md §Win10 候选 |

cmd 一行退出码为 1 是最后一条重定向（覆盖 `probe.txt`）被拒所致，沙箱外核对 `probe.txt` 仍为 `seed`，两版一致。
沙箱日志落在 `<home>\.sandbox\sandbox.<日期>.log`，只有 START 行。

测试后两台机器上的临时目录（Windows 11 约 23 GB，含源码、target、候选二进制）与计划任务均已删除。

## 未覆盖与剩余风险

- 真机无法让窗口站查询失败，回退路径的可见性只有注入失败的单元测试证明（`startup_name_falls_back_to_winsta0_with_one_warning`）。
- 回退到 `WinSta0` 的取舍保留：非交互会话里一旦回退，沙箱内 PowerShell/whoami 仍会 `0xC0000142`，只是现在日志里有原因。
- elevated 后端在 SSH 下仍不可用（本次未动）；整 crate 里的 elevated 用例运行会在 Windows 11 上重设沙箱账号密码（既有行为）。
- `station_name_from` 的 "byte count out of range" 分支在 64 位上不可达，未单测。
