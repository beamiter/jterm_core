# 五终端复制语义差分验收

本工具把同一份输入语料送入 **xterm398、各产品实际锁定的终端代码路径，以及当前 core 候选版本**，保留原始复制字节与来源。49 个场景覆盖字符擦除、备用屏幕、宽字符、组合字符、resize、reflow 和正反向选区；每个场景分别用整包与逐字节输入执行。

## 基线与边界

初始审计保存在 `frontends.before.lock.json`；`frontends.lock.json` 固定已发布修复后的五个完整 Git SHA。Anvil/Forge 已升级到 `5da217bd`，其余三个前端保持原提交。`run.py` 重新读取实际 manifest、Cargo.lock、默认 feature 和生产路由，检查逐 crate 的 Git 来源、revision 和版本，不以 README 或遗留 VTE 文件名判断当前后端。

本轮真实结果和原始回执见 [2026-11-30 验证报告](evidence/2026-11-30/validation.md)。Anvil/Forge 各有 24 个独立场景改善、0 回归；五终端仍有严格字节差异，因此完整语义门禁没有通过。

可执行 `python3 -B tests/terminal-family/differential/verify_evidence.py tests/terminal-family/differential/evidence/2026-11-30` 核验已提交证据、原始 CI/native 文件和矩阵汇总。

| 终端 | 已核实的生产路径 | 初始 core pin | 本工具实际执行的层 |
| --- | --- | --- | --- |
| Anvil | `TerminalPane → RuntimeShell → Hosted Terminal` | `cf56839b` | 真实 engine + 原样编译的 GTK 生产复制函数 |
| Forge | `TerminalPane → RuntimeShell → Hosted Terminal` | `cf56839b` | 同上；相同输入可复用同一次 backend 运行，矩阵明确标注 |
| Ember | `NativeTerminal` 的 Ember profile | `cf56839b` | 原应用 `TerminalState::new/process_input/on_resize/copy_selection` |
| Frost | `NativeTerminal` 的 FrostLegacy profile | `cf56839b` | 原应用 `TerminalState`，保留其不同的 scalar selection policy |
| Aether | Hosted Terminal + `web/terminal-selection.js` | `5da217bd` | 真实 engine 帧 + 动态导入的生产 pointer-selection JS |

Anvil/Forge 的 VTE 只存在于历史 oracle overlay，不能当作生产后端。`packaging/jterm-core-revision` 也是历史归档；当前生产来源以 Cargo/生产打包清单为准。Ember 对软换行末尾空格使用 `Trim`，Frost 使用 `Preserve`。GTK 使用 `logical_selection`，并非这两个 scalar copy profile。Aether 的本地 desktop 当前保持物理 resize；GTK 普通 terminal 开启 primary reflow。

engine 的独立 Cargo.lock 与前端 Cargo.lock **并不相同**。`dependency_closure.py` 从每个前端锁文件提取 engine 的 registry 依赖闭包，保留精确版本、checksum 与限定依赖名。Aether 的生产探针仍使用该私有锁闭包，candidate 使用自己的已提交独立锁。

Anvil/Forge 的生产探针直接在各自固定前端 checkout 执行 `cargo metadata --locked`（Rust host target）与 `cargo build --locked -p jterm_engine`，不改写前端 manifest 或 lock，也不构建 GTK 应用。验证 Cargo 实际取得的 engine Git SHA、源码与 manifest、依赖包身份和边、每个编译 artifact 的 feature 集合均对应锁定的前端 resolution；据 Cargo JSON 的实际 rlib 与 artifact 目录链接函数层探针。单独记录每个前端的 build ID、原始 lock SHA256 与 feature SHA256，不再将两个生产前端共享为一个隔离依赖构建。任何未知、遗漏或不一致的构建证据仍阻断。该路径覆盖锁定宿主依赖图下的实编译 engine，不代表整应用 GUI、焦点或 native clipboard 通过。

## 执行

准备 Linux、Rust、Python ≥3.11、Node、xterm398、Xvfb、Xauth、libXtst 和 DejaVu 字体。把六个仓库放在同一目录，按 `frontends.lock.json` 的完整 SHA 检出五个前端；core 必须包含这些依赖提交的 Git 历史。

```bash
# 运行工具完整性测试。这些是 harness 测试，不计作终端兼容结果。
python3 -B -m unittest discover \
  -s tests/terminal-family/differential -p 'test_*.py' -v

# 校准真实鼠标端点、硬换行、显式空格、宽字和多组合符的 PRIMARY 字节。
xvfb-run -a python3 tests/terminal-family/differential/xterm_oracle.py \
  --self-test /tmp/jterm-copy-controls

# 运行所有生产语义路径；输出目录必须不存在。
xvfb-run -a python3 tests/terminal-family/differential/run.py \
  --family /path/to/family --core /path/to/family/jterm_core \
  --output /tmp/jterm-copy-run --oracle live --native run --gate semantics
```

`--native run` 会在私有源码副本中注入一个 `cfg(test)` probe，并使用原 manifest/lock。它实际编译 Ember/Frost 的应用代码；所需系统构建依赖与各应用相同。编译失败、超时、零个匹配测试、运行期 panic、缺少观察记录均保留日志并阻断，绝不退回 Hosted 模型来代替 native profile。

`--oracle recorded --oracle-dir PREVIOUS_OUTPUT` 可以复用精确匹配 corpus 哈希、xterm版本、输入粒度、选区、几何和完整 case 集合的回执。`--oracle skip` 仍能采集实现观察，但全部独立差分行会保持 blocked。

`--native recorded --native-dir NATIVE_OUTPUT` 可复用原应用构建回执；工具检查原仓 commit、实际 manifest/lock、probe/corpus 哈希、准确测试计数，以及每条观察的输入粒度、选区、最终几何和 UTF-8 字节。`--frontend-lock frontends.before.lock.json` 可重放旧生产依赖基线，避免修改当前输入锁。

```bash
# 机械汇总两份完整矩阵，分别统计独立场景与 whole/byte 重复观察。
python3 tests/terminal-family/differential/summarize.py \
  --before /tmp/before/matrix.json --after /tmp/after/matrix.json \
  --output /tmp/acceptance.json
```

### 门禁含义

- `--gate capture`：要求独立 oracle、已启用 adapter、来源与分片不变量完整。CI 默认先运行这一诊断门禁；兼容性差异会写进矩阵，不能用该 job 的成功表示产品已兼容。
- `--gate semantics`：要求五个生产语义路径通过全部严格字节比较或显式 reflow 合约，并完整运行 whole/byte 不变量；缺少 native host 运行或任一输入模式都不能通过。
- `--gate full`：还要求真实窗口/焦点/快捷键/系统剪贴板层的验收。目前统一语料尚未接到所有 GUI 路径，该门禁会保持阻断。默认使用这个保守门禁。

退出码：0 表示所选门禁通过；1 表示发现差异；2 表示证据缺失或运行受阻。始终阅读 `matrix.json` 的 `ci_gate_scope`、`semantics_accepted` 和 `all_frontends_accepted`。

## 原始 oracle 与选区协议

`xterm_oracle.py` 复用既有 `alternate/reference_probe.py` 的 PTY/CPR 同步方法，每条 case 启动全新的 `XTerm(398)`，使用真实 XTest 鼠标选择，再以 `XConvertSelection(UTF8_STRING)` 读取 PRIMARY。选择前检查真实窗口映射与像素几何，并确认 PRIMARY owner 属于当前 xterm 窗口树。每条结果保存 `copy_hex`、原始 X11 property、selection notification、owner、CPR、TCGETWINSZ/CSI18t、字符像素尺寸和进程状态。不会 trim、NFC 规范化或以被测 engine 输出生成期望。

归档的首份完整 oracle 使用 OSC52。后续一次 CI 出现两条完全无回复的查询，原失败 artifact 也保留；当前直接 PRIMARY 读取避免该额外 PTY/paste 通路，不重选、不重放 case，也不回退到其他文字。CI 的 `verify_oracle_transport.py` 将新回执与保留的 98 条完整原件逐项比较复制字节、CPR、geometry 与 selection；变更 corpus 时必须重新审查匹配的独立参考证据。

归档证据的工具哈希由 `manifest.json` 的 `tool_source_commit` 固定到当时源码；后续工具修正不会覆盖历史来源身份。`verify_evidence.py` 从相应 Git 提交核验这些哈希。

原 `width_growth_copy.rs`、`fresh_alternate_lr_copy.rs` 注释提到的 scratch `oracle.json` 没有提交到仓库。本语料复用这些已记录的控制序列；新采集结果明确是重新运行 xterm 得到的独立回执，不能冒称找回了历史原件。

选区坐标统一为 `[row, column]`，从零开始，按物理 cell 定义半开区间。adapter 必须显式转换到应用自己的 inclusive pointer/selection 模型。宽字符 continuation、完整组合字符、正反向选择、行末 padding 与显式空格不得混为一谈。xterm 的 `byte` 模式记录 PTY 写粒度；无法宣称它内部的每次 `read()` 也恰好只有一个字节。engine/native host 的 byte 模式则实际逐字节调用生产 feed。

xterm398 使用物理 resize，GTK 普通 terminal 使用 logical reflow。三个专门的 reflow case 同时给出手写的 retained-text 和 selected-text 合约；两者都通过才可标 `policy_difference`。普通 case 没有这项豁免，组合字符也没有自动 NFC 豁免。若两个 UTF-8 文本字节不同、NFC 等价，且光标和网格均经比对一致，报告加注 `byte_difference_kind: canonical_unicode`，状态仍为 `mismatch`；原始字节与验收条件不变。当前 GTK 的 [组合字符实测](https://github.com/beamiter/jterm_core/actions/runs/48962059374)保留了输入的分解字符，而 xterm398 回传对应的预组合字符。这份观察来自 GTK 文本缓冲区，不代表所有前端或真实鼠标选区均已验收。

## 产物和状态

| 文件 | 内容 |
| --- | --- |
| `inventory.json` | 五个前端精确提交、实际后端、manifest/lock版本、证据 SHA256 |
| `matrix.json` | 每终端 × 场景 × 输入粒度 × production/candidate 的状态与原始字节差异 |
| `oracle-whole/`、`oracle-byte/` | 每 case 的输入、xterm结果、原始回执和诊断日志 |
| `observations-*.json`、`frames-*.jsonl` | 实际复制结果、core帧、来源版本、闭包及函数源码哈希 |
| `dependencies-*.json` | 构建时采用的生产 engine 依赖闭包证据 |
| `native-*.json`、`*.cargo.log` | 原应用 probe 结果、准确测试计数、构建或运行阻塞原因 |

状态为 `pass`、`mismatch`、`policy_difference`、`blocked`；独立 UI 层可为 `not_run`。原始观察 `observed` 只表示程序产生了输出。相同 backend 的复用结果带 `observation_run_id` 和 `shared_backend_run`，不能计作两个独立 GUI 实测。

GTK 复制函数 bridge 对已审查的 live linear `selected_text` 形态，额外在锁定的 Hosted engine 探针中编译同一 revision 原样 `RowSource` 函数，记录普通复制 suffix 与仅跨硬换行可省略的 colored erase cutoff。engine 原始 synthetic suffix 仍单独保存，用于 alternate 首个边界空格规则。bridge 按物理列映射到 Unicode scalar offset，不做 trim 或 NFC；真实 Hosted 记录缺少或混用投影来源摘要时显式 blocked，未知生产选择形态也 blocked。historical 不具备该路径的 revision 保留旧 bridge。该投影仍不是 GTK TextBuffer、事件或剪贴板的原生采集，原始 oracle 和验收门禁不变。

`gtk_frontend.py` 另外封装现有真实 GTK selection/reflow/TUI 回归入口。它会运行 mapped/focus/shortcut/clipboard 路径，但现有固定 journeys 并不是这份 49-case corpus；缺少 binary、GTK 或 AT-SPI 会明确 blocked。Aether 的 JS adapter 也不涵盖 Rust wire encoder、WebKit绘制与 native clipboard 送达。Ember/Frost probe 目前覆盖原始 grid selection，不包括 inline/projected-history selection。这些范围均保留在机器矩阵中。

## 已知后续覆盖项

当前语料的额外扩展方向包括：end 恰好位于下一行零列、落在宽字符 continuation 上的端点、单行纯 synthetic suffix、height shrink 后的历史选择、inline/projected-history、更多 alternate/reset 往返，以及实际 GUI 的统一语料接入。添加后必须更新 corpus 哈希并重新采集 xterm；不能沿用旧结果宣称新 case 已通过。
