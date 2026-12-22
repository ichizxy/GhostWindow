# Explicit Windows PowerShell 5.1 desktop test, in a fresh process per run.
param(
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ghost.exe",
    [ValidateSet('auto','hwnd')][string]$Renderer = 'auto',
    [switch]$Recovery,
    [switch]$CompileOnly,
    [switch]$FixtureOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$fixtures = "$PSScriptRoot\..\fixtures"
Add-Type -Path "$fixtures\PreviewPattern.cs","$fixtures\InputSource.cs","$fixtures\ParkDesktop.cs" -ReferencedAssemblies System.Windows.Forms,System.Drawing
if ($CompileOnly) { return }

function Check($ok, $message) {
    if (!$ok) { throw $message }
}

function Observe($step, [bool]$parked) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $stable = 0
    do {
        [PreviewPattern]::Pump(100)
        $s = $desktop.Inspect($source)
        $ok = $s.Visible -and !$s.Foreground -and $s.Button -ne $parked
        if ($parked) {
            $ok = $ok -and $s.Hit -eq 'backing' -and $s.Alpha -eq 0 -and ($s.ExStyle -band 0x80020) -eq 0x80020
        } else {
            $ok = $ok -and $s.Hit -eq 'source' -and ($s.ExStyle -band 0x800a0) -eq 0
            if ($step -ne 'before') {
                $ok = $ok -and $s.ExStyle -eq $before.ExStyle -and $s.Style -eq $before.Style
            }
        }
        if ($ok) { ++$stable } else { $stable = 0 }
    } while ($stable -lt 2 -and $timer.ElapsedMilliseconds -lt 8000)
    $record = [ordered]@{ step = $step; sample = $s; wait_ms = $timer.ElapsedMilliseconds; pixel = $false }
    $run.checks += $record
    Check ($stable -eq 2) "Unexpected style, button or hit at $step"
    Check ($source.Handle -eq $hwnd -and $source.Bounds -eq $original) "Source layout changed at $step"
    $desktop.VerifyDesktop($source, $parked)
    $record.pixel = $true
    return $s
}

function Place($view, $box) {
    [PreviewPattern]::MovePreview($child, $view, $box)
    Check ([PreviewPattern]::Area($view) -eq $box) "Cannot place view at $box"
}

function Click($view, $x, $y) {
    [PreviewPattern+InputSource]::MouseTo($child, $view, 0x201, 1, $x, $y)
    [PreviewPattern+InputSource]::MouseTo($child, $view, 0x202, 0, $x, $y)
}

function Expect($step, $expected) {
    $events = $source.ReadEvents()
    $run.checks += [ordered]@{ step = $step; events = $events }
    Check ($events -ceq $expected) "$step expected [$expected], got [$events]"
}

function Mark($tag, $name, $view, $bounds, $x, $y, $expected) {
    # Start on a pad-colored pixel. The actual click must cause a NEW frame.
    [PreviewPattern]::VerifyPoint($child, $view, $bounds, $x, $y, $source.Controls[$name].BackColor)
    Click $view $x $y
    Expect $tag $expected
    $source.Evidence($child, $view, $bounds, $name, [Drawing.Point]::new($x,$y), (Join-Path $folder "$case-$tag"))
}

function Exercise-Views {
    $views = [PreviewPattern]::FindPreviews($child, 2)
    for ($i=0; $i -lt 2; ++$i) { Place $views[$i] $slots[$i] }
    [void](Observe 'parked' $true)
    $a = $b = $null
    for ($i=0; $i -lt 2; ++$i) {
        $h = $views[$i]
        $box = $slots[$i]
        if ($source.Identify($child,$h,$box) -eq 'A') { $a = $h; $aBox = $box }
        else { $b = $h; $bBox = $box }
    }
    Check ($a -and $b) 'Distinct live crops required'
    $run.handles = @($a.ToInt64(), $b.ToInt64())
    $small = [Drawing.Rectangle]::new($bBox.X,$bBox.Y,224,160)
    Place $b $small
    Mark 'a-large' A $a $aBox 144 144 'A:201:1:80,80 A:202:0:80,80'
    Mark 'b-small' B $b $small 96 64 'B:201:1:80,80 B:202:0:80,80'
    $large = [Drawing.Rectangle]::new($bBox.X,$bBox.Y,384,300)
    Place $b $large
    Click $a 144 300
    Click $b 162 250
    [PreviewPattern+InputSource]::MessageTo($child,$b,0x102,98,1)
    [PreviewPattern+InputSource]::MessageTo($child,$a,0x102,97,1)
    Expect 'editors' 'AEdit:201:1:80,16 AEdit:202:0:80,16 BEdit:201:1:80,16 BEdit:202:0:80,16'
    Check ($source.HasText('a','b')) 'Cross-view text binding'
    [PreviewPattern]::ClosePreview($child,$a)
    $remaining = [PreviewPattern]::FindPreviews($child,1)
    Check ($remaining[0] -eq $b) 'Wrong surviving view'
    [void](Observe 'one-left' $true)
    Mark 'b-resized' B $b $large 202 120 'B:201:1:112,80 B:202:0:112,80'
    return $b
}

function Start-Isolated($path, $options) {
    $info = [Diagnostics.ProcessStartInfo]::new($path,$options)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = $info.StandardErrorEncoding = [Text.Encoding]::UTF8
    $info.EnvironmentVariables['LOCALAPPDATA'] = $localRoot
    return [Diagnostics.Process]::Start($info)
}

function Check-Records($step, $count) {
    $files = @(Get-ChildItem -LiteralPath $recordDir -Force)
    $run.checks += [ordered]@{ step = $step; records = $files.Count }
    Check ($files.Count -eq $count) "Unexpected record count at $step"
    if ($count -eq 1) {
        $f = $files[0]
        Check ($f.Extension -eq '.json' -and !$f.PSIsContainer -and
            !($f.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'Unexpected recovery file'
        $entry = Get-Content -LiteralPath $f.FullName -Encoding UTF8 -Raw | ConvertFrom-Json
        Check ($entry.pid -eq $PID -and $entry.hwnd -eq $hwnd.ToInt64()) 'Not our recovery record'
    }
}

function Recover($count) {
    Check-Records "before-recover-$count" $count
    $process = Start-Isolated $companion '--recover'
    try {
        $out = $process.StandardOutput.ReadToEndAsync()
        $err = $process.StandardError.ReadToEndAsync()
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while (!$process.HasExited -and $clock.ElapsedMilliseconds -lt 8000) { [PreviewPattern]::Pump(20) }
        Check ($process.HasExited -and $out.Wait(2000) -and $err.Wait(2000)) 'Recovery timed out'
        $run.checks += [ordered]@{ step = 'recover'; exit = $process.ExitCode; stdout = $out.Result.Trim(); stderr = $err.Result }
        Check ($process.ExitCode -eq 0 -and $out.Result.Trim() -match "(?<!\d)$count$") 'Wrong recovery count'
        [void](Observe "restored-$count" $false)
    } finally {
        if (!$process.HasExited) { $process.Kill(); [void]$process.WaitForExit(2000) }
        $process.Dispose()
    }
}

function Test-Parking($case) {
    $run = [ordered]@{ case = $case; checks = @() }
    $report.runs += $run
    $child = $guard = $stderr = $watch = $null
    $source = [PreviewPattern+InputSource]::new($true)
    try {
        $source.Text = [PreviewPattern+ParkDesktop]::AppId
        $source.Location = [Drawing.Point]::new(($work.Left+32),($work.Bottom-$source.Height-16))
        $desktop.Bounds = $source.Bounds
        $desktop.Show()
        $source.Show()
        [PreviewPattern]::Pump(300)
        $original = $source.Bounds
        $hwnd = $source.Handle
        $before = Observe 'before' $false
        if ($FixtureOnly) { return }
        $offset = $source.ClientOffset()
        $options = "preview --hwnd $($hwnd.ToInt64()) --json --park --input" +
            " --view $(16+$offset.X),$(28+$offset.Y),288,288 --view $(352+$offset.X),$(52+$offset.Y),240,240"
        if ($Renderer -eq 'hwnd') { $options += ' --renderer hwnd' }
        $run.options = $options
        $localRoot = (New-Item -ItemType Directory -Path (Join-Path $folder "$case-$([guid]::NewGuid())")).FullName
        $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
        $recordDir = Join-Path $localRoot "GhostWindow\parking-v1\$session"
        $child = Start-Isolated $Exe $options
        $run.pid = $child.Id
        $guard = [PreviewPattern]::WatchChild($child,45000)
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $last = Exercise-Views
        Check-Records 'parked-record' 1
        $filter = "ParentProcessId=$($child.Id) AND Name='ghost-watchdog.exe'"
        $rows = @(Get-CimInstance Win32_Process -Filter $filter -Property ProcessId,ExecutablePath)
        Check ($rows.Count -eq 1 -and $rows[0].ExecutablePath -eq $companion) 'Missing companion watchdog'
        $watch = [Diagnostics.Process]::GetProcessById($rows[0].ProcessId)
        [void]$watch.Handle # Retain a handle to this instance for its exit code.
        $same = Get-CimInstance Win32_Process -Filter "$filter AND ProcessId=$($watch.Id)" -Property ExecutablePath,CommandLine
        Check ($same -and $same.ExecutablePath -eq $companion -and $same.CommandLine -match '\s--watch$') 'Watchdog command'
        Check ($watch.StartTime -ge $child.StartTime -and !$watch.HasExited -and !$child.HasExited) 'Watchdog identity'
        $run.watchdog_pid = $watch.Id
        $timer = [Diagnostics.Stopwatch]::StartNew()
        if ($case -eq 'both') {
            # Keep the fixture's existing ownership token alive until both
            # processes exit. Never acquire the mutex or suspend a process.
            $key = 'Local\GhostWindow.Parking.v1.{0:X}' -f $hwnd.ToInt64()
            $token = [Threading.Mutex]::OpenExisting($key,[Security.AccessControl.MutexRights]::Synchronize)
            try {
                $watch.Kill()
                $child.Kill()
                Check ($watch.WaitForExit(3000) -and $child.WaitForExit(3000)) 'Dual termination timed out'
            } finally { $token.Dispose() }
        } elseif ($case -eq 'watchdog') {
            $watch.Kill()
            [void](Observe 'parent-rescue' $false)
            Check-Records 'parent-rescue-record' 0
            Check (!$child.HasExited) 'Parent exited before last view closed'
            [PreviewPattern]::ClosePreview($child,$last)
        } elseif ($case -eq 'kill') { $child.Kill() }
        else { [PreviewPattern]::ClosePreview($child,$last) }
        while (!$child.HasExited -and $timer.ElapsedMilliseconds -lt 8000) { [PreviewPattern]::Pump(20) }
        Check $child.HasExited 'Preview did not exit'
        $run.exit_ms = $timer.ElapsedMilliseconds
        $run.exit_code = $child.ExitCode
        if ($case -eq 'both') {
            [void](Observe 'orphaned' $true)
            Recover 1
            Recover 0
        } else { [void](Observe 'restored' $false) }
        $run.restore_observed_ms = $timer.ElapsedMilliseconds
        while (!$watch.HasExited -and $timer.ElapsedMilliseconds -lt 12000) { [PreviewPattern]::Pump(20) }
        Check $watch.HasExited 'Watchdog did not exit'
        $run.watchdog_exit = $watch.ExitCode
        Check-Records 'after-exit' 0
        if ($Recovery) {
            Check ($watch.ExitCode -ne 0 -and $child.ExitCode -ne 0) 'Expected abnormal recovery path'
            if ($case -eq 'watchdog') {
                Check ($child.ExitCode -eq 1 -and $stderr.Wait(2000)) 'Expected watchdog error'
                $failure = $stderr.Result | ConvertFrom-Json
                Check ($failure.error -eq 'restore_failed' -and $failure.detail.operation -eq 'parking.watchdog') 'Missing watchdog disconnect'
            }
            return
        }
        Check ($watch.ExitCode -eq 0) 'Watchdog recovery failed'
        if ($case -eq 'kill') {
            Check ($child.ExitCode -ne 0) 'Expected abnormal exit'
            return
        }
        Check ($child.ExitCode -eq 0 -and $stdout.Wait(2000)) 'Expected clean exit and JSON'
        $r = $stdout.Result | ConvertFrom-Json
        $run.result = $r
        $expected = if ($Renderer -eq 'auto') { 'dcomp' } else { 'hwnd' }
        Check ($r.renderer_requested -eq $Renderer -and $r.renderer -eq $expected -and $null -eq $r.renderer_fallback) 'Renderer mismatch'
        Check ($r.reason -eq 'closed' -and $r.source_hwnd -eq $hwnd.ToInt64() -and $r.capture_sessions -eq 1 -and $r.views.Count -eq 2) 'Session mismatch'
        $p = $r.parking
        Check ($p.requested -and $p.applied -and $p.outcome -eq 'restored' -and $p.watchdog_pid -eq $watch.Id -and
            $p.presented_before_park -gt 0 -and $r.presented_frames -gt $p.presented_before_park) 'Parking report mismatch'
        foreach ($i in 0,1) {
            $v = $r.views[$i]
            Check ($v.preview_hwnd -eq $run.handles[$i] -and $v.reason -eq 'closed' -and $v.input_enabled -and $v.presented_frames -gt 1) "View $i mismatch"
        }
    } finally {
        try {
            if ($guard) { $guard.Dispose() }
            if ($child) {
                if (!$child.HasExited) { $child.Kill(); [void]$child.WaitForExit(2000) }
                if ($stderr -and $stderr.Wait(2000)) { $run.stderr = $stderr.Result }
                $child.Dispose()
            }
            if ($watch) {
                $wait = [Diagnostics.Stopwatch]::StartNew()
                while (!$watch.HasExited -and $wait.ElapsedMilliseconds -lt 8000) { [PreviewPattern]::Pump(20) }
                $watch.Dispose()
            }
        } finally {
            $source.Dispose()
            $desktop.Hide()
        }
    }
}

function Check-Removed {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do { [PreviewPattern]::Pump(150) } while ($desktop.Button() -and $timer.ElapsedMilliseconds -lt 5000)
    Check (!$desktop.Button()) 'Fixture button still exists'
}

if (!$FixtureOnly) {
    $folder = New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\park-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
}
$report = [ordered]@{ passed = $false; renderer = $Renderer; runs = @(); app_id = [PreviewPattern+ParkDesktop]::AppId }
$desktop = $null
$context = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    Check ($context -ne [IntPtr]::Zero) 'Per-monitor DPI v2 unavailable'
    if (!$FixtureOnly) {
        $binary = Get-Item -LiteralPath $Exe
        $Exe = $binary.FullName
        $companion = Join-Path $binary.DirectoryName 'ghost-watchdog.exe'
        $report.binary = @{ bytes = $binary.Length; modified_utc = $binary.LastWriteTimeUtc.ToString('o') }
    }
    [PreviewPattern+ParkDesktop]::Initialize()
    $desktop = [PreviewPattern+ParkDesktop]::new()
    $work = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $slots = @(0,1 | ForEach-Object { [Drawing.Rectangle]::new(($work.X+16+480*$_), ($work.Y+12), 432,432) })
    Check (!$desktop.Button()) 'AppID collision'
    if ($FixtureOnly) { Test-Parking 'calibration' }
    elseif ($Recovery) { Test-Parking 'watchdog'; Check-Removed; Test-Parking 'both' }
    else { Test-Parking 'close'; Check-Removed; Test-Parking 'kill' }
    Check-Removed
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    $report.location = $_.ScriptStackTrace
    throw
} finally {
    if ($desktop) { $desktop.Dispose() }
    [void][PreviewPattern]::SetThreadDpiAwarenessContext($context)
    if ($FixtureOnly) { $report | ConvertTo-Json -Depth 10 }
    else {
        $path = Join-Path $folder 'report.json'
        $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
        Write-Host $path
    }
}
