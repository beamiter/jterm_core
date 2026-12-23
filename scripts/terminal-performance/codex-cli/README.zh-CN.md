# Codex CLI 单次回车测试

在独立的 Xvfb 中串行打开真实终端。XTest 向获得焦点的窗口逐个发送按下和松开事件。实际的 Codex CLI 连接只监听 127.0.0.1 的本地 Responses 服务，使用固定响应。无需账号、令牌或线上推理。

## 三种测试相互隔离

|模式|字符间目标间隔|末次发送完成后等待|启动参数|
|---|---|---|---|
|standard|第一组 5 ms，第二组不加等待|每组 1800 ms|默认 CLI 行为|
|immediate|不加等待|不加等待|默认 CLI 行为|
|fast|不加等待|不加等待|仅本次增加 `-c disable_paste_burst=true`|

每种模式独立启动一个终端和一个 CLI 进程，并单独创建 HOME、XDG、CODEX_HOME 和工作目录。第一组为数字 0 至 9 加字母 a 至 v 重复四次，第二组将每个 32 字符片段反向。两种立即回车模式使用相同的反向串。每组都是 128 个 ASCII 字符，**每组仅按一次回车**。没有粘贴、补按或自动重试。暂停从最后一次按键松开并调用 XFlush 返回后计算，应用内部队列可能改变实际到达 PTY 的间隔。fast 仅用于对照，它可能改变多行粘贴行为，不写用户配置。

## 复现

需要能读取进程 PSS 的 Linux、Python 3.11 以上、Bash、Xvfb、xauth、xdotool、dbus-run-session、libX11、libXtst、DejaVu Sans Mono 字体和 Mesa 的 OpenGL、Vulkan 软件驱动。自行准备所选终端和运行库。Aether 需要对应的 WebKitGTK。参考 CLI 为 0.179.0 原生 Linux 可执行程序。

在本目录中运行以下命令。可执行文件路径请改为本机路径。BENCH_WORKDIR 应位于项目和系统临时目录之外，使用简短、可写且允许执行文件的绝对路径。

```bash
python3 -m venv .venv
source .venv/bin/activate
python3 -m pip install -r requirements.txt
python3 -B -m unittest -v test_protocol.py
export CODEX_BIN=/path/to/native/codex
export ANVIL_BIN=/path/to/anvil
export FORGE_BIN=/path/to/forge
export EMBER_BIN=/path/to/ember
export FROST_BIN=/path/to/frost
export AETHER_BIN=/path/to/tauri-terminal-lab
export BENCH_WORKDIR="$(mktemp -d -p "$HOME" cli.XXXXXXXX)"
bash run.sh --out sample --count 5 xterm anvil
python3 report.py sample
```

默认从 PATH 查找程序名。也可设置 XTERM_BIN、XFCE4_TERMINAL_BIN、ALACRITTY_BIN。若 BENCH_SOURCE_ROOT 指向五个源码目录的父目录，将额外记录 Cargo.toml 中的包版本。

确认没有后台编译及其他桌面测试。每次使用新的输出目录。省略应用名即选择八款终端，默认只做 standard 模式。`--modes immediate,fast` 只做即时回车两组对照。`--rapid` 选择全部三种模式。每轮使用固定种子 731 打乱应用顺序，每个应用按轮次循环切换模式先后。下列命令共打开 72 个窗口。

```bash
bash run.sh --out repeat --rounds 3 --count 20 --rapid
python3 report.py repeat
```

任意一次失败时，驱动会继续执行后面的独立窗口，最终返回状态 1。**即使测量失败，也应执行 report.py**。该脚本使用 Python 标准库校验和重建汇总，若测量含失败，同样返回状态 1。原始记录缺失、重复窗口、额外回车、时间区间不足、应用哈希变化或统计不一致会被拒绝。默认仅失败时截屏，`--snapshot` 可在测量结束后保留成功窗口画面。

## 可选的等待时间对照

需要判断在本机等待不同时间后按一次回车的效果时，每个等待档位和每款终端均使用独立窗口，保持 CLI 默认行为，输入串和发送节奏与立即回车相同。

```bash
bash run.sh --out sweep --pauses-ms 0,100,250,550,1000,1800 --rounds 3 xterm anvil
python3 report.py sweep
```

在 `pauses.csv` 对比各档的完整提交、实际尝试与计划次数。即便某档全部成功，也只能作为本次构建和负载下的观察。无法从有限样本推出安全的最短间隔。测试不会自动重发按键或设定 CLI 的等待时间。

## 数据与计时

- `meta.json` 保存机器、程序版本和驱动脚本哈希。`raw.jsonl` 每行一个真实窗口，包含程序哈希、CLI 参数、栅格、逐键延迟、各进程 PSS、单调时间戳、回车记录和本地请求最后一条用户消息。
- `summary.csv` 汇总常规测试，`immediate.csv` 分开列出两种立即回车设置。`attempts.csv` 列出每个计划用例。常规窗口首组失败后停止该窗口，避免上一次未提交的草稿混入下一组。未尝试、超时和内容不符分别统计。
- 第一键发送前的初始请求及辅助请求保留在原始日志中，不计入输入。自第一键起观察本地 POST，回车后最多等 8 秒，首个请求到达后继续等 1 秒排查重复。只有恰好一个请求且末条用户消息为单段完整文本才算正确。提前请求、超时、内容不匹配、迟到和重复均判失败。观察窗口之外仍可能有迟到请求。
- 在 standard 模式启动 CLI 之前，逐次注入小写 a，测量到 PTY 完成读入 0x61 的延迟。探针收到按键后切换 20 列 × 5 行色块的背景。控制器收到本地确认后使用 XGetImage 采样中心像素，直至首次精确匹配。每键显示正确后等 25 ms 再发下一键。像素指标包含调度、探针和采样开销，不代表物理屏幕或 Codex 整屏渲染。
- PTY 启动时间包含启动窗口与 Python 探针的开销，计时前为读取哈希已访问程序文件。CLI 首请求从即将执行原生 CLI 到初始 benchmark 请求体读取完成。回车延迟从 XTest 注入到本地服务读完请求体，只统计内容与请求数均正确的提交。
- 首个请求到达约 900 ms 后读取终端及子进程按比例分摊内存总和，排除 Codex 子树、独立 X 服务器和外部服务。PSS 为快照，未测量峰值或显存。
- 耗时和内存默认列取中位数，p95 列取最近秩。逐键统计合并所有实测按键。每端每模式仅三个窗口，少量样本的 p95 一般等于最大值。缺失数据留空。
- Xvfb 为 1600 × 1000 × 24，窗口请求为 1440 × 880。字体、窗口控件和侧栏让有效字符栅格有所不同。使用软件渲染与本地模拟服务，开发构建和发行版软件的结果不能直接外推到真实 GPU、输入法、Wayland 或远程模型。
