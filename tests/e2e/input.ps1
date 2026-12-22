# Explicit Windows desktop test. Target only verified child preview HWNDs.
param(
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ghost.exe",
    [ValidateSet('auto', 'hwnd')][string]$Renderer = 'auto'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$fixtures = "$PSScriptRoot\..\fixtures"
Add-Type -Path "$fixtures\PreviewPattern.cs","$fixtures\InputSource.cs" -ReferencedAssemblies System.Windows.Forms,System.Drawing

function Check($ok, $message) {
    if (!$ok) { throw $message }
}

function Expect($step, $expected = '') {
    $actual = $source.ReadEvents()
    $run.checks += [ordered]@{ step = $step; events = $actual }
    Check ($actual -ceq $expected) "$step expected [$expected], got [$actual]"
}

function Place($h, $bounds) {
    [PreviewPattern]::MovePreview($child, $h, $bounds)
    Check ([PreviewPattern]::Area($h) -eq $bounds) "Move failed: $bounds"
}

function Mouse($h, $msg, $w, $x, $y) {
    [PreviewPattern+InputSource]::MouseTo($child, $h, $msg, $w, $x, $y)
}

function Click($h, $x, $y) {
    Mouse $h 0x201 1 $x $y
    Mouse $h 0x202 0 $x $y
}

function Type-Char($h, [char]$c) {
    [PreviewPattern+InputSource]::MessageTo($child, $h, 0x102, ([int]$c), 1)
}

function Toggle($h) {
    [PreviewPattern]::Key($child, $h, 'F8')
    [PreviewPattern+InputSource]::MessageTo($child, $h, 0x101, 0x77, -1073741823)
    [PreviewPattern]::Pump(100)
}

function Mark($h, $bounds, $name, $x, $y, $expected, $tag) {
    Click $h $x $y
    Expect $tag $expected
    $source.Evidence($child, $h, $bounds, $name, [Drawing.Point]::new($x, $y), (Join-Path $folder $tag))
}

function Test-Pair {
    # A: 288 square at 1.5x, top bar 24. B: 240 square at 2/3x, left bar 32.
    $small = [Drawing.Rectangle]::new($bBox.X, $bBox.Y, 224, 160)
    Place $b $small
    Check ([PreviewPattern]::Editing($child, $a) -and [PreviewPattern]::Editing($child, $b)) 'Expected HTCLIENT'
    [PreviewPattern]::VerifyPoint($child, $a, $aBox, 216, 12, [Drawing.Color]::Black)
    [PreviewPattern]::VerifyPoint($child, $b, $small, 16, 80, [Drawing.Color]::Black)
    Type-Char $a '!'
    Click $a 216 12
    Click $b 16 80
    Expect 'black-bars'
    Check ($source.HasText('', '')) 'Text before binding'

    Mouse $a 0x200 0 144 168
    Expect 'hover'
    Check ($source.LastMove -ceq 'A:200:0:80,80') "Wrong hover: $($source.LastMove)"
    Mark $a $aBox A 144 168 'A:201:1:80,80 A:202:0:80,80' 'a-enlarged'
    Mark $b $small B 96 64 'B:201:1:80,80 B:202:0:80,80' 'b-reduced'
    Mouse $b 0x204 2 112 48
    Mouse $b 0x205 0 112 48
    Mouse $b 0x20a (120 -shl 16) 112 48
    Expect 'right-wheel' 'B:204:2:104,56 B:205:0:104,56 B:20A:7864320:104,56'

    Mouse $a 0x201 1 144 168
    Mouse $a 0x200 1 228 120
    Mouse $a 0x200 1 485 120
    Mouse $a 0x202 0 485 120
    Expect 'drag-out' 'A:201:1:80,80 A:200:1:136,48 A:200:1:271,48 A:202:0:271,48'

    # B now at 1.25x, left bar 42. A must keep its own layout and binding.
    $large = [Drawing.Rectangle]::new($bBox.X, $bBox.Y, 384, 300)
    Place $b $large
    Mark $b $large B 202 120 'B:201:1:112,80 B:202:0:112,80' 'b-resized'
    Click $a 144 324
    Type-Char $a 'g'
    Type-Char $a 'r'
    Click $b 162 250
    Type-Char $b 'b'
    Expect 'two-editors' 'AEdit:201:1:80,16 AEdit:202:0:80,16 BEdit:201:1:80,16 BEdit:202:0:80,16'
    Check ($source.HasText('gr', 'b')) 'Wrong initial text'
    [PreviewPattern]::Key($child, $a, 'Left')
    [PreviewPattern+InputSource]::MessageTo($child, $a, 0x101, 0x25, -1073741823)
    Type-Char $a 'c'
    Expect 'left-insert'
    Check ($source.HasText('gcr', 'b')) 'Arrow/edit went to the wrong target'

    Toggle $b
    Check (![PreviewPattern]::Editing($child, $b) -and [PreviewPattern]::Editing($child, $a)) 'Wrong F8 hit test'
    Click $b 162 250
    Type-Char $b 'x'
    Type-Char $a ([char]8)
    Expect 'disable-b'
    Check ($source.HasText('gr', 'b')) 'Disabled view leaked or cleared sibling binding'
}

function Test-Frame {
    Check (![PreviewPattern]::Editing($child, $a)) 'Expected HTCAPTION by default'
    Click $a 144 168
    Expect 'default-off'
    Toggle $a
    Mark $a $aBox A 144 168 'A:201:1:80,80 A:202:0:80,80' 'framed'
    [PreviewPattern]::Duplicate($child, $a)
    $copy = [PreviewPattern]::FindPreviews($child, 2) | Where-Object { $_ -ne $a }
    Place $copy $slots[1]
    Toggle $a
    Click $a 144 168
    Click $copy 228 120
    Expect 'copy-on-original-off' 'A:201:1:136,48 A:202:0:136,48'
    return $copy
}

function Test-Input([bool]$frame) {
    $source = [PreviewPattern+InputSource]::new($frame)
    $child = $guard = $stderr = $null
    $run = [ordered]@{ framed = $frame; checks = @() }
    $report.runs += $run
    try {
        $source.Show()
        [PreviewPattern]::Pump(200)
        $original = $source.Bounds
        $offset = $source.ClientOffset()
        $x = 16 + $offset.X
        $y = 28 + $offset.Y
        $options = "--view $x,$y,288,288"
        if (!$frame) {
            Check ($offset -eq [Drawing.Point]::Empty) "Unexpected borderless client offset: $offset"
            $options += ' --view 352,52,240,240 --input'
        }
        if ($Renderer -eq 'hwnd') { $options += ' --renderer hwnd' }
        $run.options = $options
        $sourceId = $source.Handle.ToInt64()
        $info = [Diagnostics.ProcessStartInfo]::new($Exe, "preview --hwnd $sourceId --json $options")
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $info.RedirectStandardError = $true
        $child = [Diagnostics.Process]::Start($info)
        $run.pid = $child.Id
        $guard = [PreviewPattern]::WatchChild($child, 45000)
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $windows = [PreviewPattern]::FindPreviews($child, (2 - [int]$frame))
        for ($i = 0; $i -lt $windows.Count; ++$i) { Place $windows[$i] $slots[$i] }
        $a = $b = $null
        for ($i = 0; $i -lt $windows.Count; ++$i) {
            $h = $windows[$i]
            $box = $slots[$i]
            if ($source.Identify($child, $h, $box) -eq 'A') { $a = $h; $aBox = $box }
            else { $b = $h; $bBox = $box }
        }
        Check ($a -and ($frame -or $b)) 'Expected distinct crops'
        if ($frame) { $b = Test-Frame } else { Test-Pair }
        $run.handles = @($a.ToInt64(), $b.ToInt64())
        Check ($original -eq $source.Bounds) 'Source layout changed'
        $reason = if ($frame) { 'closed' } else { 'source_closed' }
        if ($frame) {
            [PreviewPattern]::ClosePreview($child, $a)
            [PreviewPattern]::ClosePreview($child, $b)
        } else { $source.Close() }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!$child.HasExited -and $timer.ElapsedMilliseconds -lt 3000) { [PreviewPattern]::Pump(10) }
        $run.exit_ms = $timer.ElapsedMilliseconds
        Check ($child.HasExited -and $child.ExitCode -eq 0) "Expected clean exit: $reason"
        $r = $stdout.Result | ConvertFrom-Json
        $run.result = $r
        $expected = if ($Renderer -eq 'auto') { 'dcomp' } else { 'hwnd' }
        Check ($r.renderer_requested -eq $Renderer -and $r.renderer -eq $expected -and
            $null -eq $r.renderer_fallback) 'Wrong renderer/fallback'
        Check ($r.reason -eq $reason -and $r.source_hwnd -eq $sourceId -and $r.capture_sessions -eq 1 -and
            $r.views.Count -eq 2) 'Wrong session'
        foreach ($i in 0,1) {
            $v = $r.views[$i]
            Check ($v.preview_hwnd -eq $run.handles[$i] -and $v.reason -eq $reason -and
                $v.presented_frames -gt 0 -and $v.input_enabled -is [bool] -and
                $v.input_enabled -eq ($i -eq [int]$frame)) "Wrong view $i"
        }
    } finally {
        if ($guard) { $guard.Dispose() }
        if ($child) {
            if (!$child.HasExited) { $child.Kill(); $child.WaitForExit() }
            if ($stderr) { $run.stderr = $stderr.Result }
            $child.Dispose()
        }
        $source.Dispose()
    }
}

$binary = Get-Item -LiteralPath $Exe
$Exe = $binary.FullName
$folder = New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\input-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$report = [ordered]@{
    passed = $false; renderer = $Renderer; runs = @()
    binary = @{ bytes = $binary.Length; modified_utc = $binary.LastWriteTimeUtc.ToString('o') }
}
$context = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    Check ($context -ne [IntPtr]::Zero) 'Per-monitor DPI v2 unavailable'
    $work = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $slots = @(0,1 | ForEach-Object { [Drawing.Rectangle]::new(($work.X + 16 + 480 * $_), ($work.Y + 24), 432, 480) })
    Test-Input $false
    Test-Input $true
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    $report.location = $_.ScriptStackTrace
    throw
} finally {
    [void][PreviewPattern]::SetThreadDpiAwarenessContext($context)
    $path = Join-Path $folder 'report.json'
    $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
    Write-Host $path
}
