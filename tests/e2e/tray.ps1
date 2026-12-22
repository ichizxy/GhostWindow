# Windows PowerShell 5.1, dedicated STA, unlocked interactive desktop.
param(
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ghost-tray.exe",
    [switch]$CompileOnly,
    [switch]$FixtureOnly,
    [switch]$Crash
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$f = "$PSScriptRoot\..\fixtures"
Add-Type -Path "$f\PreviewPattern.cs","$f\InputSource.cs","$f\ParkDesktop.cs","$f\TrayDesktop.cs" -ReferencedAssemblies System.Windows.Forms,System.Drawing
if ($CompileOnly) { return }

function Check($ok, $message) {
    if (!$ok) { throw $message }
}

function Wait-For($step, $predicate, $timeout = 10000) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        [PreviewPattern]::Pump(60)
        if (& $predicate) { return }
    } while ($clock.ElapsedMilliseconds -lt $timeout)
    throw "Timeout: $step"
}

function Observe($step, $parked) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $stable = 0
    do {
        [PreviewPattern]::Pump(120)
        $s = $desktop.Inspect($board)
        $ok = $s.Visible -and $s.Button -ne $parked
        if ($parked) {
            $ok = $ok -and !$s.Foreground -and $s.Hit -eq 'backing' -and $s.Alpha -eq 0 -and
                ($s.ExStyle -band 0x80020) -eq 0x80020
        } else {
            $ok = $ok -and $s.Hit -eq 'source' -and ($s.ExStyle -band 0x800a0) -eq 0
            if ($step -ne 'before') {
                $ok = $ok -and $s.ExStyle -eq $before.ExStyle -and $s.Style -eq $before.Style
            }
        }
        if ($ok) { ++$stable } else { $stable = 0 }
    } while ($stable -lt 2 -and $timer.ElapsedMilliseconds -lt 8000)
    $record = [ordered]@{ step = $step; sample = $s; wait_ms = $timer.ElapsedMilliseconds; pixel = $false }
    $report.checks += $record
    Check ($stable -eq 2) "Unexpected style, taskbar button or hit: $step"
    Check ($board.Handle -eq $hwnd -and $board.Bounds -eq $original) "Board moved: $step"
    $desktop.VerifyDesktop($board, $parked)
    $record.pixel = $true
    if (!$FixtureOnly) {
        $files = @(if (Test-Path -LiteralPath $records) { Get-ChildItem -LiteralPath $records -Force })
        Check ($files.Count -eq [int]$parked) "Unexpected record count: $step"
        if ($parked) {
            $entry = Get-Content -LiteralPath $files[0].FullName -Encoding UTF8 -Raw | ConvertFrom-Json
            Check ($entry.pid -eq $PID -and $entry.hwnd -eq $hwnd.ToInt64()) "Not our record: $step"
        }
    }
    return $s
}

function Snapshot {
    Check (!$tray.HasExited) 'Tray unexpectedly exited'
    if (!(Test-Path -LiteralPath $status)) { return }
    # Never hold up the manager's atomic replacement while polling.
    $stream = [IO.File]::Open($status, 'Open', 'Read', 'ReadWrite, Delete')
    $reader = [IO.StreamReader]::new($stream)
    try { $data = $reader.ReadToEnd() | ConvertFrom-Json }
    finally { $reader.Dispose() }
    Check ($data.pid -eq $tray.Id -and $data.running) 'Wrong tray status'
    return $data
}

function Ready($form, $crop, $parked) {
    Wait-For "ready, select=$crop parked=$parked" {
        $data = Snapshot
        if (!$data -or $data.sessions.Count -ne 1) { return $false }
        $s = $data.sessions[0]
        Check ($s.pid -eq $PID -and $s.hwnd -eq $form.Handle.ToInt64()) 'Wrong source'
        return $s.state -eq 'ready' -and $s.parked -eq $parked
    }
    $s = (Snapshot).sessions[0]
    Check ($s.select -eq $crop) 'Unexpected selection mode'
    $report.checks += @{ step = 'ready'; session = $s }
    return $s
}

# Retain handles, not just PIDs. Confirm parent, start time, exact binary and
# command line before ever addressing a child's window or cleaning it up.
function Track($parent, $name, $command) {
    $path = Join-Path $binary.DirectoryName $name
    $filter = "ParentProcessId=$($parent.Id) AND Name='$name'"
    $rows = @(Get-CimInstance Win32_Process -Filter $filter -Property ProcessId)
    Check ($rows.Count -eq 1) "Expected one $name"
    $child = [Diagnostics.Process]::GetProcessById($rows[0].ProcessId)
    [void]$child.Handle
    $row = Get-CimInstance Win32_Process -Filter "$filter AND ProcessId=$($child.Id)" -Property ExecutablePath,CommandLine
    Check ($row -and $row.ExecutablePath -eq $path -and $row.CommandLine -match $command -and
        $child.StartTime -ge $parent.StartTime -and !$child.HasExited -and !$parent.HasExited) "Wrong $name"
    $children.Add($child)
    return $child
}

function Start-View($form, $crop, $park) {
    $ui.Choose($form.Text, $park)
    $ui.Create($crop)
    $s = Ready $form $crop $park
    $child = Track $tray 'ghost.exe' ("\s--hwnd\s+" + $form.Handle.ToInt64() + '(\s|$)')
    Check ($child.Id -eq $s.preview_pid -and $s.park -eq $park) 'Preview launch mismatch'
    return $child
}

function Press($title, $key, [bool]$fromPicker = $false) {
    $ui.Menu($title, $key, $fromPicker)
    $report.checks += @{ step = 'menu'; key = $key; source = $title; from_picker = $fromPicker }
}

function Check-Exit($child) {
    Wait-For "exit $($child.Id)" { $child.HasExited }
    $report.checks += @{ step = 'exit'; child = $child.Id; code = $child.ExitCode }
    Check ($child.ExitCode -eq 0) "Child $($child.Id) failed"
}

function Close-Group($title, [bool]$fromPicker = $false) {
    Press $title 'C' $fromPicker
    Check-Exit $preview
    Wait-For 'no active sessions' { (Snapshot).sessions.Count -eq 0 }
    $last = (Snapshot).last
    Check ($last.action -eq 'closed' -and $last.result.capture_sessions -eq 1) 'Expected one capture'
    $r = $last.result
    $report.checks += @{ step = 'closed'; captures = $r.capture_sessions; views = $r.views }
    Check ($r.preview_hwnd -eq $view.ToInt64()) 'Wrong preview closed'
    if ($title -eq $board.Text) {
        Check ($r.views.Count -eq 2 -and $r.views[1].preview_hwnd -eq $copy.ToInt64()) 'Missing copy'
        Check ($r.crop.width -gt 0 -and $r.crop.height -gt 0) 'Expected crop'
        foreach ($v in $r.views) {
            foreach ($k in 'x','y','width','height') {
                Check ($v.crop.$k -eq $r.crop.$k -and $v.effective_crop.$k -eq $r.crop.$k) 'Crop changed'
            }
        }
    } else {
        Check ($r.views.Count -eq 1 -and $null -eq $r.crop) 'Expected full view'
    }
}

function Pixel($step, $view, $bounds, $x, $y, $color) {
    [PreviewPattern]::VerifyPoint($preview, $view, $bounds, $x, $y, $color)
    $report.checks += @{ step = $step; view = $view.ToInt64(); expected_rgb = $color.Name }
}

function Prior-Picker {
    # Reuse visual evidence only from a successful regular run of this build.
    $runs = Get-ChildItem -LiteralPath (Split-Path $folder) -Directory | Sort-Object Name -Descending
    foreach ($run in $runs) {
        $file = Join-Path $run.FullName 'report.json'
        if (!(Test-Path -LiteralPath $file -PathType Leaf) -or
            !(Test-Path -LiteralPath (Join-Path $run.FullName 'picker.png') -PathType Leaf)) { continue }
        $previous = Get-Content -Raw -Encoding UTF8 -LiteralPath $file | ConvertFrom-Json
        if ($previous.passed -and !$previous.crash -and
            $previous.binary.bytes -eq $report.binary.bytes -and
            $previous.binary.modified_utc -eq $report.binary.modified_utc) { return $run.Name }
    }
}

function Test-Tray {
    $ui = [PreviewPattern+TrayDesktop]::new($tray)
    $ui.Registered($true)
    $ui.Choose($board.Text, $false)
    $prior = if ($Crash) { Prior-Picker }
    if ($prior) {
        $report.checks += @{ step = 'thumbnails-reused'; run = $prior }
    } else {
        $blocker = $ui.Evidence($pattern.Text, $board.Text, (Join-Path $folder 'picker.png'))
        $report.checks += @{ step = 'thumbnails'; initial_blocker = $blocker }
    }
    $ui.Cancel()
    $ui.Recall()
    $report.checks += @{ step = 'registered-recall' }

    $preview = Start-View $pattern $false $false
    $view = [PreviewPattern]::FindPreviews($preview, 1)[0]
    [PreviewPattern]::MovePreview($preview, $view, $first)
    Pixel whole-left $view $first 110 75 $board.Controls['A'].BackColor
    Pixel whole-right $view $first 330 225 $board.Controls['B'].BackColor
    Pixel whole-center $view $first 220 150 ([Drawing.Color]::Black)
    $pattern.Advance()
    Pixel whole-updated $view $first 220 150 ([Drawing.Color]::White)
    $ui.Recall()
    $ui.Only($board.Text)
    $report.checks += @{ step = 'active-source-excluded' }
    Close-Group $pattern.Text $true
    # The management menu returns to the picker. Dismiss it before probing
    # the restored source or opening another menu via the tray callback.
    $ui.Visible($true)
    $ui.Cancel()
    $pattern.Close()
    [void](Observe 'one-source' $false)

    Press '' 'N'
    $preview = Start-View $board $true $false
    $view = [PreviewPattern]::FindPreviews($preview, 1)[0]
    $cropCheck = @{ step = 'crop-mode'; before_move = [PreviewPattern]::Editing($preview, $view) }
    $report.checks += $cropCheck
    [PreviewPattern]::MovePreview($preview, $view, $first)
    $cropCheck.after_move = [PreviewPattern]::Editing($preview, $view)
    if (!$cropCheck.after_move) {
        Wait-For 'Expected crop mode' { [PreviewPattern]::Editing($preview, $view) } 2500
    }
    # Inside the left pad over the supported 96-192 DPI range.
    [PreviewPattern]::Drag($preview, $view, 72, 100, 152, 148)
    Pixel outline $view $first 72 125 ([Drawing.Color]::FromArgb(61,232,255))
    [PreviewPattern]::Release($preview, $view, 152, 148)
    Check (![PreviewPattern]::Editing($preview, $view)) 'Crop not committed'
    $pad = $board.Controls['A']
    Pixel cropped $view $first 220 150 $pad.BackColor
    [PreviewPattern]::Duplicate($preview, $view)
    $copy = [PreviewPattern]::FindPreviews($preview, 2) | Where-Object { $_ -ne $view }
    [PreviewPattern]::MovePreview($preview, $copy, $second)
    Pixel duplicate $copy $second 220 150 $pad.BackColor

    Press $board.Text 'P'
    $s = Ready $board $true $true
    Check ($s.preview_pid -eq $preview.Id) 'Parking replaced preview'
    $watch = Track $preview 'ghost-watchdog.exe' '\s--watch$'
    Check ($s.watchdog_pid -eq $watch.Id) 'Wrong watchdog'
    [void](Observe 'parked' $true)
    $pad.BackColor = [Drawing.Color]::DarkOrange
    $pad.Refresh()
    Pixel parked-original $view $first 220 150 $pad.BackColor
    Pixel parked-copy $copy $second 220 150 $pad.BackColor
    Press $board.Text 'R'
    $s = Ready $board $true $false
    Check ($s.preview_pid -eq $preview.Id) 'Restoring replaced preview'
    Check-Exit $watch
    [void](Observe 'restored' $false)
    $pad.BackColor = [Drawing.Color]::DodgerBlue
    $pad.Refresh()
    Pixel restored-original $view $first 220 150 $pad.BackColor
    Pixel restored-copy $copy $second 220 150 $pad.BackColor

    Press $board.Text 'P'
    [void](Ready $board $true $true)
    $watch = Track $preview 'ghost-watchdog.exe' '\s--watch$'
    [void](Observe 'reparked' $true)
    Close-Group $board.Text
    Check-Exit $watch
    [void](Observe 'group-closed' $false)

    $ui.Recall()
    $preview = Start-View $board $false $true
    $view = [PreviewPattern]::FindPreviews($preview, 1)[0]
    [PreviewPattern]::MovePreview($preview, $view, $first)
    $watch = Track $preview 'ghost-watchdog.exe' '\s--watch$'
    [void](Observe 'initial-park' $true)
    Pixel parked-full $view $first 110 120 $pad.BackColor
    if ($Crash) { $tray.Kill() } else { Press '' 'X' }
    Wait-For 'tray exit' { $tray.HasExited }
    $report.tray_exit = $tray.ExitCode
    Check (($tray.ExitCode -eq 0) -ne $Crash.IsPresent) 'Unexpected tray exit code'
    Check-Exit $preview
    Check-Exit $watch
    [void](Observe 'exited' $false)
    if (!$Crash) { $ui.Registered($false) }
}

$tray = $guard = $desktop = $board = $pattern = $null
$children = [Collections.Generic.List[Diagnostics.Process]]::new()
$report = [ordered]@{ passed = $false; crash = $Crash.IsPresent; checks = @() }
$context = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
$folder = $null
try {
    Check ($context -ne [IntPtr]::Zero) 'Per-monitor DPI v2 unavailable'
    if (!$FixtureOnly) {
        Check (!(Get-Process -Name ghost-tray -ErrorAction SilentlyContinue)) 'Close other trays first'
        $binary = Get-Item -LiteralPath $Exe
        Check ($binary.Name -eq 'ghost-tray.exe') 'Expected ghost-tray.exe'
        $reader = [IO.BinaryReader]::new($binary.OpenRead())
        try {
            $reader.BaseStream.Position = 0x3c
            $reader.BaseStream.Position = $reader.ReadInt32() + 24 + 68
            Check ($reader.ReadUInt16() -eq 2) 'Expected PE Windows GUI subsystem'
        } finally { $reader.Dispose() }
        $report.binary = @{ bytes = $binary.Length; modified_utc = $binary.LastWriteTimeUtc.ToString('o') }
        $folder = (New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\tray-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)").FullName
        $isolated = (New-Item -ItemType Directory -Path (Join-Path $folder ([guid]::NewGuid().ToString()))).FullName
        $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
        $status = Join-Path $isolated "GhostWindow\tray-v1\$session.json"
        $records = Join-Path $isolated "GhostWindow\parking-v1\$session"
    }
    [PreviewPattern+ParkDesktop]::Initialize()
    $desktop = [PreviewPattern+ParkDesktop]::new()
    $work = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $first = [Drawing.Rectangle]::new(($work.Left+16), ($work.Top+16), 440, 300)
    $second = [Drawing.Rectangle]::new(($work.Left+488), ($work.Top+16), 440, 300)
    $board = [PreviewPattern+InputSource]::new($true)
    $board.Text = 'Brush Studio'
    $board.Location = [Drawing.Point]::new(($work.Left+32), ($work.Bottom-$board.Height-16))
    $desktop.Bounds = $board.Bounds
    # Reserve the center for the picker (520 DIP plus frame, up to 200%).
    # Only pin the pair when it also clears both previews and Color Tiles.
    if ($board.Right -le $work.Left + ($work.Width-1120)/2 -and $board.Top -gt $first.Bottom) {
        # Both forms show without activation; show the source last, before sampling styles.
        $desktop.TopMost = $true
        $board.TopMost = $true
    }
    [PreviewPattern+TrayDesktop]::ShowBacking($desktop)
    $board.Show()
    $hwnd = $board.Handle
    $original = $board.Bounds
    $before = Observe 'before' $false
    $pattern = [PreviewPattern]::new()
    $pattern.Text = 'Color Tiles'
    $pattern.Location = [Drawing.Point]::new(($work.Right-656),($work.Top+16))
    $pattern.Show()
    [PreviewPattern]::Pump(300)
    if (!$FixtureOnly) {
        $info = [Diagnostics.ProcessStartInfo]::new($binary.FullName)
        $info.UseShellExecute = $false
        $info.EnvironmentVariables['LOCALAPPDATA'] = $isolated
        $info.EnvironmentVariables['GHOST_TRAY_SOURCE_PID'] = "$PID"
        $tray = [Diagnostics.Process]::Start($info)
        $report.tray_pid = $tray.Id
        $guard = [PreviewPattern]::WatchChild($tray, 90000)
        Test-Tray
    } else {
        $pattern.Close()
        [void](Observe 'one-source' $false)
    }
    $board.Close()
    Wait-For 'last button removed' { !$desktop.Button() }
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    $report.location = $_.ScriptStackTrace
    throw
} finally {
    try {
        if ($guard) { $guard.Dispose() }
        if ($tray -and !$tray.HasExited) { $tray.Kill(); [void]$tray.WaitForExit(2000) }
        # Let the child's parent-loss path and watchdog restore the owned fixture.
        foreach ($child in $children) {
            $timer = [Diagnostics.Stopwatch]::StartNew()
            while (!$child.HasExited -and $timer.ElapsedMilliseconds -lt 8000) { [PreviewPattern]::Pump(50) }
            if (!$child.HasExited) { $child.Kill(); [void]$child.WaitForExit(2000) }
            $child.Dispose()
        }
    } finally {
        if ($tray) { $tray.Dispose() }
        if ($pattern) { $pattern.Dispose() }
        if ($board) { $board.Dispose() }
        if ($desktop) { $desktop.Dispose() }
        [void][PreviewPattern]::SetThreadDpiAwarenessContext($context)
        if ($folder) {
            $path = Join-Path $folder 'report.json'
            $report | ConvertTo-Json -Depth 10 | Set-Content -Encoding UTF8 -LiteralPath $path
            Write-Host $path
        } elseif ($FixtureOnly) { $report | ConvertTo-Json -Depth 8 }
    }
}
