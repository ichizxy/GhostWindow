# Run in a fresh Windows PowerShell -NoProfile -STA.
param([string]$Exe, [switch]$CompileOnly, [switch]$Park)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ([Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') { throw 'Requires -STA' }
$fixtures = "$PSScriptRoot\..\fixtures"
$code = Get-Content "$fixtures\PreviewPattern.cs","$fixtures\NativeControls.cs" -Raw -Encoding UTF8
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition ($code -join "`n")
if ($CompileOnly) { return }
if ($Exe -notmatch '^[a-z]:\\' -or !(Test-Path -LiteralPath $Exe -PathType Leaf)) { throw 'Provide absolute -Exe' }
$dir = New-Item -ItemType Directory -Path "$PSScriptRoot\..\..\.local\controls-check\$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$path = Join-Path $dir.FullName report.json
$binary = Get-Item -LiteralPath $Exe
$report = [ordered]@{
    passed=$false; park=[bool]$Park; exe=$Exe; exe_bytes=$binary.Length
    exe_modified_utc=$binary.LastWriteTimeUtc.ToString('o'); runs=@()
}

function Test-Control([string]$kind) {
    $r = [ordered]@{control=$kind}
    $report.runs += $r
    $src = $p = $guard = $err = $null
    try {
        $src = New-Object PreviewPattern
        $src.Setup($kind -eq 'System')
        $src.Show()
        [PreviewPattern]::Pump(200)
        $r.source = $src.Handle.ToInt64()
        $options = "preview --hwnd $($r.source) --input --json"
        if ($Park) { $options += ' --park' }
        $si = New-Object Diagnostics.ProcessStartInfo $Exe, $options
        $si.UseShellExecute = $false
        if ($Park) {
            $root = New-Item -ItemType Directory -Path (Join-Path $dir.FullName $kind)
            $si.EnvironmentVariables['LOCALAPPDATA'] = $root.FullName
        }
        $si.CreateNoWindow = $true
        $si.RedirectStandardOutput = $si.RedirectStandardError = $true
        $p = [Diagnostics.Process]::Start($si)
        $guard = [PreviewPattern]::WatchChild($p,20000)
        $out = $p.StandardOutput.ReadToEndAsync()
        $err = $p.StandardError.ReadToEndAsync()
        $h = [PreviewPattern]::FindPreviews($p,1)[0]
        [PreviewPattern]::Pump(500)
        $r.preview = $h.ToInt64()
        if ($Park) { $src.FocusParkedPreview($p,$h) }
        $src.Exercise($p,$h,$kind -eq 'System')
        if ($Park) { $src.ReturnToSource($p,$h) }
        [PreviewPattern]::ClosePreview($p,$h)
        for ($i=0; !$p.HasExited -and $i -lt 100; $i++) { [PreviewPattern]::Pump(30) }
        if (!$p.HasExited -or $p.ExitCode -ne 0) { throw 'Preview exit failed' }
        $v = $out.Result | ConvertFrom-Json
        $r.result = $v
        if ($Park -and (!$v.parking.requested -or !$v.parking.applied -or
            $v.parking.outcome -ne 'activated' -or $v.parking.presented_before_park -lt 1 -or
            $v.presented_frames -le $v.parking.presented_before_park)) { throw 'Unexpected parking result' }
        if ($v.source_hwnd -ne $r.source -or $v.preview_hwnd -ne $r.preview -or
            $v.reason -ne 'closed' -or $v.views.Count -ne 1 -or !$v.views[0].input_enabled -or
            $v.renderer_requested -ne 'auto' -or $v.renderer -ne 'dcomp' -or
            $null -ne $v.renderer_fallback -or $v.presented_frames -lt 1) { throw 'Unexpected preview result' }
    } finally {
        if ($guard) { $guard.Dispose() }
        if ($p) {
            if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
            $r.exitCode = $p.ExitCode
            if ($err) { $r.stderr = $err.Result }
            $p.Dispose()
        }
        if ($src) {
            $r.trace = $src.Trace.ToArray()
            $r.failures = $src.Failures.ToArray()
            $src.Dispose()
        }
    }
}

$dpi = [PreviewPattern]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    if (!$dpi.ToInt64()) { throw 'PMv2 unavailable' }
    Test-Control System
    Test-Control Win32
    foreach ($run in $report.runs) {
        if ($run.failures.Count) { throw "$($run.control): $($run.failures -join ', ')" }
    }
    $report.passed = $true
} catch {
    $report.failure = $_.Exception.Message
    throw
} finally {
    if ($dpi.ToInt64()) { [void][PreviewPattern]::SetThreadDpiAwarenessContext($dpi) }
    $report | ConvertTo-Json -Depth 12 | Set-Content $path -Encoding UTF8
    Write-Host $path
}
