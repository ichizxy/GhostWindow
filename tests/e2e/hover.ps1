# Explicit desktop test, Windows PowerShell 5.1 -STA. Moves the real cursor.
param(
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ghost.exe",
    [ValidateSet('auto', 'hwnd')][string]$Renderer = 'auto'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$fixtures = "$PSScriptRoot\..\fixtures"
Add-Type -Path "$fixtures\PreviewPattern.cs","$fixtures\HoverDesktop.cs" -ReferencedAssemblies System.Windows.Forms,System.Drawing

function Check($ok, $message) {
    if (!$ok) { throw $message }
}

function Move-To($index) {
    $target = $slots[$index]
    # Enter near the lower right to keep cursor overlays away from the pixel probes.
    $pt = [Drawing.Point]::new(($target.X + 311), ($target.Y + 161))
    $desktop.PointAt($pt, $child, $windows[$index], $target)
}

function Expect-Views([int[]]$visible, $label = '') {
    for ($i = 0; $i -lt $windows.Count; ++$i) {
        $png = if ($label) { Join-Path $folder "$prefix-$label-$i.png" } else { '' }
        $desktop.Expect($child, $windows[$i], $slots[$i], $source, ($i -in $visible), $png)
    }
    if ($label) { $run.checks += $label }
}

function Measure-Load([switch]$Motion) {
    $desktop.Pause(250)
    $child.Refresh()
    $start = $child.TotalProcessorTime
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $updates = 0
    if ($Motion) {
        while ($timer.ElapsedMilliseconds -lt 3000) {
            $source.MoveMarker()
            ++$updates
            $desktop.Pause(15)
        }
    } else { $desktop.Pause(2000) }
    $child.Refresh()
    $cpu = ($child.TotalProcessorTime - $start).TotalMilliseconds
    return @{
        duration_ms = $timer.ElapsedMilliseconds
        cpu_ms = $cpu
        cpu_percent_one_core = [Math]::Round(100 * $cpu / $timer.ElapsedMilliseconds, 2)
        source_updates = $updates
    }
}

function Test-Hover($count, $prefix = "$count") {
    $hiddenOnly = $prefix -in 'startup', 'hidden'
    $source = [PreviewPattern]::new()
    $child = $guard = $null
    $options = "--mode ghost" + (" --view full" * $count)
    if ($Renderer -eq 'hwnd') { $options += ' --renderer hwnd' }
    $run = [ordered]@{ options = $options; scenario = $prefix; checks = @() }
    $report.runs += $run
    try {
        $source.TopMost = $true
        $source.Show()
        $desktop.Pause(250)
        $bounds = $source.Bounds
        $sourceId = $source.Handle.ToInt64()
        $info = [Diagnostics.ProcessStartInfo]::new($Exe, "preview --hwnd $sourceId --json $options")
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $info.RedirectStandardError = $true
        $child = [Diagnostics.Process]::Start($info)
        $run.pid = $child.Id
        $guard = [PreviewPattern]::WatchChild($child, 60000)
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $windows = $desktop.Find($child, $count)
        $slots = $layout.Clone()
        $desktop.Pause(600)
        $desktop.WaitHidden($child, $windows)
        for ($i = 0; $i -lt $count; ++$i) {
            $desktop.Pause(0)
            [PreviewPattern]::MovePreview($child, $windows[$i], $slots[$i])
        }
        Expect-Views @() 'initial'

        if ($prefix -eq 'startup') {
            # Match the settling interval before the hidden animation starts.
            $desktop.Pause(250)
        } elseif ($hiddenOnly) {
            $run.hidden_dynamic = Measure-Load -Motion
            Expect-Views @() 'after-motion'
        } else {
            $a = $windows[0]
            Move-To 0
            Expect-Views @(0) 'enter'
            if ($count -eq 3) {
                Move-To 1
                Expect-Views @(1) 'cross'
                Move-To 2
                Expect-Views @(2)
                [PreviewPattern]::Key($child, $windows[2], 'G')
                Move-To 0
                $source.Advance()
                Expect-Views @(0,2) 'mixed'
                [PreviewPattern]::Key($child, $windows[2], 'G')
                Expect-Views @(0)
            }

            # Leave the physical cursor outside while the targeted draft is live.
            [PreviewPattern]::Key($child, $a, 'C')
            [PreviewPattern]::Drag($child, $a, 24, 20, 292, 160)
            $desktop.PointAt($park)
            $desktop.Pause(400)
            Check ([PreviewPattern]::Editing($child, $a)) 'Lost crop draft'
            Expect-Views @(0) 'locked'
            [PreviewPattern]::Key($child, $a, 'Escape')
            Expect-Views @()

            Move-To 0
            Expect-Views @(0)
            $slots[0] = $relocated
            [PreviewPattern]::MovePreview($child, $a, $relocated)
            # Pointer still in the old rectangle; the moved view must hide.
            Expect-Views @() 'moved'
            $run.hidden_static = Measure-Load
            Expect-Views @()

            $run.reentry_ms = @()
            foreach ($sample in 1..20) {
                $source.Advance()
                $desktop.Pause(120)
                $timer = [Diagnostics.Stopwatch]::StartNew()
                Move-To 0
                $desktop.Expect($child, $a, $relocated, $source, $true, '')
                $run.reentry_ms += $timer.ElapsedMilliseconds
                if ($sample -eq 1) { Expect-Views @(0) 'fresh' }
                $desktop.PointAt($park)
                $desktop.Expect($child, $a, $relocated, $source, $false, '')
            }
            $run.reentry_p95_ms = ($run.reentry_ms | Sort-Object)[18]

            # Toggle each while visible. Leave every window in Ghost before close.
            for ($i = 0; $i -lt $count; ++$i) {
                Move-To $i
                Expect-Views (0..$i)
                [PreviewPattern]::Key($child, $windows[$i], 'G')
            }
            $desktop.PointAt($park)
            Expect-Views (0..($count - 1)) 'always'
            $run.visible_static = Measure-Load
            Expect-Views (0..($count - 1))
            foreach ($h in $windows) {
                $desktop.Pause(0)
                [PreviewPattern]::Key($child, $h, 'G')
            }
            Expect-Views @()

            if ($count -eq 1) {
                Move-To 0
                Expect-Views @(0)
                [PreviewPattern]::Duplicate($child, $a)
                $copy = $desktop.Find($child, 2) | Where-Object { $_ -ne $a }
                [PreviewPattern]::MovePreview($child, $copy, $slots[1])
                $windows += $copy
                Expect-Views @(0) 'inherited'
                Move-To 1
                Expect-Views @(1) 'copy'
                $desktop.PointAt($park)
            }
            Expect-Views @() 'outside'
        }

        Check ($source.Bounds -eq $bounds) 'Source bounds changed'
        $run.handles = @($windows | ForEach-Object { $_.ToInt64() })
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $source.Close()
        while (!$child.HasExited -and $timer.ElapsedMilliseconds -lt 3000) { $desktop.Pause(10) }
        $run.exit_ms = $timer.ElapsedMilliseconds
        Check $child.HasExited 'Hidden preview did not exit after source closed'
        Check ($child.ExitCode -eq 0) "Preview failed: $($stderr.Result)"
        $r = $stdout.Result | ConvertFrom-Json
        $run.result = $r
        Check ($r.reason -eq 'source_closed' -and $r.source_hwnd -eq $sourceId -and
            $r.capture_sessions -eq 1 -and $r.views.Count -eq $windows.Count) 'Wrong session'
        $expected = if ($Renderer -eq 'auto') { 'dcomp' } else { 'hwnd' }
        Check ($r.renderer_requested -eq $Renderer -and $r.renderer -eq $expected -and
            $null -eq $r.renderer_fallback) 'Unexpected renderer/fallback'
        foreach ($h in $run.handles) {
            $view = @($r.views | Where-Object { $_.preview_hwnd -eq $h })
            Check ($view.Count -eq 1 -and $view[0].mode -eq 'ghost' -and
                $view[0].reason -eq 'source_closed' -and $view[0].show_count -eq $view[0].hide_count -and
                ($hiddenOnly -or $view[0].show_count -gt 0)) "Unexpected final state: $h"
        }
        if (!$hiddenOnly) {
            $primary = $r.views | Where-Object { $_.preview_hwnd -eq $a.ToInt64() }
            Check ($primary.show_count -ge $run.reentry_ms.Count) 'Missing reentry counts'
        }
    } finally {
        if ($guard) { $guard.Dispose() }
        if ($child) {
            if (!$child.HasExited) { $child.Kill(); $child.WaitForExit() }
            if ($guard) { $run.stderr = $stderr.Result }
            $child.Dispose()
        }
        $source.Dispose()
    }
}

$binary = Get-Item -LiteralPath $Exe
$Exe = $binary.FullName
$folder = New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\hover-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$report = [ordered]@{
    passed = $false; renderer = $Renderer; runs = @()
    binary = @{ bytes = $binary.Length; modified_utc = $binary.LastWriteTimeUtc.ToString('o') }
}
$desktop = $null
$context = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    Check ($context -ne [IntPtr]::Zero) 'Per-monitor DPI v2 unavailable'
    $desktop = [PreviewPattern+HoverDesktop]::new()
    $desktop.Show()
    $desktop.Pause(200)
    $x, $y = $desktop.Left, $desktop.Top
    $park = [Drawing.Point]::new(($x + 688), ($y + 400))
    $layout = @(0..2 | ForEach-Object { [Drawing.Rectangle]::new(($x + 24 + 344 * $_), ($y + 430), 320, 180) })
    $relocated = [Drawing.Rectangle]::new(($x + 712), ($y + 108), 320, 180)
    $report.primary_hz = [PreviewPattern]::RefreshHz()
    $report.desktop = $desktop.Bounds.ToString()
    $desktop.PointAt($park)
    Test-Hover 1
    Test-Hover 3
    Test-Hover 3 startup
    Test-Hover 3 hidden
    $baseline = $report.runs[-2].result
    $hidden = $report.runs[-1]
    $hidden.extra_cache_updates = $hidden.result.gpu_cache_updates - $baseline.gpu_cache_updates
    $hidden.extra_presented_frames = $hidden.result.presented_frames - $baseline.presented_frames
    $limit = $hidden.hidden_dynamic.source_updates / 4
    Check ($limit -ge 5 -and $hidden.extra_cache_updates -lt $limit -and
        $hidden.extra_presented_frames -lt $limit) 'Too many copies/presents during hidden animation'
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    $report.location = $_.ScriptStackTrace
    throw
} finally {
    if ($desktop) {
        $desktop.Dispose()
        $report.pointer_restored = $desktop.RestorePointer()
    }
    [void][PreviewPattern]::SetThreadDpiAwarenessContext($context)
    $path = Join-Path $folder 'report.json'
    $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
    Write-Host $path
}
