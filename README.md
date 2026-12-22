# GhostWindow · 幽灵窗口

Windows 置顶浮窗工具。双击 **ghost-tray.exe**，选一个窗口，把整窗或其中一块变成独立浮窗。缩放浮窗不改变原应用布局。

[下载 Windows x64 便携版](https://github.com/ichizxy/GhostWindow/releases/download/v0.1.0/GhostWindow-v0.1.0-windows-x64.zip) · [窗口查询与 JSON 字段](doc/窗口查询.md) · [设计计划](doc/设计计划.md) · [核心架构](doc/核心架构.md) · [测试约定](tests/README.md)

## 从托盘新建与管理

完整解压下载的 ZIP，双击 **ghost-tray.exe** 即可使用，不需要安装 Rust。请将同一版本的 `ghost-tray.exe`、`ghost.exe`、`ghost-watchdog.exe` 放在同一目录。首次从源码构建可在仓库根目录运行 `cargo build --release --locked -p ghost -p ghost-watchdog`，三个程序都在 `target\release`。

1. 双击 **ghost-tray.exe**。双击一行显示整窗，或选中一行点「框选区域」，在浮窗画面上按住左键拖出选区。列表只显示可见、未最小化且可核验身份的常规窗口。按 F5 刷新，Esc 收起。
2. 需要暂时隐藏原窗口时，可以在选择器勾选「停放原窗口」。也可以创建后右键托盘图标，或打开选择器的「管理」菜单（Shift+F10），在对应窗口下点「停放原窗口」。再点「还原原窗口」即可保留浮窗和裁剪、单独还原原窗口。适用条件见[透明停放](#透明停放原窗口)。
3. 左键托盘图标或再次启动程序，选择另一个窗口。已创建的源不重复列出；要看同一窗口的另一区域，在浮窗上按 **Ctrl+N**，再按 **C** 框选。
4. 关闭单个浮窗不影响副本。从托盘按源关闭会结束这一组，退出托盘会关闭它创建的所有浮窗，并还原仍在停放的原窗口。单独运行的命令行预览不受影响。意外退出后仍有窗口未显示，可重新启动托盘，选择「恢复遗留窗口…」。

## 打开实时浮窗

两种入口都使用 Windows Graphics Capture（WGC）和硬件 D3D11。要改用命令行，保持源窗口可见且未最小化，在仓库根目录运行 PowerShell：

```powershell
cargo build --release --locked -p ghostctl -p ghost
.\target\release\ghostctl.exe windows
$source = Read-Host '输入目标窗口的 HWND'
.\target\release\ghost.exe preview --hwnd $source
```

默认显示整窗。要同时看两个区域，右键选「复制视图」，再在新浮窗按 C 框选。每个浮窗可独立移动、缩放和裁剪：拖动画面移动，拖边或角调整大小，画面等比缩放，多余空间留黑。快捷键仅在浮窗获得焦点时生效：

| 操作 | 快捷键 | 效果 |
|---|---|---|
| 代理输入 | F8 | 在当前浮窗切换操作原应用与普通预览。 |
| 复制视图 | Ctrl+N | 新浮窗沿用当前模式、输入开关和已提交的选区，之后各自修改。 |
| 移出隐藏 | G | 只切换当前浮窗。右键菜单勾选时，移入原位置显示，移出隐藏。 |
| 框选区域 | C | 在完整画面上按住左键拖动，松开应用。可反向拖动，拖出画面止于边界。不能从黑边起拖，空选区可重画。 |
| 取消框选 | Esc 或右键 | 放弃本次修改，保留上次选区。 |
| 恢复整窗 | R | 清除裁剪。 |
| 关闭预览 | Esc（非框选时） | 只关当前浮窗。关闭最后一个浮窗才结束捕获；关闭源窗口则所有浮窗一起退出。 |

默认常显（`--mode always`）。要让整组浮窗从启动起独立感应鼠标，加 `--mode ghost`：

```powershell
.\target\release\ghost.exe preview --hwnd $source --mode ghost --view full --view '0,0,320,180' --json
```

新浮窗先显示约 1 秒，方便记住位置。鼠标一旦进入，离开就隐藏；拖动、缩放、框选或打开菜单时保持显示。移回浮窗最近的位置即可唤出，包含黑边。自动显示不抢焦点，隐藏后不挡点击。

### 在浮窗操作原应用

默认只预览。按 **F8** 或右键选「代理输入」开启当前视图，菜单勾选表示已开启。加 `--input` 可让所有启动视图直接开启：

```powershell
.\target\release\ghost.exe preview --hwnd $source --input --view full --view '0,0,320,180' --json
```

- 在画面内移动、单击左右键、滚轮滚动或拖动。一次拖一个键；拖出画面时坐标止于内容边缘。黑边、源标题栏和边框不能起拖。
- 先点目标控件，再输入文字。支持方向、Home、End、翻页、Delete 和常用文字编辑字符。C、R、G 在此模式下是普通文字。切换输入、失焦、隐藏或重新布局后，先重新点击；复制不继承上次点击。
- **Shift+左拖**移动浮窗，**Shift+右键**打开本地菜单。F6 框选、F7 恢复整窗、F9 切换移出隐藏。边角缩放、Ctrl+N、Esc 不变。框选期间暂停转发。

仅向指定窗口及同进程控件投递普通 Windows 消息，不切换前台窗口、不调整源布局、不冻结进程。依赖真实焦点、全局指针、原始输入或跨进程控件的应用可能无法响应；不代理完整输入法会话和组合快捷键。目标不可用或权限不足时，首次点击、滚轮或键盘投递失败用系统提示音提醒。若无响应，按 F8 退回预览，在原应用中操作。

默认 `--renderer auto` 优先使用 DirectComposition。启动建窗或首次提交失败、共享设备仍可用时，整组自动换回普通 HWND，不重开捕获。要固定原路径，在命令末尾加 `--renderer hwnd`；要检查合成路径，用 `--renderer dcomp`，失败直接报错。浮窗显示后不再切换后端。

### 透明停放原窗口

默认不改动原窗口。要只看浮窗，同时构建预览和监护程序，保持两者在同一目录。让源窗口正常显示，切回终端再运行：

```powershell
cargo build --release --locked -p ghost -p ghost-watchdog
.\target\release\ghost.exe preview --hwnd $source --park --input --view full --view '0,0,320,180' --json
```

首个浮窗显示源画面后，原窗口变透明、鼠标穿透，任务栏按钮隐藏。原窗口不最小化、不移出屏幕、不冻结。只有 `--park` 时仍是普通预览；`--input` 和 F8 独立控制代理输入。

- 命令行的 `--park` 只在启动时停放一次；托盘可再次手动停放。关闭其中一个浮窗或鼠标移出使所有浮窗暂时隐藏，都不会还原原窗口。按 Esc 关闭最后一个浮窗即可还原。
- 只对后台、可见、启用、有标题且无所有者的普通顶层窗口使用。已有分层或穿透样式、工具窗、无响应等不支持。原应用若自行隐藏任务栏按钮，请勿使用：还原会重新添加按钮。
- 代理操作前先激活浮窗；向后台浮窗定向发送消息时，原生控件可能把原窗口带到前台，解除停放。
- **Alt+Tab** 切回原窗口会解除停放。原应用主动最小化、隐藏或改变透明度时也会解除；浮窗不会自动重新停放，画面能否继续更新取决于源窗口。
- 预览进程异常结束时，独立监护程序负责还原。若两者同时退出或仍有窗口未恢复，在原登录会话运行 `.\target\release\ghost-watchdog.exe --recover` 重试遗留记录。它会跳过仍由监护程序持有的窗口。

### 启动时选区

以下命令二选一。已知坐标时用 `--crop`，无需模拟鼠标：

```powershell
.\target\release\ghost.exe preview --hwnd $source --select
.\target\release\ghost.exe preview --hwnd $source --crop '0,0,320,180' --json
```

要一次打开多个浮窗，在**同一条命令**中重复 `--view`，按顺序创建。例如同时显示整窗、左上角和一个待框选的视图：

```powershell
.\target\release\ghost.exe preview --hwnd $source --view full --view '0,0,320,180' --view select --json
```

每个 `--view` 对应一个浮窗，不额外打开默认整窗。`full`、`select`、`x,y,width,height` 分别对应原来的默认、`--select`、`--crop` 用法。两套写法不能混用。一次启动只捕获一个源窗口，所有视图共享捕获；分次启动不共享。

两种写法都使用**源纹理物理像素**，不是桌面或浮窗坐标。左上角为 (0,0)，包含左上、不含右下；宽高必须为正，启动时任一选区越界则整条命令失败。运行中源窗口缩小只显示交集，无交集时对应浮窗全黑；源尺寸恢复后自动显示原选区。

### 查询托盘状态

在当前 Windows 登录会话读取最近一次状态。托盘异常退出会留下旧文件，先核验进程身份：

```powershell
$session = (Get-Process -Id $PID).SessionId
$state = Get-Content -Raw -Encoding utf8 "$env:LOCALAPPDATA\GhostWindow\tray-v1\$session.json" | ConvertFrom-Json
$owner = Get-Process -Id $state.pid -ErrorAction SilentlyContinue
if ($state.running -and $owner -and $owner.StartTime.ToFileTimeUtc().ToString() -eq $state.created_at) {
    $state.sessions
    $state.last
}
```

- `sessions` 每个源一项。`id` 在本托盘进程内不复用；`hwnd`、`pid`、`created_at`（十进制 FILETIME 字符串）标识源，`preview_pid` 是预览进程。状态文件不保存窗口标题、图像或进程路径。
- `select`、`park` 仅表示创建参数。`state` 为 `starting`、`ready`、`parking`、`restoring` 或 `closing`。操作完成后看 `parked`：`true` 表示看护已确认停放，`false` 表示未停放，`null` 表示还未确认。`watchdog_pid` 只在已确认停放时有效。
- `last` 是最近一个请求或结果，不是历史记录。按 `action`、`id` 对应到窗口组；`error` 非空表示失败。创建要等 `ready`，关闭要等 `closed`，后者的 `result` 是预览退出报告；连接丢失为 `preview_lost`。若创建后切换停放时出现 `restore_failed`，可查看 `last.parking.recovery_command`，或在「管理」中选择「恢复遗留窗口…」。恢复成功时查看 `count`。自动化创建仍使用 `ghost preview`，不依赖托盘或模拟鼠标。

### 自动化与退出结果

两个程序的 `--hwnd` 共用[解析器](src/crates/ghost-protocol/src/lib.rs)，接受非零十进制或带 `0x` / `0X` 前缀的十六进制句柄。预览命令会阻塞至结束；加 `--json` 获取一次退出结果：

```powershell
$result = .\target\release\ghost.exe preview --hwnd $source --json
if ($LASTEXITCODE -eq 0) { $result | ConvertFrom-Json }
```

- **0**：标准输出为一个对象。`source_hwnd` 标识源窗口，`reason` 为 `closed`（关闭预览）或 `source_closed`（源已关闭）。
- **1**：运行失败，标准错误输出 `error`、`message` 和 `detail`（平台错误含 `operation`、`code`，否则为 `null`）。错误类型为 `invalid_region`（启动时选区越界）、`missing`、`access_denied`、`not_visible`、`unsupported`、`first_frame_timeout`（10 秒）、`platform_error`、`park_failed`（停放失败）或 `restore_failed`（无法确认已还原）。
- **2**：参数错误（如裁剪格式错误、宽高为零或同时指定 `--crop` 和 `--select`），标准错误输出 `error: invalid_arguments` 和 `message`。

**确认呈现路径**。顶层 `renderer_requested` 是请求值（`auto`、`hwnd` 或 `dcomp`），`renderer` 是整组实际使用的后端（`hwnd` 或 `dcomp`）。发生回退时，`renderer_fallback` 保留原始失败的 `{operation, code}`，否则为 `null`。捕获失败、设备丢失和首帧超时不触发回退。

**确认停放与恢复**。看顶层 `parking`，指定 `--park` 时运行失败的 JSON 也有此对象：

- `requested` 表示请求。`applied: true` 表示收到停放成功确认，记录 `watchdog_pid` 及停放前已呈现的源帧数 `presented_before_park`，否则两者为 `null`。
- `outcome` 区分未停放（`not_applied`）、正常还原（`restored`）、原窗口已不存在（`source_gone`）、激活时已还原（`activated`）、启动失败（`start_failed`）和恢复未确认（`restore_failed`）。
- 遇到 `restore_failed`，请保留恢复记录，稍后运行 `recovery_command` 指定的 `ghost-watchdog --recover`。若在启动阶段就无法确认还原，`applied` 为 `null`，表示可能已改动原窗口，不能当作 `false`。若原窗口仍有停放样式但接管标记丢失，重试会保留记录，不强制修改窗口。

**逐个浮窗看 `views`**。数组按创建顺序保留所有视图，包括中途复制或提前关闭的视图。用本次运行内不复用的 `view_id` 区分它们。`reason` 记录各自的关闭原因。顶层的 `preview_hwnd`、`crop` 和 `effective_crop` 始终取第一个视图，即使它先关闭。

- `input_enabled` 为结束时是否开启代理输入。`input_errors` 为核验、换算或投递失败的事件数（含源非客户区拒绝）；它不反映原应用是否实际处理消息。不记录键值或输入内容。
- `mode` 是视图结束时的模式（`always` 或 `ghost`）；`show_count` 和 `hide_count` 是实际显示和隐藏次数，计入首次显示，不计窗口销毁。
- `crop` 是最后提交的选区，未裁剪为 `null`；`effective_crop` 是最后成功呈现的源区域（整窗或框选时为完整纹理，无交集或未呈现为 `null`）。两个矩形均用 `{x,y,width,height}` 表示，不含框选草稿。
- `presented_frames` 只计成功呈现且有源内容的新帧，不计缓存重绘或无交集清屏。顶层按源帧去重，任一视图呈现即计一次。
- `first_frame_ms` 记录到首次显示源内容的耗时，无首帧时为 `null`。顶层和启动视图从预览初始化算起；复制的视图从请求创建算起，首帧可来自缓存。

**复制失败可重试**。只要共享设备仍可用，原有浮窗继续运行。JSON 模式下标准错误即时输出 `duplicate_failed`，正常退出时顶层 `duplicate_errors` 数组保留这些诊断（`view_id`、`preview_hwnd` 指向发起复制的浮窗）。失败的副本不计入 `views`。共享设备失效则结束整组预览，退出码为 1。

**检查共享与耗时看顶层**。`capture_sessions` 是启动的捕获会话数（应为 1）；`captured_frames` 只计交给渲染层的有效源帧，`gpu_cache_updates` 计共享纹理更新次数，均不按视图数累加。全部隐藏时仍保留捕获会话，不更新共享纹理或呈现；待用帧在重新交给渲染层时才计数。

- `dispatch_p95_ms` 从取新帧前算到本轮所有视图处理完毕，包含 GPU 缓存更新和提交。
- `frame_age_p95_ms` 从 WGC 帧时间戳算到本轮分发结束，只统计有源内容成功呈现的新帧，不含后续屏幕显示延迟。
- `dispatch_samples` 和 `frame_age_samples` 分别为两项 P95 的样本数，各保留最近最多 16,384 个有效样本；无样本时对应 P95 为 `null`。

## 目录

```text
src/apps/
  ghost/             预览入口、主事件循环与独立托盘程序
  ghostctl/          命令行客户端
  ghost-watchdog/    停放监护与异常恢复
src/crates/          共享 Rust 库
tests/
  integration/       跨模块集成测试
  e2e/               Windows 桌面端到端测试
  fixtures/          测试数据与受控示例程序
doc/                 设计文档
参考项目/            本地上游源码，不参与工作区构建
```

## 代码归属（含规划）

| 库 | 职责 |
|---|---|
| [ghost-core](src/crates/ghost-core/src/lib.rs) | 会话模型、生命周期与冻结决策 |
| [ghost-win32](src/crates/ghost-win32/src/lib.rs) | Windows 系统调用、句柄与资源管理 |
| [ghost-capture](src/crates/ghost-capture/src/lib.rs) | 源窗口捕获与帧分发 |
| [ghost-render](src/crates/ghost-render/src/lib.rs) | GPU 裁剪、缩放、合成与静帧缓存 |
| [ghost-window](src/crates/ghost-window/src/lib.rs) | 框选、浮窗、原窗口停放与还原 |
| [ghost-input](src/crates/ghost-input/src/lib.rs) | 坐标映射与输入转发 |
| [ghost-sensor](src/crates/ghost-sensor/src/lib.rs) | 鼠标区域检测与防抖 |
| [ghost-process](src/crates/ghost-process/src/lib.rs) | 进程身份校验、挂起与恢复 |
| [ghost-adapters](src/crates/ghost-adapters/src/lib.rs) | 应用兼容性检测与专用策略 |
| [ghost-protocol](src/crates/ghost-protocol/src/lib.rs) | 客户端与主程序共享的命令、响应和错误定义 |

按进程协调冻结，按源窗口共享捕获，每个视图独立管理裁剪和显隐。托盘与 CLI 共享命令定义，业务决策放在 `ghost-core`，不依赖 Windows API。HLSL 文件放在 `src/crates/ghost-render/shaders/`。

## 开发

在 Windows 上安装支持 Rust 2024 的 MSVC 工具链和 Visual Studio C++ 生成工具。在根目录执行：

```powershell
cargo build --workspace --locked
.\target\debug\ghostctl.exe windows
.\target\debug\ghostctl.exe monitors --json
cargo fmt --all --check
cargo test --workspace
cargo test -p ghost-tests
```

参考实现见[设计计划](doc/设计计划.md)。构建不依赖本地参考项目目录。
