# 2026-12-01 五终端 Eva 草稿崩溃恢复验收

**当前结论：验收工具和最小修复已完成；master CI 实际通过 22 项工具回归、3 项协调器恢复测试、3 项既有核心进程恢复测试，以及五端共享 IPC 的 40 项用例。** 协调器 Created 恢复缺陷已取得修复前失败、修复后通过的本地证据，并在真实服务进程中通过验证。五端适配层和真实 GUI 重启作业在本次记录时仍排队，完整原生验收尚未通过。本地环境拒绝创建 AF_UNIX socket；共享进程结果来自隔离 CI runner，原始证据见第 6 节。

入口：[运行说明](../../tests/terminal-family/eva-draft/README.md) · [组件驱动与严格门禁](../../tests/terminal-family/eva-draft/run.py) · [原生重启驱动](../../tests/terminal-family/eva-draft/native.py) · [冻结输入](../../tests/terminal-family/eva-draft/inputs.json) · [CI 工作流](../../.github/workflows/eva-draft.yml)。

## 1. 从发布审查到当前源码

[11 月 30 日发布审查](family-eva-readiness-2026-11-30.md)记录了四个 Rust 桌面的“先注册、再绑定”风险，并要求分别验证持久化前、持久化后但 Created 未发、Created 已发等边界。该记录不能直接充当最新 master 的验收结果。

本次核查时，四端已有 `SaveEvaDraft` 路径：先构造带来源绑定的任务，交给 Workspace 持久化，再由共享 runtime 校验返回的任务 ID、namespace、完整绑定、状态及控制权，只有确认成功才交出保存成功的 outcome。核心已将目录行和含绑定的快照放入同一 SQLite 事务，并使用 operation 唯一索引阻止重复登记。因此没有重复实现另一套注册事务。

初次核查还发现 Anvil、Forge 的源码已调用新接口，但生产锁仍指向 `12644b1b42986a00c6ec238ba8e951278b409da1`，该修订没有 `SaveEvaDraft` 和 `InspectEvaHandoffByOperation`。随后上游 [Anvil `8de347ec`](https://github.com/beamiter/anvil/commit/8de347ec6692e4b022f64a8aff2ddcf78cbe5c03)、[Forge `17622daa`](https://github.com/beamiter/forge/commit/17622daa4f52b97d03ff71f0a31c346e3c63da06)独立完成了 `5e8ccc642516810c90622a7f793af10a5d0a3537` 的 pin 对齐，Anvil 同时修正了 tick。此次整合最新 master 并移除了重复的本地 repin；最终两端的自有补丁只有回归测试。依赖兼容性的实际编译与运行仍由门禁单独验证。

## 2. 两项生产逻辑修复

### 协调器：恢复已经收到 Created 的草稿

原逻辑可以找回“已持久化、尚未报告 task UUID”的草稿，却会忽略“已经报告 task UUID、随后宿主失联或协调器重启”的精确 `Created` 证据，导致 operation 一直停在 `Unknown`。

[修复后的 reducer](https://github.com/beamiter/jcompanion/blob/cbcfec5fc7f0e32feead69976daee8e7c25a236a/daemon/src/handoff_recovery.rs)让这两种情况都经过已有的关联报告逻辑：恢复原 UUID，保留重复报告去重、旧候选拒绝和 task ID 校验。operation 的 `Running` 表示已有未结算的工作流关联；任务仍是 `Created`，世界事实仍是 `Unknown`，没有成功回执，也不启动提供方。

### Aether：资源创建前完整校验来源绑定

[Aether 修复](https://github.com/beamiter/aether/blob/6bfef5ee42fb75491be0707766ad8abdf5817530/src-tauri/src/agent_workspace/native_tasks.rs)在检查传入 operation 与协调器绑定相等后，立即调用 `EvaTaskBinding::validate()`，再进入任务 admission。缺失、错误或格式无效的来源不会先联系 Workspace 或准备工作树。下游注册时的校验继续保留；没有 Eva 来源的普通草稿仍然有效。

Anvil、Forge、Ember、Frost 的此次新增内容主要是现有 composer / outcome 边界回归测试；没有据源码风险推断它们已经向用户误报成功。

两项修复分别导出为[可应用补丁](../evidence/eva-draft-2026-12-01/patches/)：[协调器 Created 恢复](../evidence/eva-draft-2026-12-01/patches/jcompanion-created-recovery.patch)和 [Aether 来源校验](../evidence/eva-draft-2026-12-01/patches/aether-eva-origin-validation.patch)。每份只包含对应生产文件的逻辑改动、同文件回归测试及格式整理，不包含验收框架或依赖更新。[补丁清单](../evidence/eva-draft-2026-12-01/patches/manifest.json)记录精确基线、候选、SHA-256 和独立逻辑说明；已在各自精确候选上执行 `git apply --check --reverse`，两份均返回 0，未实际反向修改源码。这证明补丁与候选内容吻合，不代表 Aether 的运行测试已通过。

## 3. 冻结身份

完整 manifest、Cargo.lock 摘要及实际 Cargo source 字符串见 [inputs.json](../../tests/terminal-family/eva-draft/inputs.json)。七份输入均记录为干净源码：

| 仓库 | 冻结提交 | 用途 |
| --- | --- | --- |
| Anvil | `1200b406d44b871f44c2f2ade74cb68c203c1690` | 桌面默认 / 恢复变体 |
| Forge | `0635a86f6fac6b7180ec4759354ed3674e08a7d1` | 桌面默认 / 恢复变体 |
| Ember | `6be4a1d060a9c6be0697ea3c4048930b69635458` | 桌面默认 / 恢复变体 |
| Frost | `6a82dbc9637d2874cab634d27d918411a96ac9fa` | 桌面默认 / 恢复变体 |
| Aether | `6bfef5ee42fb75491be0707766ad8abdf5817530` | 桌面默认 / 恢复变体 |
| jcompanion | `cbcfec5fc7f0e32feead69976daee8e7c25a236a` | 模拟 transport 协调器及恢复用例 |
| jterm_core | `64f58652f28c362b1d9da88ab01b56241f1a3b37` | 独立 `jterm-sessiond` 与既有核心进程测试 |

五端实际锁定的产品核心均为 **`5e8ccc642516810c90622a7f793af10a5d0a3537`**。它与上表独立服务源码的 `src/agent_workspace`、任务模型、`runtime.rs` 和 `runtime_remote.rs` 内容一致；这项源码比较不替代二进制运行证据。

当前验收驱动提交为 **`6406edfe08261dbf94e5a5197188db378e091287`**。驱动提交、独立服务源码 `64f58652…`、五端产品依赖 `5e8ccc64…` 是三个不同身份，不能互换。报告分别保存源码、锁、driver、二进制及产物摘要；后续 master 推进不能沿用这些冻结结果。

## 4. 三层证据及放行范围

| 层次 | 工具要求执行的内容 | 当前可声明的范围 |
| --- | --- | --- |
| 共享 IPC：五端各八项 | 真实协调器、Workspace、Unix socket、SQLite、临时 Git 项目和模拟提供方；按各端 namespace / 保存命令运行 | **40 / 40 已通过**，完整报告和日志已归档。宿主 peer 是合成的，没有启动 GUI |
| 前端适配层 | 默认与 `eva-handoff-recovery` 两份实际 Cargo 图和具名测试；GTK 用私有显示运行 widget | 仍排队；目标是 pending、失败、迟到结果、重试和 Created outcome 的生产代码边界，尚无该层 CI 运行结论 |
| 原生重启 | 向真实 Workspace 预置草稿，在实际 GUI 选中它；验证 PID/XID/可执行文件，pidfd SIGKILL 后重开同一任务 | 仍排队；目标是真实 GUI 对已保存草稿的恢复。**不声明已覆盖五端实际创建 UI 内的每个崩溃窗口** |

四个 Rust 桌面使用 `SaveEvaDraft`，Aether 使用 `SaveNativeDraft` 并保留队列启动语义。默认构建不启用恢复 feature；默认变体只能证明其实际普通草稿行为，不能代表恢复变体。

八项 IPC 用例复用原有恢复工具，覆盖仅有工作树时的中断、提交后回执丢失、Created 后失联、协调器 / Workspace 重启、完整来源不匹配、唯一索引失败后的两表回滚、旧 operation 重放，以及验证后仍等待人工验收。每项记录一次初始模拟 Eva 请求；恢复不得增加请求数。纯草稿任务启动次数应为零，原有执行 / 验证场景只允许那一次显式启动。

严格汇总核验冻结源码、根包 feature、具名测试数、完整日志、产物哈希、提供方计数和原生进程身份。缺少、重复、失败、忽略或零执行的必需证据不能通过。即使三层均齐备，结果仍明确标记 `full_native_creation_acceptance: not_claimed`。

## 5. 已取得的本地结果

原始记录与 SHA-256 清单保存在[本地证据目录](../evidence/eva-draft-2026-12-01/local/)及其 [manifest.json](../evidence/eva-draft-2026-12-01/local/manifest.json)。

| 检查 | 实际结果 | 含义 |
| --- | --- | --- |
| 原协调器 `169a4cc8…` 加入新回归测试、不加修复 | **2 通过、1 失败** | 已知 Created 草稿恢复用例返回空结果，复现缺陷 |
| 应用协调器最小修复 | **3 通过、0 失败** | 两个回执时点、迟到探测及错误身份回归通过 |
| 验收门禁回归 | **20 通过、0 失败** | 拒绝伪通过、漏项、外来身份、篡改产物、额外调用等；使用合成收据测试门禁本身 |
| 原生驱动 canary 回归 | **2 通过、0 失败** | 清空继承环境后仍能计数 Claude/Codex/Kimi 启动；仅精确的 `--version` 探测免计数 |
| AF_UNIX 预检 | **阻断：errno 1 / EPERM** | 本环境未执行真实服务恢复或 GUI 业务断言，不记为通过 |

新增相对路径回归在修复前复现五个脚本路径重复拼接、退出码 2；修复后使用带空格的相对路径启动五个实际临时子进程并通过。这属于验收工具回归，不是产品恢复证据。

canary 用例运行的是真实本地子进程，不是实际模型提供方。所有测试使用隔离 profile 和合成数据；未使用真实 API key、未发送付费请求、未连接或修改当前桌面。

## 6. CI 实际结果与剩余范围

本节登记 master [run 46598414926](https://github.com/beamiter/jterm_core/actions/runs/46598414926)，运行 head 为 `a475612a880415b5baae9f568322fba8de21b228`，验收驱动内容来自 `6406edfe08261dbf94e5a5197188db378e091287`。inputs 作业 `142473218565` 和 services 作业 `142479764190` 均已成功。下表中排队状态是 services 完成后检查到的状态；不沿用旧 staging run 的结果。

| 项目 | 实际结果 | 原始证据 / 剩余要求 |
| --- | --- | --- |
| Inputs 与工具回归 | **22 / 22 通过**：20 项门禁、2 项 canary | [输入作业记录](../evidence/eva-draft-2026-12-01/ci-inputs.json)、[完整日志](../evidence/eva-draft-2026-12-01/ci-inputs.log)；不可作为产品恢复用例计数 |
| 协调器恢复 reducer | **3 / 3 通过**，0 failed、0 ignored | [协调器单元日志](../evidence/eva-draft-2026-12-01/ci-services/services/coordinator-unit.log) |
| 既有核心进程恢复测试 | **3 / 3 通过**，0 failed、0 ignored | [三份具名核心进程日志](../evidence/eva-draft-2026-12-01/ci-services/services/)；每次精确执行 1 项 |
| 五端各八项共享 IPC | **40 / 40 通过**，0 failed、0 skipped | [IPC 汇总](../evidence/eva-draft-2026-12-01/ci-services/ipc/ipc.json)及[五份原始报告与日志](../evidence/eva-draft-2026-12-01/ci-services/ipc/) |
| 五端默认 / 恢复适配层 | **排队，尚无运行结论** | 待十份实际 feature 图、具名用例及完整日志 |
| 五端真实 GUI SIGKILL / 重开 | **排队，尚无运行结论** | 待构建收据、PID/XID、截图、持久化任务及提供方计数 |
| 严格矩阵 | **等待后续层，尚未通过** | 待 `summarize --require-native --inputs …` 的退出码和完整引用产物 |

services 的 [GitHub artifact `15463414142`](https://github.com/beamiter/jterm_core/actions/runs/46598414926/artifacts/15463414142) 已原样解压归档到 [ci-services](../evidence/eva-draft-2026-12-01/ci-services/)：15 个原始文件，共 53,590 字节。[外层 manifest](../evidence/eva-draft-2026-12-01/ci-services/manifest.json)记录 run / job / head / driver 身份、原始 ZIP SHA-256、逐文件摘要、实际用例数和计数器；原始报告未改写。归档后再次对五份 IPC 证据执行 `validate_ipc_report`，源码前后身份、冻结输入、driver、服务二进制、原始报告及日志哈希、八项具名成功记录均通过核验。

40 个独立 IPC 用例各有一次初始模拟 Eva 请求，恢复前后计数均为 **1 → 1**。每端 5 个草稿用例的任务提供方启动均为 **0**；每端另外 3 个显式执行用例各启动 **1** 次，全部与预期相符。合计 25 个草稿用例没有启动任务提供方，15 个显式执行用例没有额外启动。Created 恢复检查点保留同一任务 ID、`created` 状态和空成功回执；Workspace 重启会更新 incarnation 和 sequence。

这些结果证明冻结服务二进制在五端存储合约下的恢复行为，范围为**共享 IPC 和合成宿主 peer**。真实 GUI 进程尚未运行，Aether 前端 admission 修复及其余桌面 adapter 的实际测试仍待后续作业。后续补录保留失败、跳过及构建阻断；复现命令和依赖安装要求集中在[运行说明](../../tests/terminal-family/eva-draft/README.md)。
