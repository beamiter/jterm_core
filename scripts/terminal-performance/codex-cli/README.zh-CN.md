# 八款 Linux 终端的 Codex CLI 本地横评

这套工具在独立 Xvfb 内串行启动真实终端，用 XTest 向当前窗口发送按下和松开事件。每次运行先在 PTY 里做单键测量，再由同一进程执行 Codex CLI 0.179.0。模型服务由进程内的 HTTP 服务器模拟，只监听 127.0.0.1。每次试验都会重新创建 HOME、XDG 目录、CODEX_HOME 和工作目录，使用只读沙箱，关闭更新和联网搜索。无需登录、密钥或模型额度。

## 复现步骤

需要 Linux、可读的本机进程 PSS、Python 3.11 以上、Bash、Xvfb、xauth、xdotool、dbus-run-session、libX11、libXtst 和 DejaVu Sans Mono 字体。图形后端使用软件渲染，需要 Mesa 的 OpenGL 和 Vulkan 驱动。自行准备所选终端、运行时库及 Codex 原生 Linux 可执行文件。Aether 需要匹配的 WebKitGTK。完整测试使用开发构建的五款终端和 Debian 13 的 xterm、Alacritty、Xfce Terminal。

在本目录内执行。可使用自备虚拟环境。下列 Python 包版本与本次环境相同。

```bash
python3 -m venv .venv
source .venv/bin/activate
python3 -m pip install -r requirements.txt
export CODEX_BIN=/absolute/path/to/native/codex
export ANVIL_BIN=/absolute/path/to/anvil
export FORGE_BIN=/absolute/path/to/forge
export EMBER_BIN=/absolute/path/to/ember
export FROST_BIN=/absolute/path/to/frost
export AETHER_BIN=/absolute/path/to/tauri-terminal-lab
export BENCH_WORKDIR="$(mktemp -d -p "$HOME" cli.XXXXXXXX)"
bash run.sh --out example --count 5 xterm anvil
python3 report.py example
```

可执行文件默认按程序名在 PATH 中查找，Aether 另支持 tauri-terminal-lab。若发行版终端不在 PATH 里，设置 XTERM_BIN、ALACRITTY_BIN、XFCE4_TERMINAL_BIN。Codex 推荐直接指定原生二进制，避免 npm 启动器影响时延。可选的 BENCH_SOURCE_ROOT 指向包含五个源码目录的父目录，以便从 Cargo.toml 读取版本。应用和 CLI 的文件哈希始终单独记录。BENCH_WORKDIR 应为可执行、无项目配置且路径较短的绝对目录，放在 /tmp 以外可避免 CLI 的临时目录警告。程序结束后可用 rmdir 移除创建的空目录。

正式复现时，关闭并行编译及其他重负载。输出目录必须尚不存在。省略应用名即运行全部八款。

```bash
bash run.sh --out repeat --rounds 3 --count 20 --rapid
python3 report.py repeat
```

每轮按固定种子 731 打乱顺序。主测试默认无截图，失败时自动截屏，另可用 `--snapshot` 保留回车前画面，截图会延长等待时间。任何报错或内容不一致都会让测量脚本在全部试验结束后返回非零状态，此时仍可执行 report.py。只检查已有样本时，使用 Python 标准库即可运行 `python3 report.py results`。

## 指标定义

- **启动到 PTY** 从创建终端进程前到 PTY 子进程完成 Python `-S` 初始化、本地套接字连接及 raw 模式设置。包括应用和探针开销。这个时刻窗口可能尚未显示。各程序在启动前已读取二进制计算哈希，因此属于热文件缓存。
- **按键到 PTY** 从调用 XTest 注入小写 a 到子进程完成 1 字节读取。读取内容必须为 0x61。
- **按键到像素** 与上述按键共用起点。子进程读取后在备用屏幕用 ANSI 背景色切换 20 列 × 5 行的色块。控制器收到探针本地确认后，通过 XGetImage 读根窗口上预先标定的色块中心，直至颜色精确匹配，轮询间隔约 0.5 ms。每次首个正确采样后等 25 ms 再发下一键。该值包含调度、探针、桌面绘制和采样开销，无法代表物理显示器或 Codex 整屏渲染延迟。
- **CLI 首个请求** 从探针通知即将 exec 本地 Codex，到模拟服务完整读到首个请求体，验证末尾用户文本为 benchmark。服务立即返回固定的八行示例和标题。该指标不衡量窗口首帧或网络推理速度。
- **连续输入与提交** 收到首次请求后等待约 900 ms 并读取 PSS，然后输入 128 个连续 ASCII 字符。第一组以 5 ms 为目标间隔，第二组为相反排列且无主动等待。两组均为 32 字符序列重复四次，含 0 到 9 与 a 到 v。每组发送完成后固定等待 1800 ms，再按一次 Enter。第二组在第一次提交到达后至少 650 ms 开始。无粘贴、重试或补发。仅取每次 Enter 后第一条本地 POST 的最后一段用户输入，与预期内容逐字比较。此前的辅助请求按时间戳隔离。8 秒无提交即记失败。
- **Enter 到请求** 从 Enter 事件注入到服务器完整读到对应 POST 请求体。只汇总内容完全一致的提交。发送用时与回车前等待单独保存在 send_ms 和 settle_ms。
- **内存 PSS** 取初次请求约 900 ms 后终端进程与子进程的按比例分摊内存总和，排除 Codex 及其子进程。独立 X 服务器、控制器、外部系统服务不计入，也不衡量峰值或专用显存。

## 短停顿探索

主测试在发完字符后等 1800 ms，以减少 Codex 将高速输入识别为粘贴、将回车并入正文的干扰。它无法回答紧接着按回车是否立刻提交。可选的 `--rapid` 会在每次主测试完成后补做一次独立观察，结果写入 `raw.jsonl` 的 rapid 字段和单独的 `rapid.csv`，不参与主表数值与成功率。

额外输入一个不同的 128 字符串，字符间无主动延迟。按轮次循环等待 0、100、550 ms，再发一次回车。如果 1.8 秒仍无请求则截屏，确认请求尚未到达后再发一次回车，最多再等 4 秒。首回车和补回车的等待时长与文本分别保存。exact 表示该时段收到完整内容，mismatch 表示不一致，timeout 表示未观察到请求，not_sent 表示未补按。补按后的成功不会计入首按。时间先后只能证明请求在哪个观察区间到达，不能单独证明是哪一层处理了回车。三轮时每端每个等待档只有一次观察，且档位与轮序绑定，不能据此估计故障率或推荐固定等待时长。

## 数据与适用范围

- `meta.json` 记录机器、版本、参数及脚本校验值。系统时钟仅标记运行时刻，各项计时均使用 Linux 单调时钟。
- `raw.jsonl` 每行一次试验，包括应用哈希、窗口和字符栅格、每键读写时间、各进程 PSS、实际输入和收到的文本、内容哈希及输入时序。首尾记录活动 rustc、cargo、Xvfb 进程数，可辅助检查干扰。
- `summary.csv` 由 report.py 校验后生成。各列默认取中位数，p95 使用最近秩。按键类指标合并所有逐键样本，启动、首请求和内存每轮各一个值，提交延迟每轮最多两个值。脚本不会因某次结果慢而剔除它。若有失败，表中成功数、测得样本数和原始错误需合并阅读。
- 统一请求 1440 × 880 窗口，Xvfb 为 1600 × 1000 × 24。各应用字体、标签栏与侧栏会使有效字符栅格不同。五端使用 Shell 视图，Aether 通过 `--terminal` 和本地 shell 偏好启动。Mesa 采用软件渲染，WGPU 走 Vulkan，GTK 4 使用 Cairo。结果只适用于这组程序、构建与环境。它不能证明发布版或硬件 GPU 下的排名，也无法覆盖输入法、长按自动重复、修饰键、预览快捷操作和真实模型延迟。
