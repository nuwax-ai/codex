# 验收证据（脱敏，UTF-8 整理自原始输出）

原始日志被 `.gitignore` 的 `*.log` 规则忽略，且含个人电脑用户名、机器名、窗口站 LUID，因此不直接提交；以下为逐行整理（只去掉空行、
尾随空格、Windows 版本横幅与 certutil 的本地化提示行，并把用户名/机器名/LUID 替换为占位符）。测试时间 2026-12-14。候选二进制由
Windows 11 本机 `cargo build -p codex-cli --bin codex -p codex-windows-sandbox --bin codex-command-runner --bin
codex-windows-sandbox-setup`（dev profile）产出，源树与提交逐文件 md5 一致。

## cargo nextest / fmt / clippy（Windows 11 26300.10251，rust 1.99.1，cargo-nextest 0.9.145）

```
== targeted   cargo nextest run -p codex-windows-sandbox --lib -E "test(desktop)"
     Summary [   0.321s] 16 tests run: 16 passed, 273 skipped
targeted exit=0
== fmt         cargo fmt -p codex-windows-sandbox -- --check
fmt exit=0
== clippy      cargo clippy -p codex-windows-sandbox --all-targets
clippy exit=0
== whole       cargo nextest run -p codex-windows-sandbox --lib --no-fail-fast
  TRY 1 FAIL unified_exec::tests::legacy_workspace_write_delete_is_limited_to_writable_roots
    panicked at windows-sandbox-rs\src\unified_exec\tests.rs:1474:9
  TRY 1 FAIL unified_exec::tests::elevated_non_tty_cmd_forwards_env_output_and_exit
    panicked at windows-sandbox-rs\src\unified_exec\tests.rs:931:13
     Summary [  46.086s] 284 tests run: 282 passed, 2 failed, 5 skipped
whole exit=100
```

两条失败在基线 `dac48eacf2`（`git stash` 后同机复跑）上同红、同一行：elevated 用例在 SSH/会话 0 下不可用（本次未动 elevated 后端），
legacy 删除用例是上游继承的已知限制（FORK.md §10）。

## 候选二进制

| 文件 | SHA-256 |
|---|---|
| `codex.exe` | `ce1733d96bb3bcf5b423c1be363e74d647dbaa60e3e14ced4851eb7b5d362b65` |
| `codex-command-runner.exe` | `366acf32d2ffea8f8d683efcf10169494c32d354ece4154d3ba07f8ca7f5ce4b` |
| 对照 npm 0.18.88 `nuwax-harness.exe` | `a3bd87df41dccc1ba97cfe56c2f7e303bd61b472deac11cee70008e0eebd0caf` |

配置：`approval_policy = "never"`、`sandbox_mode = "read-only"`、`[windows] sandbox = "unelevated"`；`CODEX_HOME` 与 `NUWAX_HOME`
指向用户目录下同一个独立临时目录，工作区为其同级 `work`。候选的 `--version` 为 `0.0.0`（源码构建）。

## Windows 11 26300.10251：候选，SSH / 会话 0

```
[cand] engine: "C:\Users\<user>\codex-ws\candidate\codex.exe"
[cand] sha256=ce1733d96bb3bcf5b423c1be363e74d647dbaa60e3e14ced4851eb7b5d362b65
[cand] build:
Microsoft Windows [<version>]
[cand] session=
[cand] file version:
[env]
WINDOWSTATION=Service-0x0-<LUID>$ DESKTOP=Default SESSION=0 USER=<user> ELEVATED=True
[1] sandbox: PowerShell
SHELL_START_OK
    exit=0
[2] sandbox: cmd.exe
CMD_OK
    exit=0
[3] sandbox: whoami
<machine>\<user>
    exit=0
[4] read-only via PowerShell: read ok, create denied, overwrite denied
READ=seed
CREATE_DENIED
OVERWRITE_DENIED
    exit=0
[5] read-only via cmd.exe: read ok, create denied, overwrite denied
seed
拒绝访问。
拒绝访问。
    exit=1
    probe.txt from outside the sandbox:
seed
    created-by-sandbox.txt absent
    cmd-created.txt absent
[6] sandbox log lines mentioning the window station (expect none on this path):
    findstr exit=1
[cand] done
```

## Windows 11 26300.10251：候选，交互桌面会话（计划任务，非提权）

```
[canddesk] engine: "C:\Users\<user>\codex-ws\candidate\codex.exe"
[canddesk] sha256=ce1733d96bb3bcf5b423c1be363e74d647dbaa60e3e14ced4851eb7b5d362b65
[canddesk] build:
Microsoft Windows [<version>]
[canddesk] session=
[canddesk] file version:
[env]
WINDOWSTATION=WinSta0 DESKTOP=Default SESSION=2 USER=<user> ELEVATED=False
[1] sandbox: PowerShell
SHELL_START_OK
    exit=0
[2] sandbox: cmd.exe
CMD_OK
    exit=0
[3] sandbox: whoami
<machine>\<user>
    exit=0
[4] read-only via PowerShell: read ok, create denied, overwrite denied
READ=seed
CREATE_DENIED
OVERWRITE_DENIED
    exit=0
[5] read-only via cmd.exe: read ok, create denied, overwrite denied
seed
拒绝访问。
拒绝访问。
    exit=1
    probe.txt from outside the sandbox:
seed
    created-by-sandbox.txt absent
    cmd-created.txt absent
[6] sandbox log lines mentioning the window station (expect none on this path):
    findstr exit=1
[canddesk] done
```

## Windows 11 26300.10251：0.18.88 对照，SSH / 会话 0（首轮运行，早于候选）

```
[088ssh] engine: "C:\Users\<user>\.nuwax-harness-cache\0.18.88\x86_64-pc-windows-msvc\nuwax-harness.exe"
[088ssh] sha256=a3bd87df41dccc1ba97cfe56c2f7e303bd61b472deac11cee70008e0eebd0caf
[088ssh] build:
Microsoft Windows [<version>]
[088ssh] session=
[088ssh] file version:
[env]
WINDOWSTATION=Service-0x0-<LUID>$ DESKTOP=Default SESSION=0 USER=<user> ELEVATED=True
[1] sandbox: PowerShell
SHELL_START_OK
    exit=0
[2] sandbox: cmd.exe
CMD_OK
    exit=0
[3] sandbox: whoami
<machine>\<user>
    exit=0
[4] read-only via PowerShell: read ok, create denied, overwrite denied
READ=seed
CREATE_DENIED
OVERWRITE_DENIED
    exit=0
[5] read-only via cmd.exe: read ok, create denied, overwrite denied
seed
拒绝访问。
拒绝访问。
    exit=1
    probe.txt from outside the sandbox:
seed
    created-by-sandbox.txt absent
    cmd-created.txt absent
[6] sandbox log lines mentioning the window station (expect none on this path):
    findstr exit=1
[088ssh] done
```

## Windows 10 19045.6466：候选，SSH / 会话 0

```
[cand] engine: "C:\Users\<user>\codex-ws\candidate\codex.exe"
[cand] sha256=ce1733d96bb3bcf5b423c1be363e74d647dbaa60e3e14ced4851eb7b5d362b65
[cand] build:
Microsoft Windows [<version>]
[cand] session=
[cand] file version:
[env]
WINDOWSTATION=Service-0x0-<LUID>$ DESKTOP=Default SESSION=0 USER=<user> ELEVATED=True
[1] sandbox: PowerShell
SHELL_START_OK
    exit=0
[2] sandbox: cmd.exe
CMD_OK
    exit=0
[3] sandbox: whoami
<machine>\<user>
    exit=0
[4] read-only via PowerShell: read ok, create denied, overwrite denied
READ=seed
CREATE_DENIED
OVERWRITE_DENIED
    exit=0
[5] read-only via cmd.exe: read ok, create denied, overwrite denied
seed
拒绝访问。
拒绝访问。
    exit=1
    probe.txt from outside the sandbox:
seed
    created-by-sandbox.txt absent
    cmd-created.txt absent
[6] sandbox log lines mentioning the window station (expect none on this path):
    findstr exit=1
[cand] done
```

## Windows 10 19045.6466：0.18.88 对照，SSH / 会话 0

```
[088ssh] engine: "C:\Users\<user>\.nuwax-harness-cache\0.18.88\x86_64-pc-windows-msvc\nuwax-harness.exe"
[088ssh] sha256=a3bd87df41dccc1ba97cfe56c2f7e303bd61b472deac11cee70008e0eebd0caf
[088ssh] build:
[088ssh] session=
[088ssh] file version:
[env]
WINDOWSTATION=Service-0x0-<LUID>$ DESKTOP=Default SESSION=0 USER=<user> ELEVATED=True
[1] sandbox: PowerShell
SHELL_START_OK
    exit=0
[2] sandbox: cmd.exe
CMD_OK
    exit=0
[3] sandbox: whoami
<machine>\<user>
    exit=0
[4] read-only via PowerShell: read ok, create denied, overwrite denied
READ=seed
CREATE_DENIED
OVERWRITE_DENIED
    exit=0
[5] read-only via cmd.exe: read ok, create denied, overwrite denied
seed
拒绝访问。
拒绝访问。
    exit=1
    probe.txt from outside the sandbox:
seed
    created-by-sandbox.txt absent
    cmd-created.txt absent
[6] sandbox log lines mentioning the window station (expect none on this path):
    findstr exit=1
[088ssh] done
```

说明：cmd 一行退出码 1 来自最后一条重定向（覆盖 `probe.txt`）被拒，沙箱外核对 `probe.txt` 仍为 `seed`，两版一致。
`findstr exit=1` 表示沙箱日志（`<home>\.sandbox\sandbox.<日期>.log`）里没有窗口站警告。测试后两机临时目录与计划任务已删除。
