# 测试

- 单元测试放在各包源码旁的 `#[cfg(test)]` 模块，按包运行，例如 `cargo test -p ghost-core`。
- 跨模块测试放在 `integration/`，运行 `cargo test -p ghost-tests`。覆盖程序入口、会话生命周期、冻结决策、恢复重试及感应边界。新增独立测试文件时在本目录 Cargo.toml 中登记 `[[test]]`，被测库放入 `[dev-dependencies]`。
- `e2e/` 放置交互式 Windows 桌面测试。显式运行 `cargo test -p ghost-tests --test native -- --ignored`，验证自建隐藏窗口的枚举、快照、身份核验与销毁，`fixtures/` 存放测试数据与受控示例程序。

默认测试不得改变用户桌面或挂起现有进程。真实窗口、输入和冻结测试只使用自行启动的受控程序，显式运行，结束时恢复并清理。

## 托盘与选择器（交互式 Windows 桌面）

先退出其他 GhostWindow 托盘。主屏工作区至少 960 × 540 物理像素，DPI 96–192，任务栏可见。保持桌面解锁、窗口无遮挡，运行中不要操作键鼠。每次用新的 Windows PowerShell 5.1 进程：

```powershell
cargo build -p ghost -p ghost-watchdog --release --locked
powershell.exe -NoProfile -STA -File tests/e2e/tray.ps1
powershell.exe -NoProfile -STA -File tests/e2e/tray.ps1 -Crash
```

[托盘验收](e2e/tray.ps1) 支持 `-Exe <ghost-tray.exe 绝对路径>`，同目录须有同一构建的 `ghost.exe`、`ghost-watchdog.exe`。`-CompileOnly` 只编译夹具；`-FixtureOnly` 只校准两扇自建窗、底板、任务栏按钮与像素。实际验收结果在 `.local/tray-check/<时间>/`：

- `picker.png`：仅在选择器恰好列出本次两个来源、无遮挡、自建白底紧贴其后且两张缩略图的色块均匹配时保存，遮掉透明圆角。检查原生标题栏、选中行、按钮及文字有没有裁切。缩略图超时可查看通过相同归属和遮挡核验的 `picker.png.diagnostic.png`。
- `report.json`：检查 GUI 子系统、Shell 图标注册与移除、取消后唤回、整窗变色、已管理源排除、框选轮廓、裁剪及副本。核对两窗共用一次捕获、托盘停放和还原后两窗继续更新、关闭整组还原、勾选停放后直接退出。每次停放和还原同时核对样式、按钮、穿透、可见像素和恢复记录，追踪预览及看护进程退出。
- 菜单路径看 `checks[].from_picker`：先在已打开的选择器底栏点「管理」，从子菜单关闭 Color Tiles 浮窗，确认选择器仍可用再取消。此后的新建、停放、还原、关闭并还原、退出走托盘右键。
- 主屏左下角有足够空间避开选择器和浮窗时，夹具先后置顶自建底板和 Brush Studio，再记录原始样式。底板不可激活，防止切换窗口时盖住来源。两窗随测试销毁。源探针仍受遮挡时不读取像素，直接失败。
- 截图时若选择器被遮挡，夹具将本次选择器临时置顶，不激活；截图结束恢复置顶状态。遮挡持续 6 秒则失败。`thumbnails.initial_blocker` 仅记录初始遮挡类别，不记录其他窗口标题。
- `-Crash` 把最后的菜单退出换成强杀本次托盘进程，仍须关闭浮窗并还原原窗口。此时不要求外壳立即移除图标。若已有同一托盘构建（大小和修改时间相同）的成功普通批次与截图，复用该图，不再读取选择器像素；`thumbnails-reused` 的 `run` 对应原报告目录。

仅对本次启动的托盘设置独立 `LOCALAPPDATA` 和来源筛选 `GHOST_TRAY_SOURCE_PID`。[桌面夹具](fixtures/TrayDesktop.cs) 通过 Shell API 查询图标，向本次托盘定向投递图标回调，用原生弹出菜单、列表和按钮执行操作。不移动鼠标、不发送全局按键、不点击 Explorer；不覆盖用户实际点击、任务栏溢出区或 Explorer 重启。

## 实时浮窗（交互式 Windows 桌面）

在仓库根目录执行，运行期间保持桌面解锁，不操作测试窗口：

```powershell
cargo build -p ghost --release --locked
powershell.exe -NoProfile -STA -File tests/e2e/preview.ps1 -Renderer auto
powershell.exe -NoProfile -STA -File tests/e2e/preview.ps1 -Renderer dcomp
powershell.exe -NoProfile -STA -File tests/e2e/preview.ps1 -Shared -Crop
```

脚本用 Windows PowerShell 5.1 在内存编译 [彩色动态图案窗](fixtures/PreviewPattern.cs)，每次在 `.local/preview-check/<时间>/report.json` 记录结果。独立看护线程在 45 秒后终止仍未退出的本次预览子进程。加 `-FixtureOnly` 可单测夹具。

**指定构建**：用 `-Exe <路径> -Renderer hwnd|auto|dcomp`（三选一）。为兼容旧版，单用 `-Exe <路径>` 或使用 `-Baseline` 时不传渲染参数、不要求新字段，沿用 HWND 整图测试。测新版自定义路径时请明确选后端。

### 代理输入

主屏工作区至少 960 × 540 物理像素。保持桌面解锁、浮窗无遮挡，运行时不要操作键鼠。脚本不移动系统指针，只向本次子进程的浮窗定向发送消息。

```powershell
$exe = (Get-Item .\target\release\ghost.exe).FullName
powershell.exe -NoProfile -STA -File tests/e2e/input.ps1 -Exe $exe -Renderer auto
powershell.exe -NoProfile -STA -File tests/e2e/input.ps1 -Exe $exe -Renderer hwnd
```

[输入测试](e2e/input.ps1)用[自建窗口](fixtures/InputSource.cs)的两块画板和两个 EDIT 子窗验收。无边框源同时裁出两窗，先放大至 1.5 倍、缩小至 2/3，再把第二窗调至 1.25 倍。核对左右键、移动、滚轮屏幕坐标、拖出松手、黑边、按视图定向插入文字及编辑、F8 单窗关闭输入和关闭源退出。带框源按 DWM 可见边框定位裁剪，检查默认关闭输入、F8 开启、复制继承及单独切换后关闭浮窗。

看 `.local/input-check/<时间>/report.json`。默认路径要求 DComp 且无回退。事件格式为 `子窗:十六进制消息号:wParam:子窗x,y`，滚轮先换算到接收者客户区。对照同目录 `*-source.png` 画板与 `*-preview.png` 浮窗点击处的 96 × 96 区域：白色圆点应居中。读取前后均核验归属、位置及遮挡。夹具截获鼠标消息，不触发原生控件的聚焦或鼠标捕获；文字交给 EDIT 处理。测试不覆盖系统实际键鼠路由、输入法或跨权限应用。

### 原窗口停放与异常恢复

保持主屏解锁，工作区至少 960 × 540 物理像素，任务栏可见、测试区无遮挡，测试时不要操作键鼠。每次运行使用独立 Windows PowerShell 5.1 进程，为自建带框窗口设置唯一 AppID，避免与其他 PowerShell 窗口合组。

```powershell
cargo build -p ghost -p ghost-watchdog --release --locked
$exe = (Get-Item .\target\release\ghost.exe).FullName
powershell.exe -NoProfile -STA -File tests/e2e/park.ps1 -FixtureOnly
powershell.exe -NoProfile -STA -File tests/e2e/park.ps1 -Exe $exe -Renderer auto
powershell.exe -NoProfile -STA -File tests/e2e/park.ps1 -Exe $exe -Renderer hwnd
powershell.exe -NoProfile -STA -File tests/e2e/park.ps1 -Exe $exe -Renderer auto -Recovery
```

[停放测试](e2e/park.ps1)的 `-CompileOnly` 只编译夹具；`-FixtureOnly` 只测[自建窗和底板](fixtures/ParkDesktop.cs)的按钮出现、关闭后消失、命中与像素，结果写到标准输出。通过原生 UI Automation 在主任务栏按自身 AppID 查按钮，不操作 Explorer；系统不暴露对应 AutomationId 时无法通过。正式测试还需要同目录的 `ghost-watchdog.exe`，按预览子进程 PID 和可执行路径检查监护进程。

查看 `.local/park-check/<时间>/report.json` 和同目录的画板、点击处 PNG。每个后端分别测关闭最后一窗与强杀本次预览进程。看 `runs[].checks`：

- `before → parked → one-left → restored` 分别核对按钮、窗口样式、位置、命中和实际屏幕像素。停放期间必须仍可见、透明、穿透到底板；退出后必须恢复原样。恢复耗时包含轮询与两次稳定采样时间。
- 两个不同裁剪的浮窗分别放大、缩小，定向消息只发给本次已核验浮窗。点击前后必须从画板底色变为白点；检查两处 EDIT 分别收到对应字符。关闭首窗后，已缩放的第二窗仍须响应并更新画面。默认渲染必须是 DComp、未回退，强制 HWND 单独运行。
- 每个用例仅给本次子进程配置独立的 `LOCALAPPDATA`（报告目录下的唯一子目录）。停放时应只存在一份匹配自建窗口 PID、HWND 的记录，结束后记录目录应为空。正常关闭与强杀主程序两种情况下，监护进程都必须退出且返回 0。

`-Recovery` 单独运行以下故障用例，不替代上面的默认批次。两种情况都先核验看护的父 PID、启动时间、程序路径和命令。

- `watchdog`：强杀本次看护，最后一个浮窗仍在时，父进程应抢救源窗口、清除记录。关闭浮窗后须报告看护断连（`restore_failed` / `parking.watchdog`）。
- `both`：仅保留自建窗口现有租约互斥体的同步句柄，阻止父进程提前获得抢救资格。强杀看护与主程序后释放句柄，不获取互斥锁、不挂起进程。确认窗口仍停放且记录保留，再对本用例的独立目录连续执行两次 `ghost-watchdog --recover`，应分别处理 1、0 条记录，两次都核对桌面和样式恢复。未测真实键鼠路由或整机重启。

### 原生控件代理

```powershell
powershell.exe -NoProfile -STA -File tests/e2e/controls.ps1 -Exe (Get-Item .\target\release\ghost.exe).FullName
```

[控件测试](e2e/controls.ps1)按上述桌面条件运行，默认渲染须为 DComp、无回退。两类按钮分别新开[测试窗](fixtures/NativeControls.cs)及浮窗。首次点击和每次重试，WinForms FlatStyle.System 须触发一次 Click（允许不发 BN_CLICKED，但不能重复发），Win32 BUTTON 须发一次 BN_CLICKED。F8 取消、关闭输入及拖出按钮松手均不触发、不残留按压或捕获。编辑框收到 x 后，移至禁用按钮再输入 y7，结果须为 xy7。使用真实控件的默认消息处理，不注入全局输入。

同目录备好 `ghost-watchdog.exe`，在上述命令末尾追加 `-Park` 可测停放。夹具用 `SetForegroundWindow` 先激活浮窗，检查操作期间原窗保持透明，再主动切回原窗，核对样式还原、`parking.outcome=activated`，并向失焦的浮窗发送 z，确认旧编辑框仍为 xy7。不要跳过激活：后台定向消息可能使原生控件将原窗带到前台，从而解除停放。

查看 `.local/controls-check/<时间>/report.json` 的 `runs[].failures` 和 `trace`。按下阶段的 pushed 仅作记录。可单用 `-CompileOnly` 离线检查夹具。

### 鼠标感应显隐

[感应测试](e2e/hover.ps1) **会移动系统指针**。主屏工作区至少 1060 × 650 物理像素，保持桌面解锁、测试区无遮挡，运行时不要操作键鼠。脚本只移动到经过核验的[自建底板](fixtures/HoverDesktop.cs)或指定测试浮窗，按键与框选消息定向发给本次浮窗。检测到接管就停止，不抢回指针；否则结束时归位。每次仅清理本次窗口与预览子进程。

```powershell
$exe = (Get-Item .\target\release\ghost.exe).FullName
powershell.exe -NoProfile -STA -File tests/e2e/hover.ps1 -Exe $exe -Renderer auto
powershell.exe -NoProfile -STA -File tests/e2e/hover.ps1 -Exe $exe -Renderer hwnd
```

查看 `.local/hover-check/<时间>/report.json` 和同目录 PNG。默认路径要求实际使用 DComp、未回退。PNG 只保存通过归属、位置、遮挡和颜色检查的测试图案或底板中心 96 × 96 区域，文件尾号对应 `runs[].handles` 下标。

- 前两次会话使用同一 640 × 360 源，分别测 1、3 个 320 × 180 浮窗。核对交错进出、单窗 G 切换、框选移出锁定、移动后感应、全隐藏后换色重入和隐藏时关闭源。单窗性能采样后再复制，检查继承模式。
- `visible_static`、`hidden_static` 各测约 2 秒预览进程单核 CPU；`reentry_ms` 与 `reentry_p95_ms` 是 20 次移入至读到新颜色的耗时，含探测和屏幕读回，并非 GPU 帧龄。
- 最后两次三窗会话全程不移入。`startup` 在初显结束、全部隐藏后关闭源；`hidden` 在关闭前额外运行约 3 秒源动画。`gpu_cache_updates`、`presented_frames` 是整场总数，`extra_cache_updates`、`extra_presented_frames` 是两场差值，可能因启动抖动为负。任一差值达到 `hidden_dynamic.source_updates` 的 1/4 就报错。这能发现持续随源更新，不能精确计数隐藏期重绘或缓存帧呈现。

### DComp 可见像素

`-Renderer auto` 不传 `--renderer`，验证产品默认值；`-Renderer dcomp` 强制指定。两者均要求实际后端为 DComp、无回退；若发生回退，检查 `runs[].result.renderer_fallback`。这两项独立运行，不与 `-Shared`、`-Crop` 混用。

保持浮窗无遮挡。每次只读一个可见像素，读前后检查进程、HWND、位置尺寸及遮挡，不保存像素或截图。看 `checks` 的 12 个检查点：1 × 1 裁剪、黑边、命令复制、恢复整窗、拖动框选、空交集与恢复、首窗关闭后副本继续更新。副本移至第二屏，单屏则并排（工作区至少 920 × 540）；看 `runs[].cross_monitor`。最后关闭源，核对两窗退出原因及裁剪状态。

### HWND 整图回归

默认构建不加 `-Renderer` 时，测试脚本强制 `--renderer hwnd`，也可显式选 `-Renderer hwnd`。只用 `PrintWindow` 读取本次窗口，不截取桌面。PNG 与报告同目录，像素不符时保存 `*.mismatch.png`；驱动不支持读回则检查失败。

[测试脚本](e2e/preview.ps1) 通过子进程 PID 定位浮窗，核对中心变色、四象限、等比黑边、源窗口布局、源尺寸变化及可用时的第二块屏。移动和缩放验证使用系统命中测试与定向改位，不注入全局鼠标输入。随后验证关闭浮窗保留源、关闭源窗口触发浮窗退出，以及失效 HWND 的错误响应。

性能采样前，`motion-1.png` 到 `motion-6.png` 连续核对底部白色标记在 40 格中的位置，报告见 `marker_slot`。随后 `dynamic` 和 `static` 分别采样约 5 秒动画和 3 秒静止时的浮窗进程 CPU（单核百分比）与工作集。源更新次数不是呈现帧数；整次会话的呈现与延迟指标见 `runs[].result`。

### 同源多视图

在同一台机器、相同刷新率下对比 Release 构建。先用已保留的旧版做基线，再测候选：

```powershell
powershell.exe -NoProfile -STA -File tests/e2e/preview.ps1 -Baseline -Exe <旧版路径>
powershell.exe -NoProfile -STA -File tests/e2e/preview.ps1 -Shared -Crop
```

- `-Baseline` 只测 1 个整窗；`-Shared` 的前两个 `runs` 分别测 1 和 3 个整窗。源为 640 × 360，每窗 480 × 420，在主屏并排，主屏工作区需至少 1530 × 470。看 `runs[].dynamic`、`static` 和动画结束时的 `gpu`：按子进程 PID 汇总 GPU Process Memory 各实例的专用、共享字节快照，查询失败记 `unavailable`。工作集不是显存。
- 新版校验 `capture_sessions` 为 1、`gpu_cache_updates` 等于 `captured_frames`，按 HWND 对照各视图退出报告。帧分发、帧龄 P95 各自与有效样本数一起读，统计范围是整次会话（含启动、静止和退出），不是屏幕端到端延迟。旧版未报告的指标不推算。
- `-Shared` 还测参数错误、混合启动、源关闭和动态复制。向本次浮窗发送 `WM_COMMAND 4` 调用右键菜单和 Ctrl+N 的复制动作，不模拟真实快捷键。查看 `shared-*.png`：一窗恢复整窗，另一窗重选并取消，同时副本跨屏缩放（无第二屏时在主屏）；缩小源触发局部相交、无交集，恢复后依次关闭首窗、中间窗，剩余窗口继续变色，最后关闭仍保留源。`-Crop` 另加下述单视图回归。

### 区域框选与裁剪

`-Crop` 在整窗回归之外验证以下路径；省略它可对只支持整窗的旧版取基线。两次测试使用同一桌面、刷新率和 Release 配置，源为 640 × 360，负载采样时浮窗为 480 × 420。裁剪负载见 `crop_dynamic`、`crop_static`，会话按 `runs[].options` 区分。

- `--crop`：拒绝无效参数、互斥参数与越界区域。核对变色、跨屏缩放、源布局、部分相交、无交集全黑及恢复，检查退出 JSON 中的 `crop` 和 `effective_crop`。源四角与内部各有一个高反差色点，逐个放大 1 × 1，逐像素检查颜色和黑边。
- `--select`：向本次子进程浮窗定向发送 Win32 鼠标按下、移动、抬起和按键消息。核对黑边起拖、零面积、反向框选遮罩（`selecting.png`）、提交（`selected.png`）、越界拖动、C 重选、Esc 取消或退出、R 恢复整窗。此测试不移动系统指针，不代替真人拖动。
- 拖动中改变源尺寸：先确认竖屏新帧及原选区的交集遮罩，再松手。对比 `resize-before-release.png` 与 `resize-after-release.png`，确认旧拖动未提交；Esc 退出编辑后检查交集，恢复源尺寸后检查原选区及再次框选。
