# 2026-12-01 五终端 Eva 草稿崩溃恢复验收

**当前结论：master CI 实际通过 22 项工具回归、3 项协调器恢复测试、3 项既有核心进程恢复测试和五端共享 IPC 的 40 项用例；完整原生验收尚未通过。** 首轮 Aether 的默认 / 恢复适配层共 7 项通过、真实桌面编译成功，但原生驱动在私有 Xvfb 启动阶段超时。Anvil 编译阻断、Forge 默认测试失败及日志解析问题、Frost 隔离父子测试解析问题均已原样留证；相关修正重新冻结输入后重跑，不将首轮失败改写成通过。本地环境拒绝创建 AF_UNIX socket；进程和 GUI 结果来自隔离 CI runner。

入口：[运行说明](../../tests/terminal-family/eva-draft/README.md) · [组件驱动与严格门禁](../../tests/terminal-family/eva-draft/run.py) · [原生重启驱动](../../tests/terminal-family/eva-draft/native.py) · [冻结输入](../../tests/terminal-family/eva-draft/inputs.json) · [CI 工作流](../../.github/workflows/eva-draft.yml)。

## 1. 从发布审查到当前源码

[11 月 30 日发布审查](family-eva-readiness-2026-11-30.md)记录了四个 Rust 桌面的“先注册、再绑定”风险，并要求分别验证持久化前、持久化后但 Created 未发、Created 已发等边界。该记录不能直接充当最新 master 的验收结果。

本次核查时，四端已有 `SaveEvaDraft` 路径：先构造带来源绑定的任务，交给 Workspace 持久化，再由共享 runtime 校验返回的任务 ID、namespace、完整绑定、状态及控制权，只有确认成功才交出保存成功的 outcome。核心已将目录行和含绑定的快照放入同一 SQLite 事务，并使用 operation 唯一索引阻止重复登记。因此没有重复实现另一套注册事务。

初次核查还发现 Anvil、Forge 的源码已调用新接口，但生产锁仍指向 `12644b1b42986a00c6ec238ba8e951278b409da1`，该修订没有 `SaveEvaDraft` 和 `InspectEvaHandoffByOperation`。随后上游 [Anvil `8de347ec`](https://github.com/beamiter/anvil/commit/8de347ec6692e4b022f64a8aff2ddcf78cbe5c03)、[Forge `17622daa`](https://github.com/beamiter/forge/commit/17622daa4f52b97d03ff71f0a31c346e3c63da06)独立完成了 `5e8ccc642516810c90622a7f793af10a5d0a3537` 的 pin 对齐，Anvil 同时修正了 tick。此次整合最新 master 并移除了重复的本地 repin。首轮之后，上游两端再次将核心推进到 `e1dcf8937fc5d8c2ba8f10f13da552ab4808107d`；新一轮保留该更新，Anvil 另叠加三处测试类型引用修复。依赖兼容性的实际编译与运行仍由门禁单独验证。

## 2. 两项生产逻辑修复

### 协调器：恢复已经收到 Created 的草稿

原逻辑可以找回“已持久化、尚未报告 task UUID”的草稿，却会忽略“已经报告 task UUID、随后宿主失联或协调器重启”的精确 `Created` 证据，导致 operation 一直停在 `Unknown`。

[修复后的 reducer](https://github.com/beamiter/jcompanion/blob/cbcfec5fc7f0e32feead69976daee8e7c25a236a/daemon/src/handoff_recovery.rs)让这两种情况都经过已有的关联报告逻辑：恢复原 UUID，保留重复报告去重、旧候选拒绝和 task ID 校验。operation 的 `Running` 表示已有未结算的工作流关联；任务仍是 `Created`，世界事实仍是 `Unknown`，没有成功回执，也不启动提供方。

### Aether：资源创建前完整校验来源绑定

[Aether 修复](https://github.com/beamiter/aether/blob/6bfef5ee42fb75491be0707766ad8abdf5817530/src-tauri/src/agent_workspace/native_tasks.rs)在检查传入 operation 与协调器绑定相等后，立即调用 `EvaTaskBinding::validate()`，再进入任务 admission。缺失、错误或格式无效的来源不会先联系 Workspace 或准备工作树。下游注册时的校验继续保留；没有 Eva 来源的普通草稿仍然有效。

Anvil、Forge、Ember、Frost 的此次新增内容主要是现有 composer / outcome 边界回归测试；没有据源码风险推断它们已经向用户误报成功。

两项修复分别导出为[可应用补丁](../evidence/eva-draft-2026-12-01/patches/)：[协调器 Created 恢复](../evidence/eva-draft-2026-12-01/patches/jcompanion-created-recovery.patch)和 [Aether 来源校验](../evidence/eva-draft-2026-12-01/patches/aether-eva-origin-validation.patch)。每份只包含对应生产文件的逻辑改动、同文件回归测试及格式整理，不包含验收框架或依赖更新。[补丁清单](../evidence/eva-draft-2026-12-01/patches/manifest.json)记录精确基线、候选、SHA-256 和独立逻辑说明；已在各自精确候选上执行 `git apply --check --reverse`，两份均返回 0，未实际反向修改源码。这证明补丁与候选内容吻合，不代表 Aether 的运行测试已通过。

## 3. 冻结身份

下表是**首轮已经执行的输入**。原始 [frozen-inputs.json](../evidence/eva-draft-2026-12-01/ci-services/frozen-inputs.json) 和 [driver.py](../evidence/eva-draft-2026-12-01/ci-services/driver.py) 一并保存，允许在当前驱动继续变化后重验历史证据。七份源码均为干净检出：

| 仓库 | 冻结提交 | 用途 |
| --- | --- | --- |
| Anvil | `1200b406d44b871f44c2f2ade74cb68c203c1690` | 桌面默认 / 恢复变体 |
| Forge | `0635a86f6fac6b7180ec4759354ed3674e08a7d1` | 桌面默认 / 恢复变体 |
| Ember | `6be4a1d060a9c6be0697ea3c4048930b69635458` | 桌面默认 / 恢复变体 |
| Frost | `6a82dbc9637d2874cab634d27d918411a96ac9fa` | 桌面默认 / 恢复变体 |
| Aether | `6bfef5ee42fb75491be0707766ad8abdf5817530` | 桌面默认 / 恢复变体 |
| jcompanion | `cbcfec5fc7f0e32feead69976daee8e7c25a236a` | 模拟 transport 协调器及恢复用例 |
| jterm_core | `64f58652f28c362b1d9da88ab01b56241f1a3b37` | 独立 `jterm-sessiond` 与既有核心进程测试 |

首轮五端实际锁定的产品核心均为 **`5e8ccc642516810c90622a7f793af10a5d0a3537`**。它与上表独立服务源码的 `src/agent_workspace`、任务模型、`runtime.rs` 和 `runtime_remote.rs` 内容一致；这项源码比较不替代二进制运行证据。

首轮验收驱动提交为 **`6406edfe08261dbf94e5a5197188db378e091287`**。驱动提交、独立服务源码 `64f58652…`、五端产品依赖 `5e8ccc64…` 是三个不同身份，不能互换。报告分别保存源码、锁、driver、二进制及产物摘要；后续 master 推进不能沿用这些冻结结果。

### 下一轮冻结输入

当前 [inputs.json](../../tests/terminal-family/eva-draft/inputs.json) 已更新为下列干净源码。它不继承首轮通过结论：

| 仓库 | 新一轮冻结提交 | 首轮后变化 |
| --- | --- | --- |
| Anvil | `8d4b89ce51c4b5d041134bf1695b0d0a4c06a18a` | 保留上游核心 pin，修复三处测试 `WorkflowArg` 路径 |
| Forge | `857966c5d30398794657fc9b28047551bafd51de` | 保留上游核心 pin |
| Ember | `6be4a1d060a9c6be0697ea3c4048930b69635458` | 不变 |
| Frost | `e263cb7175e3ed19663bf48c309d22eecbda5a04` | 上游只更新 README，接受其最新 master |
| Aether | `6bfef5ee42fb75491be0707766ad8abdf5817530` | 不变 |
| jcompanion | `c2d71a7e516449ca196b95e48f2b499a3c5a132a` | CI 安装 Wayland 开发库；私有 Xvfb 启动等待 5 → 30 秒 |
| jterm_core 服务 | `e4ab60c2f96aff5031703ab1d6899efe6a1db227` | 保留上游 GTK reader handoff 和运行证据 |

Anvil / Forge 的实际锁为 `e1dcf8937fc5d8c2ba8f10f13da552ab4808107d`，另三端仍为 `5e8ccc642516810c90622a7f793af10a5d0a3537`。不同源码和二进制身份分别留证，不以“最新”掩盖版本差别。

## 4. 三层证据及放行范围

| 层次 | 工具要求执行的内容 | 当前可声明的范围 |
| --- | --- | --- |
| 共享 IPC：五端各八项 | 真实协调器、Workspace、Unix socket、SQLite、临时 Git 项目和模拟提供方；按各端 namespace / 保存命令运行 | **40 / 40 已通过**，完整报告和日志已归档。宿主 peer 是合成的，没有启动 GUI |
| 前端适配层 | 默认与 `eva-handoff-recovery` 两份实际 Cargo 图和具名测试；GTK 用私有显示运行 widget | Aether 7 项通过；Frost 3 项逻辑用例通过但旧门禁拒绝父子同名输出；Forge 恢复 1 项通过而默认 1 项失败；Anvil 编译失败；Ember 尚排队。详见第 6 节 |
| 原生重启 | 向真实 Workspace 预置草稿，在实际 GUI 选中它；验证 PID/XID/可执行文件，pidfd SIGKILL 后重开同一任务 | Aether 在私有 Xvfb 启动阶段失败，其余未执行；目标是真实 GUI 对已保存草稿的恢复。**不声明已覆盖五端实际创建 UI 内的每个崩溃窗口** |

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

本节登记 master [run 46598414926](https://github.com/beamiter/jterm_core/actions/runs/46598414926)，运行 head 为 `a475612a880415b5baae9f568322fba8de21b228`，验收驱动内容来自 `6406edfe08261dbf94e5a5197188db378e091287`。inputs 作业 `142473218565` 和 services 作业 `142479764190` 均已成功。下表记录已实际取得的首轮证据；不沿用旧 staging run 的结果。

| 项目 | 实际结果 | 原始证据 / 剩余要求 |
| --- | --- | --- |
| Inputs 与工具回归 | **22 / 22 通过**：20 项门禁、2 项 canary | [输入作业记录](../evidence/eva-draft-2026-12-01/ci-inputs.json)、[完整日志](../evidence/eva-draft-2026-12-01/ci-inputs.log)；不可作为产品恢复用例计数 |
| 协调器恢复 reducer | **3 / 3 通过**，0 failed、0 ignored | [协调器单元日志](../evidence/eva-draft-2026-12-01/ci-services/services/coordinator-unit.log) |
| 既有核心进程恢复测试 | **3 / 3 通过**，0 failed、0 ignored | [三份具名核心进程日志](../evidence/eva-draft-2026-12-01/ci-services/services/)；每次精确执行 1 项 |
| 五端各八项共享 IPC | **40 / 40 通过**，0 failed、0 skipped | [IPC 汇总](../evidence/eva-draft-2026-12-01/ci-services/ipc/ipc.json)及[五份原始报告与日志](../evidence/eva-draft-2026-12-01/ci-services/ipc/) |
| Aether 默认 / 恢复适配层 | **3 + 4 项通过** | [原始 artifact 和日志](../evidence/eva-draft-2026-12-01/aether-first-attempt/)；包含来源 admission 回归 |
| Frost 默认 / 恢复适配层 | Rust **1 + 2 项逻辑用例通过**；旧门禁失败 | 默认测试显式启动隔离子进程，父子输出同名成功；原门禁拒绝重复。保留[原报告](../evidence/eva-draft-2026-12-01/frost-first-attempt/)，专用解析现在核验两次完整嵌套执行 |
| Forge 默认 / 恢复适配层 | 默认 **0 通过、1 失败**；恢复 Rust **1 通过** | 默认失败是重复激活的键盘 timer 断言；恢复 gate 因 stderr 插入具名 stdout 行而失败。[原始证据](../evidence/eva-draft-2026-12-01/forge-first-attempt/)保留，不据此认定生产缺陷 |
| Anvil 默认 / 恢复适配层 | **均未编译成功，0 项执行** | [E0422 原始证据](../evidence/eva-draft-2026-12-01/anvil-first-attempt/)；三处 `crate::workflows::WorkflowArg` 改为现有共享类型完整路径 |
| Ember 默认 / 恢复适配层 | **最后观测仍排队** | 尚无实际运行结论 |
| 五端真实 GUI SIGKILL / 重开 | **未通过** | Aether 桌面编译成功，但 Xvfb 5 秒期限先到，随后报 displayfd 无法写入；尚未运行 GUI 业务断言。其他端前置门禁阻断或排队 |
| 严格矩阵 | **等待后续层，尚未通过** | 待 `summarize --require-native --inputs …` 的退出码和完整引用产物 |

services 的 [GitHub artifact `15463414142`](https://github.com/beamiter/jterm_core/actions/runs/46598414926/artifacts/15463414142) 已原样解压归档到 [ci-services](../evidence/eva-draft-2026-12-01/ci-services/)：15 个原始文件，共 53,590 字节。[外层 manifest](../evidence/eva-draft-2026-12-01/ci-services/manifest.json)记录 run / job / head / driver 身份、原始 ZIP SHA-256、逐文件摘要、实际用例数和计数器；原始报告未改写。归档后再次对五份 IPC 证据执行 `validate_ipc_report`，源码前后身份、冻结输入、driver、服务二进制、原始报告及日志哈希、八项具名成功记录均通过核验。

40 个独立 IPC 用例各有一次初始模拟 Eva 请求，恢复前后计数均为 **1 → 1**。每端 5 个草稿用例的任务提供方启动均为 **0**；每端另外 3 个显式执行用例各启动 **1** 次，全部与预期相符。合计 25 个草稿用例没有启动任务提供方，15 个显式执行用例没有额外启动。Created 恢复检查点保留同一任务 ID、`created` 状态和空成功回执；Workspace 重启会更新 incarnation 和 sequence。

这些结果证明冻结服务二进制在五端存储合约下的恢复行为，范围为**共享 IPC 和合成宿主 peer**。Aether admission 回归已有上述 7 项适配测试证据；GUI 崩溃业务断言仍未运行。后续补录保留失败、跳过及构建阻断；复现命令和依赖安装要求集中在[运行说明](../../tests/terminal-family/eva-draft/README.md)。

### 首轮发现后的工具修正

适配测试现在分别保存 stdout 和 stderr，并要求两份独立文件的哈希；GTK 原生诊断不会截断 libtest 的具名结果。GTK 使用与已有独立 CI 相同的软件渲染环境。Frost 仅对它的精确默认测试识别既有的父子隔离形式，要求两个具名成功、两个完整单测摘要及正确嵌套顺序，报告 `tests=1`、`test_executions=2`；其余重复名字仍拒绝。进程非零退出始终失败。

本地新增回归后 **30 / 30 工具测试通过**，原始[日志](../evidence/eva-draft-2026-12-01/local/driver-second-tests.log)和[执行记录](../evidence/eva-draft-2026-12-01/local/driver-second-tests.json)已归档。这些测试及历史日志回放验证工具修正，不能替代下一轮真实 GUI。

### 协调器普通 workspace CI

独立 [run 46603822758](https://github.com/beamiter/jcompanion/actions/runs/46603822758) 在安装缺失的 Wayland 开发库后，实际执行 **346 项 workspace Rust 测试，全部通过**（含 3 项新恢复回归）。完整 CI 仍失败于严格 Clippy：`evaluation_feedback.rs` 的 `items_after_test_module` 和 `x11_loss.rs` 的 `too_many_arguments`；这两份文件与原始基线内容一致。11 个后续步骤因此未运行，不能称为整条 CI 通过。[完整日志及前后记录](../evidence/eva-draft-2026-12-01/coordinator-workspace-ci/)保留了这一限制。
