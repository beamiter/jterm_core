# 2026-11-30 五终端复制语义差分验证

## 结论

本轮以 `jterm_core@5da217bd5da6875c34ee1d262b0c6580124e125b` 为产品代码基线，完成真实 xterm398 oracle 重采集、五个生产后端的统一语料执行，以及 Anvil/Forge 依赖修复前后的对照。工具与原始证据均随仓库保存。

**Anvil、Forge 各有 24 个独立场景从 mismatch 改善为 pass，0 回归。五终端整体语义验收仍未通过。** 剩余差异保留在矩阵；`--gate semantics` 修复前后都实际返回 1。原生窗口、焦点、快捷键和系统剪贴板送达没有被本轮统一语料覆盖，因此 `all_frontends_accepted=false`。

## 实际生产后端与版本

| 终端 | 审计到的生产路径 | 修复前 core pin | 修复后 core pin | 相关锁定版本 |
| --- | --- | --- | --- | --- |
| Anvil | `TerminalPane → RuntimeShell → Hosted Terminal`，普通终端启用 primary reflow；GTK `logical_selection` | `cf56839b` | `5da217bd` | gtk4 0.11.4，relm4 0.11.0 |
| Forge | 同一 shared GTK 后端与复制路径 | `cf56839b` | `5da217bd` | gtk4 0.11.5 |
| Ember | `NativeTerminal`，`NativeProfile::Ember`，scalar `SelectionCopy::Trim` | `cf56839b` | `cf56839b` | egui 0.36.2，wgpu 30.0.1 |
| Frost | `NativeTerminal`，`FrostLegacy`，scalar `SelectionCopy::Preserve` | `cf56839b` | `cf56839b` | iced 0.14.0，wgpu 27.0.1 |
| Aether | Hosted Terminal + 生产 `web/terminal-selection.js`；本地 desktop 保持物理 resize | `5da217bd` | `5da217bd` | tauri 2.12.5 |

五个前端均锁定 unicode-normalization 0.1.26、unicode-segmentation 1.13.3、unicode-width 0.2.3。Anvil/Forge 的 VTE 只属于历史 oracle overlay；当前生产默认 feature 和构造路径均指向 shared GTK 后端。

独立 engine 的锁文件不能替代应用锁文件：Anvil/Forge 使用 smallvec 1.15.2、tinyvec 1.12.0、tinyvec_macros 0.1.1；Ember 的 smallvec 为 1.16.2，Frost 为 1.16.3；Aether 为 smallvec 1.16.5、tinyvec 1.13.3。工具从每个前端真实锁文件提取闭包，并保持 registry checksum 和精确版本。Hosted 隔离构建的范围是这些依赖版本与生产源代码；完整应用的 Cargo feature union 和 GUI 不包含在这一证据中。

完整前端 SHA、manifest/lock 哈希、crate 来源、构建闭包和默认 feature 均在两份矩阵的 `frontends` 字段。初始与当前输入分别固定于 `../../frontends.before.lock.json` 和 `../../frontends.lock.json`。

## 独立 oracle 与覆盖

本轮复用 `alternate/reference_probe.py` 的 PTY/CPR 同步机制，以及已有 `width_growth_copy.rs`、`fresh_alternate_lr_copy.rs` 所记录的控制序列。历史 scratch oracle 原件没有提交在仓库中，本次证据是新启动 `XTerm(398)` 后的独立重采集。

[真实 CI run 46355512779](https://github.com/beamiter/jterm_core/actions/runs/46355512779) 在 Debian trixie 安装精确 `xterm=398-1`，每条 case 使用新进程，通过真实 XTest 鼠标选择，再从 PRIMARY 经 OSC52 读取原始字节。先运行六项独立校准：正向半开区间、反向区间、硬换行、显式内部空格、宽字 UTF-8、不可预组合的双 combining mark。

校准 **6/6 通过**；统一语料 **49 whole + 49 byte = 98/98 observed**；所有 whole/byte 复制字节、CPR 和几何一致，OSC52 查询重试次数为 0。复制比较不 trim，不做 NFC 规范化。

| 类别 | 包含的独立场景数 |
| --- | ---: |
| 字符擦除 | 30 |
| 备用屏幕 | 31 |
| 宽字符 | 15 |
| 组合字符 | 4 |
| resize | 31 |
| reflow | 3 |
| 选区复制 | 49 |

类别相互重叠，合计为 **49 个独立场景**。全矩阵的 784 行包括不同前端、production/candidate 和 whole/byte，不应被表述为 784 个独立用例。Anvil/Forge 共享相同后端的执行结果，矩阵标有 `shared_backend_run`。

首轮 CI 暴露了采集链路的两个实际问题：OSC52 默认控制过滤破坏部分 UTF-8 continuation bytes；新版 Cargo 的产物布局使手写 `rustc -L` 链接失败。修正分别为仅在独立 oracle 进程开启 `allowPasteControls` 并增加 Unicode 校准，以及让 Cargo 编译私有 probe example、从 `compiler-artifact` 取得可执行路径。第二轮真实 CI 已验证修正。原始复制字节在 UTF-8 解码前保存，采集失败不会被判为通过。

### 发布后的采集稳定性复验

发布后的 [run 46357186187](https://github.com/beamiter/jterm_core/actions/runs/46357186187) 在 byte 模式的 `growth-wide`、`alternate-1049-restore` 各出现三次完全无回复的 OSC52 查询，门禁正确失败。旧回执没有 X11 owner 信息，不能断言唯一竞态根因。原失败 artifact 与两个错误均保存在 `oracle-post-publish-failure.zip`、`oracle-stability.json`。

采集器随后改为同样 XTest 选区之后的直接 `XConvertSelection(UTF8_STRING)`：检查窗口映射与实际像素尺寸、PRIMARY owner 属于当前 xterm 窗口树、转换前后 owner 一致，并只接受完整 format-8 UTF8_STRING。一次 conversion，没有重选、case 重放或读取 fallback。原 PTY/CPR 输入同步方法保留。

该修正已由 [最终真实 CI run 46358640468](https://github.com/beamiter/jterm_core/actions/runs/46358640468) 验证：**82 项工具测试、6 项校准、98 条原生 oracle 采集全部通过；新旧 transport 的 98 条复制字节、CPR、geometry 与 selection 全部精确相等。** 469 个 artifact 文件 hash 和 98 条 owner/property trace 已逐项核对，原两条失败场景也完整通过。此证据确认本次完整采集与语料等价性，不声称未来绝不会发生波动。

最终 CI 使用 `--native skip --gate capture`，其 196 条 native 比较明确为 blocked。下文完整 before/after 矩阵另外合入原应用真实构建与回放的 196 条 native 观察，因而其中没有 blocked。采集成功与产品语义验收分别保留。

## 生产结果：每终端 49 个独立场景

| 终端 | 修复前 pass / mismatch / policy | 修复后 pass / mismatch / policy | 改善 | 回归 |
| --- | --- | --- | ---: | ---: |
| Anvil | 16 / 30 / 3 | **40 / 6 / 3** | 24 | 0 |
| Forge | 16 / 30 / 3 | **40 / 6 / 3** | 24 | 0 |
| Ember | 13 / 36 / 0 | **13 / 36 / 0** | 0 | 0 |
| Frost | 14 / 35 / 0 | **14 / 35 / 0** | 0 | 0 |
| Aether | 39 / 10 / 0 | **39 / 10 / 0** | 0 | 0 |

每个表格项都实际执行 whole/byte 两次。`policy_difference` 仅适用于预先声明的三个 GTK reflow 场景：必须同时满足独立编写的 retained-text 与 selected-text 合约。其他场景没有该豁免。

五个生产路径合计为 245 个“前端 × 独立场景”：98→146 pass，141→93 mismatch，6 policy，0 blocked。包含候选阶段和双输入模式的完整矩阵为：

| 状态 | Before | After |
| --- | ---: | ---: |
| pass | 434 | 530 |
| mismatch | 326 | 230 |
| policy_difference | 24 | 24 |
| blocked | 0 | 0 |

两次正式运行均 `oracle_complete=true`、`adapters_complete=true`；10 项 backend/frame fragmentation invariants 全部通过。Ember/Frost 除复制字节外还核对实际 cursor、pending-wrap、grid、history、row-wrap 和 screen 的分片不变量。native cursor 是内部零基状态诊断，未冒称真实 CPR 回执。

## 已发布的产品修复

- [Anvil master 660f80d9](https://github.com/beamiter/anvil/commit/660f80d9d3a60329da29e34ff3aaec986edd2ce8)：将生产 shared core 从 `cf56839b` 更新到 `5da217bd`，同步 Cargo、Flatpak、Nix、生产来源与 fixture。
- [Forge master 79b81f2d](https://github.com/beamiter/forge/commit/79b81f2dc256e6a539f0b94f3ac14f5a3b6c8d36)：同样同步生产 pin 及依赖该身份的 mission harness。

两仓 registry 版本保持不变，历史归档来源保持原身份。Nix NAR 计算先复现旧已知 hash，再计算新 `sha256-FeQQ1YCrsqDgxbaAi/HKhyZDTww7p1Dao5sMzVCZmsc=`；涉及 bundled adapter 的原 source objects 在两个 core revision 间完全相同。远端提交 tree 与经检查的本地 tree 一致，更新 master 使用 expected SHA 比较。

24 项改善是 `cf56839b → 5da217bd` 整段变更的效果，不能全部归因于 `5da217bd` 单个提交。候选工具提交 `7b6194d` 的 engine 与 GTK 两个源码 tree 均与请求基线 `5da217bd` 相同，见 `provenance.json`。

## 仍未通过的差异

### GTK 与 Aether

GTK 剩余六项：三个硬换行场景复制了行尾未打印补齐空格；两个组合字符场景，xterm 输出预组合 `é`，Hosted 保留 `e + U+0301`；`selection-suffix-only` 中 xterm 输出一个空格加 `X`，GTK 输出 `X`。这些都保留严格字节 mismatch，CPR 与最终几何一致。

Aether 还包括：宽字提前换行的 margin gap 多复制空格，primary 扩宽多复制 padding，缩窄后恢复宽度的两项场景丢失 `FGH` 或 `界`。这些是本轮实际路径的观察，尚未由 GUI 层复测。

### Ember 与 Frost

`growth-untouched` 中，xterm 复制 `ABCDEFGHX`；Ember 输出 `ABCDEFGX  \n `，实际 grid 的 `H` 被后续 `X` 覆盖；Frost 输出 `ABCDEFGH  X`。Ember 的 pending-wrap/resize 和 Frost 的 scalar copy padding 是不同的原因，不能用统一 trim 处理。

显式软换行空格场景中，xterm 与 Frost 输出 `ABCDEF  XY`，Ember 输出 `ABCDEFXY`。切换全局 `Trim`/`Preserve` 会改变其他真实空格语义。

两个 native 后端都丢失部分不可预组合的 combining marks：`combining-multiple` 中 xterm 为 `x + U+0301 + U+0308`，native 为 `ẍ`；宽字后的重音也丢失。额外独立 `q + U+0301 + U+0308` 控制得到 xterm `71cc81cc88`，两端 native 均只有 `71`，证实这部分是数据丢失。额外控制不计入 49-case 主矩阵。

本轮产品补丁限定在已完成 before/after 与依赖身份验证的 Anvil/Forge 升级。原生 profile 的 pending-wrap、标量/cluster 存储、历史投影与复制策略存在跨层约束；后续修复需围绕这些具体复现进行，而不是仅调整期望或清洗复制文本。精确输入、源代码位置和修复风险分析见 `native-findings.json`。

## 运行与验证证据

| 检查 | 实际结果 | 范围 |
| --- | --- | --- |
| harness 完整性与负向测试 | **初次 64；最终 82 通过** | 含 15 项 native 回执篡改、12 项 X11 协议、6 项 transport 等价门禁测试 |
| `width_growth_copy` + `fresh_alternate_lr_copy` | **12 + 4 通过** | 原 core 定向回归 |
| Aether 现有 Node 测试 | **96 通过** | 生产 JS 相关套件 |
| Ember 原应用 locked 构建 | **成功，573.935 秒** | 注入一个 `cfg(test)` probe，准确运行一个测试 |
| Frost 原应用 locked 构建 | **成功，592.551 秒** | 同上 |
| Native 主语料 | **196 条实际观察** | 两应用 × 49 cases × whole/byte；复用已验证测试二进制 |
| Anvil pin 测试 | **19 通过** | 加 host/process checks、两份完整 locked metadata |
| Forge pin / mission contract 测试 | **22 + 62 通过** | 加 host/process checks、两份完整 locked metadata |
| 完整语义门禁 | **退出 1，未通过** | 已知差异如实保留 |

发布后，Anvil 和 Forge 的 Nix package jobs 均实际成功，Forge Flatpak 的源清单校验、构建、本地安装与 X11/Wayland 启动 smoke test 也成功。它们验证打包路径，并未执行统一 49-case GUI 选区语料。

仓库其他 CI 仍有既有失败：Anvil 的 ShellCheck SC1091 和 WorkflowArg 测试编译错误；Forge 的 PTY 提取测试 API 不匹配及 Clippy 诊断。已读取升级前后 job 日志并确认错误与相关源码相同，未混入无关修复。准确旧/新 run/job 身份和成功项见 `post-publish-checks.json`。

该工作环境无法创建 Xvfb 所需的 socket；一次提权请求被自动审批拒绝，因此真实 X11 oracle 在 GitHub Actions 运行。没有把本地的 display 阻塞改写成通过。

GTK adapter 原样编译所选 revision 的私有生产复制函数；Aether 动态导入生产 pointer-selection JS；Ember/Frost 执行原应用 `TerminalState::new/process_input/on_resize/copy_selection`。其范围分别不包含 GTK 整窗行为、Aether wire encoder/WebKit/native clipboard，以及 native inline/projected-history 和 GUI selection。完整 GUI gate 因这些层未执行而保持阻断。

## 文件与复现

- `acceptance.json`：机械生成的按终端汇总、逐项改善与剩余原始差异。
- `matrix-before.json`、`matrix-after.json`：完整 784 行机器矩阵与来源审计。
- `oracle-ci-artifact.zip`：原样下载的 CI artifact，含 6 项校准、98 条 per-case 输入/原始 OSC52 回执、日志和原 artifact 哈希清单。
- `oracle-primary-artifact.zip`、`primary-ci-verification.json`、`oracle-transport-equivalence.json`：最终直接 PRIMARY 采集、469 个原始文件、98 条旧/新严格等价验证。
- `oracle-post-publish-failure.zip`、`oracle-stability.json`：保留的中间采集失败及最终修正验证，失败没有被删除或改为 pass。
- `native-host-evidence.tar.gz`：完整两次原生构建日志、四份主语料回放报告、二进制/输入哈希、额外控制与原始观察。
- `semantic-observations.tar.gz`：before/after 的 engine frames、生产复制观察、closure、构建日志及矩阵；不包含可重新构建的 target 目录。
- `repin-validation.tar.gz`：生产 pin、锁文件、NAR、bundle、mission 验证日志、patch 与发布后来源核对。
- `checks/`、`provenance.json`、`tool-integrity-review.json`、`post-publish-checks.json`、`manifest.json`：测试日志、源码 tree 等价性、审查结论、发布后检查与文件完整性。历史工具身份固定到 `1a2d264`；PRIMARY 修正固定到 `d037d0c`。

在固定输入的六个仓库旁运行完整语义验收：

```bash
xvfb-run -a python3 tests/terminal-family/differential/run.py \
  --family /path/to/family --core /path/to/family/jterm_core \
  --output /tmp/new-copy-run --oracle live --native run --gate semantics
```

离线重放时，解开 CI artifact 与 native archive，使用 `--oracle recorded --oracle-dir /path/to/unpacked-ci/suite --native recorded --native-dir /path/to/unpacked-native`。来源 commit、manifest/lock、corpus/probe 哈希以及逐条回执内部一致性仍会核验。旧生产输入使用 `--frontend-lock tests/terminal-family/differential/frontends.before.lock.json`；输出目录必须尚不存在。

汇总可重新生成，输入不得混用不同 corpus：

```bash
python3 tests/terminal-family/differential/summarize.py \
  --before tests/terminal-family/differential/evidence/2026-11-30/matrix-before.json \
  --after tests/terminal-family/differential/evidence/2026-11-30/matrix-after.json \
  --output /tmp/reproduced-acceptance.json
```
