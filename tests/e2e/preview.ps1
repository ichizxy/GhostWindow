# Explicit Windows desktop test. Launch in a fresh powershell.exe -NoProfile -STA.
param(
    [switch]$FixtureOnly,
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ghost.exe",
    [switch]$Crop,
    [switch]$Baseline,
    [switch]$Shared,
    [ValidateSet('hwnd', 'auto', 'dcomp')][string]$Renderer
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# -Exe and -Baseline may point at releases predating --renderer.
if (!$Renderer -and !$PSBoundParameters.ContainsKey('Exe') -and !$Baseline -and !$FixtureOnly) {
    $Renderer = 'hwnd'
}
$visible = $Renderer -in 'auto', 'dcomp'
if ($Renderer) { $Renderer = $Renderer.ToLowerInvariant() }
Add-Type -Path "$PSScriptRoot\..\fixtures\PreviewPattern.cs" -ReferencedAssemblies System.Windows.Forms,System.Drawing

function Check($ok, $message) {
    if (!$ok) { throw $message }
}

function Verify-Image($child, $handle, $name, $motion = $false, $region = $null, $outline = $null) {
    $file = Join-Path $folder "$name.png"
    if ($region -is [Drawing.Rectangle]) {
        $source.VerifyCrop($child, $handle, $file, $region)
    } elseif ($null -ne $outline) {
        $source.VerifyMask($child, $handle, $file, $outline)
    } else {
        $source.Verify($child, $handle, $file, $motion)
    }
    $images[$name] = [ordered]@{
        hwnd = $handle.ToInt64()
        bounds = [PreviewPattern]::Area($handle).ToString()
        dpi = [PreviewPattern]::GetDpiForWindow($handle)
        source = $source.Bounds.ToString()
    }
    if ($motion) { $images[$name].marker_slot = $source.MarkerSlot }
    if ($null -ne $region) { $images[$name].expected = $region.ToString() }
    if ($null -ne $outline) { $images[$name].expected_outline = $outline.ToString() }
}

function Verify-Motion($child, $handle) {
    foreach ($frame in 1..6) {
        $source.MoveMarker()
        Verify-Image $child $handle "motion-$frame" $true
    }
}

function Measure-Load($child, $dynamic) {
    $child.Refresh()
    $start = $child.TotalProcessorTime
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $updates = 0
    if ($dynamic) { $updates = $source.Animate(5000) } else { [PreviewPattern]::Pump(3000) }
    $child.Refresh()
    $cpu = ($child.TotalProcessorTime - $start).TotalMilliseconds
    return [ordered]@{
        duration_ms = $clock.ElapsedMilliseconds
        source_updates = $updates
        cpu_ms = $cpu
        cpu_percent_one_core = [Math]::Round(100 * $cpu / $clock.ElapsedMilliseconds, 2)
        working_set_bytes = $child.WorkingSet64
    }
}

function Measure-Gpu($child) {
    # Raw gauges (bytes) summed across this process's adapter instances.
    try {
        $rows = @(Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory `
            -Filter "Name LIKE 'pid_$($child.Id)_%'" -OperationTimeoutSec 5 |
            Where-Object { $_.Name.StartsWith("pid_$($child.Id)_") })
        if (!$rows.Count -or $child.HasExited) { throw 'No live GPU Process Memory instance' }
        return [ordered]@{
            instances = $rows.Count
            dedicated_bytes = ($rows | Measure-Object DedicatedUsage -Sum).Sum
            shared_bytes = ($rows | Measure-Object SharedUsage -Sum).Sum
        }
    } catch {
        return @{ unavailable = $_.Exception.Message }
    }
}

function Run-Preview($ownerHwnd, $reason, [scriptblock]$test, $options = '', [switch]$escape, $count = 1) {
    # Exercise the actual default by omitting the flag for auto.
    if ($Renderer -and $Renderer -ne 'auto') { $options = "--renderer $Renderer $options".TrimEnd() }
    $info = New-Object Diagnostics.ProcessStartInfo $Exe, "preview --hwnd $ownerHwnd --json $options"
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $guard = $null
    $child = [Diagnostics.Process]::Start($info)
    $run = [ordered]@{ reason_expected = $reason; pid = $child.Id; options = $options }
    $report.runs += $run
    try {
        $guard = [PreviewPattern]::WatchChild($child, 45000)
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if ($test) {
            $windows = [PreviewPattern]::FindPreviews($child, $count)
            $handle = $windows[0]
            $run.handles = @($windows | ForEach-Object { $_.ToInt64() })
            & $test $child $handle $windows
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        if ($escape) { [PreviewPattern]::Key($child, $handle, 'Escape') }
        elseif ($run.Contains('last_hwnd')) { [PreviewPattern]::ClosePreview($child, [IntPtr]$run.last_hwnd) }
        elseif ($reason -eq 'closed') {
            foreach ($window in $windows) { [PreviewPattern]::ClosePreview($child, $window) }
        }
        if ($reason -eq 'source_closed') { $source.Close() }
        while (!$child.HasExited -and $timer.ElapsedMilliseconds -lt 3000) {
            [PreviewPattern]::Pump(10)
        }
        $run.exit_ms = $timer.ElapsedMilliseconds
        Check $child.HasExited "Timeout waiting for $reason"
        $run.exit_code = $child.ExitCode
        if ($test) {
            Check ($child.ExitCode -eq 0) "Preview failed: $($stderr.Result)"
            $result = $stdout.Result.Trim() | ConvertFrom-Json
            $run.result = $result
            Check ($result.reason -eq $reason) "Wrong reason: $($result.reason)"
            Check ($result.source_hwnd -eq $sourceId -and $result.preview_hwnd -in $run.handles) 'HWND mismatch'
            Check ($result.presented_frames -gt 0) 'No frames reported'
            if ($Renderer) {
                $expected = if ($visible) { 'dcomp' } else { 'hwnd' }
                Check ($result.renderer_requested -ceq $Renderer -and $result.renderer -ceq $expected -and
                    $null -eq $result.renderer_fallback) "Expected $Renderer -> $expected without fallback"
            }
            if ($Shared -or $visible) {
                Check ($result.capture_sessions -eq 1) 'Expected one capture session'
                Check ($result.captured_frames -eq $result.gpu_cache_updates -and
                    $result.captured_frames -ge $result.presented_frames) 'Wrong GPU cache update count'
                Check ($result.views.Count -eq $run.handles.Count -and
                    $result.views[0].preview_hwnd -eq $result.preview_hwnd) 'Wrong view count or primary HWND'
                $seen = @()
                foreach ($view in $result.views) {
                    Check ($view.view_id -eq (1 + $seen.Count) -and $view.preview_hwnd -in $run.handles -and
                        $view.preview_hwnd -notin $seen) 'View ID / HWND mismatch'
                    $viewReason = if ($visible -and $view.view_id -eq 1) { 'closed' } else { $reason }
                    Check ($view.presented_frames -gt 0 -and $view.reason -eq $viewReason) 'View exit mismatch'
                    $seen += $view.preview_hwnd
                }
            }
        } else {
            $code = if ($reason -eq 'invalid_arguments') { 2 } else { 1 }
            Check ($child.ExitCode -eq $code -and !$stdout.Result.Trim()) "Expected $reason on stderr and exit $code"
            $result = $stderr.Result.Trim() | ConvertFrom-Json
            $run.result = $result
            Check ($result.error -eq $reason) "Wrong error: $($result.error)"
        }
    } finally {
        if ($guard) { $guard.Dispose() }
        if (!$child.HasExited) {
            $child.Kill()
            $child.WaitForExit()
        } elseif ($child.ExitCode -ne 0 -and $test) {
            Write-Warning $stderr.Result
        }
        $child.Dispose()
    }
}

function Measure-Views($count) {
    $options = if ($count -eq 1) { '' } else { '--view full --view full --view full' }
    Run-Preview $sourceId closed {
        param($child, $handle, $windows)
        $i = 0
        foreach ($window in $windows) {
            $x = $main.WorkingArea.Right - 530 - 500 * $i
            $target = [Drawing.Rectangle]::new($x, ($main.WorkingArea.Top + 50), 480, 420)
            [PreviewPattern]::MovePreview($child, $window, $target)
            Check ([PreviewPattern]::Area($window) -eq $target -and
                [Windows.Forms.Screen]::FromHandle($window).Primary) 'Benchmark requires all views on primary'
            Verify-Image $child $window "bench-$count-before-$i"
            $i++
        }
        $run.dynamic = Measure-Load $child $true
        $run.gpu = Measure-Gpu $child
        $source.Advance()
        $i = 0
        foreach ($window in $windows) {
            Verify-Image $child $window "bench-$count-after-$i" $true
            $i++
        }
        [PreviewPattern]::Pump(300)
        $run.static = Measure-Load $child $false
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Benchmark changed source layout'
    } $options -count $count
    if ($Shared) {
        $r = $report.runs[-1].result
        Check ($r.dispatch_samples -gt 0 -and $null -ne $r.dispatch_p95_ms) 'Missing dispatch timings'
        Check ($r.frame_age_samples -le $r.presented_frames -and
            ($r.frame_age_samples -eq 0) -eq ($null -eq $r.frame_age_p95_ms)) 'Invalid frame-age statistics'
    }
}

function As-Region($value) {
    if ($null -ne $value) { return [Drawing.Rectangle]::new($value.x, $value.y, $value.width, $value.height) }
}

function Check-Reported($requested, $effective) {
    $result = $report.runs[-1].result
    Check ((As-Region $result.crop) -eq $requested) "Wrong requested area; expected $requested"
    Check ((As-Region $result.effective_crop) -eq $effective) "Wrong displayed area; expected $effective"
}

function Check-Visible {
    $area = $main.WorkingArea
    $screen = if ($other) { $other } else { $main }
    $first = [Drawing.Rectangle]::new(($area.Right - 540), ($area.Top + 60), 480, 420)
    $copy = [Drawing.Rectangle]::new(($screen.WorkingArea.Left + 60), ($screen.WorkingArea.Top + 60), 320, 480)
    Check ($area.Contains($first) -and $screen.WorkingArea.Contains($copy) -and
        !$first.IntersectsWith($copy)) 'Need room for two unobstructed previews'
    $full = $source.ClientRectangle
    $region = [Drawing.Rectangle]::new(80, 20, 480, 320)
    $source.PixelTargets = $true
    $source.Refresh()
    $report.checks = @()
    Run-Preview $sourceId source_closed {
        param($child, $a)
        function Probe($name, $window, $bounds, $x, $y, $color) {
            [PreviewPattern]::VerifyPoint($child, $window, $bounds, $x, $y, $color)
            $report.checks += $name
        }
        $black = [Drawing.Color]::Black
        $lime = [Drawing.Color]::Lime
        $red = [Drawing.Color]::FromArgb(223, 57, 94)
        [PreviewPattern]::MovePreview($child, $a, $first)
        Probe corner $a $first 240 210 $lime
        Probe pillarbox $a $first 20 210 $black

        [PreviewPattern]::Duplicate($child, $a)
        $b = [PreviewPattern]::FindPreviews($child, 2) | Where-Object { $_ -ne $a }
        $run.handles += $b.ToInt64()
        [PreviewPattern]::MovePreview($child, $b, $copy)
        Check ([Windows.Forms.Screen]::FromHandle($b).DeviceName -eq $screen.DeviceName) 'Copy on wrong monitor'
        $run.cross_monitor = !$screen.Primary
        Probe duplicate $b $copy 160 240 $lime
        Probe letterbox $b $copy 160 50 $black

        [PreviewPattern]::Key($child, $a, 'R')
        Probe reset $a $first 60 100 $red
        [PreviewPattern]::Key($child, $a, 'C')
        [PreviewPattern]::Drag($child, $a, 60, 90, 420, 330)
        Probe outline $a $first 60 210 ([Drawing.Color]::FromArgb(61, 232, 255))
        [PreviewPattern]::Release($child, $a, 420, 330)
        Probe selected $a $first 60 60 $red
        Probe unchanged $b $copy 160 240 $lime
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Unexpected source layout'
        $source.Size = [Drawing.Size]::new(360, 480)
        Probe empty $b $copy 160 240 $black
        $source.Size = $initial.Size
        Probe recovered $b $copy 160 240 $lime

        [PreviewPattern]::ClosePreview($child, $a)
        Check ([PreviewPattern]::FindPreviews($child, 1)[0] -eq $b) 'Copy lost'
        [PreviewPattern]::Key($child, $b, 'R')
        Probe surviving $b $copy 160 240 $black
        $source.Advance()
        Probe updated $b $copy 160 240 ([Drawing.Color]::White)
    } '--crop 639,359,1,1'
    Check-Reported $region $region
    $run = $report.runs[-1]
    $a, $b = $run.result.views
    Check ($run.result.duplicate_errors.Count -eq 0 -and $a.preview_hwnd -eq $run.handles[0] -and
        (As-Region $a.crop) -eq $region -and (As-Region $a.effective_crop) -eq $region -and
        $null -eq $b.crop -and (As-Region $b.effective_crop) -eq $full) 'Unexpected final view state'
}

function Check-Shared {
    foreach ($bad in 'unknown', '0,0,1', '0,0,0,1', 'full --crop 0,0,1,1', 'select --select') {
        Run-Preview $sourceId invalid_arguments $null "--view full --view $bad"
    }
    foreach ($bad in '-1,0,1,1', '639,359,2,1') {
        Run-Preview $sourceId invalid_region $null "--view full --view $bad"
    }

    $narrow = [Drawing.Rectangle]::new(240, 20, 160, 320)
    $wide = [Drawing.Rectangle]::new(80, 20, 480, 320)
    $left = [Drawing.Rectangle]::new(($main.WorkingArea.Right - 1030), ($main.WorkingArea.Top + 50), 480, 420)
    $right = [Drawing.Rectangle]::new(($left.X + 500), $left.Y, 480, 420)
    $screen = if ($other) { $other } else { $main }
    $across = [Drawing.Rectangle]::new(($screen.WorkingArea.Left + 70), ($screen.WorkingArea.Top + 70), 320, 480)
    $layouts = $source.Layouts
    Run-Preview $sourceId closed {
        param($child, $handle, $windows)
        $first, $middle = $windows
        if ([PreviewPattern]::Editing($child, $first)) { $first, $middle = $middle, $first }
        [PreviewPattern]::MovePreview($child, $first, $left)
        [PreviewPattern]::MovePreview($child, $middle, $right)
        [PreviewPattern]::CheckHandles($child, $middle, $true)
        Verify-Image $child $first shared-first -region $narrow
        [PreviewPattern]::Drag($child, $middle, 60, 90, 420, 330)
        Verify-Image $child $middle shared-select -outline ([Drawing.Rectangle]::new(60, 90, 360, 240))
        [PreviewPattern]::Release($child, $middle, 420, 330)
        Verify-Image $child $middle shared-selected -region $wide

        [PreviewPattern]::Duplicate($child, $first)
        $last = [PreviewPattern]::FindPreviews($child, 3) | Where-Object { $_ -notin $windows }
        $run.last_hwnd = $last.ToInt64()
        $run.handles = @($first.ToInt64(), $middle.ToInt64(), $run.last_hwnd)
        Verify-Image $child $last shared-copy -region $narrow
        [PreviewPattern]::Key($child, $first, 'R')
        [PreviewPattern]::Key($child, $middle, 'C')
        [PreviewPattern]::Drag($child, $middle, 120, 120, 360, 300)
        [PreviewPattern]::MovePreview($child, $last, $across)
        Check ([PreviewPattern]::Area($last) -eq $across -and
            [Windows.Forms.Screen]::FromHandle($last).DeviceName -eq $screen.DeviceName) 'Copy move failed'
        $source.Advance()
        Verify-Image $child $first shared-reset $true
        Verify-Image $child $last shared-moved -region $narrow
        Verify-Image $child $middle shared-draft -outline ([Drawing.Rectangle]::new(120, 120, 240, 180))
        [PreviewPattern]::Key($child, $middle, 'Escape')
        [PreviewPattern]::Release($child, $middle, 360, 300)
        Verify-Image $child $middle shared-cancelled -region $wide
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Shared views changed source layout'

        $source.Size = [Drawing.Size]::new(200, 300)
        Verify-Image $child $first shared-small
        Verify-Image $child $middle shared-partial -region ([Drawing.Rectangle]::new(80, 20, 120, 280))
        Verify-Image $child $last shared-empty -region ([Drawing.Rectangle]::Empty)
        $source.Size = $initial.Size
        $source.Advance()
        Verify-Image $child $first shared-full $true
        Verify-Image $child $middle shared-wide -region $wide
        Verify-Image $child $last shared-narrow -region $narrow

        [PreviewPattern]::ClosePreview($child, $first)
        $null = [PreviewPattern]::FindPreviews($child, 2)
        $source.Advance()
        Verify-Image $child $middle shared-after-first -region $wide
        Verify-Image $child $last shared-after-first-copy -region $narrow
        [PreviewPattern]::ClosePreview($child, $middle)
        $null = [PreviewPattern]::FindPreviews($child, 1)
        $source.Advance()
        Verify-Image $child $last shared-after-middle -region $narrow
    } '--view 240,20,160,320 --view select' -count 2
    $run = $report.runs[-1]
    $requested = @($null, $wide, $narrow)
    $effective = @($source.ClientRectangle, $wide, $narrow)
    foreach ($i in 0..2) {
        $view = $run.result.views[$i]
        Check ($view.preview_hwnd -eq $run.handles[$i] -and
            (As-Region $view.crop) -eq $requested[$i] -and
            (As-Region $view.effective_crop) -eq $effective[$i]) "Wrong view state: $i"
    }
    Check (!$source.IsDisposed -and $source.Visible -and $source.Handle.ToInt64() -eq $sourceId) 'Source lost'
    $source.Advance()
    Verify-Image $self $source.Handle shared-retained
    Run-Preview $sourceId source_closed {
        param($child, $handle, $windows)
        $i = 0
        foreach ($window in $windows) {
            if ([PreviewPattern]::Editing($child, $window)) { [PreviewPattern]::Key($child, $window, 'Escape') }
            Verify-Image $child $window "shared-reopened-$i"
            $i++
        }
        $source.Advance()
        $i = 0
        foreach ($window in $windows) {
            Verify-Image $child $window "shared-updated-$i" $true
            $i++
        }
    } '--view full --view select --view 0,0,640,360' -count 3
}

function Check-Crop {
    $source.Size = $initial.Size
    $source.PixelTargets = $true
    $source.Advance()
    Verify-Image $self $source.Handle targets -region $source.ClientRectangle
    $target = [Drawing.Rectangle]::new(($main.WorkingArea.Right - 530), ($main.WorkingArea.Top + 50), 480, 420)
    $region = [Drawing.Rectangle]::new(80, 20, 480, 320)
    $partial = [Drawing.Rectangle]::new(80, 20, 280, 320)
    foreach ($bad in '0,0,0,1', '1,2,3', 'a,0,1,1', '0,0,1,1 --select') {
        Run-Preview $sourceId invalid_arguments $null "--crop $bad"
    }
    foreach ($bad in '-1,0,1,1', '639,359,2,1', '0,360,1,1') {
        Run-Preview $sourceId invalid_region $null "--crop $bad"
    }

    $layouts = $source.Layouts
    Run-Preview $sourceId closed {
        param($child, $handle)
        Verify-Image $child $handle crop-first -region $region
        $source.Advance()
        Verify-Image $child $handle crop-changed -region $region
        [PreviewPattern]::MovePreview($child, $handle, $target)
        Check ([PreviewPattern]::Area($handle) -eq $target) 'Wrong preview geometry'
        Verify-Image $child $handle crop-resized -region $region
        $report.crop_dynamic = Measure-Load $child $true
        $source.Advance()
        Verify-Image $child $handle crop-animated -region $region
        [PreviewPattern]::Pump(300)
        $report.crop_static = Measure-Load $child $false
        if ($other) {
            $across = [Drawing.Rectangle]::new(($other.WorkingArea.Left + 70), ($other.WorkingArea.Top + 70), 320, 480)
            [PreviewPattern]::MovePreview($child, $handle, $across)
            Check ([Windows.Forms.Screen]::FromHandle($handle).DeviceName -eq $other.DeviceName) 'Monitor unchanged'
            Verify-Image $child $handle crop-crossed -region $region
        }
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Crop affected source layout'
        $source.Size = [Drawing.Size]::new(360, 480)
        Verify-Image $child $handle crop-portrait -region $partial
        $source.Size = [Drawing.Size]::new(64, 120)
        Verify-Image $child $handle crop-empty -region ([Drawing.Rectangle]::Empty)
        $source.Size = $initial.Size
        Verify-Image $child $handle crop-restored -region $region
        $source.Size = [Drawing.Size]::new(360, 480)
        Verify-Image $child $handle crop-partial -region $partial
    } '--crop 80,20,480,320'
    Check-Reported $region $partial
    $source.Size = $initial.Size
    $source.Advance()
    foreach ($point in '0,0', '639,0', '0,359', '510,92', '639,359') {
        $x, $y = $point.Split(',')
        $pixel = [Drawing.Rectangle]::new($x, $y, 1, 1)
        Run-Preview $sourceId closed {
            param($child, $handle)
            [PreviewPattern]::MovePreview($child, $handle, $target)
            Verify-Image $child $handle "pixel-$x-$y" -region $pixel
            if ($point -eq '639,359') {
                $source.Size = [Drawing.Size]::new(639, 360)
                Verify-Image $child $handle pixel-empty -region ([Drawing.Rectangle]::Empty)
            }
        } "--crop $point,1,1"
        if ($point -eq '639,359') { Check-Reported $pixel $null }
        else { Check-Reported $pixel $pixel }
    }

    $source.Size = $initial.Size
    $source.Advance()
    $layouts = $source.Layouts
    $corner = [Drawing.Rectangle]::new(0, 220, 160, 140)
    Run-Preview $sourceId closed {
        param($child, $handle)
        [PreviewPattern]::MovePreview($child, $handle, $target)
        Check ([PreviewPattern]::Area($handle) -eq $target) 'Wrong selection geometry'
        # 640x360 in 480x420: active y is [75,345). Neither a bar nor a click commits.
        [PreviewPattern]::CheckHandles($child, $handle, $true)
        [PreviewPattern]::Drag($child, $handle, 60, 30, 420, 330)
        [PreviewPattern]::Release($child, $handle, 420, 330)
        [PreviewPattern]::Drag($child, $handle, 60, 90, 60, 90)
        [PreviewPattern]::Release($child, $handle, 60, 90)
        [PreviewPattern]::CheckHandles($child, $handle, $true)
        [PreviewPattern]::Drag($child, $handle, 420, 330, 60, 90)
        Verify-Image $child $handle selecting -outline ([Drawing.Rectangle]::new(60, 90, 360, 240))
        [PreviewPattern]::Release($child, $handle, 60, 90)
        Verify-Image $child $handle selected -region $region
        [PreviewPattern]::CheckHandles($child, $handle)
        [PreviewPattern]::Key($child, $handle, 'C')
        [PreviewPattern]::Drag($child, $handle, 120, 240, -10, 400)
        [PreviewPattern]::Key($child, $handle, 'Escape')
        [PreviewPattern]::Release($child, $handle, -10, 400)
        Verify-Image $child $handle cancelled -region $region
        [PreviewPattern]::CheckHandles($child, $handle)

        # Wait for the new portrait frame before sending a stale release. Its viewport
        # starts at x=82, scale=7/8. The old committed crop is clipped to 280x320.
        [PreviewPattern]::Key($child, $handle, 'C')
        [PreviewPattern]::Drag($child, $handle, 120, 120, 360, 300)
        Verify-Image $child $handle resize-draft -outline ([Drawing.Rectangle]::new(120, 120, 240, 180))
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Selection affected source layout'
        $source.Size = [Drawing.Size]::new(360, 480)
        $outline = [Drawing.Rectangle]::new(152, 18, 245, 280)
        Verify-Image $child $handle resize-before-release -outline $outline
        [PreviewPattern]::Release($child, $handle, 360, 300)
        Verify-Image $child $handle resize-after-release -outline $outline
        [PreviewPattern]::CheckHandles($child, $handle, $true)
        [PreviewPattern]::Key($child, $handle, 'Escape')
        Verify-Image $child $handle resize-cancelled -region $partial
        [PreviewPattern]::CheckHandles($child, $handle)
        $source.Size = $initial.Size
        $layouts = $source.Layouts
        Verify-Image $child $handle resize-restored -region $region

        [PreviewPattern]::Key($child, $handle, 'C')
        [PreviewPattern]::Drag($child, $handle, 120, 240, -10, 400)
        [PreviewPattern]::Release($child, $handle, -10, 400)
        Verify-Image $child $handle boundary -region $corner
        [PreviewPattern]::Key($child, $handle, 'R')
        Verify-Image $child $handle reset
        [PreviewPattern]::Key($child, $handle, 'C')
        [PreviewPattern]::Drag($child, $handle, 60, 90, 420, 330)
        [PreviewPattern]::Release($child, $handle, 420, 330)
        Verify-Image $child $handle reselected -region $region
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Reselection affected source layout'
    } '--select' -escape
    Check-Reported $region $region
    $source.PixelTargets = $false
    $source.Size = [Drawing.Size]::new(360, 480)
    $source.Advance()
}

$folder = New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\preview-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$images = [ordered]@{}
$report = [ordered]@{
    passed = $false
    fixture_only = $FixtureOnly.IsPresent
    crop = $Crop.IsPresent
    baseline = $Baseline.IsPresent
    shared = $Shared.IsPresent
    renderer_requested = $Renderer
    images = $images
    runs = @()
}
$source = $null
$self = [Diagnostics.Process]::GetCurrentProcess()
$context = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    Check (!$Baseline -or !($Shared -or $Crop -or $FixtureOnly)) 'Use -Baseline alone with -Exe'
    Check (!$Shared -or !$FixtureOnly) 'Use -Shared with a preview executable'
    Check (!$Renderer -or !($FixtureOnly -or $Baseline)) 'Do not combine -Renderer with -FixtureOnly or -Baseline'
    Check (!$visible -or !($Shared -or $Crop)) 'Run visible checks separately from -Shared and -Crop'
    Check ($context -ne [IntPtr]::Zero) 'Per-monitor DPI v2 unavailable'
    $main = [Windows.Forms.Screen]::PrimaryScreen
    $other = [Windows.Forms.Screen]::AllScreens | Where-Object { !$_.Primary } | Select-Object -First 1
    $report.primary = $main.Bounds.ToString()
    $report.primary_hz = [PreviewPattern]::RefreshHz()
    $report.other = if ($other) { $other.Bounds.ToString() } else { $null }
    if (!$FixtureOnly) {
        $binary = Get-Item -LiteralPath $Exe
        $Exe = $binary.FullName
        $report.binary = @{ bytes = $binary.Length; modified_utc = $binary.LastWriteTimeUtc.ToString('o') }
    }
    $source = New-Object PreviewPattern
    $source.Show()
    [PreviewPattern]::Pump(250)
    $sourceId = $source.Handle.ToInt64()
    if (!$visible) { Verify-Image $self $source.Handle source }
    $initial = $source.Bounds
    $layouts = $source.Layouts
    if ($FixtureOnly) {
        if ($Crop) {
            $source.PixelTargets = $true
            $source.Refresh()
            Verify-Image $self $source.Handle targets -region $source.ClientRectangle
        }
        $source.Advance()
        Verify-Image $self $source.Handle changed
        Verify-Motion $self $source.Handle
        $null = $source.Animate(400)
        Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Unexpected fixture layout'
        $source.Size = New-Object Drawing.Size 360, 480
        Verify-Image $self $source.Handle portrait
    } elseif ($visible) {
        Check-Visible
    } elseif ($Baseline) {
        Measure-Views 1
    } else {
        if ($Shared) {
            Measure-Views 1
            Measure-Views 3
        }
        Run-Preview $sourceId closed {
            param($child, $handle)
            Verify-Image $child $handle first
            $source.Advance()
            Verify-Image $child $handle changed
            [PreviewPattern]::CheckHandles($child, $handle)
            $target = New-Object Drawing.Rectangle ($main.WorkingArea.Right - 530), ($main.WorkingArea.Top + 50), 480, 420
            [PreviewPattern]::MovePreview($child, $handle, $target)
            Check ([PreviewPattern]::Area($handle) -eq $target) 'Preview move or resize failed'
            Verify-Image $child $handle resized
            Verify-Motion $child $handle
            $report.dynamic = Measure-Load $child $true
            $source.Advance()
            Verify-Image $child $handle animated
            [PreviewPattern]::Pump(300)
            $report.static = Measure-Load $child $false
            if ($other) {
                $target.Location = New-Object Drawing.Point ($other.WorkingArea.Left + 70), ($other.WorkingArea.Top + 70)
                [PreviewPattern]::MovePreview($child, $handle, $target)
                Check ([Windows.Forms.Screen]::FromHandle($handle).DeviceName -eq $other.DeviceName) 'Monitor unchanged'
                $source.Advance()
                Verify-Image $child $handle crossed
            }
            Check ($initial -eq $source.Bounds -and $layouts -eq $source.Layouts) 'Source moved, resized or laid out again'
            $source.Size = New-Object Drawing.Size 360, 480
            $source.Advance()
            Verify-Image $child $handle portrait
        }
        Check (!$source.IsDisposed -and $source.Visible -and $source.Handle.ToInt64() -eq $sourceId) 'Source no longer available'
        $source.Advance()
        Verify-Image $self $source.Handle retained
        if ($Crop) {
            Check-Reported $null $source.ClientRectangle
            Check-Crop
        }
        Run-Preview ('0x{0:X}' -f $sourceId) source_closed {
            param($child, $handle)
            Verify-Image $child $handle reopened
            $source.Advance()
            Verify-Image $child $handle updated
        }
        Check (![PreviewPattern]::IsWindow([IntPtr]$sourceId)) 'Fixture HWND still valid or reused'
        Run-Preview $sourceId missing $null
        if ($Shared) {
            $source = New-Object PreviewPattern
            $source.Show()
            [PreviewPattern]::Pump(250)
            $sourceId = $source.Handle.ToInt64()
            Check-Shared
        }
    }
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    throw
} finally {
    if ($source) { $source.Dispose() }
    $self.Dispose()
    [void][PreviewPattern]::SetThreadDpiAwarenessContext($context)
    $path = Join-Path $folder 'report.json'
    $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
    Write-Host $path
}
