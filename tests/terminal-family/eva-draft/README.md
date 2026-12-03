# 五终端 Eva 草稿崩溃恢复验收

本工具固定源码、Cargo 锁和二进制身份，复用真实 Workspace/协调器恢复测试，并分别执行五端的保存回执边界测试和实际 GUI 的 SIGKILL/重开。全部测试使用私有 profile、临时 Git 项目、模拟提供方及私有 Xvfb/JWM；不连接当前桌面，不读取真实提供方凭据。

入口是 [`run.py`](run.py)、[`native.py`](native.py)、[`creation/run.py`](creation/run.py) 和 [CI 工作流](../../../.github/workflows/eva-draft.yml)。精确输入见 [`inputs.json`](inputs.json)。机器可读结果和实际运行限制以本次发布的 evidence 报告为准；本说明不预先宣告运行通过。

## 四类证据

| 层次 | 实际执行内容 | 可以得出的结论 | 不代表什么 |
| --- | --- | --- | --- |
| IPC / 持久化 | 真实 `jcompaniond`、`jterm-sessiond`、Unix socket、SQLite、工作树、模拟任务进程；五种宿主 namespace / 草稿命令 | 事务、来源隔离、回执前后恢复、协调器重启、operation 重放、提供方调用计数 | 不把合成宿主 peer 计作 GUI |
| 前端适配层 | 各仓实际生产 composer / 保存 outcome reducer；分别构建兼容和恢复变体；GTK 在私有虚拟显示运行真实 widget | pending、失败、迟到结果、重试、Created 的前端边界；根包实际 feature | 不把 reducer 单测计作进程崩溃 |
| 原生重启 | 打开实际桌面二进制中的已持久化草稿，确认 PID/XID/可执行文件，pidfd 发送 SIGKILL，重开并选中同一草稿 | 真实 GUI 崩溃后可重新找到原草稿，不擅自启动提供方 | 草稿由真实 Workspace API 预置；没有在五个 GUI 的实际创建 UI 内逐点中断事务 |
| 原生创建 | 真实失败命令 → 一次模拟 Eva 请求 → 实际批准和任务表单 → 原始 Save 帧；在转发前、成功回复交给 GUI 前、Created 后分别 SIGKILL | 实际 GUI 创建链路的三个崩溃窗口；协调器重启；Created 后同 GUI 的旧 operation 精确重放 | 证据限于冻结的二进制及实测重启模式；三个切点位于 SQLite 提交边界前后 |

`--require-native` 要求前三类，仍输出 `full_native_creation_acceptance: not_claimed`；再加 `--require-creation` 才要求五端全部 15 项原生创建证据。缺少、失败、零测试或被忽略的必需用例均使对应门禁失败。原生创建的精确范围、可选的只重启 GUI 模式及传输代理的身份限制见 [creation 说明](creation/README.md)。

兼容变体使用 `--no-default-features` 验证普通草稿行为。Anvil 与 Forge 在此变体中显式保留 `shared-terminal`。恢复变体直接使用候选的生产默认配置；冻结的历史版本尚未默认启用恢复时，门禁为该版本显式传入 `eva-handoff-recovery`。报告记录默认配置和 Cargo 实际解析的根包特性。

## 验收不变量

1. **注册与绑定同一事务。** `conversations` 的任务目录行和 `native_jobs` 中含 Eva 绑定的任务快照由同一 SQLite `BEGIN IMMEDIATE` / `COMMIT` 写入。重复 operation 的唯一索引冲突须回滚两张表，不能只留下目录行。
2. **Created 仅是草稿登记。** 草稿须保持 `created`、无 execution ownership、无自动 provider 启动。协调器 operation 的 `running` 表示已关联一个尚未结算的工作流，不等于任务进程已经执行，更不等于成功。
3. **精确来源。** operation、task UUID、来源 host、项目（包括有值与缺失的区别）、origin revision 必须匹配。换项目或来源不能接管旧任务。
4. **持久化前中断保持未知。** 只有工作树、没有持久化任务时，重连不能把它当作已创建，更不能重放创建或启动。工作树本身不充当成功证据。
5. **持久化后回执丢失可只读恢复。** 通过 operation 找回精确关联，而不是新建另一个 task UUID。
6. **Created 回执后同样能恢复。** 已知 task UUID 的 operation 在断线/协调器重启后进入 Unknown 时，精确的 Created 证据应恢复已有绑定；重复证据不能无限推进报告序列。
7. **旧 operation 重放不增加任务或调用。** 相同保存重放只返回原快照；不同 task/namespace/project 复用 operation 被拒绝。错误来源保持未知。
8. **验证完成仍需人工验收。** 现有验证用例保留 `ready_for_review`，仅显式接受当前验证结果后才产生 `verified: true` 的成功回执。

四个 Rust 桌面使用 `SaveEvaDraft`，保存后的 `saved_draft` 为 false，仍要求单独的 Start 动作。Aether 使用 `SaveNativeDraft`，保留 `saved_draft=true`，继续经过自己的任务队列及显式启动确认。验收保持这两种已有产品行为。

## IPC 场景

每个宿主运行下列八个具名用例。测试代码位于固定版本的 `jcompanion/tests/handoff_workspace_recovery.py`；工具不会复制另一份恢复状态机。

| 用例 | 主要检查 |
| --- | --- |
| `test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes` | 实际任务进程继续运行时的宿主断线与协调器恢复；Workspace 崩溃后执行结果保持未知，不重复启动 |
| `test_wrong_origin_revision_keeps_the_task_unknown` | 错误修订无法成为恢复证据 |
| `test_draft_recovers_when_gui_and_daemon_exit_before_created_receipt` | 保存已经提交、Created 尚未发出；重启两项服务后找回同一任务 |
| `test_worktree_without_persisted_draft_stays_unknown_after_crash` | 仅创建工作树后中断；目录无任务、无 Created、无启动 |
| `test_created_draft_recovers_after_host_loss_and_coordinator_restart` | Created 已收到后的宿主丢失、协调器 SIGKILL、Workspace 重启、重复证据去重 |
| `test_duplicate_operation_rolls_back_registration_and_replays_read_only` | operation 唯一约束的事务回滚；旧 operation 在重启前后重放只读 |
| `test_draft_queries_reject_other_project_origin_revision_and_operation` | 两种查询的五类来源不匹配；另一项目/窗口无法认领 |
| `test_real_validation_settles_the_same_handoff_after_review` | 一次模拟任务启动、一次真实本地验证命令、人工接受前无成功回执 |

每项记录一次初始模拟 Eva 提供方请求的基线，并断言恢复/重放后的数量没有增加。纯草稿场景要求任务提供方启动次数为零；已有执行/验证场景只允许其显式启动的一次。这些调用都是本地 fixture，不是付费 API。

此外复用三个现有核心进程测试：

```sh
cargo test --locked --test agent_workspace_host \
  eva_handoff_draft_recovers_only_the_exact_persisted_association -- --exact
cargo test --locked --test agent_workspace_host \
  native_terminal_eva_draft_requires_explicit_start_and_recovers_without_a_gui_receipt -- --exact
cargo test --locked --test agent_workspace_host \
  saved_native_draft_survives_restart_and_launches_once_after_queue_admission -- --exact
```

## 复现

### 1. 准备精确源码

`FAMILY` 是七个干净仓库的父目录：Anvil、Forge、Ember、Frost、Aether、jcompanion 和 jterm_core。从 `inputs.json` 读取每仓完整 commit，检出对应源码。辅助 `jsh` 的身份来自 `auxiliary.jsh`，其目录记为 `JSH_SOURCE`，用于真实终端命令事实，构建时关闭 AI 功能；真实 X11 compositor 来自 `auxiliary.jwm`，目录记为 `JWM_SOURCE`。不要用移动中的 master 替换冻结输入后沿用旧结果。

```sh
python3 tests/terminal-family/eva-draft/run.py freeze \
  --family-root "$FAMILY" --shell-source "$JSH_SOURCE" \
  --wm-source "$JWM_SOURCE" --output /tmp/eva-inputs.json
```

新输入对应新验收。`--allow-dirty` 只便于诊断性快照，严格汇总拒绝 dirty 源码。

### 托管 CI 验收已发布版本

自动触发使用仓库提交的 `inputs.json`。手动运行可以选择一组已发布的不可变提交。用上面的 `freeze` 从这一组干净源码生成输入，再导出工作流需要的两个字段。

```sh
python3 tests/terminal-family/eva-draft/ci_inputs.py dispatch \
  --inputs /tmp/eva-inputs.json > /tmp/eva-dispatch-fields.json
```

`release_inputs` 是原始 JSON 文本，`release_inputs_sha256` 是同一组字节的摘要。手动运行要求五端都锁定输入指定的核心提交。服务、五端和汇总作业分别核对同一份输入摘要，再用实际 checkout 和附件验证源码、锁与运行证据。汇总归档同时保留原始输入和验证结果。

### 2. 编译并运行组件矩阵

协调器必须使用调试构建，才能启用其已有的模拟 transport；不要给测试提供真实 key。

```sh
cargo build --locked --manifest-path "$FAMILY/jcompanion/Cargo.toml" --bin jcompaniond
cargo build --locked --manifest-path "$FAMILY/jterm_core/Cargo.toml" --bin jterm-sessiond
cargo build --locked --manifest-path "$JSH_SOURCE/Cargo.toml" --bin jsh \
  --no-default-features --message-format=json > /tmp/jsh-build.jsonl
cargo build --locked --manifest-path "$JWM_SOURCE/Cargo.toml" --bin jwm \
  --no-default-features --features backend-x11rb --message-format=json > /tmp/jwm-build.jsonl

python3 tests/terminal-family/eva-draft/run.py ipc \
  --family-root "$FAMILY" --inputs /tmp/eva-inputs.json \
  --daemon "$FAMILY/jcompanion/target/debug/jcompaniond" \
  --workspace "$FAMILY/jterm_core/target/debug/jterm-sessiond" \
  --output /tmp/eva-evidence/ipc

python3 tests/terminal-family/eva-draft/run.py adapter \
  --app anvil --repo "$FAMILY/anvil" --inputs /tmp/eva-inputs.json \
  --output /tmp/eva-evidence/anvil/adapter
```

在构建辅助 shell 和 compositor 的同一机器上，记录真实源码、Cargo 日志和二进制的对应关系；把输出的 `/tmp/jsh-build.identity.json`、`/tmp/jwm-build.identity.json` 与各自原 JSONL 一起保存。跨 CI 作业下载二进制时校验收据，不能仅凭文件名认定它来自本次构建。JWM 根 features 必须恰为 `backend-x11rb` 和其实际依赖 `x11-backends`，jsh 根 features 为空。

```sh
python3 - "$JSH_SOURCE" "$JWM_SOURCE" <<'PY'
from pathlib import Path
import runpy, sys
native = runpy.run_path('tests/terminal-family/eva-draft/native.py')
native['write_shell_build_identity'](Path('/tmp/jsh-build.jsonl'),
    Path(sys.argv[1]) / 'target/debug/jsh', Path(sys.argv[1]))
native['write_wm_build_identity'](Path('/tmp/jwm-build.jsonl'),
    Path(sys.argv[2]) / 'target/debug/jwm', Path(sys.argv[2]))
PY
```

对五端分别执行 `adapter`。它会运行两份 feature 图和具名测试，并拒绝 Cargo 找不到测试却返回成功的情况。stdout / stderr 分别留存并校验哈希。Frost 的兼容变体隔离测试记录 1 项逻辑测试、2 次父子执行，严格核对两个成功摘要和嵌套顺序，其余重复具名结果仍拒绝。Anvil/Forge 复用现有 VTE oracle 的独立测试构建入口；生产 Cargo 锁不引入 VTE。

### 3. 原生 GUI 崩溃

需要 Linux pidfd、Xvfb、冻结的 JWM、D-Bus、xdotool、ImageMagick、Pillow 和 Tesseract。Aether 还需要 WebKitWebDriver、其 bridge helper 以及真实 WebKit/GTK 依赖；GTK 两端需要私有 AT-SPI。完整 runner 包清单在 CI 工作流中。JWM 只在新建的私有显示上运行，使用 GLX 软件渲染与真实 frame sync；其私有配置关闭自身 Eva、桌面 shell 和状态栏，避免成为额外业务宿主。工具核验活动 WM 的 PID/可执行文件和 `_NET_WM_FRAME_DRAWN` / `_NET_WM_FRAME_TIMINGS` 原始属性。

先保存 Cargo 实际构建收据；此处示例为 Ember：

```sh
cargo build --locked --manifest-path "$FAMILY/ember/Cargo.toml" \
  --bin ember --features eva-handoff-recovery --message-format=json \
  > /tmp/ember-build.jsonl

python3 tests/terminal-family/eva-draft/native.py \
  --app ember --repo "$FAMILY/ember" \
  --binary "$FAMILY/ember/target/debug/ember" \
  --workspace "$FAMILY/jterm_core/target/debug/jterm-sessiond" \
  --daemon "$FAMILY/jcompanion/target/debug/jcompaniond" \
  --coordinator-source "$FAMILY/jcompanion" \
  --workspace-source "$FAMILY/jterm_core" \
  --inputs /tmp/eva-inputs.json --build-receipt /tmp/ember-build.jsonl \
  --shell "$JSH_SOURCE/target/debug/jsh" --shell-source "$JSH_SOURCE" \
  --shell-build-receipt /tmp/jsh-build.jsonl \
  --wm "$JWM_SOURCE/target/debug/jwm" --wm-source "$JWM_SOURCE" \
  --wm-build-receipt /tmp/jwm-build.jsonl \
  --restart-coordinator --output /tmp/eva-evidence/ember/native
```

Aether 增加 `--aether-source "$FAMILY/aether"`；其桌面和 helper 分别构建自 `src-tauri/Cargo.toml`、`bridge/Cargo.toml`。默认 helper 路径可由 `--bridge` 显式指定。所有原生输出目录必须不存在，避免把上次的画面/日志误当本次证据。

### 4. 实际 GUI 创建崩溃

使用同一组冻结源码、二进制和构建收据，将上面 `native.py` 命令换成 `creation/run.py`，将 `--restart-coordinator` 换成 `--restart-mode both`，并指定一个新的输出目录。对五端各执行一次，默认每端运行三个独立 profile：

- `before_forward`：真实 GUI 已创建工作树并发出 Save；Save 仍未送到 Workspace，杀掉 GUI 后必须仍是零任务。
- `after_success_reply`：真实 Workspace 已 COMMIT，独立查询能读回绑定；成功回复尚未交给 GUI，没有 GUI Created，恢复后只能找回原任务。
- `after_created`：实际 GUI 已发送 Created 且协调器账本保存原 UUID；重放原 AgentHandoff 字节不得再保存、再发 Created 或调用提供方，随后杀掉并重开。

每个场景先通过真实终端执行本地 `exit 7` 的小程序，读取协调器实际命令事实，再使用现有 fixture transport 产生一次模拟 Eva 决策。它不向协调器写入合成命令事实或 operation，不向 SQLite 写任务。重启前后请求计数须保持 `1 → 1`，任务提供方启动须保持 `0`。模拟提供方的预算允许额外调用发生并被计数，避免靠预算上限掩盖错误重试。

GTK creation 从隔离的实际 app binary 导出 `--shell-integration bash`，核验退出码、二进制哈希和 Bash 语法后，在私有 HOME/.bashrc 中加载，并把原始脚本与回执归档到 `ui/shell-bootstrap/`。实际 shared terminal 按 GUI PID、固定 accessible label 与 focus 定位。Rust UI 的剪贴板 writer stderr 记录到私有文件，避免后台 selection owner 继承管道导致启动器等待；新 sentinel、真实 Copy 和精确文本比对仍是必需条件。

`--restart-mode gui` 可单独诊断只重启 GUI；默认 `both` 会同时 SIGKILL 并重启协调器。`--case` 可选诊断子集，严格创建门禁仍要求五端三个窗口和 `both` 模式。工具不会把该子集、适配测试、IPC 或预置草稿重启替代为完整创建记录。

### 5. 严格汇总

```sh
python3 tests/terminal-family/eva-draft/run.py summarize \
  --reports /tmp/eva-evidence --inputs /tmp/eva-inputs.json \
  --require-native --require-creation --output /tmp/eva-matrix.json
```

退出码非零代表必需证据缺失、漂移或失败。去掉 `--require-native` 只检查组件门禁，结果中仍列出原生未测项，不能据此宣布完整原生验收通过。

## 留证与解释

- 原始 IPC 记录含八个用例及逐项调用计数，stderr/stdout 保留真实失败信息。
- 适配层记录保留两份 Cargo metadata、根包 feature、可达核心依赖、具名执行日志及 SHA-256。
- 原生记录保留构建收据、实际可执行文件摘要、PID/start ticks/XID、SIGKILL 退场、重开后的 task UUID/incarnation/binding、前后截图和日志摘要。
- 汇总重读附件并核对哈希，而不是只相信报告中的 `passed: true`。重复/异端报告、目录逃逸、重复 JSON key、缺失 case、调用增加和源码漂移均被拒绝。
- 系统禁止 AF_UNIX、缺少 GTK/WebKit、没有成功编译或启动窗口时，只能记录环境阻断；不得将源码检查或模拟报告替代成实际通过。

测试运行器自身的负例测试：

```sh
python3 -m unittest discover -s tests/terminal-family/eva-draft -p 'test_*.py' -v
python3 -m unittest discover -s tests/terminal-family/eva-draft/creation -p 'test_*.py' -v
```

这些测试的临时合成报告只测试验收门禁，绝不进入产品 evidence。
