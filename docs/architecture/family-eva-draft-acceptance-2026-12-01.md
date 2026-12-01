# 2026-12-01 五终端 Eva 草稿崩溃恢复验收

**当前结论：第六轮 master CI 实际通过 3 项协调器恢复、3 项既有核心进程恢复和五端共享 IPC 的 40 项用例；Aether、Ember、Frost 的已保存草稿 GUI 崩溃重开通过，五端真实创建的 15 场景仍未通过。** Anvil、Forge、Frost、Aether 的默认和恢复适配层通过；Ember 两个变体选错 Cargo target，实际执行零项，门禁明确拒绝。十五个真实创建场景均在 Save 之前因驱动定位、剪贴板等待或呈现环境阻断，不能据正常的零调用计数宣称崩溃边界已覆盖。原始 ZIP、日志、报告和失败的总矩阵均已保存，详见第 6 节。本地环境拒绝创建 AF_UNIX socket；实际服务和 GUI 结果均来自隔离 CI runner，当前桌面未被连接或修改。

入口：[运行说明](../../tests/terminal-family/eva-draft/README.md) · [组件驱动与严格门禁](../../tests/terminal-family/eva-draft/run.py) · [原生重启驱动](../../tests/terminal-family/eva-draft/native.py) · [真实创建驱动](../../tests/terminal-family/eva-draft/creation/run.py)与[十五场景门禁](../../tests/terminal-family/eva-draft/creation/validate_creation.py) · [冻结输入](../../tests/terminal-family/eva-draft/inputs.json) · [CI 工作流](../../.github/workflows/eva-draft.yml)。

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

### 第二轮服务实际执行的冻结输入

下表取自第二轮归档的 [frozen-inputs.json](../evidence/eva-draft-2026-12-01/ci-second-services/frozen-inputs.json)。第二轮服务结果由这一份输入及对应 driver 独立产生，不继承首轮通过结论：

| 仓库 | 第二轮冻结提交 | 首轮后变化 |
| --- | --- | --- |
| Anvil | `8d4b89ce51c4b5d041134bf1695b0d0a4c06a18a` | 保留上游核心 pin，修复三处测试 `WorkflowArg` 路径 |
| Forge | `857966c5d30398794657fc9b28047551bafd51de` | 保留上游核心 pin |
| Ember | `6be4a1d060a9c6be0697ea3c4048930b69635458` | 不变 |
| Frost | `e263cb7175e3ed19663bf48c309d22eecbda5a04` | 上游只更新 README，接受其最新 master |
| Aether | `6bfef5ee42fb75491be0707766ad8abdf5817530` | 不变 |
| jcompanion | `c2d71a7e516449ca196b95e48f2b499a3c5a132a` | CI 安装 Wayland 开发库；私有 Xvfb 启动等待 5 → 30 秒 |
| jterm_core 服务 | `e4ab60c2f96aff5031703ab1d6899efe6a1db227` | 保留上游 GTK reader handoff 和运行证据 |

Anvil / Forge 的实际锁为 `e1dcf8937fc5d8c2ba8f10f13da552ab4808107d`，另三端仍为 `5e8ccc642516810c90622a7f793af10a5d0a3537`。不同源码和二进制身份分别留证，不以“最新”掩盖版本差别。

### 第六轮真实创建尝试的输入

第六轮使用[归档输入](../evidence/eva-draft-2026-12-01/ci-sixth-services/frozen-inputs.json)：五个桌面仍采用上表提交，协调器为 `9131737eb6af9d4e1b291125701cbf9eaf20d816`，独立 Workspace 服务源码为 `28c4a20872ee23209e8e759818c0cdd932f0caeb`，输入 SHA-256 为 `928d68e974c1b874dcc038c8c2a5584aa459412976cb469ab8d0b7f75411e077`。协调器从 `bd9916b…` 到此提交只修复下述测试启动同步点，生产逻辑未变。当前 [inputs.json](../../tests/terminal-family/eva-draft/inputs.json) 会随新一轮源码和工具修正单独冻结，不改写这次实际运行身份。

辅助真实 shell 另列在 `auxiliary.jsh`，冻结为 [`d9e18fe636d2041fc23dabd7e3d6aa1159cad2e9`](https://github.com/beamiter/jsh/commit/d9e18fe636d2041fc23dabd7e3d6aa1159cad2e9)。CI 实际用 `cargo build --locked --bin jsh --no-default-features --message-format=json` 构建不含 AI 功能的 jsh；Ember、Frost、Aether 的创建尝试中均已执行真实退出码 7 的终端命令，只有前两端取得了协调器新失败事实。它不是模型提供方替身，也不写入协调器事实。源码、锁与 manifest 摘要由冻结输入约束；`jsh-build.jsonl` 和相邻 `jsh-build.identity.json` 绑定原始 Cargo 可执行文件路径、源码身份、构建日志 SHA-256 和实际二进制 SHA-256。后续作业下载副本时重新校验，不改写原始构建路径来迁就下载目录。[构建与转移说明](../../tests/terminal-family/eva-draft/README.md)和[收据实现](../../tests/terminal-family/eva-draft/native.py)保留可执行步骤。

## 4. 四类证据及放行范围

| 层次 | 工具要求执行的内容 | 当前可声明的范围 |
| --- | --- | --- |
| 共享 IPC：五端各八项 | 真实协调器、Workspace、Unix socket、SQLite、临时 Git 项目和模拟提供方；按各端 namespace / 保存命令运行 | **40 / 40 已通过**，完整报告和日志已归档。宿主 peer 是合成的，没有启动 GUI |
| 前端适配层 | 默认与 `eva-handoff-recovery` 两份实际 Cargo 图和具名测试；GTK 用私有显示运行 widget | 第六轮 Anvil 1+1、Forge 1+1、Frost 1+2 逻辑用例、Aether 3+4 通过；Ember 两个变体实际零执行，失败。详见第 6 节 |
| 原生重启 | 向真实 Workspace 预置草稿，在实际 GUI 选中它；验证 PID/XID/可执行文件，pidfd SIGKILL 后重开同一任务 | 第六轮 Aether、Ember、Frost 通过；Anvil、Forge 在 Start 按钮 OCR 检测阶段失败，尚未 SIGKILL。**不替代实际创建 UI 的崩溃窗口** |
| 真实创建与崩溃 | 真实终端失败命令 → 模拟 Eva 回复 → 工作卡批准 → 实际任务表单 → Save；五端各运行三种崩溃边界 | 第六轮 **0/15 通过**，全部在 Save 前停止。工具修正后仍须重新运行，不由 IPC、预置草稿或纯单元夹具代替 |

四个 Rust 桌面使用 `SaveEvaDraft`，Aether 使用 `SaveNativeDraft` 并保留队列启动语义。默认构建不启用恢复 feature；默认变体只能证明其实际普通草稿行为，不能代表恢复变体。

八项 IPC 用例复用原有恢复工具，覆盖仅有工作树时的中断、提交后回执丢失、Created 后失联、协调器 / Workspace 重启、完整来源不匹配、唯一索引失败后的两表回滚、旧 operation 重放，以及验证后仍等待人工验收。每项记录一次初始模拟 Eva 请求；恢复不得增加请求数。纯草稿任务启动次数应为零，原有执行 / 验证场景只允许那一次显式启动。

严格汇总核验冻结源码、根包 feature、具名测试数、完整日志、产物哈希、提供方计数和原生进程身份。缺少、重复、失败、忽略或零执行的必需证据不能通过。仅使用 `--require-native` 时，前三类即使齐备，仍标记 `full_native_creation_acceptance: not_claimed`；新增 `--require-creation` 后，还必须取得同一冻结输入下全部十五项真实创建证据。

### 真实创建的三个切点

[creation 驱动与传输中继](../../tests/terminal-family/eva-draft/creation/README.md)为每个 app、每个切点新建私有 Xvfb、D-Bus、HOME、XDG 目录、profile 和 Git 项目。GTK 使用指定实际 GUI PID 的 AT-SPI 控件与真实键鼠输入；Rust 桌面使用窗口像素、OCR 和私有剪贴板核对文本；Aether 使用现有 WebKit 元素输入。模拟 Eva 回复引用真实命令失败后由产品发给协调器的 task ID、revision 和项目，不构造命令事实，也不直接写 SQLite 或插入生产 hook。

| 场景 | 必须捕获的真实边界 | 崩溃后要求 |
| --- | --- | --- |
| `before_forward` | GUI 实际 Save 请求已到中继，尚未转发给 Workspace | 无该任务、无持久化 operation 绑定、无 Created；协调器恢复为未绑定的 `Unknown` |
| `after_success_reply` | 原始 Save 只转发一次，Workspace 已返回精确成功回执，但回执尚未交给 GUI | 只有一个 `Created` 草稿及原始完整绑定；GUI 未发送 Created，恢复不得误报任务成功或启动提供方 |
| `after_created` | GUI 已实际发送一次 Created，协调器已记录该任务 UUID | 保留同一任务及未结算 operation；在同一 GUI 重放原始 AgentHandoff 字节，不能增加任务、Created 或提供方调用 |

默认 `--restart-mode both` 对已识别的 GUI 和协调器执行 SIGKILL；关闭并退出原中继、恢复 Workspace socket 后，重启协调器并重开同一私有 profile。持久化场景必须在真实任务 UI 重新选中原任务。中继不保留 GUI 到后端的原始内核 peer 身份，这一限制在收据中明确登记；只读独立连接和原始请求/回复、COMMIT 时钟区间共同校验关联，不能仅凭截图或提供方计数放行。

预期计数是模拟 Eva 请求 **0 → 1 → 1**、任务提供方启动始终 **0**；模拟预算允许八次请求，使错误的额外调用可被观察。创建矩阵要求五端 × 三切点，缺一项即失败。`before_forward` 是服务入口处确定的持久化前切点，**不宣称杀在 SQLite 事务内部**；存储事务回滚由既有核心与 IPC 用例单独验证。原始 handoff 重放发生在同一 GUI 的 Created 之后；不同项目及其他恢复范围仍由共享 IPC 单列，不扩张为新 GUI 旧上下文重放已经通过。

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

### 本轮新增纯工具验证

初版创建工具本地执行了 **34 项根工具测试、57 项 creation 测试、5 项协调器原生定位 helper 测试，共 96 项，均通过**；原始[执行日志](../evidence/eva-draft-2026-12-01/local/driver-third-tests.log)与[执行记录](../evidence/eva-draft-2026-12-01/local/driver-third-tests.json)单独归档。它们分别验证原有证据门禁和辅助二进制收据、真实创建驱动的隔离/帧解析/持久化切点判断、原生控件定位的边界。creation 测试中的完整有效档案是明确标记的单元夹具，进程身份、截图和帧均为测试输入，不能计入十五项实际 GUI 验收。纯门禁拒绝额外提供方调用、重复 Save/Created、错误来源或项目、Created 早于成功 Save 回复，以及不足十五项的矩阵；同时容许回复已送出、其转发日志尚未写下时，另一个中继线程先记录 Created 的合法竞争。

两组根目录工具的复现命令是 `python3 -m unittest discover -s tests/terminal-family/eva-draft -p 'test_*.py' -v` 和 `python3 -m unittest discover -s tests/terminal-family/eva-draft/creation -p 'test_*.py' -v`。这些新增数字不改写此前 20 + 2、22 或 30 项执行时点的原始日志；也不表示本地 AF_UNIX 限制已解除。

## 6. CI 实际结果与剩余范围

本节先登记 master [run 46598414926](https://github.com/beamiter/jterm_core/actions/runs/46598414926)，运行 head 为 `a475612a880415b5baae9f568322fba8de21b228`，验收驱动内容来自 `6406edfe08261dbf94e5a5197188db378e091287`。inputs 作业 `142473218565` 和 services 作业 `142479764190` 均已成功。下表记录已实际取得的首轮证据；第二轮在下方单列，不覆盖历史失败，也不沿用旧 staging run 的结果。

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

### 第二轮 services：已实际复跑并归档

master [run 46609577827](https://github.com/beamiter/jterm_core/actions/runs/46609577827) 的 services 作业 `142515950239` 已成功；其 head 与 driver commit 均为 `b9dc5e506b3b764e67d0fc51606124bd835ae0ae`。原始 [artifact `15468587765`](https://github.com/beamiter/jterm_core/actions/runs/46609577827/artifacts/15468587765) 归档为 [ci-second-services](../evidence/eva-draft-2026-12-01/ci-second-services/)；15 个原始文件共 **57,747 字节**，ZIP SHA-256 为 `521ac0c8d6f0ea5860d04cacdce51b50e1d20ebe0f868721bd0f03cae93f179a`。其 [manifest](../evidence/eva-draft-2026-12-01/ci-second-services/manifest.json)、[当时 driver](../evidence/eva-draft-2026-12-01/ci-second-services/driver.py)和[当时冻结输入](../evidence/eva-draft-2026-12-01/ci-second-services/frozen-inputs.json)均保留。

| 第二轮实际执行 | 结果 | 原始证据 |
| --- | --- | --- |
| 协调器恢复 reducer | **3 / 3 通过** | [coordinator-unit.log](../evidence/eva-draft-2026-12-01/ci-second-services/services/coordinator-unit.log) |
| 既有核心进程恢复测试 | **3 / 3 通过**，每份日志精确执行 1 项 | [三份核心进程日志](../evidence/eva-draft-2026-12-01/ci-second-services/services/) |
| 五端共享 IPC | **40 / 40 通过**，每端 8 项 | [汇总](../evidence/eva-draft-2026-12-01/ci-second-services/ipc/ipc.json)和[五端原始报告/日志](../evidence/eva-draft-2026-12-01/ci-second-services/ipc/) |

这次复跑仍是实际服务、Unix socket 和持久化层配合合成宿主 peer 的证据，**不构成五端 GUI 创建通过**。截至本次补录，Anvil / Forge 适配作业已排队，尚无本轮结果。新增十五场景创建工具将随新的冻结协调器、服务与辅助 jsh 输入再次进入 CI；仅准备好驱动、构建任务和纯测试，不登记为实际场景成功。工作流将各层失败分别留证，不让适配层失败自动取代后续桌面构建或真实创建尝试的结果。

### 首轮发现后的工具修正

适配测试现在分别保存 stdout 和 stderr，并要求两份独立文件的哈希；GTK 原生诊断不会截断 libtest 的具名结果。GTK 使用与已有独立 CI 相同的软件渲染环境。Frost 仅对它的精确默认测试识别既有的父子隔离形式，要求两个具名成功、两个完整单测摘要及正确嵌套顺序，报告 `tests=1`、`test_executions=2`；其余重复名字仍拒绝。进程非零退出始终失败。

本地新增回归后 **30 / 30 工具测试通过**，原始[日志](../evidence/eva-draft-2026-12-01/local/driver-second-tests.log)和[执行记录](../evidence/eva-draft-2026-12-01/local/driver-second-tests.json)已归档。这些测试及历史日志回放验证工具修正，不能替代下一轮真实 GUI。

### 协调器普通 workspace CI

独立 [run 46603822758](https://github.com/beamiter/jcompanion/actions/runs/46603822758) 在安装缺失的 Wayland 开发库后，实际执行 **346 项 workspace Rust 测试，全部通过**（含 3 项新恢复回归）。完整 CI 仍失败于严格 Clippy：`evaluation_feedback.rs` 的 `items_after_test_module` 和 `x11_loss.rs` 的 `too_many_arguments`；这两份文件与原始基线内容一致。11 个后续步骤因此未运行，不能称为整条 CI 通过。[完整日志及前后记录](../evidence/eva-draft-2026-12-01/coordinator-workspace-ci/)保留了这一限制。

### 第三轮：工具夹具在 runner 上暴露 inode 复用

[run 46616078911](https://github.com/beamiter/jterm_core/actions/runs/46616078911) 使用 driver `68d1ea28b01271f1084578ce5111e1cc5bc10b8f`。inputs 作业 `142533591524` 实际执行根工具 **34/34 通过**、creation **56 通过、1 失败**，因此 services 和五端 adapters 均跳过，未产生任何本轮产品恢复结果。[完整原始日志](../evidence/eva-draft-2026-12-01/ci-third-inputs/inputs.log)与[摘要及 SHA-256](../evidence/eva-draft-2026-12-01/ci-third-inputs/manifest.json)单独保存。

失败的纯测试用普通文件模拟 socket inode，删除 proxy 后立即创建 symlink；runner 文件系统复用了刚释放的 inode，测试没有构造出预期的不同身份。现在先将旧 proxy 重命名、保留其 inode，再创建外来 symlink，并显式断言两者身份不同。实际 socket 校验仍要求 socket 类型、当前 uid 和 0600 权限，原有外来节点拒绝逻辑不变。修正后的本地[57 项 creation 重跑日志](../evidence/eva-draft-2026-12-01/ci-third-inputs/fixture-rerun.log)只验证工具；新的 CI 必须重新执行服务及 GUI 场景。

### 第四轮：39/40 IPC，通过结果与重启采样失败分别保留

[run 46617282202](https://github.com/beamiter/jterm_core/actions/runs/46617282202) 使用 driver `2a217b34521a49650bde8378836a569c47dfaa90`，协调器为 `bd9916b23d964c3178e7d67ef69a11a5d3abc1d6`。inputs 实际通过 **34 + 57 项工具测试**；[完整日志及摘要](../evidence/eva-draft-2026-12-01/ci-fourth-inputs/)单列。services 作业 `142537906060` 编译成功，并通过 **5 项定位 helper、3 项协调器恢复、3 项既有核心进程恢复**，随后 IPC 为 **39 通过、1 失败**：Anvil、Forge、Frost、Aether 各 8/8，Ember 7/8。当时工作流仍按 services 总体状态阻断了 adapters，没有实际 GUI 结果。

唯一失败发生在 Created 后重启协调器的报告序号检查：读到 `reports=3`，与重启前相同。源码顺序表明 listener 在 `Log::open` 前绑定；测试的 `start()` 只等待 socket 可连接，随后直接读持久账本，可能在新协调器加载前读到旧 `Running` 行。现在该同步点使用既有完整草稿断言，在 5 秒内等待同一 operation 的报告序号确实推进；若没有恢复仍失败，不重试整个用例。UUID、Created、空成功回执、双服务重启、后续幂等性和提供方计数断言均保留。

原始 [artifact 15470424498](https://github.com/beamiter/jterm_core/actions/runs/46617282202/artifacts/15470424498) 已归档为 [ci-fourth-services](../evidence/eva-draft-2026-12-01/ci-fourth-services/)，附当时 driver、冻结输入和逐文件 SHA-256。原始 ZIP 摘要为 `f411aa79dd75f011b5a8fb0e35656724c47a95075ff294a6c3fae3a36eca1fd3`。四端成功报告及全部源、二进制身份再次核验，整体门禁明确拒绝此失败矩阵；没有改写为 40/40。全部 40 个观测的 mock 请求数为 **1→1**，25 个草稿观测均零任务启动，15 个显式执行观测各启动一次；Ember 失败项的正常计数不使该项变为通过。

工作流现在将成功构建的服务二进制与服务测试结论分开：即使某个 IPC 用例失败，只要构建身份齐备，也继续独立收集五端真实 GUI 证据。严格汇总仍要求服务、适配层、原生重开和十五个创建场景全部通过。

### 收紧真实创建门禁：必须证明新协调器推进了账本

同一启动顺序问题也适用于真实创建驱动：实际 GUI 窗口出现和 Workspace 任务列表可读，都不能替代 Eva 的新账本恢复证据。现在 `both` 模式的两个已持久化切点，在确认旧协调器因 SIGKILL 退出后、启动新协调器前，原样归档 `operations/coordinator-killed.json`。恢复后及 GUI 重开后的同一 operation 必须保持精确任务/来源绑定、Running 和空成功回执，且报告序号严格超过这份退出后基线。不能只超过更早的 Save 前快照；旧协调器可能在 GUI 退出与自身被杀之间已经恢复过一次。

独立校验器重新核对原始账本 SHA-256，以及退出、采样和新进程启动的单调时间顺序。旧 Running 行只会继续等待，到期即失败，不重试整个用例。保存前 Unknown 情景和仅重启 GUI 的诊断模式保持原语义。新一轮本地实际通过 **34 项根工具 + 60 项 creation + 5 项定位 helper，共 99 项**；[原始日志](../evidence/eva-draft-2026-12-01/local/driver-coordinator-baseline-tests.log)与[执行记录](../evidence/eva-draft-2026-12-01/local/driver-coordinator-baseline-tests.json)保留该工具级范围。`b262262…` 的 [run 46619590189](https://github.com/beamiter/jterm_core/actions/runs/46619590189) 在此门禁收紧后由新驱动运行替代，不能充当完整创建验收通过。

### 第六轮：服务和三端已保存草稿恢复通过，实际创建仍被工具阻断

[run 46620826189](https://github.com/beamiter/jterm_core/actions/runs/46620826189) 的 head / driver 是 `3a5a73264bae00ae6152190aa2fa55af3132f5c1`。inputs 实际通过 **34 项根工具 + 60 项 creation 单测**；services 通过 **5 项定位 helper、3 项协调器恢复、3 项既有核心进程恢复及 40 项共享 IPC**。完整 [inputs 记录](../evidence/eva-draft-2026-12-01/ci-sixth-inputs/)与 [services 原件](../evidence/eva-draft-2026-12-01/ci-sixth-services/)分别归档；后者再次由该轮历史 gate 独立校验五端报告和四份具名 Rust 日志。40 项 mock 请求均为 **1→1**，25 项纯草稿保持零任务启动，15 项显式执行各仅启动一次。

| 真实前端 | 默认 / 恢复 adapter | 已保存草稿 SIGKILL + 协调器重启 + GUI 重开 | 三个实际创建尝试的实际停止点 |
| --- | --- | --- | --- |
| [Anvil 原始证据](../evidence/eva-draft-2026-12-01/ci-sixth-native/anvil/manifest.json) | **1 + 1 通过** | **失败**：Start Claude 的 OCR 假阴性，尚未杀进程 | 按错误的 terminal role 定位，未输入来源命令，均未到 Save |
| [Forge 原始证据](../evidence/eva-draft-2026-12-01/ci-sixth-native/forge/manifest.json) | **1 + 1 通过** | **失败**：同上 | 同上，均未到 Save |
| [Ember 原始证据](../evidence/eva-draft-2026-12-01/ci-sixth-native/ember/manifest.json) | **0 + 0 项执行，失败**：误用 `--lib` | **通过** | 真实来源命令、新失败事实、Eva 连接及问题输入已发生；xclip sentinel writer 等待超时，尚未提交提问或到 Save |
| [Frost 原始证据](../evidence/eva-draft-2026-12-01/ci-sixth-native/frost/manifest.json) | **1 + 2 逻辑用例通过**；默认父子实际执行两次 | **通过** | 与 Ember 相同，三个场景均未到 Save |
| [Aether 原始证据](../evidence/eva-draft-2026-12-01/ci-sixth-native/aether/manifest.json) | **3 + 4 通过** | **通过** | 真实 jsh 命令退出 7，但仍等待原生 presentation feedback；未建立 Eva relay 连接，未取得协调器事实，均未到 Save |

三个成功的 seeded native 报告均通过当时严格 gate 的独立重放：同一 task UUID / incarnation / 完整 Eva binding、`created` / sequence 1、catalog 1、原 GUI 的 SIGKILL / pidfd 退出以及新 PID / start ticks；协调器也确实换了进程。提供方计数保持 **0→0**。这些草稿由真实 Workspace API 预置，不能充当 GUI 中新建草稿的恢复证据。

十五个 creation 报告均保留失败，mock 请求与任务启动都是 **0→0**，Save 和 Created 都未发生。因此不能据零调用宣布“不重复启动”已在三个实际切点成立。最终 [matrix.json](../evidence/eva-draft-2026-12-01/ci-sixth-matrix/matrix.json) 的 `passed` 为 false；[原始总门禁日志和 ZIP](../evidence/eva-draft-2026-12-01/ci-sixth-matrix/)保留其拒绝结果。五端归档保留 GitHub 原 ZIP、完整 job log、原报告和 stdout / stderr；大型 Cargo metadata、截图、完整 trace 和构建收据原样保存在 ZIP 内，解压即可重放，不把改过的摘要冒充原始运行。

#### 本轮证据直接支持的工具修正

- **GTK 控件与 shell。** 当前 shared terminal 是带固定 label `Shared terminal screen` 的 CursorTextView，并非 AT-SPI terminal role。驱动改按真实 GUI PID、精确 label 和 focused 状态定位；在私有 HOME 中加载冻结实际二进制通过 `--shell-integration bash` 导出的脚本，先检查退出码、非空和 `bash -n`，再归档脚本、SHA-256 与 startup 内容。事实仍由真实终端命令产生。已保存草稿检测改用现成私有 AT-SPI 控件定位，保持按钮 enabled 检查，不执行 Start。
- **Rust 界面剪贴板。** xclip 后台 selection owner 继承了 `stderr=PIPE`，使启动进程退出后 `communicate()` 继续等 EOF。只把 writer stderr 改成私有文件，保留五秒期限、新 sentinel、真实 Copy 和精确文本比对。真实 fork 子进程回归在旧方法复现五秒超时，修后通过。
- **Ember adapter。** `app::tasks` 由 `src/main.rs` 引入；`src/lib.rs` 不包含这些测试。命令改为 `--bin ember`，保留精确测试名与非零执行门禁。原来退出码 0、running 0 tests 的两份日志不改写为成功。
- **Aether 呈现环境。** 该端仅在实际 X11 compositor、`_NET_WM_FRAME_DRAWN`、`_NET_WM_FRAME_TIMINGS` 和 GDK 完成帧时间成立后接入 Eva。该轮 Metacity/xrender 没有满足门槛；失败截图明确显示等待原生呈现回执，relay 原始事件没有连接。下一轮使用冻结真实 JWM 的 X11 compositor 和显式 frame sync，记录原始 Cargo features、源码、二进制、活动 WM PID 与 frame hints。JWM 自身的 Eva 与桌面 shell 在其私有配置中关闭，只提供真实显示服务；不注入 presentation 或命令事实。

这些都是验收工具或环境修正，没有据此添加新的生产逻辑补丁。初始两份最小产品补丁仍单独列在第 2 节。下一轮重新读取 master 时发现 Ember 前移到 `73a986182db72e261bd1795f741b2121f5a2c60f`；保留其键盘处理与 Memory review 更新，Cargo manifest / lock 和相关任务测试文件未变。运行时 core 同步到 `48e8b3f`，JWM 固定为 `55a67dc10b9881fead14330b971e45d6a18aa934`；精确输入以本轮新冻结文件为准，不能沿用第六轮结果宣称这些新二进制已通过。

本轮工具修正统一复跑实际为 **39 项根工具 + 66 项 creation + 5 项既有定位 helper，共 110/110 通过**；[完整本地日志](../evidence/eva-draft-2026-12-01/local/driver-seventh-tests.log)与[精确命令、内容摘要和执行记录](../evidence/eva-draft-2026-12-01/local/driver-seventh-tests.json)单列。新冻结输入 SHA-256 为 `4fab4be879526a4ff83f7eb83edc32e068d8eb11a55258f2bc7ea8f646a3a89e`。这个数字只对应工具回归，真实 JWM 构建、五端新适配和十五个创建切点仍须由新 CI 的原始结果证明。
