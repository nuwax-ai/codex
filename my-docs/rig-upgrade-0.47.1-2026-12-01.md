# rig 0.47.1 升级评估与暂缓决定（2026-12-01）

**结论：暂不升级，保持 `rig-core` / `rig-reqwest` = 0.47.0。** 本文记录评估过程、
阻塞点和将来重启的步骤，避免下次重新调研。

## 1. 0.47.1 里与我们相关的部分

0.47.1（2026-11-25）的条目绝大多数在 `rig-bridge` / `rig-tui` / `rig-watch` /
`rig-ecs`——这些模块本 fork 不用。真正落在我们依赖的两个 crate 上的改动：

```
crates/rig-core/src/catalog/models.json      | 1150 +++---   ← 模型目录刷新
crates/rig-core/src/catalog/generated_at     |    2 +-
crates/rig-core/src/catalog/tests.rs         |   15 +
crates/rig-core/src/lib.rs                   |    4 +-       ← 仅文档注释
crates/rig-reqwest/CHANGELOG.md              |    9 +         ← 仅版本记录
crates/rig-reqwest/Cargo.toml                |    4 +-       ← 仅版本号
```

**rig-reqwest 零代码改动**；rig-core 没有 API/运行时行为变化。

目录里我们关心的三条只改了 `family` 标签：

| 条目 | 0.47.0 | 0.47.1 |
| --- | --- | --- |
| `deepseek` | `deepseek-thinking` | `deepseek-pro` |
| `moonshot` | `kimi-k2` / `kimi-k3` | `kimi` / `kimi-code` / `kimi-pro` |
| `xiaomimimo` | `mimo` | `mimo-pro` / `mimo-flash` |

limits、能力、价格、reasoning 配置均未变。桥按模型 id 匹配并叠加
`nuwax_catalog()`（`codex-rust-rig-bridge/src/client.rs`），不读 `family`，
所以即使升级也无行为影响。

## 2. 本地验证已经做过（升级本身是安全的）

| 项 | 结果 |
| --- | --- |
| `cargo check -p codex-rust-rig-bridge -p codex-cli` | 通过（3m15s） |
| `cargo check -p codex-live-tests --tests` | 通过（1m17s） |
| `cargo nextest run -p codex-rust-rig-bridge --lib --test-threads=1` | 282 passed / 1 skipped |
| 并行跑时的 `wire_budget::outbound` 失败 | 既有抖动，串行/单跑均通过 |

改动面：`codex-rust-rig-bridge/Cargo.toml`（2 行）、`live-tests/Cargo.toml`（1 行）、
`Cargo.lock`（5 个 rig-* crate 各 2 行）。

## 3. 为什么没发出去：CI 的离线 vendor 目录

CI 构建用 `[source.vendored-sources]` 指向每台 runner 自己的 vendor 目录
（Linux 构建机上是 `/home/soddy/ci/cache/vendor/ci-vendor`，与 `.23` 上的
`/data/nvme0/ci-cache/vendor/ci-vendor` 不是同一个可见路径）。`cargo build --locked`
在离线模式解析 lockfile，vendor 里没有 0.47.1 就直接失败：

```
error: failed to select a version for the requirement `rig-core = "=0.47.1"`
location searched: directory source `<vendor>` (which is replacing registry `crates-io`)
```

**所以 rig 升级不是代码问题，是发布基础设施问题**：必须先按新 lockfile 刷新
**每一台** runner 的 vendor 目录。

## 4. 这次顺带修掉的两个 CI 缺陷

两个都是 2026-12-01 实际触发过的：

1. **`scripts/gitea-ci/sync-vendor.sh` 无法在任何主机刷新**
   `cargo vendor` 的输出用 `> "${staging_vendor}/config.generated.toml"` 收集，
   shell 会在命令执行前创建重定向目标，而 `staging_vendor` 那时还不存在 →
   `No such file or directory`。修复：设置 `staging_vendor` 后立即 `mkdir -p`。
   修完后在 CI 机上成功刷新（1328 crates / 1.9G，offline 校验通过并 swap）。

2. **`scripts/gitea-ci/vendor-deps.sh --install` 会写出残配置**
   生成配置缺失时，它回落成「只有 `crates-io` + `vendored-sources`」，静默丢掉所有
   `git` source 重定向。构建随后去真克隆 `rusty_v8`（约 20 个 submodule），在无外网的
   runner 上表现为 `failed to fetch submodule buildtools from
   chromium.googlesource.com`。修复：缺文件时 fail-fast，不再写残配置。

**注意**：刷新 vendor 后要确认 `$CARGO_HOME/config.toml` 里包含 lockfile 中全部
9 个 `[source."git+…?rev=…"]` 块（`v8`、`crossterm`、`tungstenite`、`rules_rust` 等）
以及 `[source.vendored-sources] directory = …`。只有 crates-io 块的配置是坏的。

## 5. 将来重启升级的步骤

```bash
# 1) 在能访问 crates.io / git 的主机上（或有完整 cargo 缓存的主机）
git clone -b test http://ci:ci-local-test-only@192.168.31.23:3301/ci/codex.git /tmp/codex-sync
cd /tmp/codex-sync/codex-rs
# 改 pin：codex-rust-rig-bridge/Cargo.toml（rig-core/rig-reqwest）、live-tests/Cargo.toml
cargo update -p rig-core -p rig-reqwest -p rig-derive -p rig-http -p rig-tungstenite
cargo check -p codex-cli --bin codex
cargo nextest run -p codex-rust-rig-bridge --lib --test-threads=1   # 期望 282 passed

# 2) 刷新每台 runner 的 vendor（脚本已修，缺 config 会 fail-fast）
CI_VENDOR_PROXY=http://192.168.31.7:8234 \
  bash scripts/gitea-ci/sync-vendor.sh \
    --repo /tmp/codex-sync/codex-rs \
    --vendor <该 runner 的 vendor 目录> \
    --cargo-home <该 runner 的 CARGO_HOME> \
    --toolchain 1.99.1

# 3) 确认配置完整（9 个 git source 块）
grep -c '^\[source\."git+' <CARGO_HOME>/config.toml

# 4) 打 tag 发版，等 CI 全绿
```

注意 CI runner 的 vendor 路径按机器不同（Linux 构建机是 `/home/soddy/ci/...`，
`.23` 上是 `/data/nvme0/ci-cache/...`）——升级前先确认目标 runner 用的是哪一份。

## 6. 另记：循环保护功能已被移除（非本文件主题）

2026-11-30 团队整体 revert 了工具循环保护（`e45a3ddcb2`、`f3aa191668`、
`badba29927`），并在 `FORK.md` 记录原因；`v0.18.76` 起的版本都不含该功能。
0.18.79 只包含 `max_output_tokens` 下限 32、`verify-cross-platform.sh` 和上述
两个 CI 脚本修复。若要恢复循环保护，应以当前 HEAD 为基线重做。
