# Open a workbook in a private Excel instance and report whether Excel took it
# without complaint. Development machine only (Windows + desktop Excel).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\excel-accept.ps1 -Path file.xlsx [-TimeoutSec 60]
#
#   -ReadCells 'Sheet1!D1','Sheet1!B1'  also prints "VALUE Sheet1!D1=<Value2>" for each
#                                       cell after opening (Excel has recalculated by then).
#
# Exit code 0: Excel opened the file with no error, no dialog, no repair.
# Exit code 1: anything else; the reasons are printed on stdout (one per line,
#              prefixed with "FAIL:"), the first line is a one-line verdict.
#
# Failure signals:
#   * Workbooks.Open throws;
#   * the opened workbook's Name contains [Repaired] / [Onar*ld*];
#   * a new or modified Excel repair log (error*.xml in %TEMP%) appears;
#   * any dialog appears (it is dismissed and its text reported);
#   * Excel does not finish within -TimeoutSec (its own process is killed);
#   * no new Excel process can be identified (nothing is touched).
# A running Excel of the user is never quit or killed.

param(
    [Parameter(Mandatory = $true)][string]$Path,
    [int]$TimeoutSec = 60,
    # 0 = xlNormalLoad (the default and what the acceptance check uses). 1 = xlRepairFile makes Excel
    # silently repair damaged files; only the self-test uses it, to prove the repair-log signal works.
    [int]$CorruptLoad = 0,
    # Cells to read after opening, as 'Sheet!A1'; each is printed as "VALUE Sheet!A1=<Value2>".
    [string[]]$ReadCells = @(),
    # PowerShell expression over the opened workbook ($wb); printed as "EVAL=<result>".
    [string]$Eval = ''
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
. (Join-Path $PSScriptRoot 'excel-session.ps1')

$failures = New-Object System.Collections.ArrayList
$values = New-Object System.Collections.ArrayList

if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    Write-Output "ACCEPT FAIL $Path"
    Write-Output "FAIL: file not found"
    exit 1
}
$full = (Resolve-Path -LiteralPath $Path).Path

function Get-RepairLogs {
    @(Get-ChildItem -LiteralPath $env:TEMP -Filter 'error*.xml' -ErrorAction SilentlyContinue |
        ForEach-Object { '{0}|{1}' -f $_.FullName, $_.LastWriteTimeUtc.Ticks })
}
$logsBefore = Get-RepairLogs

$session = $null
$wb = $null
$opened = $false
$name = $null
try {
    $session = Start-ExcelSession -TimeoutSec $TimeoutSec
    try {
        # Workbooks.Open(Filename, UpdateLinks:=0, ReadOnly:=True, CorruptLoad:=0 (xlNormalLoad)).
        # InvokeMember with named arguments: PowerShell's own COM binder fails on Open's 15 parameters.
        $wb = [System.__ComObject].InvokeMember('Open', [Reflection.BindingFlags]::InvokeMethod, $null,
            $session.Excel.Workbooks, @($full, 0, $true, $CorruptLoad), $null, $null,
            @('Filename', 'UpdateLinks', 'ReadOnly', 'CorruptLoad'))
        $opened = $true
        $name = $wb.Name
        if ($name -match '\[(Repaired|Onar.{1,3}ld.{1,3})\]') {
            [void]$failures.Add("workbook name indicates repair: $name")
        }
        foreach ($cell in $ReadCells) {
            $sheetName, $address = $cell -split '!', 2
            try {
                $value = $wb.Worksheets.Item($sheetName).Range($address).Value2
                $values.Add("VALUE $cell=$([string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0}', $value))") | Out-Null
            } catch {
                [void]$failures.Add("cannot read ${cell}: $($_.Exception.Message.Trim())")
            }
        }
        if ($Eval) {
            try {
                $values.Add("EVAL=$(& ([scriptblock]::Create($Eval)))") | Out-Null
            } catch {
                [void]$failures.Add("cannot evaluate: $($_.Exception.Message.Trim())")
            }
        }
    } catch {
        [void]$failures.Add("Workbooks.Open failed: $($_.Exception.Message.Trim())")
    }
    if ($null -ne $wb) {
        try { $wb.Saved = $true; $wb.Close($false) } catch {}
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($wb)
        $wb = $null
    }
} catch {
    [void]$failures.Add("$($_.Exception.Message.Trim())")
} finally {
    if ($null -ne $wb) { try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($wb) } catch {} }
    if ($null -ne $session) {
        $guard = $session.Guard
        Stop-ExcelSession $session
        if ($guard.TimedOut) { [void]$failures.Add("timeout after $TimeoutSec s; the Excel process we started was killed") }
        foreach ($d in $guard.Dialogs()) { [void]$failures.Add("dialog dismissed: $d") }
    }
}

$newLogs = @(Get-RepairLogs | Where-Object { $logsBefore -notcontains $_ })
foreach ($l in $newLogs) { [void]$failures.Add("Excel repair log written: $(($l -split '\|')[0])") }

if ($failures.Count -eq 0) {
    Write-Output "ACCEPT OK $full (opened as '$name')"
    foreach ($v in $values) { Write-Output $v }
    exit 0
}
Write-Output "ACCEPT FAIL $full"
foreach ($f in $failures) { Write-Output "FAIL: $f" }
exit 1
