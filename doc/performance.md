# GhostA2 性能复测

[tests/perf.py](../tests/perf.py) 测量的是**单窗工具条**。它能比较整窗与裁剪的资源用量、命令耗时和异常恢复，不能用来估计多窗面板或 DWM 预览的开销。多窗交互另见[桌面验收](desktop.md)。

## 运行

使用 Windows x64、64 位 Python 3（仅标准库）和 MSVC Rust 工具链。先解除接管并退出其他实例。脚本创建非输入桌面和专用测试窗，不切换桌面、不模拟物理键鼠，但会注册真实热键。故障用例只终止脚本启动的主控。

在仓库根目录执行：

~~~powershell
cargo build --release --locked
$exe = '.\target\release\GhostA2.exe'
python -B tests/perf.py $exe 20 500
python -B tests/perf.py $exe active-brief 240
~~~

每条脚本命令都会打印独立的 `target/A2Bench…` 目录。`result.json` 是汇总，`raw.json` 保留原始采样顺序。失败时查 `failure.txt` 和该目录的恢复记录，不要使用主项目的发布程序恢复测试副本。

## 看哪些结果

| 场景 | 字段 | 采样与含义 |
|---|---|---|
| 空闲资源 | `visible`、`folded`、`hover`、`singleKey` | 常显、收起工具条、鼠标感应、按住键待机。每段预热 0.6 秒，再采 20 秒 |
| 整窗显隐 | `show` / `hide`、`showEvent` / `hideEvent` | 500 对。前者是 IPC 命令返回，后者是源窗收到位置变化事件，不代表屏幕实际呈现 |
| 裁剪显隐 | `cropShow`、`cropHide` | 500 对，逐次检查窗口区域类型 |
| 移动与查询 | `move`、`status` | 120 次移动并核对终点，12 次完整 CLI 查询。只有 CLI 查询计入启动 CLI 的时间 |
| 启动 | `start` | 整窗启动到工具条就绪，仅 3 个样本，P95 是最大值 |
| 固定负载 | `active` | 每 50 毫秒一对整窗隐藏和显示，共 240 对。另核对精简查询与完整查询的公共字段 |
| 工具条与慢窗口 | `buttonShow`、`buttonHide`、`queryDuringShow` | 30 对按钮显隐；测试窗延迟显示时测 16 次缓存键位查询，不代表写命令耗时 |

整窗和裁剪各有两次隐藏时终止主控的测试。先核对监护恢复、原区域及标记清理，再比较性能。恢复失败不能用更低的延迟抵消。

## 比较两个构建

在同一台机器上对两个 Release 程序分别运行上述命令。记录版本、Windows 构建号、CPU、显示器分辨率与刷新率、采样时长及样本数，保留每次输出目录。比较没有精简查询的版本时，第二条脚本命令使用 `active`。

- `cpuMs` 是主控和监护合计 CPU 时间，`cyclesPerSec` 是每秒 CPU 周期数，不是使用率。空闲时优先比较后者。
- `privateKiB` 与 `workingSetKiB` 是段末私有提交量与工作集，按两个进程求和，共享页可能重复计入。
- `medianMs` 和 `p95Ms` 的单位是毫秒。P95 取升序第 ⌈0.95n⌉ 项。分别报告命令返回和窗口事件，不把两者之差当作显示延迟。
