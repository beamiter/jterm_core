# Unified Terminal Organism 2.0

九仓架构、实施顺序和验收以同一份工程总纲维护。[原始方案](https://chatgpt.com/share/6b0fc31d-84b4-83e9-808f-6d0ab20fb9d9?x=20261202) · [协同进化续案](https://chatgpt.com/share/6b115140-acc8-83e9-8b0d-338d09dcc174)

## 职责和依赖

| 仓库 | 权威职责 | 主要模块或入口 |
| --- | --- | --- |
| jterm_core | 终端语义、PTY 和 Workspace 会话与任务 | `jterm_engine`、`jterm_protocol`、`jterm_runtime`、`jterm_remote_client`、`agent_workspace`、`agent_task`、`execution_journal` |
| jagent | sans-I/O 的 Agent 计划、工具、审批、结果及验证策略 | `session`、`provider`、`stream`、`research` |
| jcompanion | Eva 身份、记忆、认知、调度、Provider 和费用账本 | `companion-protocol`、`companion-core`、`companion-cognition`、`companion-memory`、`companion-openai`、`daemon` |
| jsh | Shell 解析、命令执行、作业控制及结构化结果 | `shell`、`agent`、`execution`、`execution_context` |
| Anvil | 精确操作和 Vim 工作区 | GTK 原生交互、`jterm_gtk_view` |
| Forge | 工程和多任务工作台 | GTK 原生交互、`jterm_gtk_view` |
| Ember | 轻量高性能终端 | egui 原生交互和渲染 |
| Frost | 现代交互与独立渲染 | Iced 原生交互和渲染 |
| Aether | 桌面 WebView、浏览器及远程接入 | `src-tauri`、`bridge`、`session`、`web` |

```mermaid
flowchart TD
    UI[Anvil / Forge / Ember / Frost / Aether]
    Core[jterm_core workspace, task, PTY and terminal semantics]
    Eva[jcompanion coordinator, memory and provider]
    Agent[jagent planning, policy and verification]
    Shell[jsh execution and journal]
    Contract[organism_contracts event envelope]
    UI --> Core
    UI --> Eva
    Core --> Eva
    Core --> Agent
    Eva --> Agent
    Shell --> Agent
    Shell -->|durable execution journal| Core
    Core --> Contract
```

图中终端到协调器的连接由既有 host adapter 承载。jsh 和 jcompanion 新消费方采用事件契约时，先验证生产依赖图无循环。会话、任务、审批、记忆和执行各自保留其权威存储。前端接收状态与可用动作，再将输入交还权威所有者。

## IPC 与状态一致性

工作区使用本地同 UID socket 和单写者 SQLite。终端附着受输入租约控制。已运行的 PTY、可恢复历史和失联任务在界面上有明确状态。Eva IPC 保留作用域与许可检查。独立的 Provider 凭据层负责取用个人 Key，模型调用由协调器/监管的后台进程执行。请求边界关联模型、预算、作用域、授权和用量。验收使用 fixture 注入中断、超时、流式响应和未知终态，并另行记录经明确批准的真实调用结果。[Workspace host](../agent-workspace-v2.md) · [Eva host adapter](../eva-host-adapter.md)

跨组件采用 [`organism_contracts`](../../crates/organism_contracts/) 的版本化事件信封。保留 `event_id`、`operation_id`、`correlation_id` 和已知因果关系，时间戳使用 Unix 毫秒。未知作用域保持缺省。任务、操作、记忆、权限、Workspace 和能力协议的后续版本分别沿既有权威类型演进。各适配器需提供旧记录迁移、同版新增字段、未知版本和重复 ID 的 conformance 样本。每条事件还需有授权发布与消费边界。跨组件的持久派发和重放以同一已提交操作为单位，观察者对未知结果保留未知态。

```mermaid
sequenceDiagram
    actor User
    participant UI as Terminal adapter
    participant Eva as jcompanion
    participant Agent as jagent
    participant Host as Workspace host
    participant Shell as jsh
    User->>UI: Request task for selected project
    UI->>Eva: Scoped context and intent
    Eva->>Agent: Reviewable plan
    Eva-->>UI: Proposal and approval state
    User->>UI: Approve exact proposal and start saved draft
    UI->>Host: Authorized task mutation
    Host->>Host: Commit task and operation identity
    Host->>Shell: Execute approved operation
    Shell-->>Host: Start and authoritative command outcome
    Host-->>Eva: Correlated observations
    Eva->>Agent: Verify against required evidence
    Eva-->>UI: Verified outcome or recovery state
```

`jterm-sessiond --shell-events SESSION_ID` 从现有 jsh 日志导出指定 session 的 Start、退出码和时长，每行一个事件。`jterm-sessiond --watch-shell-events SESSION_ID` 持续订阅同一日志，启动时发送当前快照，随后只在该 session 的事件变化时发送新快照。每行是一个含 `schema_version`、`session_id` 和 `events` 的完整 JSON 对象，当前快照版本为 1。operation ID 由 shell 会话、命令 ID、序号和开始时间共同确定。消费者用每个完整快照替换当前视图，借此反映冲突撤销和保留期淘汰。读日志失败时订阅以错误退出，消费者应将上一份视图视为过期，重连时读入新的完整快照。两个入口均只导出状态元数据，沿用本地 journal 的访问校验。[真实 PTY 验收](../../tests/terminal-family/live-jsh-events.py)

已绑定 Eva 操作的 Workspace 任务可使用支持记录模式的 jsh 执行明确批准的验证配方。宿主先落盘验证操作与尝试编号，再向独立 PTY 传递一次性会话标识和私有日志位置。jsh 独占创建日志，记录命令摘要、起止时间与退出码。宿主读取唯一的 Start/Finish 对，核对配方摘要、工作目录、受监管进程的退出和验证前后的工作树，再持久化状态回执。缺少 Finish、退出码冲突或证据过期都会使该次结果保持未确认。旧版 jsh 保留原有的进程退出判定，缺少关联回执。Eva 通过 `InspectEvaHandoffWithShellValidation` 核对原操作、宿主、项目与修订后读取状态回执。回执不包含命令摘要、路径或输出，任务验收仍由既有操作负责。[真实 Workspace IPC 入口](../../tests/agent_workspace_host.rs)

在运行 Workspace 宿主的账户下，可以通过 `jterm-sessiond --jterm-validation-events < binding.json` 复查当前验证尝试。输入为原 Eva 交接绑定，包含 `operation_id`、`origin_host_id`、`project_id` 和 `origin_revision`。输出为一个 JSON 数组。前两条事件保留 jsh 的 Start/Finish 身份，第三条 `WorkspaceValidationCompleted` 以 Finish 为原因，使用验证操作 UUID 作为 operation ID，并用 correlation ID 关联原 Eva 操作。当前尝试缺少已提交的回执或绑定不匹配时输出空数组。宿主重启后重读同一回执会得到相同事件。该入口只连接已运行的本地宿主。[固定回放样本](../../crates/organism_contracts/tests/fixtures/v1/workspace-validation.json)

## 五端交互与 Organism 3.0

各端沿用本地渲染和输入法。共享命令入口识别同一动作 ID、标题、描述、作用域和状态，布局选择由产品决定。验收覆盖 Eva 对话、Agent 管理、Task、项目上下文、历史、记忆、文件引用、审批、通知、任务恢复和迁移。体验标准覆盖键盘、鼠标、IME、缩放、可访问焦点和响应反馈。先用 Anvil/Forge 的原生动作做基准，再在 Ember/Frost 与 Aether 的实际 UI 复验同一场景。

ASCII Organism 的 Minimal、Interactive 和 Command Center 三种模式保留同一份事实投影。生理系统消费真实 CPU、内存、GPU、网络、PTY、会话、Agent 和 Provider 状态。认知系统表达观察、理解、规划、执行、审查、反思、等待及异常。协作视图显示 Agent 身份、角色、任务和责任。休眠、唤醒、恢复和跨端迁移跟随生命周期事实。现有本地 Organism 渲染、活动和提醒可作为适配基础。[ASCII Organism](../ascii-organism.md)

## 验收矩阵

| 验收面 | 当下可运行的证据 | 完整方案所需的证据 |
| --- | --- | --- |
| `core-contract-ci` | 公共信封 conformance、jsh journal 到信封测试、独立终端 wire/engine 测试 | 所有协议族的版本、迁移和消费者 conformance |
| `cross-terminal-ci` | [五端差分](../../.github/workflows/copy-differential.yml)、五端原生草稿交接、Aether 的 OpenSSH 接管，以及 Forge 宿主管理器到 Aether 适配器的同一运行任务交接 | 在两端原生界面操作同一运行任务，验证五端审批、待办、上下文、物理输入和布局 |
| `organism-integration-ci` | Aether 在原生界面串联项目上下文、DAG 审阅、jsh、Vim 验证、计划执行回执和已批准项目记忆。计划随后可转交其他原生界面 | 在生产 Provider 和目标发布环境复验同一链路 |
| `crash-recovery-ci` | [Eva 草稿恢复](../../.github/workflows/eva-draft.yml)、Workspace 租约及 jsh journal 检查 | 在每个提交、调度、付费调用及执行窗口注入崩溃，统计状态正确率与重复执行/调用次数 |
| `performance-ci` | 解析和帧发布 smoke，以及五端共 1500 个私有软件显示的真实 PTY 像素样本 | 固定版本与硬件采集 P50/P95 输入和帧延迟、滚动吞吐、CPU/GPU、RSS/长期增长、UI 布局、Shell 开销和事件丢失率、Provider 首 token/费用/失败率 |

每个验收报告固定源提交、依赖锁、产物和环境，保留原始可重跑证据。语义、原生界面、安装包和物理显示分别用对应场景验收。性能对比固定硬件、显示协议、字体、缩放、渲染器、输入和采样规则。以真实故障注入、去重断言和真实 Provider 用量分辨超时、等待、失败、验证通过等结果。

## 分批推进与发布

| 阶段 | 建议的变更顺序 | 进入下一阶段的证据 |
| --- | --- | --- |
| 0 架构稳定 | 九仓基线 → 公共信封与兼容性 → 五端能力与物料清单 | 版本固定、可复验的依赖图和协议 fixtures |
| 1 共享运行时 | 事件归属与持久派发 → jagent 计划和 operation → Workspace 会话/任务 → jsh 执行反馈 → Eva 消费与 Provider | 用实际 IPC 证明同一任务、operation、指令和结果可回查，故障恢复不会重复执行 |
| 2 五端收敛 | Anvil/Forge → Ember/Frost → Aether 桌面与远程 | 五端原生审批/恢复/交接验收，同一个工作区和运行身份 |
| 3 智能演进 | 项目隔离上下文和四层记忆 → 多 Agent DAG → 智能 Shell → 自主工程闭环 → Organism 3.0 | 冲突、来源、置信度、时间衰减、授权撤销及项目隔离实测，工程任务可审计回放 |
| 4 性能与跨设备 | 渲染/大型工作区 → 检索/Provider → 远程恢复 → 长时间稳定性 | 真实设备与故障运行、重复性能数据、发布包安装和回退 |

架构协调记录依赖和可并行项，核心、智能、五端各自拥有实现，独立验收使用候选锁。每项任务记录仓库、依赖、协议改动、并发修改风险、验收和回滚。跨仓 PR 顺序是协议、真实依赖顺序中的运行时、五端适配、集成和性能、发布。每批改动交付单元、集成、语义一致性和适用的崩溃/性能证据，更新文档并通过 CI。发布时保留上一版本的锁和产物作为回退点。提交和推送到 Master 以用户明确授权为准。

首批已验收源码经 GitHub API 按依赖顺序发布到九仓 `master`。API 返回的真实提交用于再次生成锁和 GTK 包输入，已按远端提交回读并验证九仓锁定图。后续私有候选以这些已发布提交为基线。[jagent](https://github.com/beamiter/jagent/commit/6d4b1b180314a775affe957b167fba3c2a0b80f8) · [jcompanion](https://github.com/beamiter/jcompanion/commit/400995de94b6eac9badc0ff8c72bca2905668547) · [jterm_core](https://github.com/beamiter/jterm_core/commit/a9017fd3bd105906115531186df813d18f16530b)

## 可重跑基线

```sh
python3 scripts/organism-baseline.py --verify
python3.12 scripts/terminal-plan-catalog.py --verify-sources ..
cargo test --locked --manifest-path crates/organism_contracts/Cargo.toml --all-targets
cargo test --locked --test journal_lifecycle_end_to_end
```

基线覆盖九仓十一份生产锁文件，记录分支提交与依赖 commit 两种身份。七份终端锁文件统一到 `58843a09`。jagent 在 jsh、jcompanion、核心/五端锁文件中分别为 `5513d173`、`ed038192`、`f269c3c6`。jcompanion 供核心和五端消费的版本为 `9aa56954`。版本升级按实际合同逐层验收。源码基线与运行、安装和发布凭证独立留证。[九仓基线](organism-baseline.json)

## 首批集成与发布顺序

1. 先验收 jagent 的 DAG 和脱敏回归。DAG 投影就绪任务，由现有 Agent 会话提供审批、执行及验证结果。Workspace 已可把一批已存在任务及其依赖写入同一队列修订。jcompanion 消费 DAG 时，把节点、已批准 operation 和真实任务 ID 持久绑定，恢复时按原绑定查询。Workspace 按明确验收的依赖放行下一节点。
2. 验收 jcompanion 原子派发。每个外部派发记录与恢复绑定一起落盘，真实 IPC 重启检查验证现有任务的身份与启动次数。独立验收 Provider 依赖变更。
3. jsh 的候选锁已切到 `7c555e76`，保留 shell 兼容性报告。核心的同版尝试发现重复脱敏改变命令摘要，导致 Workspace 的隐私确认失败。核心当前锁仍用 `f269c3c6`。修复后的 jagent 源通过本地 family override 复测。发布时固定修复后的提交，并重复协议、隐私确认和任务恢复验收。
4. 核心版本固定后，更新五端生产 manifest、lock 和引用该核心的打包输入。五端已接入四个共有 Eva 命令入口。已修改的原生 Rust 消费端在发布前使用 `scripts/family-cargo.py` 的私有锁覆盖核验。发布验收覆盖实际点击、IME、拒绝/批准以及同任务跨端恢复。

本地证据覆盖 Rust 1.89 核心集成套件、真实 jsh PTY 事件、Workspace 批量更新时的 SQLite 写入故障、宿主重启及显式启动去重。jcompanion 通过 110 个 daemon 单测、8 个真实 IPC 委派/重启和 8 个工作区恢复场景。jagent 的 DAG、生命周期和脱敏通过 Rust 1.86 全套测试。解析和帧发布均通过 smoke，完整性能门槛使用后续固定硬件验证。

五端候选通过 Anvil 32 项和 Forge 37 项键绑定测试、Ember 23 项和 Frost 14 项命令面板测试、Aether 705 项前端测试。Aether 的生产 bundle 包含四个共享动作及其入口。Rust 前端使用候选核心的本地依赖覆盖，Anvil 和 Forge 使用仓库的 Nix 开发环境。原生窗口操作和安装包验收仍属于发布阶段。

共享磁盘上的命令历史测试有并发锁和 flush 超时。并发锁超时也在冻结的原始提交重现。命令历史 29 项在隔离临时文件系统通过，其余核心库测试与集成测试在正常文件系统通过。原始提交的整仓格式检查仍有差异。以上证据对应本地候选，正式 CI、五端生产锁和安装包留待发布验收。

## 私有锁定候选与第二批运行时验收

jcompanion 现通过正常 IPC 创建、查看和选择 DAG 节点。待选节点绑定待批准提案的 ID、摘要和原上下文。协调器通过现有 handoff 路径发出已批准任务，重启后按原操作读回账本和宿主回执。真实 IPC 验证了同范围内无关提案不会占用节点，未知操作不会重放。同一 daemon 的项目记忆使用已审查修订时间优先检索，正文和来源在同一次查询中绑定。隔离 Provider 测试验证了最早建立条目的最新纠正进入有界上下文。

从九个工作区生成独立的 Git 锁定候选。工具按实际依赖顺序固定 Git 源，生成并核验 Cargo 锁，以及 GTK 的 Nix 源哈希、Flatpak Cargo 源清单和审计源码包。三个共享 Git 源均可用 `candidate.json` 对照具体锁文件。所有候选 Git 提交和生成的发布输入位于指定私有目录。原工作区依赖发布按同一顺序再推进。

```sh
python3.12 scripts/organism-candidate.py --output /path/to/new-candidate
python3.12 scripts/organism-baseline.py --root /path/to/new-candidate/source \
  --verify /path/to/new-candidate/candidate.json
```

在同一私有候选上，jcompanion 的 `--locked --offline` 构建只解析一个固定的 jagent Git 源，3 项计划 IPC 和 8 项项目记忆 IPC 共享同一个已记录二进制。Forge 和 Aether 生成锁定 GUI 二进制，Anvil、Ember 和 Frost 通过同一核心的锁定编译检查。Anvil 和 Forge 的本机架构 Nix 声明通过求值，Flatpak 源清单通过按锁文件重新生成后的逐字节比较。

Aether 优化构建的 Debian 候选通过独立 dpkg 根中的安装、升级、原二进制降级和工作区备份恢复。Aether 原生界面通过批准保存流程的三个崩溃切点。实际 Aether → Forge 交接保留同一任务 UUID、Workspace ID 和 Eva 来源绑定，Forge 显示同一 Codex 草稿及启动动作。

Forge 保存的未启动 Eva 草稿也适用 Workspace 的队列启动校验。Aether 使用同一核心判断显示导入的草稿目标和原有启动入口。两种保存方式均实测重启后显式启动只执行一次。增量核心和 Aether 候选与前一精确锁定 Forge 二进制通过实际 Forge → Aether 交接，保持原任务、工作区和批准绑定。两个交接方向均只创建一个草稿，任务 Provider 启动次数为零。更新后的 Aether Debian 包再次通过安装、升级和回滚。

性能对照跑完 E01/E06 的 40 次子进程试验。两组实际使用相同内核源码和对应二进制，时间波动反映共享主机噪声，正式时延门槛仍需在固定环境核验。

同一个锁定 Forge 二进制在两个独立的私有 X11 桌面各完成 30 轮命令面板键盘操作。常驻 AT-SPI 探针核对拥有焦点的输入框和过滤后的唯一结果，探针请求的中位耗时约 40 毫秒。两轮打开 P95 为 443–499 毫秒，查询 P95 为 489–512 毫秒。数据覆盖按键到界面可访问性就绪的观测链路，物理显示的帧时延仍需独立验收。[测量入口](../../tests/terminal-family/palette-native/README.md)

同一 Forge 构建另做三轮各 100 次的按键到像素测量，固定 120×40 网格及 CPU 亲和范围。时间戳串联 XTEST 输入、实际 PTY 读写和 XGetImage 像素读回，三轮 P95 均在 30.33–30.42 毫秒。环境为私有 Xvfb 和 Cairo 软件渲染。[测量入口](../../scripts/terminal-performance/README.md#x11-key-to-pixel-companion-probe)

Anvil 和 Aether 各另做三轮、每轮 100 次真实 PTY 像素观测，原始记录保存各自的源码、二进制、显示配置和时间戳。软件显示下 Anvil 的 P95 为 30.06–30.37 毫秒，Aether 为 164.97–193.18 毫秒。Aether 的 PTY 输出刷新至可见像素的中位耗时约 126 毫秒。[测量规程](../../scripts/terminal-performance/README.md#x11-key-to-pixel-companion-probe)

Ember 和 Frost 也各完成三轮、每轮 100 次。Ember 的调试构建在软件 GL 下的 P95 为 847–860 毫秒，Frost 为 108.70–216.31 毫秒。五端共保存 1500 次按键到可见像素样本，各端的源码、构建模式、窗口几何和渲染路径独立留证。统一发布配置和物理显示呈现仍需验收。

在同一 QA9 Aether 构建的私有 Xvfb 中，分段观测把 PTY 刷新、Tauri Channel、Canvas、原生窗口像素和根窗口像素串联起来。默认测试设置的中位数约为 5、1、46 和 73 毫秒。固定帧同步设置进行软件合成开关对照时，客户端窗口到根窗口的延迟随合成路径变化。该记录用于定位软件显示的交付阶段。[分段测量入口](../../../aether/scripts/test-x11-terminal-stage-timing.py)

同一 QA9 构建在私有无头 Wayland 会话中完成 600 次实际按键、PTY 和像素复制的串联观测。三轮 pixman 与三轮 RTX 4090D GLES2 的 P50 区间重叠，分段记录显示主要等待发生在 Canvas 绘制后。硬件路径由实际 EGL、GLES 和 DRM 渲染节点记录确认，物理呈现仍需独立验收。

QA12 Aether 在同样隔离的 Wayland 路径中持续向真实 PTY 写入 Unicode 滚动输出 330 秒，目标速率 128 KiB/s。600 个有效按键到合成器像素读回样本的 P50/P95 为 279/432 毫秒。PTY 输出刷新到像素读回的中位数为 274 毫秒。客户端用 Cairo 绘制，合成器用 RTX 4090D 的 GLES2 和 GBM。物理显示和同版五端对照仍需验收。

随后固定同一 QA12 Aether、文本负载、显示和 CPU 亲和性，以默认、关闭 WebKit 合成、关闭合成、默认的顺序完成四组，每组 60 个样本。两组默认的按键到像素 P95 分别为 494 和 350 毫秒，两个诊断组分别为 94 和 97 毫秒。Canvas 绘制到像素读回的中位数从两组默认的 288 和 198 毫秒降至两组的约 23 毫秒。该结论限定在 Wayland、软件 WebKit 客户端和 NVIDIA 无头合成环境。

保持同一无头合成器和负载，进一步比较客户端渲染器。QA12 强制软件客户端的短程 P50/P95 为 325/411 毫秒，采用平台默认客户端时为 40/55 毫秒。QA14 在平台默认客户端上完成 120 秒、200 个有效按键样本，P50/P95 为 32/52 毫秒，Canvas 到像素读回的中位数为 19 毫秒。应用和合成器分别记录了实际 NVIDIA EGL 上下文，WebKit 进程持有相应渲染设备。该证据覆盖无头合成和像素读回，物理显示及长期稳定性仍待验收。

## 运行中终端与长期回执

Workspace Host 可以列出正在运行的 CLI 终端，按运行实例的 epoch 接回原 PTY。已占用的输入租约、已退出的实例和不匹配的会话身份会被拒绝。Aether 本地目录保留观察到的 epoch，使用同一接管路径渲染实时视图。连接实际 OpenSSH 服务的隔离回环测试覆盖了输入租约竞争、旧窗口异常退出、原屏幕恢复和交接后输入，整个过程只启动一次 Provider。[接管命令](../agent-workspace-v2.md#continue-a-running-provider-terminal-on-another-device)

锁定候选的 Aether 优化二进制在私有 X11/WebKit 环境通过 15 项真实 Workspace 断言。历史文件缺失时可恢复运行中的 PTY，旧实例退出后，缓存的选择会拒绝重连。另用锁定的 Session Host 二进制做了 20 次本机 OpenSSH 接续，从启动 SSH 到确认原 PTY 输出的 P50/P95 约为 194/205 毫秒。两项数据针对本机回环场景，物理跨设备的时延仍须实测。新版 Aether Debian 包通过独立工作区备份恢复及软件包安装、升级和降级。

独立 OpenSSH 回环验证了运行中的原生 Agent。第二个终端按任务与运行 epoch 接续同一实例的输出。测试用 Claude 驱动记录了原进程和 Provider 会话身份，明确确认后的后续消息沿用同一会话。旧租约、并发控制、旧序号及已停止实例被拒绝。当前入口是宿主机同账号的交互式终端，物理第二设备和真实 Provider 仍须单独验收。[原生接续命令](../agent-workspace-v2.md#continue-a-running-native-agent-over-ssh)

Aether 的原生任务界面按运行 epoch 接回现有任务。任务到达审阅点后，当前控制视图可确认并发送后续消息，宿主核对同一个 epoch、控制租约和已观察的序号。运行 epoch 只在活动宿主的投影中出现。锁定构建通过 26 项实际 WebKit 原生任务断言，包括 Aether → OpenSSH 终端 → Aether 的控制交接。返回界面后，明确确认的后续消息由同一个 Codex 测试进程和线程接收一次。[Aether 原生任务](../../../aether/README.md#agent-workspace)

QA12 另用 Forge 调用的宿主管理器启动任务，在释放控制后由 Aether 的实际任务适配器接管并发送第二轮消息。接管前后的任务、实例、epoch、测试 Provider 进程和线程身份一致。并发控制和旧租约被拒绝。此验收覆盖共享运行时与适配器。该轮覆盖同机连接，后续独立设备的断线接力验收见下文。[接续协议](../agent-workspace-v2.md#continue-a-running-native-agent-over-ssh)

DAG 使用同一权威账本保存计划绑定的终态操作与精确回执。schema 2 升级后先固定现有计划引用，普通历史发生淘汰时归档被计划引用的终态证明。真实 IPC 测试经过 130 次后续派发和重启，确认原验证结果继续支撑依赖投影。独立回退演练验证旧守护进程保持新版账本字节不变，恢复升级前的 schema 2 备份后继续记录。该演练限定在执行账本。[计划运行时](../../../jcompanion/docs/organism-plan-runtime.md)

已结算的 DAG 计划可以显式退役。请求绑定当前项目上下文、计划版本及终态证明。运行中、结果未知或缺少证据的计划保持原有状态与回执。真实 IPC 验证了 16 个计划达到容量后可复用已退役的 4 个名额，并在重启后保留其余计划。历史淘汰试验验证退役仅释放该计划固定的归档证明，普通历史仍保留 128 条。[退役协议](../../../jcompanion/docs/organism-plan-runtime.md)

`jcompaniond --plan-review` 通过常规守护进程入口展示项目上下文、计划结构和分页终态证明。`--plan-retire` 需要用户提交审阅时看到的摘要。真实 CLI 与 IPC 测试覆盖错误项目、过期摘要、32 节点的分页审阅，以及本地审阅角色拒绝派发和权限变更。[操作流程](../../../jcompanion/docs/organism-plan-runtime.md)

Aether 的 Eva 工作卡可在当前已验证的项目中编写、发现、审阅和退役计划。实际界面验收从保存原生任务草稿、创建 Workspace Mission、选择项目开始，随后保存构建与验证两个依赖节点，审阅后明确确认退役。守护进程实收一次创建和一次退役，项目上下文、计划身份及摘要一致，Provider 调用为零。[桌面验收入口](../../../aether/scripts/test-eva-plans-native.py)

在真实桌面验收中，就绪节点先绑定已审阅的 Eva 建议，用户收到回执后再明确批准。随后保存任务草稿，通过队列显式启动，结束原生会话后用真实 Vim 检查工作树。通过验证并显式验收后，原节点凭同一个任务 UUID、operation 和终态检查回执标记完成，依赖节点才就绪。用户再独立审阅并批准，将这些标识和验证结果写入原项目记忆。验收使用隔离的 Provider 测试进程。[执行验收入口](../../../aether/scripts/test-eva-plan-execution.py)

五端共用同一计划工作卡协议。转移码绑定当前计划审阅、接收窗格和项目，认领后计划控制身份变化，原节点的任务绑定和报告权限仍归原执行方。真实 IPC 覆盖一次性认领、审批竞态、活跃任务原地完成，以及接收端绑定新的就绪节点。确实发生转移时计划文件写 schema 3，隔离降级演练确认旧守护进程保留新版文件和账本字节，并能从转移前的匹配备份恢复原回执。[转移协议](../../../jcompanion/docs/organism-plan-runtime.md)

并排桌面验收从 708×936 的 Aether 视口导出计划，经 Forge 原生工作卡认领并审阅原已完成节点的任务、operation 和验证结果。下一节点保持就绪，源窗格的控制权收回，测试 Provider 启动计数保持一次。独立窄窗回归覆盖工作卡滚动边界、停靠、键盘发送、Escape 焦点恢复以及未发草稿保留。[桌面验收入口](../../../aether/scripts/test-eva-plan-execution.py)

Anvil 接入与 Forge 相同的 GTK 计划控件和共享工作卡。在原生界面验收中，Anvil 保存并审阅双节点计划，也在另一条实际桌面流程中从 708 像素宽的 Aether 窗口认领完成任务和 Vim 验证的计划。接收端显示原任务和 operation 的证据，依赖节点保持就绪，测试进程启动计数保持一次。[原生验收入口](../../../forge/scripts/test-eva-plans-native.py)

Ember 和 Frost 的锁定构建在原生窗口中保存并审阅双节点计划，再用同一审阅摘要明确退役。QA12 的四条独立并排桌面流程分别用 Forge、Anvil、Ember 和 Frost 认领 Aether 交出的已执行计划。Aether 视口宽度分别为 708、708、708 和 816 像素。各端审阅了原任务、operation 和验证证据，依赖节点保持就绪，源窗格控制权已撤销，每条流程仅启动一次测试 Provider。[Ember 桌面脚本](../../../ember/scripts/test-eva-plans-native.py) · [Frost 桌面脚本](../../../frost/scripts/test-eva-plans-native.py)

QA14 使用锁定源码重新构建的五端和独立会话宿主、协调器完成了 15 个原生崩溃恢复场景，覆盖写入前、成功回复后和 Created 回执后三个边界，并在每个场景重启 GUI 和协调器。统一脚本另用该候选复验 Aether 单端流程和四种计划接收。两组验收均保留原始构建与运行回执，Provider 接入使用隔离测试进程。[恢复验收](../../tests/terminal-family/eva-draft/creation/README.md) · [计划交接验收](../../../aether/scripts/test-eva-plan-execution.py)

Forge 的发布配置通过全目标严格 Clippy。条件编译下的原生和旧渲染分支保留原有的复制、粘贴、滚动与查找顺序。独立 VTE 对照清单通过 21 项查找预览测试和 4 项终端查找测试。

Aether 的真实 jsh 终端完成一条退出码为 7 的命令。隔离测试保存了 jsh 执行记录及 Eva 的失败任务证据。用户打开失败输出的审阅预览后，只有显式发送才把同一段字节交给 Provider 测试端点，调用次数为一次。[原生验收入口](../../../aether/scripts/test-eva-jsh-review.py)

Forge → Anvil、Ember、Frost 的实际界面验收均保留相同的任务 UUID、Workspace ID 和来源绑定。驱动在私有显示中保留真实窗口证据，并校验目标实际选中及显式启动动作可见。这三个方向和 Forge ↔ Aether 的两个方向均通过 GUI 与协调器重启后的未启动草稿验收。各回执标明对应的锁定二进制和源版本。

已审批的步骤型经验可作为 `Procedure` 进入项目记忆。用户提交及 Eva 建议沿用绑定正文、类别、范围和来源的审查流程。新版九仓候选的五端宿主包同步了同一协议。候选守护进程的真实 IPC 验证审批后的步骤可进入当前项目的 Provider 上下文。该候选的 Aether Debian 包通过安装、升级、回滚和工作区备份恢复。


## 2026-12-03 冻结提交验收

九仓的 `master` 已按依赖顺序回读。八个分支快进，jagent 保持已验收的 `6d4b1b18`。五端使用同一 jterm_core 提交 `a1f3486b`。Aether 的 `f73ee7f2` 包含 GLib 上游修复，并移除了 GTK 宏和 Tauri 配置宏带入的两项停止维护的依赖。Aether 的三份锁文件在无例外配置下通过严格审计。全部 11 份生产锁通过各仓既有策略，核验了 1,020 个注册表版本的校验和及撤回状态。Ember 和 Frost 另有既有的维护状态例外。[Aether 安全修复](https://github.com/beamiter/aether/commit/f73ee7f203e4f302fb99c8e51f8c7b8e6e829ca1) · [本次精确输入的五端托管验收](https://github.com/beamiter/jterm_core/actions/runs/47044340751)

Aether 的发布配置桌面程序与静态桥接程序通过 Debian 包安装、从前一包升级和回滚。原生窗口确认持有的前台 jsh 输出可见，并在重启后从目录重开同一条审核过的 jsh 验证配方。真实 OpenAI Responses 验收独立运行了 6 次请求，全部返回 HTTP 200。按返回用量和冻结单价估算为 0.000667 美元。[验收入口与用量口径](../../../jcompanion/docs/responses-acceptance.md)

两台独立 Linux 主机用 OpenSSH 接续同一个已运行的测试 Provider。中断传输后，第二台设备重新取得控制权，保留同一 PID、PTY、运行期标识和输入输出。观测到一次 Provider 启动，同时争用控制权的请求被拒绝。该项证据覆盖命令行和实际网络断线重连。另一次测试在两台设备的独立私有桌面上分别启动同一冻结 Forge 程序，两个原生工作卡显示同一个运行任务和输出。第一窗确认关闭并退出后，第二窗重新选择任务取得控制权，重复认领被拒绝。第二窗的停止按钮终止了原进程，宿主确认子进程已回收。全程测试 Provider 只启动一次。[工作区接续协议](../agent-workspace-v2.md#continue-a-running-native-agent-over-ssh)

同一台主机上，以这批五端发布构建、120 × 40 终端、相同四核亲和性和独立软件 Xvfb 桌面各执行三轮，每轮 100 次按键。每端三轮的按键至可见像素 P95 范围为 Anvil 17–27 毫秒、Forge 14–31 毫秒、Frost 86–207 毫秒、Aether 137–214 毫秒、Ember 789–896 毫秒。Ember 的 300 个分段样本中，按键到 PTY 读取的中位数为 249 毫秒，输出刷新到像素读回的中位数为 537 毫秒。测量覆盖终端实际 PTY 和窗口像素，物理显示器呈现时刻仍需单独采集。在同一个 Ember 二进制和软件显示路径上，通过已有配置切换到 Glow 后再测 3 × 100 次，三轮 P95 为 196–201 毫秒。两组数据均限定在此软件渲染环境。[像素观测器](../../scripts/terminal-performance/terminal-key-to-pixel.py)

## 恢复与记忆审阅的增量验收

保存时仍在等待模型回复的会话，重开后显示结果未知并等待显式重试。恢复保留已审批的命令及其已知执行结果。宿主可以从原请求所有者读回已有结果，再为本地回复接收建立新令牌。旧回调无法改变恢复后的会话。jagent 检查版本 1 快照和令牌生命周期，核心检查实际快照文件的独占认领和接收动作，jsh 验证执行失败证据在恢复后仍可用于审阅。[恢复示例](../../../jagent/examples/recovery.rs)

Shell 事件订阅同时跟踪日志、目录和锁的修改。真实 PTY 场景覆盖在日志内容未变时撤销目录或锁权限，订阅进程退出，权限恢复后重连并读回相同快照。协调器启动时遇到 FIFO 会及时给出可诊断的结果。私有驻留和操作账本要求由当前用户持有且只允许该用户访问。进程故障场景覆盖七类启动日志，工作区恢复用例在五个应用命名空间中统一验证任务绑定、重复操作和真实 Shell 验证证据。[Shell 订阅验收](../../tests/terminal-family/live-jsh-events.py) · [协调器故障验收](../../../jcompanion/tests/fault_processes.py) · [Workspace 恢复验收](../../../jcompanion/tests/handoff_workspace_recovery.py)

五端记忆面板使用同一套置信度规则。协商通过后显示已评估分数、当前衰减分数和半衰期。设置或清除前需审阅当时的记忆正文、来源、作用域及修订，再单独批准。共享宿主拒绝缺少目标、修订不符或当前连接未协商该能力的审阅。旧协调器仍可使用原有记忆操作。[共享面板逻辑](../../../jcompanion/crates/companion-host/src/work_card.rs) · [协调器置信度验收](../../../jcompanion/tests/memory_confidence_contracts.py)

Eva 发布工作流从当前清单核对五端的生产依赖和 Linux 特性解析，再用清单固定的协调器及工作区宿主执行恢复测试。更新已发布版本时，同批记录到这一清单即可启动该工作流。五端原生草稿崩溃验收另需按发布批次提供含 jsh 和 JWM 的输入。[当前发布清单](family-eva-published.json) · [发布工作流](../../.github/workflows/eva-release.yml) · [原生恢复入口](../../tests/terminal-family/eva-draft/README.md)
