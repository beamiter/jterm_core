# 2026-11-30 五终端 Eva 发布候选审查

**发布决定：暂缓联合发布。** [候选清单](family-eva-release-candidate-2026-11-30.json)固定七份生产 Cargo 图和五份桌面恢复图。三个宿主和协调器检查点已更新。生产核心继续使用五端实际链接的 `a81ef960`。原生输入、恢复绑定及真实 Responses 的放行单位是同一套二进制与对应报告。清单中 `acceptance: unverified` 由源码扫描器生成，表示该工具没有测量这个行为。下表单独记录实际运行过的组件、宿主和历史联合验收。

## 不可变输入与变化

| 仓库 | 上一清单 | 此次清单 | 核对结果 |
| --- | --- | --- | --- |
| Aether | `4f611a80` | [`d5c1904c`](https://github.com/beamiter/aether/compare/4f611a80db3c6a09038c05bdb5d77a581142d5b5...d5c1904c9c80cdefaac207a2f75c29711c6e5590) | 两个提交。调整 AT-SPI/私有 SSH 总线测试与清理，将冷启动桌面依赖安装预算从 7 分钟调到 11 分钟。产品源码、三个 manifest 和锁未变。 |
| Anvil | `06723a8e` | [`06723a8e`](https://github.com/beamiter/anvil/commit/06723a8efe813aa6d1e0ba7a83edcc60b7768c9e) | 与先前清单相同。 |
| Ember | `c3c58f64` | [`b7bafba6`](https://github.com/beamiter/ember/compare/c3c58f640ea9a1216c3653b3e14ec4e9d690cad8...b7bafba63013a5c50b70a2fc00bfa863ed44d791) | 六个 Rust 源文件改动，涉及紧凑卡片与命令面板的绘制顺序、键盘和 IME 事件归属、草稿及面板命令。 |
| Forge | `2396d120` | [`2396d120`](https://github.com/beamiter/forge/commit/2396d12097e2daf072b342f7bb95b955f57d0ad6) | 与先前清单相同。 |
| Frost | `44542e18` | [`768ed8dc`](https://github.com/beamiter/frost/compare/44542e18abfe134562cd05bb064c2725162a3627...768ed8dc745a3fa940a462d6df710ed90bf02a06) | 两个 Rust 源文件改动。恢复编辑器焦点时检查面板代次和上下文修订，调整预编辑、窄窗换行、新回复及内外滚动区域。 |
| jterm_core 生产依赖 | `a81ef960` | [`a81ef960`](https://github.com/beamiter/jterm_core/commit/a81ef960392d55c2d280c0d1a85e70db6710a5a3) | 五个桌面与 Aether session、bridge 的核心包均锁在此提交。原清单和审查前的验证器位于 `a8002662`。 |
| jcompanion 协调器 | `600786ec` | [`cc5ab9ae`](https://github.com/beamiter/jcompanion/compare/600786ec15808dab62bf007a2fa6984aaa1d010f...cc5ab9ae889c0927b6382e6166d3f84453b730a9) | 差异只有已发布的验收记录。协议、价格配置源码和 Cargo.lock 均相同。该提交的 CI 停在 [strict workspace lint](https://github.com/beamiter/jcompanion/actions/runs/46430922194/job/141890156545)。 |
| jagent 独立仓 | `ed038192` | [`ed038192`](https://github.com/beamiter/jagent/commit/ed03819213d8253be7687500487993233d13b1a5) | 协调器解析该修订。五端生产锁里的 jagent 0.7.0 却是 `f269c3c6`。清单保留两个用途的实际身份。 |

Linux target 为 `x86_64-unknown-linux-gnu`。Aether 桌面根包是 `src-tauri/Cargo.toml` 的 `tauri-terminal-lab`，session 与 bridge 是独立图。其余四端各有一个桌面根包。七份锁分别验证默认配置，五个桌面再以 `--features eva-handoff-recovery` 解析一次。五端默认图都没有启用该特性。元数据解析能验证 Cargo 实际启用的特性，构建产物和运行时恢复仍需单独取证。

五端的 companion-host、client、protocol 取自各仓的 vendor 路径，三棵树的摘要分别以 `5f5e7edf3ec8`、`3e9384e543e9`、`d8bf391186bf` 开头。Anvil 和 Forge 还带相同的 companion-process 树 `d9844d25346b`。桌面图解析出的 companion-core 与 eva-character-atlas 锁在 jcompanion `9aa56954`，jagent 锁在 `f269c3c6`。所有生产锁、辅助锁摘要、vendor 树和三个入口文件的完整摘要都可在 JSON 中复核。

本次重新运行 Cargo 1.100.1 的锁定解析，再从同一组源码离线复核，输出与新版清单逐字节一致，SHA-256 为 `6bb8b7354a6fc3b9160c0e817bf67c90768a40d41ae87b5a6b0052c1f03f3ae6`。比较两代 JSON，差异恰好是上表四个仓库的 commit 字段。

## 依赖与核心 CI 的证据

旧 [run 46417683984 / job 141844454046](https://github.com/beamiter/jterm_core/actions/runs/46417683984/job/141844454046) 在 `a8002662` 执行了验证器测试和锁定 Cargo 解析。其 [artifact 15377073139](https://github.com/beamiter/jterm_core/actions/runs/46417683984/artifacts/15377073139) 的 ZIP SHA-256 为 `8e836aa1d3d350b17c4322f60042fe5417c9e68c95966ec22fd63b57b491d46a`。其中 JSON 与[原清单](https://github.com/beamiter/jterm_core/blob/a80026621aab07e4aacff26abb8b55ab2cbced0f/docs/architecture/family-eva-release-candidate-2026-11-30.json)逐字节一致，文件摘要为 `917ed10f79a5a7705909a94019cb08a10afb058c5d7e6e7181ed911f6dec1326`。

核心 [run 46418870265](https://github.com/beamiter/jterm_core/actions/runs/46418870265) 在相同验证器 SHA 上通过四个作业，包括 stable、Rust 1.89、独立引擎 Rust 1.86 与参考终端/TUI。[质量作业](https://github.com/beamiter/jterm_core/actions/runs/46418870265/job/141848531500)在根包 rustfmt 报出 `src/agent_workspace/store.rs` 和 `store/hosted_native.rs` 的差异，后续根包 Clippy 和文档步骤跳过。本次提交按 rustfmt 调整这两个文件。随后本地严格 Clippy 暴露了被格式步骤遮住的 result_large_err：内部工作区队列将整条 HostRequest 放进了错误返回值。调用方只需要发送状态或错误描述，现仅在发送失败时转换原错误文本，保留满队列、断连和唤醒语义。变更后本地根包 rustfmt、所有目标的严格 Clippy 及警告视为错误的文档构建均通过。[Stable 作业](https://github.com/beamiter/jterm_core/actions/runs/46418870265/job/141848530988)实际通过 `eva_handoff_draft_recovers_only_the_exact_persisted_association` 等工作区测试，覆盖真实工作区子进程重启、拒绝错误修订与旧验收、崩溃后避免重复启动命令。TUI/备用屏作业的产物只覆盖终端核心。

## 源码能力与行为验收矩阵

| 能力 | Aether | Anvil | Ember | Forge | Frost | 放行所需的可观察结果 |
| --- | --- | --- | --- | --- | --- | --- |
| 对话 | 有 | 有 | 有 | 有 | 有 | 可见正文与协调器完成的同一回合对应，回车一次只产生一个 operation。 |
| 选区授权 | 有 | 有 | 有 | 有 | 有 | 授权前不发，明确授权后原始字节、目标与范围一致，撤销后迟到的回复失效。 |
| 记忆来源 | 有 | 有 | 有 | 有 | 有 | 比对任务、项目与全局的实际请求，单项撤销、新项目、新会话均隔离。 |
| 任务观察 | 有 | 有 | 有 | 有 | 有 | 原任务 UUID、incarnation、事实序列可追溯，拒绝外部冒充的验证结果。 |
| 关注任务 | 有 | 有 | 有 | 有 | 有 | 已关注的真实任务更新显示一次，解除关注后停止投递。 |
| 移交 | 有 | 有 | 有 | 有 | 有 | 建立草稿、显式启动、验证、人工验收各有独立可观察状态。 |
| 呈现与退场回执 | 有 | 有 | 有 | 有 | 有 | 提交、实际呈现及旧表面退场可按令牌、窗口、原生呈现序列关联。 |
| 连续上下文 | 有 | 有 | 有 | 有 | 有 | 同项目连续三次追问保留历史，切换项目后历史引用归零，接续码重放被拒。 |
| 流式响应 | 有 | 有 | 有 | 有 | 有 | 合法完整决策后呈现，截断、取消和晚到帧均有可核对的请求与账本状态。 |
| 宿主重启恢复 | 显式 feature | 显式 feature | 显式 feature | 显式 feature | 显式 feature | 重连后只读找回精确归属的任务；来源不匹配返回未知，命令与提供方调用次数不增加。 |
| 原生 X11 永久 owner loss | 条件支持 | 无接线 | 无接线 | 无接线 | 无接线 | Aether 需要实际 XID、环境开关、成功协商，以及 JWM 观察者与旧窗口销毁回执。另四端保留常规呈现/退场路径。 |

五端宿主与协调器的协议常量均为 V1。协调器提供记忆 schema 2、决策 schema `eva_decision_v2`、价格版本 `openai-standard-text-2026-11-30`。共同请求上限为 WithdrawalResumeV1、DialogueHistoryV1、VoiceTextV1、CognitionNoticeV1、CognitionProposalV1、CognitionDelegationV1、ConversationContextV1、DialogueProgressV1、ConversationTransferV1、ProviderControlsV1、ProactivityControlsV1。Aether 在特定 X11 窗口可再申请 X11LossV1。实际连接采用 HostAccepted 回包中的子集。旧服务回退、重新连接和桌面后端都可能改变有效能力。协议测试应抓取每次握手的请求和接受集合，以及随后的 claim/退场行为。[宿主协商](https://github.com/beamiter/aether/blob/d5c1904c9c80cdefaac207a2f75c29711c6e5590/vendor/companion-host/src/lib.rs#L839) · [协调器接受逻辑](https://github.com/beamiter/jcompanion/blob/cc5ab9ae889c0927b6382e6166d3f84453b730a9/daemon/src/main.rs#L768)

## 各端实测与阻断

| 宿主 | 可核实的成功观察 | 红项、跳过与仍缺的证据 |
| --- | --- | --- |
| Aether | 新 SHA `d5c1904c` 在[当前原生作业](https://github.com/beamiter/aether/actions/runs/46446247462/job/141944332460)再次通过 PRODUCT.COMPANION.001.NATIVE.001。嵌套 Wayland/X11、真实 WebKit、三次呈现、split 隔离、正文出现与退场，四个谓词均为真。[当前 JSON 的归档](https://github.com/beamiter/aether/actions/runs/46446247462/artifacts/15391769423)摘要为 `3144a56b3f5c51845b22b620bb0f547b60b595a48b414e5d99c61ba5c7ccd0b7`。旧应用 SHA `4f611a80` 也通过此项；整个新原生作业通过，另一个仅供诊断的文件夹预览探针在日志中报告找不到可访问控件。两次 Eva 探针使用相同应用及 daemon 二进制，daemon 源为 `20994811`，桌面采用默认配置。[旧作业](https://github.com/beamiter/aether/actions/runs/46418890111/job/141848599647) · [产物](https://github.com/beamiter/aether/actions/runs/46418890111/artifacts/15379260098) | `d5c1904c` 的 [Linux 主 CI](https://github.com/beamiter/aether/actions/runs/46446247490/job/141944334707)在 Node 测试 498/501 通过，三项失败涉及本地 Channel ACK 的 stream ID（期望 41、实际 42，64 位修订匹配），以及两个快照恢复夹具意外收到 workspace_attention_watch。WebView/IPC 夹具与 X11 永久 owner loss、真实 API 各自需要证据。 |
| Anvil | 原 SHA 的[纯交互预算与 lineage 测试](https://github.com/beamiter/anvil/actions/runs/46418896447/job/141848621877)成功。旧冻结记录有真实 GTK 选区、键盘和分数缩放观察。 | [原生布局](https://github.com/beamiter/anvil/actions/runs/46418896465/job/141848621091)编译时三处找不到 WorkflowArg，止于原生断言之前。link-recovery 跳过的原生情景不提供 Eva 重启证据。需重跑生产 GTK 输入、呈现和宿主崩溃恢复。 |
| Ember | [帧状态测试](https://github.com/beamiter/ember/actions/runs/46430455299/job/141888509620)八项通过。[测试作业](https://github.com/beamiter/ember/actions/runs/46430455299/job/141888509646)中命令面板 IME 候选提交等有具名成功记录。协调器维护者另记录该宿主 SHA 在 X11、360 像素窄窗下 Escape 保草稿、Enter 单次切换。 | 同一测试作业的库结果为 1607 通过、5 失败、14 忽略；五项失败涉及终端解析。主 CI 另有 rustfmt、Clippy 和依赖安装问题。窄窗观察出处为发布记录，未取得可与本组合登记的原始报告。需在两个后端抓焦点、PTY 字节与请求数。 |
| Forge | [Xvfb/GDK X11 原生布局](https://github.com/beamiter/forge/actions/runs/46418914101/job/141848681602)十个具名用例通过，含 caret、PTY 与窄窗布局。[GTK 作业](https://github.com/beamiter/forge/actions/runs/46418914164/job/141848682409)内显式限界选区、去重按钮和不会遮住控件的 Eva 身体三项单独通过。 | 同一 GTK 作业另六项失败；环境提示缺 GTK 输入法模块。记录这些成功用例，保留[主 CI](https://github.com/beamiter/forge/actions/runs/46418914164)和 Vim 像素作业失败状态。多宿主冻结/交接与跨输出呈现需要当前联合二进制。 |
| Frost | [主 CI](https://github.com/beamiter/frost/actions/runs/46431920187)的 release build 成功。[帧回执状态](https://github.com/beamiter/frost/actions/runs/46431920187/job/141893630277)十六项通过。[测试作业](https://github.com/beamiter/frost/actions/runs/46431920187/job/141893629810)有草稿单次放弃、选区/记忆 scope、过期帧拒绝等具名通过项。 | [布局](https://github.com/beamiter/frost/actions/runs/46431920156/job/141893629472)在 rejected press 用例 unwrap 失败。[桌面冒烟](https://github.com/beamiter/frost/actions/runs/46431920150/job/141893629321)的几何探针未生成窗口观察。[native provider](https://github.com/beamiter/frost/actions/runs/46431920218/job/141893629666)测的是剪贴板，X11 三项通过，Wayland 键盘拔出失败。当前焦点恢复与新回复滚动仍需实际 Iced 窗口复验。 |

## 历史发布证据

2026-11-30 21:39（北京时间）公开检查点记载，冻结候选 `8758556b3bc56536dcb2e73e559a95fc0e49b6b5a01ff0348f79f8c67ab2e0b3` 有十个生产构建通过。严格门禁收下 64/117 项，余下 53 项当时未被接受。该数字来自[协调器维护者发布的验收记录](https://github.com/beamiter/jcompanion/blob/cc5ab9ae889c0927b6382e6166d3f84453b730a9/docs/evidence/eva-plan-2026-11-30.md)，其引用的本地 target 产物没有随该 Git 树提交。

| 既有联合门禁 | 旧冻结候选获接受 | 本次审查的处理 |
| --- | ---: | --- |
| 真实 Responses | 10/10 | 已有真实服务记录，含严格 SSE、只读工具、取消、用量、同项目历史与跨项目隔离。新组合需固定协调器与对应 GUI 产物。 |
| IPC 与权限 | 11/11 | 已有模拟提供方和真实进程间通信记录。保留提供方 profile 与工作区子进程身份。 |
| Aether Debian 安装、升级、回退 | 1/1 | 私有 dpkg 根目录的包验收；新包需保留归档及其哈希。 |
| 原生交互 | 30/54 | 五端轮转、呈现、宽度/DPI、IME 和多输出均按具体用例和二进制归属登记。 |
| 性能及耐久 | 12/41 | 八小时试验当时还在运行。缺最终完整报告的行继续待验。 |

[严格门禁](../../scripts/terminal-family-eva-candidate.py)给出全部 117 个行名及所需程序。真实 API 需生产协调器，图形启动还要生产 JWM 和 Forge；恢复 IPC 使用 fixture 协调器及生产 jterm-sessiond。Aether 永久丢失 X11 owner 则要求 Aether、协调器与 JWM 三份精确生产构建、四阶段原生画面和可归属的销毁证据。物理显示器或生产账号环境没有随虚拟桌面测试获得验收。

## 恢复路径的具体风险与补测

Anvil、Forge、Ember、Frost 先注册任务，再尝试将 Eva operation 绑定到新任务。绑定校验出错时记录警告，或找不到来源绑定时跳过绑定，随后仍走到报告 Created 的调用点。vendored reporter 会检查链接并抑制重复回执，因此从代码不能推断已向用户错误报告了成功。Aether 对传入的绑定错误向上传播，并检查保存草稿返回的任务、租约和绑定；仍应测工作树已创建、工作区保存未完成的中断窗口。没有 Eva 来源的普通草稿是合法的。风险判定应限于有显式 Eva operation 的路径。[Anvil](https://github.com/beamiter/anvil/blob/06723a8efe813aa6d1e0ba7a83edcc60b7768c9e/src/task_ops.rs#L1054) · [Forge](https://github.com/beamiter/forge/blob/2396d12097e2daf072b342f7bb95b955f57d0ad6/src/ui/task_ops.rs#L1181) · [Ember](https://github.com/beamiter/ember/blob/b7bafba63013a5c50b70a2fc00bfa863ed44d791/src/app/tasks.rs#L2017) · [Frost](https://github.com/beamiter/frost/blob/768ed8dc745a3fa940a462d6df710ed90bf02a06/src/main.rs#L34698) · [Aether](https://github.com/beamiter/aether/blob/d5c1904c9c80cdefaac207a2f75c29711c6e5590/src-tauri/src/agent_workspace/native_tasks.rs#L479)

1. **已补的核心测试。** [工作区进程测试](../../tests/agent_workspace_host.rs)先经 SaveNativeDraft 持久化，确实杀掉并重启工作区宿主，再执行 InspectEvaHandoff。分别只改 operation、来源窗口、项目缺失、项目不同和修订号，均须得到空 evidence，正确关联仍可读。保留重复 operation、错误任务和零提供方调用断言。[恢复图验证器测试](../../scripts/test-terminal-family-release.py)另外防止非空图误过门禁，在五端分别测试恢复特性只落到依赖、根包重复、来源错误、features 类型错误和相似名称。
2. **每个前端的恢复回执。** 分别构建默认与显式 feature 两份实际 GUI。用私有状态目录和真实工作区，分别在创建前、持久化成功但回执未发、回执后停止 GUI。测只重启 GUI、只重启协调器、两者重启和重送旧 operation。检查持久化任务数、精确绑定、单调序列、进程启动次数及协调器收到的回执；错误来源保持未知。验证成功后仍停在待人工审阅，显式确认才结算。若复现先报成功后丢绑定，再修改生产创建顺序，确保可恢复的 Created 只在精确草稿可回读后上报。
3. **协议兼容。** 用实际 Unix socket 连接能力较少的协调器，拒绝初次高版本特性集合，再记录重连后的 HostAccepted。对每个连接逐项核对请求、接受、实际使用集合。Aether 的有效 XID、开关及协商三者齐备时才应有 X11LossClaim；Wayland、缺 XID、未启用或旧服务端都不应 claim。销毁一个窗口、重用旧 XID、延迟退场回执，确认只清理相应 generation，唯一身体保持。其他四端继续验常规呈现退场。
4. **Ember / Frost 的真实输入。** 在私有 X11 与嵌套 Wayland 各开一个应用窗口，用唯一草稿标记、真实按键/IBus、独立 PTY 字节记录和协调器请求计数取样。输入流与观察器分开。Ember 覆盖 360 像素、同批 Escape/Enter、预编辑后确认、盖住卡片的命令面板；Frost 覆盖 479/480 逻辑像素、切项目后过期的延迟焦点消息，以及新回复同时需要内外两层滚动的场景。用原生画面确认最后一行唯一标记可见，保留主动上翻时的阅读位置。[X11 通用驱动](https://github.com/beamiter/jcompanion/blob/cc5ab9ae889c0927b6382e6166d3f84453b730a9/tests/native_dialogue_history.py) · [跨输出驱动](https://github.com/beamiter/jcompanion/blob/cc5ab9ae889c0927b6382e6166d3f84453b730a9/tests/native_eva_rust_wayland_move.py)
5. **GTK 和 WebKit。** Anvil 先让原生测试二进制成功编译，再以日志中具名用例和非零测试数入账。Forge 重跑真实 IME、实际焦点和退场场景，记录后端、缩放、呈现序号。Aether 分别记录 attention、原 shell、重连 shell 三个 Channel 的真实订阅 ID，用获得的 ID 断言 ACK，同时保留顺序、代次、64 位修订和绘制完成的断言。验证真实三 PTY 与 WebKit 输出时，单独报告每个子场景，保留整体退出码。
6. **真实服务与长期运行。** 用候选生产协调器重跑固定文本、严格 SSE、两轮只读工具、取消、usage 与隔离。图形启动同时固定 JWM 和 Forge，核对窗口正文、请求标识及本地账本。保留额度拒绝与取消后未知用量，只存脱敏摘要。历史八小时报告需有连续进程身份、完整采样与结束时间。每端前台输入和空闲测试按已有门槛复测，保留失败样本。

[Aether 可应用的夹具补丁](eva-aether-channel-contracts.patch)仅针对 `d5c1904c` 的 `tests/lifecycle.test.js`。在干净的归档副本以 Node v24.22.3 运行 `npm ci --ignore-scripts` 和 `npm test`，原版 498/501，应用补丁后 501/501。使用 `git apply --check` 可先核对目标树。此处发布的是补丁建议，Aether 自身的 master 仍以其原工作流结果为准。

下面的 Python 断言可放入实际 X11/Wayland 驱动，在获取基线、命令面板查询、Escape 后输入 Z 三个观察点后调用。计数来自独立的工作区 PTY 及协调器。此段仅定义预期；运行驱动并登记收据后才产生原生证据。

```python
def check_palette(before, query, restored):
    assert before["focus"] == "eva-composer" and before["draft"] == "EVA-DRAFT"
    assert query["palette_visible"] and query["focus"] == "palette-query"
    assert query["query"] == "paletteprobe" and query["draft"] == before["draft"]
    assert not restored["palette_visible"] and restored["card_visible"]
    assert restored["focus"] == "eva-composer" and restored["draft"] == "EVA-DRAFTZ"
    for step in (query, restored):
        assert step["pty_byte_count"] == before["pty_byte_count"]
        assert step["dialogue_sends"] == before["dialogue_sends"]
```

在默认 Python 模式下执行该断言。发布驱动应将任何断言失败写入报告，并保留二进制哈希、窗口/表面身份、后端、缩放、单调时间戳和前后画面。IME 情景额外检查预编辑 Enter 发送零次，确认后的独立 Enter 只发送一次完整 Unicode 文本。

## 本次本地 IPC 尝试

锁定源码构建出了 `cc5ab9ae` 调试协调器和 `a81ef960` 调试工作区宿主。运行 `handoff_workspace_recovery.py` 的三个用例均在 setUp 启动协调器时收到 EPERM。独立最小 AF_UNIX 监听器也被环境拒绝，三个业务断言均未执行。扩展后的独立 Rust 重启测试也在监听器启动处遇到同样限制。锁定图验证器测试 29/29 通过。为取得可核实的结果，严格图通过后，新的独立 Linux runner 作业从实际验证输出读取两个 SHA，构建 fixture 协调器及 release 工作区服务，要求三个具名用例均通过，并分别上传退出日志与含二进制摘要的 JSON。该作业覆盖组件 IPC；五个 GUI 的完整重启仍各需原生回执。

## 复核入口

在本仓库运行验证器。FAMILY 指向包含八个干净仓库的父目录，各应用检出 JSON 所列的精确 SHA，core 源仓取生产 pin。工作流按相同规则检出应用，master 更新这份清单或验证器时触发严格图验证。

```sh
manifest=docs/architecture/family-eva-release-candidate-2026-11-30.json
python3 scripts/test-terminal-family-release.py
python3 scripts/terminal-family-release.py --root "$FAMILY" --verify "$manifest" \
  --require-common-core --require-eva-recovery-graph > /tmp/eva-verified.json
cmp "$manifest" /tmp/eva-verified.json
cargo test --locked --test agent_workspace_host \
  eva_handoff_draft_recovers_only_the_exact_persisted_association -- --exact
```

联合验收还要为 JWM 固定 SHA，这是第九个输入。使用干净源码、独立输出目录和现有[构建、取证说明](self-owned-terminal-engine.md)执行 `freeze`、十个 `build --action build --variant production` 及所需 fixture 构建。逐个 `record-case` 导入实际报告，最后 `verify --live-root` 检查源码漂移、二进制、截图和严格门槛。归档 joint-release.json 与其引用的所有文件。图清单本身没有包含生产构建 receipt。
