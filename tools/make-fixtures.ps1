# Generate tests/fixtures/*.xlsx|xlsm with real Excel (COM). Development machine only.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\make-fixtures.ps1 [-OutDir tests\fixtures] [-TimeoutSec 120]
#
# Excel runs as a private, new instance (see excel-session.ps1); no registry
# or user setting is changed. macro.xlsm needs "Trust access to the VBA project
# object model" to be enabled already.
#
# Fixture content is synthetic. Excel writes the Windows/Office user name into
# docProps and comment authors, so after saving the script blanks the
# document properties and then scans every part of every fixture for the user
# names of this machine; it fails if one is found.
#
# This file is ASCII only on purpose (Windows PowerShell 5.1 reads BOM-less
# scripts as ANSI); non-ASCII text is built from code points.

param(
    [string]$OutDir = (Join-Path $PSScriptRoot '..\tests\fixtures'),
    [switch]$TablesOnly,
    [int]$TimeoutSec = 120
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
. (Join-Path $PSScriptRoot 'excel-session.ps1')

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path

# Turkish test text: S-cedilla G-breve U-diaeresis I-dot C-cedilla O-diaeresis, then lower case.
$turkish = -join ([char[]](0x15E, 0x11E, 0xDC, 0x130, 0xC7, 0xD6, 0x20, 0x131, 0x11F, 0xFC, 0x15F, 0xE7, 0xF6))

# PowerShell's COM adapter calls Excel with the tr-TR LCID (changing the thread culture does not help),
# so a plain `$range.NumberFormat = '#,##0.00'` is parsed as a LOCAL format and comes out as '#,##000'.
# Invoking the property with the en-US culture gives the same result as VBA: the invariant format code
# lands in styles.xml (Turkish Excel then displays it as #.##0,00).
$enUS = [Globalization.CultureInfo]::GetCultureInfo('en-US')
function Set-ComProperty($obj, [string]$name, $value) {
    [void][System.__ComObject].InvokeMember($name, [Reflection.BindingFlags]::SetProperty, $null, $obj, @($value), $enUS)
}

function Rgb([int]$r, [int]$g, [int]$b) { $r + 256 * $g + 65536 * $b }

function New-Book($excel) {
    $wb = $excel.Workbooks.Add()
    while ($wb.Worksheets.Count -gt 1) { $wb.Worksheets.Item($wb.Worksheets.Count).Delete() }
    $ws = $wb.Worksheets.Item(1)
    $ws.Name = 'Sheet1'   # the default name is localized; tests rely on Sheet1 / sheet1.xml
    return @{ Book = $wb; Sheet = $ws }
}

function Save-Book($excel, $wb, [string]$file, [int]$format) {
    # Strip author / company etc. before the save ("Remove personal information" flag + doc properties).
    try { $wb.RemoveDocumentInformation(8) } catch {}   # xlRDIDocumentProperties
    try { $wb.RemoveDocumentInformation(4) } catch {}   # xlRDIRemovePersonalInformation
    $path = Join-Path $OutDir $file
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
    $wb.SaveAs($path, $format)
    $wb.Saved = $true
    $wb.Close($false)
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($wb)
    Write-Output "wrote $path"
}

function Make-Basic($excel) {
    $b = New-Book $excel; $ws = $b.Sheet
    $ws.Range('A1').Value2 = 'Hello'
    $ws.Range('B1').Value2 = [double]42.5
    $ws.Range('C1').Value2 = [double]([DateTime]::new(2026, 12, 15).ToOADate())
    Set-ComProperty $ws.Range('C1') 'NumberFormat' 'yyyy-mm-dd'
    $ws.Range('D1').Formula = '=B1*2'
    $ws.Range('E1').Value2 = $true
    $ws.Range('F1').Formula = '=1/0'
    $ws.Range('A2').Value2 = $turkish
    Save-Book $excel $b.Book 'basic.xlsx' 51
}

function Make-Styled($excel) {
    $b = New-Book $excel; $ws = $b.Sheet
    $ws.Range('A1').Value2 = 'Bold'
    $ws.Range('A1').Font.Bold = $true
    $ws.Range('A2').Value2 = 'Filled'
    $ws.Range('A2').Interior.Color = (Rgb 255 255 0)
    $ws.Range('B2').Value2 = [double]1234.5
    Set-ComProperty $ws.Range('B2') 'NumberFormat' '#,##0.00'   # invariant; Turkish Excel shows #.##0,00
    $ws.Range('A1:C3').Borders.LineStyle = 1            # xlContinuous
    $ws.Range('A5').Value2 = 'Merged'
    $ws.Range('A5:C5').Merge()
    # conditional format: B1:B10 > 100 -> red fill
    $ws.Range('B7').Value2 = [double]150
    $cf = $ws.Range('B1:B10').FormatConditions.Add(1, 5, '=100')   # xlCellValue, xlGreater
    $cf.Interior.Color = (Rgb 255 0 0)
    # data validation: inline list. Validation.Add splits the string on the LIST SEPARATOR OF THE
    # EXCEL UI LOCALE (tr-TR: ';'; the LCID of the call does not matter), so ask Excel for it. The file
    # always stores the three items comma-separated.
    $sep = [string]$excel.International(5)               # xlListSeparator
    $v = $ws.Range('D1').Validation
    $v.Delete()
    [void]$v.Add(3, 1, 1, ('Yes{0}No{0}Maybe' -f $sep))   # xlValidateList, xlValidAlertStop, xlBetween
    $ws.Range('D1').Value2 = 'Yes'
    Save-Book $excel $b.Book 'styled.xlsx' 51
}

function Make-Macro($excel) {
    $b = New-Book $excel; $ws = $b.Sheet
    $ws.Range('A1').Value2 = 'macro fixture'
    $mod = $b.Book.VBProject.VBComponents.Add(1)        # vbext_ct_StdModule
    $mod.Name = 'Module1'
    $code = "Public Sub Hello()`r`n    Range(""A2"").Value = ""hi""`r`nEnd Sub`r`n"
    $mod.CodeModule.AddFromString($code)
    Save-Book $excel $b.Book 'macro.xlsm' 52
}

function Make-Chart($excel) {
    $b = New-Book $excel; $ws = $b.Sheet
    $ws.Range('A1').Value2 = 'Quarter'; $ws.Range('B1').Value2 = 'Value'
    $labels = 'Q1', 'Q2', 'Q3', 'Q4'; $nums = 10, 20, 15, 30
    for ($i = 0; $i -lt 4; $i++) {
        $ws.Cells.Item($i + 2, 1).Value2 = $labels[$i]
        $ws.Cells.Item($i + 2, 2).Value2 = [double]$nums[$i]
    }
    $co = $ws.ChartObjects().Add(150, 10, 300, 200)
    $co.Chart.ChartType = 51                            # xlColumnClustered
    $co.Chart.SetSourceData($ws.Range('A1:B5'))
    $co.Chart.HasTitle = $true
    $co.Chart.ChartTitle.Text = 'Chart fixture'
    Save-Book $excel $b.Book 'chart.xlsx' 51
}

function Make-Rich($excel) {
    $b = New-Book $excel; $ws = $b.Sheet
    $ws.Range('A1').Value2 = 'Rich text cell'
    # Excel folds the formatting of the FIRST run into the cell's own style, so the first run stays plain
    # and the formatted runs come after it: bold 'text', then italic red 'cell'.
    $ws.Range('A1').Characters(6, 4).Font.Bold = $true
    $ws.Range('A1').Characters(11, 4).Font.Italic = $true
    $ws.Range('A1').Characters(11, 4).Font.Color = (Rgb 255 0 0)
    $ws.Range('B1').Value2 = 'Has a comment'
    [void]$ws.Range('B1').AddComment('A note')          # legacy comment
    Save-Book $excel $b.Book 'rich.xlsx' 51
}

function Make-Tables($excel) {
    foreach ($kind in 'basic','totals','formulas','filter','two','keys','combined','mixed') {
        $b = New-Book $excel; $ws = $b.Sheet
        $ws.Name = 'Aral' + [char]0x131 + 'k'
        $ws.Range('A1').Value2 = 'No'
        $ws.Range('B1').Value2 = [string][char]0xDC + 'r' + [char]0xFC + 'n'
        $ws.Range('C1').Value2 = 'Tutar'
        for ($i = 2; $i -le 4; $i++) {
            $ws.Cells.Item($i,1).Value2 = [double](99+$i)
            $ws.Cells.Item($i,2).Value2 = "Item $i"
            $ws.Cells.Item($i,3).Value2 = [double]($i*10)
        }
        $ws.Range('D5').Value2 = 'keep'
        $ws.Range('D6').Value2 = 'also keep'
        $lo = $ws.ListObjects.Add(1, $ws.Range('A1:C4'), $null, 1)
        $lo.Name = 'Satislar'
        switch ($kind) {
            totals { $lo.ShowTotals = $true; $lo.ListColumns.Item(3).TotalsCalculation = 1 }
            formulas { $ws.Range('C2:C4').Formula = '=[@No]*2' }
            filter { [void]$lo.Range.AutoFilter(3, '>25') }
            combined {
                $ws.Range('D5:D6').ClearContents() | Out-Null
                $ws.Range('C2:C4').Formula = '=[@No]*2'
                $lo.ShowTotals = $true
                $lo.ListColumns.Item(3).TotalsCalculation = 1
                [void]$lo.Range.AutoFilter(1, '>101')
            }
            keys { $ws.Range('A2').Value2 = 'Istanbul'; $ws.Range('A3').Value2 = 'Toplam' }
            two {
                $other = $b.Book.Worksheets.Add()
                $other.Name = 'Other'
                $other.Range('A1').Value2 = 'ID'
                $other.Range('A2').Value2 = [double]1
                $other.ListObjects.Add(1,$other.Range('A1:A2'),$null,1).Name = 'Second'
            }
            mixed {
                $co = $ws.ChartObjects().Add(310,10,300,200)
                $co.Chart.ChartType = 51
                $co.Chart.SetSourceData($ws.Range('B1:C4'))
                [void]$ws.Range('D5').AddComment('Do not change')
                $mod = $b.Book.VBProject.VBComponents.Add(1)
                $mod.Name = 'Module1'
                $mod.CodeModule.AddFromString("Public Sub Hello()`r`nEnd Sub`r`n")
            }
        }
        if ($kind -eq 'mixed') { Save-Book $excel $b.Book 'table-mixed.xlsm' 52 }
        else { Save-Book $excel $b.Book "table-$kind.xlsx" 51 }
    }
}

function Test-NoPersonalData([string[]]$files, [string[]]$needles) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $bad = @()
    foreach ($f in $files) {
        $zip = [IO.Compression.ZipFile]::OpenRead($f)
        try {
            foreach ($e in $zip.Entries) {
                $sr = New-Object IO.StreamReader($e.Open(), [Text.Encoding]::GetEncoding(28591))
                $text = $sr.ReadToEnd(); $sr.Dispose()
                foreach ($n in $needles) {
                    if ($n.Length -ge 2 -and $text.IndexOf($n, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                        $bad += "$([IO.Path]::GetFileName($f)): $($e.FullName) contains a user name"
                    }
                }
            }
        } finally { $zip.Dispose() }
    }
    return $bad
}

$session = $null
$needles = @()
try {
    $session = Start-ExcelSession -TimeoutSec $TimeoutSec
    $excel = $session.Excel
    $needles = @($excel.UserName, $env:USERNAME, [Environment]::UserName) | Where-Object { $_ } | Select-Object -Unique
    if ($TablesOnly) { Make-Tables $excel } else {
        Make-Basic $excel
        Make-Styled $excel
        Make-Macro $excel
        Make-Chart $excel
        Make-Rich $excel
    }
} finally {
    if ($null -ne $session) {
        $guard = $session.Guard
        Stop-ExcelSession $session
        foreach ($d in $guard.Dialogs()) { Write-Output "dialog dismissed: $d" }
        if ($guard.TimedOut) { Write-Error "timeout after $TimeoutSec s; the Excel process we started was killed" }
    }
}

$files = @('basic.xlsx', 'styled.xlsx', 'macro.xlsm', 'chart.xlsx', 'rich.xlsx') | ForEach-Object { Join-Path $OutDir $_ }
if ($TablesOnly) { $files = (Get-ChildItem -LiteralPath $OutDir -Filter 'table-*.xls*').FullName }
$bad = Test-NoPersonalData $files $needles
if ($bad.Count -gt 0) { $bad | ForEach-Object { Write-Output "PERSONAL DATA: $_" }; exit 1 }
Write-Output "personal-data scan clean ($($needles.Count) names checked)"
