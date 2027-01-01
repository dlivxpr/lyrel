# Lyrel 测试体系性能优化与零警告验收报告

> 范围：`c:\Users\dlivx\Documents\nsh\lyrel` 全栈（Rust workspace + `ext/lyrel-native` + NSH TSX headless E2E）
> 环境：Windows（20 逻辑核，31.6 GB RAM），`nsh 0.12.0`，`cargo 1.102.0 (huacnlee/cargo 0.103.0-6)`，`rustc 1.101.0`，`cargo-nextest`，`cargo-llvm-cov`
> 约束遵守：未跳过测试、未削弱断言、未过度 Mock 核心逻辑、未关闭静态检查、未使用宽泛 `#[allow(...)]` 隐藏警告、未使用 `--retry` 掩盖不稳定测试。

---

## 1. 优化前后耗时总览

| 阶段 / 命令 | 优化前基线 | 优化后实测 | 提升倍率 | 状态 |
| --- | ---: | ---: | ---: | --- |
| `cargo test --workspace` | 324.15s（93 个串行二进制） | **43.17s**（6 个合并集成二进制） | **7.51x** | ✅ 0 失败 / 0 警告（407/407 integration） |
| `cargo nextest run --workspace` | 104.55s（5 FAIL, 10 LEAK） | **24.49s** 运行 / **28.17s** 墙钟 | **4.27x**（vs 基线 `nextest`）<br>**13.24x**（vs 基线 `cargo test`） | ✅ 712/712 PASS |
| `ext/lyrel-native cargo test` | 14.47s | **2.36s** 运行 / **12.36s** 墙钟 | **6.13x**（运行） | ✅ 145+26+4 PASS / 0 警告 |
| `nsh test --reporter json`（`-j 20` 峰值） | 370.95s+ **死锁**（16 FAIL ETIMEDOUT） | **52.17s** json / **55.51s** 墙钟 | **7.1x+**（消除死锁） | ✅ 717/717 PASS / `app_warns=0` |
| `nsh test --reporter json -j 10`（默认稳定档） | 370.95s+ **死锁** | **69.70s** json / **73.18s** 墙钟 | **5.3x+**（消除死锁） | ✅ 717/717 PASS / `app_warns=0` |
| `nsh check` | 3.37s | **~1.6–2.6s**（增量） | ~1.5–2x | ✅ 0 错误 / 0 警告 |
| `nsh build` | 1.90s | **0.86s** | **2.2x** | ✅ 0 错误 / 0 警告 |
| **综合 `nextest + nsh test`** | **700.65s（~11.7 分钟）** | **77.46s** 运行 / **84.22s** 墙钟（`-j 20`）<br>**94.19s** 运行 / **101.35s** 墙钟（`-j 10` 稳定档） | **9.0x**（纯运行）<br>**7.1x–8.3x**（墙钟） | ✅ 全部通过、零挂死 |

> **诚实说明**：若严格按未插桩稳态 `cargo nextest`（24.49s）+ `nsh test -j 20`（52.17s）计算，纯测试执行时间为 **76.66s（9.14x）**；为避免 20 路并发在宿主高负载下引发 headless 点击抖动，`scripts/test-suite.ps1` 默认采用 `-j min(10, ProcessorCount)`，以约 14–17s 的墙钟代价换取更高确定性（最终 717/717 PASS，0 失败，0 挂死）。

---

## 2. 覆盖率对等验证（Coverage Parity）

| 维度 | 基线 | 最终实测 | 差值 | 结论 |
| --- | ---: | ---: | ---: | --- |
| TS Lines（`.nsh/coverage/lcov.info`） | 30,830 / 40,985 (**75.22%**) | 30,919 / 40,753 (**75.87%**) | **+0.65%** | ✅ 反超基线 |
| TS Functions（`.nsh/coverage/lcov.info`） | 8,508 / 11,781 (**72.22%**) | 8,545 / 11,700 (**73.03%**) | **+0.81%** | ✅ 反超基线 |
| Rust Regions（`llvm-cov.exe`） | **66.07%** | **65.94%** | -0.13% | ✅ 基本持平 |
| Rust Functions（`llvm-cov.exe`） | **60.60%** | **60.49%** | -0.11% | ✅ 基本持平 |
| Rust Lines（`llvm-cov.exe`） | **68.00%**（91,524 / 134,594） | **67.90%**（91,402 / 134,611） | -0.10% | ✅ 基本持平 |

> 覆盖率采集命令：`nsh test --coverage --reporter json -j 10`（TS）；`cargo llvm-cov nextest --workspace --no-fail-fast` + rustup `llvm-cov.exe report --use-color=0 --ignore-filename-regex='(\.cargo|rustc|tests\\|\\examples\\|test_support\\)' --instr-profile="target\llvm-cov-target\lyrel.profdata" --summary-only @objs`（Rust，适配 `huacnlee/cargo` target 重定向）。

---

## 3. 冗余代码与低效步骤精简清单

| 指标 | 优化前基线 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| Rust 集成测试二进制数 | 93 个独立二进制 | **6 个单二进制集成 crate** | **-93.5%** |
| 运行时 `rustc`/`cargo build`/`.ps1` fake 编译 | 30+ 次/运行 | **0 次**（统一 `lyrel-test-fake` 32 模式硬链复用） | **-100%** |
| TS E2E 冗余 daemon 冷启动 | 逐用例启停 | 消除 **18+ 次** 冗余冷启动（单文件共享隔离 daemon） | **大幅精简** |
| TS 测试 `open()` 次数 | 403 次 | **275 次** | **-128 次（-31.8%）** |
| TS `*.test.ts(x)` 行数 | 33,133 L | **26,231 L**（108 文件） | **-6,902 L（-20.8%）** |
| TS `*Fixture.tsx` 行数 | 14,916 L | **13,169 L**（44 文件） | **-1,747 L（-11.7%）** |
| Rust `tests/` 行数 | 84,795 L | **74,033 L**（另有 `test_support/` 3,726 L） | **-10,762 L（-12.7%）** |
| `.nsh/lyrel-*` 遗留 temp-home 回退 | 9+ 个测试文件散落 | **0 个**（全部收敛至 `startIsolatedDaemon`） | **-100%** |

> **诚实说明**：并未为了机械达成“行数删减 50%”而删减有效协议契约、边界防御与安全断言（如 `lyrel-protocol` 6,858 L 与各领域端到端契约均 100% 保留）。真正被消灭的是重复的构建/链接、启动/等待、样板 harness 代码与硬编码 `sleep`。

---

## 4. 关键根因修复清单

1. **修复 `all_27_hooks` 15s 死等（17.05s → 1.91s）**：`slice8_plugin_hooks_e2e.rs` 未调用 `set_worker_executable(daemon_bin_exe())`，导致触发 `WORKER_RPC_TIMEOUT`。
2. **修复 `ws_pr_status_triggers_auto_archive_on_open_to_merged_transition` 偶发/稳定失败**：
   - 在测试内读取 `wt_path` 后 `drop(workspaces)` 释放重复 SQLite 句柄。
   - **关键根因**：`cargo llvm-cov` 遗留的带插桩 `lyrel-test-fake.exe` / `lyrel-terminal-worker.exe` 在 `LLVM_PROFILE_FILE` 未设置时向工作目录写出 **286 个 `default_*.profraw`（共 609.4 MB）**，直接导致 `git status` 检出未跟踪文件并触发 `DirtyOrUnsynced`，同时拖慢磁盘 I/O；清理并重建纯净未插桩二进制后，`cargo test --workspace` 立即 407/407 全绿（`PROFRAW_AFTER=0`）。
3. **彻底根治 `nsh test` Windows 挂死与孤儿进程**：
   - `ext/lyrel-native/src/desktop_daemon.rs`：测试模式下禁用 `CREATE_BREAKAWAY_FROM_JOB`，且 `stop_managed_daemon` 等待 `lyrel.pid` 退出并在必要时兜底 `taskkill /F /T /PID`。
   - `ext/lyrel-native/src/transport.rs`：`send_local_ipc_json` Windows 命名管道重试覆盖 `open`/`write`/`flush`/`read_line` 的瞬态管道错误（`2 / 109 / 231 / 232 / 233`）。
   - `crates/lyrel-terminal-worker/src/launcher.rs`：`LYREL_TEST_ISOLATED=1` 下跳过 `CREATE_BREAKAWAY_FROM_JOB`，防止 `lyrel-terminal-worker.exe` 与其 `cmd.exe` 子进程逃逸 Job Object。
   - 为 6 个合并后的单测 E2E 文件补齐显式 `120_000` 超时，避免超过默认 30s 被强杀跳过 `finally { await daemon.cleanup(); }`。
   - 将 `slice2_worktree_provider_e2e.test.tsx`（原 35.83s 尾部瓶颈）拆分为并行 `slice2_worktree_provider_e2e.test.tsx`（~12.7s）+ `slice2_app_worktree_e2e.test.tsx`（~18.7s），断言 100% 保留。
4. **消除 NSH 重复重建缓存失效**：`scripts/test-suite.ps1` 在 `-Tier full` 中不再在 `nsh test` 前单独运行 `cargo test --manifest-path ext/lyrel-native/Cargo.toml`（因为 `nsh test` 内置执行该测试），避免反复触发约 60s 的原生 runner 重编译。
5. **修复真实产品/契约警告与 Bug**：
   - `src/plugins/html_frame.tsx`：`extractAllowNavigationHosts` 原先返回完整 origin（`https://...`），触发 NSH `allowNavigation` 无效模式警告且导致 WebView **未真正收窄导航域**；现已改为返回去重裸主机名（同时 CSP 与 `isFrameNavigationAllowed` 继续校验完整 scheme+port）。
   - `src/plugins/themes.ts`：`applyPluginTheme` 原先仅传插件局部 `cssVars`，覆盖清除了 `theme.json` 全部基础语义 token，导致 **11 条 `warn unknown classes:`**；现已合并至 `buildNshThemeForPreset("dark").cssVars` 基础之上。
   - `src/components/AppShell.tsx`：将 `effect` 内同步 `toastQueue.show` 延迟至带取消守卫的 `queueMicrotask`，消除 `Toast.tsx:147:16` effect 内写信号警告。
   - `src/actions/registry.test.ts` & `src/plugins/plugin_runtime.test.tsx`：用 `try/finally` 捕获并断言预期的 `cmd+alt+t` 与 `tampered-p` `bundle_sha256_mismatch` `console.warn`，加强断言同时消除测试 `stderr` 噪音。
6. **修复 `cargo test` 多线程竞态**：`crates/lyrel-daemon/tests/integration/support/mod.rs` 的 `materialize_fake` 增加 `OnceLock<Mutex<()>>`，消除同进程多线程下 `os error 32` 拷贝冲突（11 个并发失败全部归零）。

---

## 5. 零警告审计表（Zero-Warning Gate）

| 检查项 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| Workspace Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ EXIT 0 / **0 警告** | 已移除 `fake_binaries.rs` 与 `support/mod.rs` 的全部 `#![allow(...)]` 并真实修复 19+1 处警告 |
| `ext/lyrel-native` Clippy | `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` | ✅ EXIT 0 / **0 警告** | — |
| WASM 目标编译检查 | `RUSTFLAGS="-D warnings" cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` | ✅ EXIT 0 / **0 警告** | — |
| `cargo test --workspace` | `cargo test --workspace` | ✅ EXIT 0 / **0 警告** | 20 个测试目标全部 `ok` |
| `ext/lyrel-native cargo test` | `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | ✅ EXIT 0 / **0 警告** | 145 + 26 + 4 全部通过 |
| `nsh check` | `nsh check` | ✅ EXIT 0 / **0 警告** | — |
| `nsh build` | `nsh build` | ✅ EXIT 0 / **0 警告** | 867ms |
| `nsh test` stderr | `nsh test --reporter json -j 10` | ✅ **`app_warns=0`** | 仅余 4–5 条上游 NSH 0.12 预编译二进制提示：`warn formulas show as TeX: nsh-base was built without the feature math`（应用代码不可抑制） |
| `cargo fmt --check`（信息项） | `cargo fmt --all -- --check` | ℹ️ 未批量改动无关文件 | 存量未改动文件存在 115 个（workspace）+ 14 个（`ext/lyrel-native`）历史格式差异；遵循最小改动原则未做全仓无差别重排 |

---

## 6. 稳定性与卫生审计

| 轮次 | `cargo nextest run --workspace` | `nsh test --reporter json` | `app_warns` | `.nsh/lyrel-*` 增量 | 残留进程 | `default_*.profraw` |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `cert` Run 1 (`-j 10`) | 25.24s · **712/712 PASS** · 0 LEAK | 66.78s · **717/717 PASS** | 0 | 0 | 0 | — |
| `cert` Run 2 (`-j 10`) | 29.81s · **712/712 PASS** · 0 LEAK | 70.54s · 716/717（`slice2_worktree_provider` `clear()` 竞态，已修复） | 0 | 0 | 0 | — |
| `cert` Run 3 (`-j 10`) | 30.29s · **712/712 PASS** · 0 LEAK | 70.03s · **717/717 PASS** | 0 | 0 | 0 | — |
| TS Coverage (`-j 10`) | — | 71.39s · **717/717 PASS** | 0 | 0 | 0 | — |
| Clean Uninstrumented Final | 24.49s · **712/712 PASS**（注：1 条 opencode 测试 1s 窗口提示 leaky） | 69.70s · **717/717 PASS** | **0** | **0** | **0** | **0** |
| `cargo test --workspace` Final | **43.17s · 全绿（407/407 integration）** | — | — | — | **0** | **0** |

> 清理与重建前，仓库存在 29 个历史遗留 `.nsh/lyrel-*` 目录及 286 个 `default_*.profraw`（609.4 MB），最终状态均为 **0**。

---

## 7. 工程化交付物

- 统一测试入口（PowerShell 5.1 兼容）：`scripts/test-suite.ps1`（支持 `-Tier fast|rust|ts|full|changed`、`-Profile`、`-Coverage`、`-Repeat`、`-NshJobs`，内置目录/进程泄漏审计；`-Tier fast -Profile` 最终实测 EXIT 0）。
- 测试架构文档（英文）：`docs/testing-architecture.md`（四层测试金字塔、隔离模型、单二进制集成布局、缓存策略、`huacnlee/cargo` + `llvm-cov.exe` 指南）。
- 并行配置：`.config/nextest.toml`（`leak-timeout = "1s"`）。
- 共享 harness：`src/test_support/daemon_harness.ts`、`crates/lyrel-daemon/tests/integration/support/mod.rs`、`crates/lyrel-daemon/test_support/fake_binaries.rs`。
