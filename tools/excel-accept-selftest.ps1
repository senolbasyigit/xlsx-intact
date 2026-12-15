# Self-test of excel-accept.ps1 (development machine only; opens real Excel instances).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\excel-accept-selftest.ps1
#
# Positive controls: deliberately damaged copies of tests/fixtures/basic.xlsx,
# made at run time in a temp directory (nothing is committed), must be
# rejected (exit 1); the intact fixture must be accepted (exit 0). Also checks
# the hard timeout and that a pre-existing Excel of the user survives.
# Exit code 0 only if every check behaves as expected.

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$accept = Join-Path $PSScriptRoot 'excel-accept.ps1'
$basic = (Resolve-Path (Join-Path $PSScriptRoot '..\tests\fixtures\basic.xlsx')).Path
$tmp = Join-Path ([IO.Path]::GetTempPath()) ('xlsx-intact-selftest-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null

$script:failed = 0
function Run-Accept([string]$file, [int]$timeout = 60, [int]$corruptLoad = 0) {
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $accept -Path $file -TimeoutSec $timeout -CorruptLoad $corruptLoad
    return @{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}
function Expect([string]$label, [int]$wantCode, $r) {
    $ok = ($r.Code -eq $wantCode)
    if (-not $ok) { $script:failed++ }
    '{0}  {1}: exit={2} (want {3})' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $label, $r.Code, $wantCode
    $r.Out -split "`n" | ForEach-Object { "      $_" }
}

try {
    # 1. intact fixture is accepted
    Expect 'intact basic.xlsx' 0 (Run-Accept $basic)

    # 2. sheet XML cut off in the middle of an element
    $broken = Join-Path $tmp 'broken-sheet.xlsx'
    Copy-Item $basic $broken
    $zip = [IO.Compression.ZipFile]::Open($broken, 'Update')
    try {
        $zip.GetEntry('xl/worksheets/sheet1.xml').Delete()
        $e = $zip.CreateEntry('xl/worksheets/sheet1.xml')
        $w = New-Object IO.StreamWriter($e.Open(), (New-Object Text.UTF8Encoding($false)))
        $w.Write('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"><v>42')
        $w.Dispose()
    } finally { $zip.Dispose() }
    Expect 'broken sheet XML' 1 (Run-Accept $broken)

    # 3. zip truncated to half
    $trunc = Join-Path $tmp 'truncated.xlsx'
    $bytes = [IO.File]::ReadAllBytes($basic)
    [IO.File]::WriteAllBytes($trunc, $bytes[0..([int]($bytes.Length / 2))])
    Expect 'truncated zip' 1 (Run-Accept $trunc)

    # 4. not a zip at all
    $junk = Join-Path $tmp 'junk.xlsx'
    [IO.File]::WriteAllText($junk, 'this is not a workbook')
    Expect 'not a zip' 1 (Run-Accept $junk)

    # 4b. style index out of range: normal load rejects it; with -CorruptLoad 1 Excel repairs it silently
    #     and the only trace is the repair log (error*.xml in %TEMP%), which must fail the check too.
    $badStyle = Join-Path $tmp 'bad-style.xlsx'
    Copy-Item $basic $badStyle
    $zip = [IO.Compression.ZipFile]::Open($badStyle, 'Update')
    try {
        $e = $zip.GetEntry('xl/worksheets/sheet1.xml')
        $sr = New-Object IO.StreamReader($e.Open()); $x = $sr.ReadToEnd(); $sr.Dispose(); $e.Delete()
        $e = $zip.CreateEntry('xl/worksheets/sheet1.xml')
        $w = New-Object IO.StreamWriter($e.Open(), (New-Object Text.UTF8Encoding($false)))
        $w.Write($x.Replace('<c r="B1">', '<c r="B1" s="99">')); $w.Dispose()
    } finally { $zip.Dispose() }
    $tempLogsBefore = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' -ErrorAction SilentlyContinue | ForEach-Object FullName)
    Expect 'style index out of range (normal load)' 1 (Run-Accept $badStyle)
    Expect 'style index out of range (silent repair, log signal)' 1 (Run-Accept $badStyle 60 1)
    # remove the repair logs this test itself provoked
    Get-ChildItem $env:TEMP -Filter 'error*.xml' -ErrorAction SilentlyContinue |
        Where-Object { $tempLogsBefore -notcontains $_.FullName } | Remove-Item -Force -ErrorAction SilentlyContinue

    # 5. missing file
    Expect 'missing file' 1 (Run-Accept (Join-Path $tmp 'nope.xlsx'))

    # 6. hard timeout: 1 s is shorter than Excel's start-up + open; its own process must be killed
    Expect 'timeout (1 s)' 1 (Run-Accept $basic 1)

    # 7. a pre-existing Excel (stand-in for the user's) must survive an accept run
    $user = Start-Process -FilePath 'C:\Program Files\Microsoft Office\root\Office16\EXCEL.EXE' -ArgumentList '/e' -PassThru
    try {
        Start-Sleep -Seconds 5
        Expect 'intact basic.xlsx with another Excel running' 0 (Run-Accept $basic)
        $alive = -not $user.HasExited
        if (-not $alive) { $script:failed++ }
        '{0}  pre-existing Excel (pid {1}) still alive: {2}' -f $(if ($alive) { 'PASS' } else { 'FAIL' }), $user.Id, $alive
    } finally {
        if (-not $user.HasExited) { $user.Kill() }   # our stand-in, started by this script
    }
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($script:failed -gt 0) { "SELFTEST FAILED ($($script:failed) check(s))"; exit 1 }
'SELFTEST PASSED'
exit 0
