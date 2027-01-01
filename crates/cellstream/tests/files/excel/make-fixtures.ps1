<#
.SYNOPSIS
    Generates the Excel reference fixtures by driving Excel desktop through COM.

.DESCRIPTION
    Every file in this folder is saved by Excel itself: this script only types
    into Excel what a person would type. No spreadsheet library is involved
    (ADR 0001). See README.md for the purpose of each fixture.

    Requirements: Windows, Excel desktop (Microsoft 365), display scaling 100%.

.PARAMETER Only
    Build only the fixtures whose name is listed (e.g. -Only values,styles).
#>
[CmdletBinding()]
param(
    [string[]] $Only = @()
)
# `powershell -File` passes `-Only a,b` as the single string "a,b".
$Only = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })

$ErrorActionPreference = 'Stop'
# An unset variable, a missing property or an index past an array fail at
# once, where they happen, not later as a null (#311).
Set-StrictMode -Version Latest
# Read in the `finally` and at the end, even when Excel never started.
$xl = $null
$failed = @()
$Out = $PSScriptRoot
$Missing = [Type]::Missing

# --- Excel constants -------------------------------------------------------
$xlOpenXMLWorkbook = 51
$xlOpenXMLWorkbookMacroEnabled = 52
$xlExcel8 = 56
$xlOpenXMLStrictWorkbook = 61
$xlOpenDocumentSpreadsheet = 60
$xlCSV = 6
$xlCSVUTF8 = 62
$xlEdgeLeft = 7; $xlEdgeTop = 8; $xlEdgeBottom = 9; $xlEdgeRight = 10
$xlContinuous = 1; $xlDash = -4115; $xlDot = -4118; $xlDouble = -4119
$xlDashDot = 4; $xlDashDotDot = 5; $xlSlantDashDot = 13
$xlHairline = 1; $xlThin = 2; $xlMedium = -4138; $xlThick = 4
$xlSheetHidden = 0; $xlSheetVeryHidden = 2
$xlPasteValues = -4163

# --- Display scaling -------------------------------------------------------
# Column widths depend on the screen DPI, so Excel must run at 100% (96 DPI).
# Windows has no documented API for this: SPI_GET/SETLOGICALDPIOVERRIDE is
# undocumented. Observed on 2026-11-18 (Windows 11, laptop with recommended
# 125%): SET takes a step index relative to the recommended scaling in the
# list 100, 125, 150, ...; GET returns the minimum relative step (-1, i.e.
# 100%), not the current one; far out-of-range values (-12) are rejected.
# So the script sets the minimum step to reach 100%, and restores by trying
# relative steps until a freshly started process sees the starting DPI again.
# The real guard is the 64 px check on a Calibri 11 workbook below.
Add-Type -Namespace CellStream -Name Dpi -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true)]
public static extern bool SystemParametersInfo(uint action, uint uiParam, ref int pvParam, uint winIni);
[DllImport("user32.dll", SetLastError = true)]
public static extern bool SystemParametersInfo(uint action, uint uiParam, System.IntPtr pvParam, uint winIni);
'@
$SPI_GETLOGICALDPIOVERRIDE = 0x9E
$SPI_SETLOGICALDPIOVERRIDE = 0x9F
$scaleSteps = 100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500

# System DPI as seen by a freshly started DPI-aware process, like Excel.
function Measure-FreshDpi {
    $code = @'
Add-Type -Namespace T -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); [DllImport("user32.dll")] public static extern System.IntPtr GetDC(System.IntPtr h); [DllImport("gdi32.dll")] public static extern int GetDeviceCaps(System.IntPtr dc, int i);'
[void][T.U]::SetProcessDPIAware(); [T.U]::GetDeviceCaps([T.U]::GetDC([IntPtr]::Zero), 88)
'@
    [int](& powershell -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code))) 2>$null | Select-Object -Last 1)
}
function Get-MinDpiStep { $v = 0; [void][CellStream.Dpi]::SystemParametersInfo($SPI_GETLOGICALDPIOVERRIDE, 0, [ref]$v, 1); $v }
function Set-DpiStep([int] $relative) {
    $ok = [CellStream.Dpi]::SystemParametersInfo($SPI_SETLOGICALDPIOVERRIDE, [uint32]([int64]$relative -band 0xFFFFFFFFL), [IntPtr]::Zero, 1)
    if (-not $ok) { throw "SPI_SETLOGICALDPIOVERRIDE failed (error $([Runtime.InteropServices.Marshal]::GetLastWin32Error()))" }
    Start-Sleep -Seconds 3   # let the shell and DWM settle
}
function Restore-Dpi([int] $targetDpi, [int] $guess) {
    $candidates = @($guess) + (@(0, -1, 1, -2, 2, -3, 3, -4, 4) | Where-Object { $_ -ne $guess })
    foreach ($step in $candidates) {
        Set-DpiStep $step
        if ((Measure-FreshDpi) -eq $targetDpi) { return }
    }
    Write-Warning "Could not restore display scaling to $([int]($targetDpi * 100 / 96))%: set it by hand in Settings > Display."
}

# --- Conditions ------------------------------------------------------------
# The script checks what the user would otherwise prepare by hand, so the
# agent runs it without asking first and asks only when it stops here (phase
# 6 retro): Excel closed, since an open Excel keeps its DPI and its state.
if (Get-Process -Name EXCEL -ErrorAction SilentlyContinue) {
    throw 'Excel is running: close every Excel window (and any EXCEL.EXE left in Task Manager), then rerun.'
}

$startDpi = Measure-FreshDpi
$restoreGuess = $null
if ($startDpi -ne 96) {
    $startScale = [int]($startDpi * 100 / 96)
    $index = [array]::IndexOf($scaleSteps, $startScale)
    if ($index -lt 0) { throw "Unknown display scaling $startScale%: set it to 100% by hand." }
    $restoreGuess = $index + (Get-MinDpiStep)
    Write-Host "display scaling $startScale% -> 100% (restored at the end)"
    $min = Get-MinDpiStep
    Set-DpiStep $min   # the minimum step is 100%
    if ((Measure-FreshDpi) -ne 96) { Set-DpiStep ($min - 1) }
    if ((Measure-FreshDpi) -ne 96) {
        Restore-Dpi $startDpi $restoreGuess
        throw 'Could not switch display scaling to 100%: set it by hand, sign out/in and rerun.'
    }
}

function Test-Wanted([string] $name) { $Only.Count -eq 0 -or $Only -contains $name }

try {

$xl = New-Object -ComObject Excel.Application
$xl.Visible = $false
$xl.DisplayAlerts = $false
$xl.ScreenUpdating = $false

# Guard: at 96 DPI the default column of a Calibri 11 workbook is 64 px (48 pt).
$probe = $xl.Workbooks.Add()
foreach ($s in $probe.Styles) { if ($s.BuiltIn -and ($s.Name -eq 'Normal' -or $s.NameLocal -eq 'Normale')) { $s.Font.Name = 'Calibri'; $s.Font.Size = 11; break } }
$probeCol = $probe.Worksheets.Item(1).Columns.Item(1)
$probeCol.ColumnWidth = 8.43
$probePoints = $probeCol.Width
$probe.Close($false)
if ($probePoints -ne 48) {
    throw "Excel is not measuring at 96 DPI: a Calibri 11 column of 8.43 is $probePoints pt instead of 48. Set scaling to 100% by hand, sign out/in and rerun."
}
$dpi = 96

$log = [ordered]@{
    generatedAt   = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    excelVersion  = $xl.Version
    excelBuild    = $xl.Build
    uiLanguage    = $xl.LanguageSettings.LanguageID(2)
    decimalSep    = $xl.International(3)
    listSep       = $xl.International(5)
    standardFont  = "$($xl.StandardFont) $($xl.StandardFontSize)"
    dpi           = $dpi
    columnWidths  = @()
    notes         = @()
}

# COM passes the caller's locale to Excel, and Excel parses NumberFormat with it:
# on an Italian Windows "0.00" becomes "#.000" and "[Red]" is rejected. Passing
# en-US explicitly through IDispatch makes NumberFormat the English syntax the
# file stores. (Formula is always English and does not need this.)
$EnUs = [Globalization.CultureInfo]::GetCultureInfo('en-US')
function Set-NumberFormat($range, [string] $format) {
    [void]$range.GetType().InvokeMember('NumberFormat', [Reflection.BindingFlags]::SetProperty, $null, $range, @($format), $null, $EnUs, $null)
}

# FormulaArray, unlike Formula, is parsed in the caller's locale: on an Italian
# Windows `SUM` becomes an unknown name and `,` is refused (array-formulas,
# 2026-11-23). Passing en-US through IDispatch makes it English.
function Set-FormulaArray($range, [string] $formula) {
    [void]$range.GetType().InvokeMember('FormulaArray', [Reflection.BindingFlags]::SetProperty, $null, $range, @($formula), $null, $EnUs, $null)
}

# PowerShell 5.1's COM binder caches the type of the first value assigned to a
# property and then fails with "invalid cast" when a later value has another
# type (string, then number). InvokeMember bypasses that cache.
function Set-Value($range, $value) {
    [void]$range.GetType().InvokeMember('Value2', [Reflection.BindingFlags]::SetProperty, $null, $range, @($value), $null, $EnUs, $null)
}

function New-Book {
    $wb = $xl.Workbooks.Add()
    # The repo is public: Excel would stamp the signed-in account's name as
    # author and last author (Application.UserName does not override it). This
    # strips both on save, including an Author set explicitly.
    $wb.RemovePersonalInformation = $true
    # Keep a single sheet; tests add more when needed.
    while ($wb.Worksheets.Count -gt 1) { $wb.Worksheets.Item($wb.Worksheets.Count).Delete() }
    $wb
}

function Save-As($wb, [string] $name, [int] $format, $password = $Missing, $local = $Missing) {
    $path = Join-Path $Out $name
    if (Test-Path $path) { Remove-Item $path -Force }
    $wb.SaveAs($path, $format, $password, $Missing, $Missing, $Missing, $Missing, $Missing, $Missing, $Missing, $Missing, $local)
    Write-Host "  saved $name"
}

function Save-All($wb, [string] $base, [string[]] $formats) {
    # xlsx first: SaveAs to other formats can drop features from the open copy.
    foreach ($f in $formats) {
        switch ($f) {
            'xlsx' { Save-As $wb "$base.xlsx" $xlOpenXMLWorkbook }
            'ods'  { Save-As $wb "$base.ods"  $xlOpenDocumentSpreadsheet }
            'xls'  { Save-As $wb "$base.xls"  $xlExcel8 }
        }
    }
}

function Set-NormalFont($wb, [string] $name, [double] $size) {
    $normal = $null
    foreach ($s in $wb.Styles) { if ($s.BuiltIn -and ($s.Name -eq 'Normal' -or $s.NameLocal -eq 'Normale')) { $normal = $s; break } }
    if ($null -eq $normal) { throw 'Normal style not found' }
    $normal.Font.Name = $name
    $normal.Font.Size = $size
}

# --- values ----------------------------------------------------------------
function Build-Values {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'values'
    $row = @{ n = 1 }
    function Row($label, [scriptblock] $fill) {
        Set-Value $ws.Cells.Item([int]$row.n, 1) ($label)
        & $fill $ws.Cells.Item([int]$row.n, 2)
        $row.n++
    }
    Row 'string ascii'        { param($c) Set-Value $c ('hello') }
    Row 'string non-ascii'    { param($c) Set-Value $c ("àèéìòù € ß 日本語 " + [char]::ConvertFromUtf32(0x1F600)) }
    Row 'string newline'      { param($c) Set-Value $c ("line1`nline2") }
    Row 'string spaces'       { param($c) Set-Value $c ('  padded  ') }
    Row 'string 32767'        { param($c) Set-Value $c (('x' * 32767)) }
    Row 'string quotePrefix'  { param($c) $c.Formula = "'00123" }
    Row 'string looks number' { param($c) Set-NumberFormat $c '@'; Set-Value $c ('1.5') }
    Row 'number int'          { param($c) Set-Value $c (42) }
    Row 'number negative'     { param($c) Set-Value $c (-7.25) }
    Row 'number 0.1'          { param($c) Set-Value $c (0.1) }
    Row 'number big'          { param($c) Set-Value $c (1E308) }
    Row 'number tiny'         { param($c) Set-Value $c (2.2250738585072014E-308) }
    Row 'number 2^53+1'       { param($c) Set-Value $c (9007199254740993) }
    Row 'bool true'           { param($c) Set-Value $c ($true) }
    Row 'bool false'          { param($c) Set-Value $c ($false) }
    foreach ($e in '#NULL!', '#DIV/0!', '#VALUE!', '#REF!', '#NAME?', '#NUM!', '#N/A') {
        Row "error $e" { param($c) $c.Formula = $e }
    }
    Row 'date'                { param($c) Set-NumberFormat $c 'yyyy-mm-dd'; Set-Value $c (45678) }
    Row 'date builtin 14'     { param($c) Set-NumberFormat $c 'm/d/yyyy'; Set-Value $c (45678) }
    Row 'datetime'            { param($c) Set-NumberFormat $c 'yyyy-mm-dd hh:mm:ss'; Set-Value $c (45678.5) }
    Row 'time'                { param($c) Set-NumberFormat $c 'hh:mm:ss'; Set-Value $c (0.75) }
    Row 'duration >24h'       { param($c) Set-NumberFormat $c '[h]:mm:ss'; Set-Value $c (1.5) }
    Row 'empty styled'        { param($c) $c.Interior.Color = 0x00FFFF }
    Row 'rich text'           { param($c) Set-Value $c ('bold and red'); $c.Characters(1, 4).Font.Bold = $true; $c.Characters(10, 3).Font.Color = 0x0000FF }
    $ws.Columns.Item(1).AutoFit() | Out-Null

    Save-All $wb 'values' @('xlsx', 'ods', 'xls')
    # csv: Excel saves only the active sheet. 'Local' uses the Windows list separator.
    Save-As $wb 'values-local.csv' $xlCSV $Missing $true
    Save-As $wb 'values-utf8.csv' $xlCSVUTF8
    $wb.Close($false)
}

# --- dates-1904 ------------------------------------------------------------
function Build-Dates1904 {
    foreach ($system in 1900, 1904) {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = "dates$system"
        $wb.Date1904 = ($system -eq 1904)
        $rows = @(
            @('date 1900-01-01', '=DATE(1900,1,1)'),
            @('date 1900-02-28', '=DATE(1900,2,28)'),
            @('date 1900-03-01', '=DATE(1900,3,1)'),
            @('date 1904-01-01', '=DATE(1904,1,1)'),
            @('date 2025-01-21', '=DATE(2025,1,21)'),
            @('date 9999-12-31', '=DATE(9999,12,31)')
        )
        for ($i = 0; $i -lt $rows.Count; $i++) {
            Set-Value $ws.Cells.Item($i + 1, 1) ($rows[$i][0])
            $c = $ws.Cells.Item($i + 1, 2)
            Set-NumberFormat $c 'yyyy-mm-dd'
            $c.Formula = $rows[$i][1]
            # Constant copy of the same date, so the file stores a plain number.
            # In 1904 mode dates before 1904 give #NUM!, which COM returns as an Int32 error code.
            $d = $ws.Cells.Item($i + 1, 3); Set-NumberFormat $d 'yyyy-mm-dd'
            $result = $c.Value2
            if ($result -is [double]) { Set-Value $d ([double]$result) } else { $d.Formula = '#NUM!' }
        }
        $n = $rows.Count + 1
        if ($system -eq 1900) {
            # Serial 60 is the phantom 1900-02-29.
            Set-Value $ws.Cells.Item($n, 1) ('serial 60')
            $c = $ws.Cells.Item($n, 3); Set-NumberFormat $c 'yyyy-mm-dd'; Set-Value $c (60)
            $n++
        }
        Set-Value $ws.Cells.Item($n, 1) ('pre-1900 as text')
        Set-Value $ws.Cells.Item($n, 3) ('1850-06-15')
        Save-All $wb "dates-$system" @('xlsx', 'xls')
        $wb.Close($false)
    }
}

# --- formulas --------------------------------------------------------------
function Build-Formulas {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'main'
    $other = $wb.Worksheets.Add([Type]::Missing, $ws); $other.Name = 'Altro foglio'
    Set-Value $other.Range('A1') (100)
    for ($i = 1; $i -le 5; $i++) { Set-Value $ws.Cells.Item($i, 1) ($i) }
    $ws.Range('C1').Formula = '=SUM(A1:A5)'
    $ws.Range('C2').FormulaLocal = '=SOMMA(A1:A5)*2'            # typed in Italian, stored in English
    $ws.Range('C3').Formula = "='Altro foglio'!A1+1"
    $ws.Range('C4').Formula = '=IF(A1>0,"positive","non-positive")'
    $ws.Range('C5').Formula = '=A1>0'
    $ws.Range('C6').Formula = '=1/0'
    $ws.Range('C7').Formula = '=CONCAT("a","b")'                # _xlfn. in xlsx, #NAME? in xls
    $ws.Range('C8').Formula2 = '=XLOOKUP(3,A1:A5,A1:A5)'
    $ws.Range('C9').Formula = '=A1&" "&TEXT(A2,"0.00")'
    $ws.Range('C10').Formula = '=(A1+A2)%'
    $ws.Range('C11').Formula = '=SUM(A1:A2 A2:A3)'               # intersection
    $ws.Range('C12').Formula = '=SUM((A1,A3))'                  # union
    $ws.Range('D1:D5').Formula = '=A1*10'                       # shared formula
    Set-FormulaArray $ws.Range('E1:E5') '=A1:A5*2'               # CSE array
    $ws.Range('F1').Formula2 = '=SEQUENCE(3)'                    # dynamic array, spills F1:F3
    Save-All $wb 'formulas' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- formula probes (issue #106) -------------------------------------------
# What Excel writes in xls for the facts [MS-XLS] leaves open to the formula
# compiler: the class of each Ptg, PtgAttr (IF, CHOOSE, SUM), Mem tokens,
# volatile functions, how a long String result continues, the SupBook of the
# Workbook itself. One probe per row: A the probe id, B the formula as text,
# C the formula. Formula (not Formula2) gives the pre-dynamic-array meaning.
function Build-FormulaProbes {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'probes'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    $other = $wb.Worksheets.Add([Type]::Missing, $data); $other.Name = 'Altro foglio'
    $s3 = $wb.Worksheets.Add([Type]::Missing, $other); $s3.Name = 'S3'
    foreach ($sheet in @($data, $other, $s3)) {
        for ($i = 1; $i -le 3; $i++) {
            Set-Value $sheet.Cells.Item($i, 1) ($i)
            Set-Value $sheet.Cells.Item($i, 2) ($i + 3)
        }
    }
    $nest = { param($n) ('ABS(' * $n) + '1' + (')' * $n) }
    $manyArgs = { param($n) 'SUM(' + ((1..$n) -join ',') + ')' }
    $probes = [ordered]@{
        'class-cell-ref'       = '=data!A1'
        'class-ref-in-val'     = '=ABS(data!A1)'
        'class-area-in-val'    = '=ABS(data!A1:A3)'
        'class-area-in-refval' = '=SUM(data!A1:A3)'
        'class-sum-three'      = '=SUM(data!A1,data!A2,data!A3)'
        'class-array-param'    = '=SUMPRODUCT(data!A1:A3,data!B1:B3)'
        'class-array-op'       = '=SUMPRODUCT(data!A1:A3*data!B1:B3)'
        'class-mmult'          = '=SUM(MMULT(data!A1:B2,data!A1:B2))'
        'class-index-ref'      = '=INDEX(data!A1:B3,2,1)'
        'class-index-in-sum'   = '=SUM(INDEX(data!A1:B3,0,1))'
        'class-offset'         = '=SUM(OFFSET(data!A1,0,0,3,1))'
        'class-indirect'       = '=SUM(INDIRECT("data!A1:A3"))'
        'class-isref'          = '=ISREF(data!A1)'
        'class-rows'           = '=ROWS(data!A1:B3)'
        'class-areas-union'    = '=AREAS((data!A1,data!B1))'
        'class-vlookup'        = '=VLOOKUP(2,data!A1:B3,2,FALSE)'
        'class-match'          = '=MATCH(2,data!A1:A3,0)'
        'class-countif'        = '=COUNTIF(data!A1:A3,">1")'
        'class-sumif'          = '=SUMIF(data!A1:A3,">1",data!B1:B3)'
        'class-op-on-area'     = '=SUM(data!A1:A3*2)'
        'class-columns'        = '=SUM(data!A:A)'
        'class-rows-range'     = '=SUM(data!1:1)'
        'local-ref'            = '=A1'
        'local-area'           = '=SUM(A1:A2)'
        'attr-if'              = '=IF(data!A1>1,"a","b")'
        'attr-if-two'          = '=IF(data!A1>1,data!A2)'
        'attr-if-nested'       = '=IF(data!A1>1,IF(data!A2>1,1,2),3)'
        'attr-choose'          = '=CHOOSE(2,data!A1,data!A2,data!A3)'
        'attr-choose-mixed'    = '=CHOOSE(2,"x",data!A1+1,SUM(data!A1:A3))'
        'attr-sum-single'      = '=SUM(data!A1)'
        'mem-intersection'     = '=SUM(data!A1:A2 data!A2:A3)'
        'mem-union'            = '=SUM((data!A1,data!A3))'
        'mem-range-op'         = '=SUM(data!A1:INDEX(data!A1:A3,2))'
        'volatile-now'         = '=NOW()'
        'volatile-rand'        = '=RAND()'
        'volatile-offset'      = '=OFFSET(data!A1,1,0)'
        'op-unary'             = '=-data!A1^2'
        'op-percent'           = '=data!A1%'
        'op-plus'              = '=+data!A1'
        'op-concat'            = '="abc"&data!A1'
        'op-compare'           = '=data!A1<>data!A2'
        'const-int'            = '=1+65535'
        'const-int-big'        = '=65536'
        'const-num'            = '=0.5'
        'const-bool'           = '=TRUE'
        'const-error'          = '=#N/A'
        'const-array'          = '=SUM({1,2;3,4})'
        'const-array-mixed'    = '=INDEX({1,"a";TRUE,#N/A},2,2)'
        'const-missing-arg'    = '=IF(data!A1,,1)'
        'space'                = '=SUM( data!A1 , data!A2 )'
        'sheet-quoted'         = '=''Altro foglio''!A1'
        'sheet-3d'             = '=SUM(data:S3!A1)'
        'sheet-3d-quoted'      = '=SUM(''data:Altro foglio''!A1)'
        'result-empty-string'  = '=""'
        'result-bool'          = '=1<2'
        'result-error'         = '=NA()'
        'result-long-compressed' = '=REPT("x",32767)'
        'result-long-wide'     = '=REPT("€",20000)'
        'nest-8'               = '=' + (& $nest 8)
        'nest-9'               = '=' + (& $nest 9)
        'args-30'              = '=' + (& $manyArgs 30)
        'args-31'              = '=' + (& $manyArgs 31)
        # Second series (issue #102, Q36-Q40): appended, so the rows above
        # keep their index in the dump.
        'class-nested-in-array'  = '=SUMPRODUCT(ABS(data!A1:A3))'
        'class-value-in-refval'  = '=SUM(ABS(data!A1:A3))'
        'class-if-in-refval'     = '=SUM(IF(data!A1>1,data!A1:A3,data!B1:B3))'
        'class-choose-in-refval' = '=SUM(CHOOSE(1,data!A1:A3,data!B1:B3))'
        'class-ref-func-op'      = '=INDEX(data!A1:B3,2,1)+1'
        'class-op-on-area-top'   = '=-data!A1:A3'
        'array-value'            = '=VALUE(data!A1:A3)'
        'array-transpose'        = '=TRANSPOSE(data!A1:A3)'
        'array-type'             = '=TYPE(data!A1:A3)'
        'array-mdeterm'          = '=MDETERM(data!A1:B2)'
        'array-minverse'         = '=MINVERSE(data!A1:B2)'
        'array-mmult-top'        = '=MMULT(data!A1:B2,data!A1:B2)'
        'array-trunc'            = '=TRUNC(data!A1:A3)'
        'array-sumxmy2'          = '=SUMXMY2(data!A1:A3,data!B1:B3)'
        'array-sumx2my2'         = '=SUMX2MY2(data!A1:A3,data!B1:B3)'
        'array-sumx2py2'         = '=SUMX2PY2(data!A1:A3,data!B1:B3)'
        'array-chitest'          = '=CHITEST(data!A1:A3,data!B1:B3)'
        'array-correl'           = '=CORREL(data!A1:A3,data!B1:B3)'
        'array-covar'            = '=COVAR(data!A1:A3,data!B1:B3)'
        'array-forecast'         = '=FORECAST(data!A1:A3,data!A1:A3,data!B1:B3)'
        'array-ftest'            = '=FTEST(data!A1:A3,data!B1:B3)'
        'array-intercept'        = '=INTERCEPT(data!A1:A3,data!B1:B3)'
        'array-pearson'          = '=PEARSON(data!A1:A3,data!B1:B3)'
        'array-rsq'              = '=RSQ(data!A1:A3,data!B1:B3)'
        'array-steyx'            = '=STEYX(data!A1:A3,data!B1:B3)'
        'array-slope'            = '=SLOPE(data!A1:A3,data!B1:B3)'
        'array-ttest'            = '=TTEST(data!A1:A3,data!B1:B3,data!A1:A3,data!A1:A3)'
        'array-prob'             = '=PROB(data!A1:A3,data!B1:B3,data!A1:A3,data!A1:A3)'
        'array-mode'             = '=MODE(data!A1:A3)'
        'order-cells'            = '=SUM(data!B2:A1)'
        'order-mixed'            = '=SUM(data!$B2:A$1)'
        'order-columns'          = '=SUM(data!C:A)'
        'order-rows'             = '=SUM(data!3:1)'
        'order-local'            = '=SUM(B2:A1)'
        'ref-error-sheet'        = '=''Altro foglio''!#REF!'
        'ref-error-range'        = '=SUM(A1:#REF!)'
        'ref-error-const'        = '=#REF!'
        'volatile-today'         = '=TODAY()'
        'volatile-cell'          = '=CELL("row",data!A1)'
        'volatile-info'          = '=INFO("numfile")'
        # Third series (issue #102, Q42-Q44).
        'return-array-transpose' = '=SUM(TRANSPOSE(data!A1:A3))'
        'return-array-minverse'  = '=SUM(MINVERSE(data!A1:B2))'
        'return-array-frequency' = '=SUM(FREQUENCY(data!A1:A3,data!B1:B3))'
        'return-array-linest'    = '=SUM(LINEST(data!A1:A3))'
        'return-array-logest'    = '=SUM(LOGEST(data!A1:A3))'
        'return-array-trend'     = '=SUM(TREND(data!A1:A3))'
        'return-array-growth'    = '=SUM(GROWTH(data!A1:A3))'
        'array-ctx-index'        = '=SUMPRODUCT(INDEX(data!A1:B3,0,1))'
        'array-ctx-if'           = '=SUMPRODUCT(IF(data!A1:A3>1,data!A1:A3,0))'
        'array-ctx-refval'       = '=SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)'
        'array-ctx-choose'       = '=SUMPRODUCT(CHOOSE(1,data!A1:A3))'
        'ref-error-op'           = '=#REF!+1'
        'ref-error-val'          = '=ABS(#REF!)'
        'ref-error-refval'       = '=SUM(#REF!)'
        'if-top-area'            = '=IF(data!A1>1,data!A1:A3)'
        # Fourth series (issue #102, Q45-Q46).
        'array-ctx-choose-index' = '=SUMPRODUCT(CHOOSE(data!A1:A3,data!A1:A3,data!B1:B3,data!B1:B3))'
        'array-ctx-choose-op'    = '=SUMPRODUCT(CHOOSE(data!A1:A3*1,data!A1:A3,data!B1:B3,data!B1:B3))'
        'mem-top-isect'          = '=data!A1:A2 data!A2:A3'
        'mem-top-union'          = '=(data!A1,data!B1)'
        'mem-top-range-op'       = '=data!A1:INDEX(data!A1:A3,2)'
        'mem-in-val'             = '=ABS(data!A1:A2 data!A2:A3)'
        'mem-in-array'           = '=SUMPRODUCT(data!A1:A3 data!A1:B3)'
        'mem-nested'             = '=SUM((data!A1,data!B1) data!A1)'
        'mem-local-top'          = '=A1:A2 A2:A3'
    }
    $row = 1
    foreach ($id in $probes.Keys) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $probes[$id]
        try {
            $ws.Cells.Item($row, 3).Formula = $probes[$id]
        } catch {
            $log.notes += "formula-probes: Excel refused $id ($($probes[$id]))"
            Write-Warning "formula-probes: Excel refused $id"
        }
        $row++
    }
    $xl.CalculateFull()
    Save-All $wb 'formula-probes' @('xls')
    $wb.Close($false)
}

# --- array constants in xls (#122) -----------------------------------------
# The class of PtgArray and of the functions around it, the layout of
# PtgExtraArray and the limits of Excel. Layout of formula-probes.
function Build-ArrayConstants {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'probes'
    $ones = { param($n) '{' + ((@('1') * $n) -join ',') + '}' }
    $column = { param($n) '{' + ((@('1') * $n) -join ';') + '}' }
    $sum = { param($n) '=' + ((@('{1}') * $n) -join '+') }
    $probes = [ordered]@{
        'row'           = '=SUM({1,2,3})'
        'column'        = '=SUM({1;2;3})'
        'rectangle'     = '=SUM({1,2,3;4,5,6})'
        'types'         = '=COUNTA({FALSE,#DIV/0!,#REF!,#NULL!,#VALUE!,#NAME?,#NUM!,#N/A})'
        'strings'       = '=COUNTA({"a",""})'
        'strings-wide'  = '=COUNTA({"' + [char]0xE8 + '","' + [char]0x20AC + '"})'
        'numbers'       = '=SUM({-1,+2,1E+300})'
        'spaces'        = '=SUM( { 1 , 2 ; 3 , 4 } )'
        'several'       = '=SUM({1},{2,3},{"a"})'
        'root'          = '={1,2}'
        'root-unary'    = '=-{1,2}'
        'root-percent'  = '={1,2}%'
        'root-op'       = '={1,2}+1'
        'root-paren'    = '=({1,2})'
        'sum-paren'     = '=SUM(({1,2}))'
        'sum-op'        = '=SUM({1,2}*2)'
        'val'           = '=ABS({1,2})'
        'val-val'       = '=ABS(ABS({1,2}))'
        'val-op'        = '=ABS({1,2}+1)'
        'ref-val'       = '=MATCH(1,{1,2},0)'
        'vlookup'       = '=VLOOKUP(1,{1,2},2)'
        'lookup'        = '=LOOKUP(1,{1,2},{3,4})'
        'if-condition'  = '=IF({1,0},1,2)'
        'if-branch'     = '=IF(1,{1,2},{3,4})'
        'choose-index'  = '=CHOOSE({1,2},3,4)'
        'choose-value'  = '=CHOOSE(1,{1,2})'
        'sumproduct'    = '=SUMPRODUCT({1,2},{3,4})'
        'rows'          = '=ROWS({1,2})'
        'index'         = '=INDEX({1,2},1)'
        'and'           = '=AND({1,2})'
        'mmult'         = '=SUM(MMULT({1,2},{3;4}))'
        'transpose'     = '=SUM(TRANSPOSE({1,2}))'
        'columns-256'   = '=SUM(' + (& $ones 256) + ')'
        'columns-257'   = '=SUM(' + (& $ones 257) + ')'
        'rows-900'      = '=SUM(' + (& $column 900) + ')'
        'rows-920'      = '=SUM(' + (& $column 920) + ')'
        'rows-4000'     = '=SUM(' + (& $column 4000) + ')'
        'weight-112'    = & $sum 112
        'weight-113'    = & $sum 113
        # Second series: appended, so the rows above keep their index.
        'if-condition-op'     = '=IF({1,0}+1,1,2)'
        'if-condition-paren'  = '=IF(({1,0}),1,2)'
        'if-condition-fn'     = '=IF(ABS({1,0}),1,2)'
        'transpose-op'        = '=SUM(TRANSPOSE({1,2}*2))'
        'sum-val'             = '=SUM(ABS({1,2}))'
        'sumproduct-val'      = '=SUMPRODUCT(ABS({1,2}))'
        'match-first'         = '=MATCH({1,2},{1,2},0)'
        'round'               = '=ROUND({1.5,2},{0})'
        'isect-arg'           = '=INDEX({1,2},{1})'
        # Strings across the Continue records, and a String result after them.
        'long-wide'           = '=COUNTA({' + ((@('"' + ([string][char]0x20AC * 255) + '"') * 31) -join ',') + '})'
        'long-narrow'         = '=INDEX({' + ((@('"' + ('a' * 255) + '"') * 31) -join ',') + '},1)'
        'long-short'          = '=COUNTA({' + ((@('"abc"') * 1300) -join ',') + '})'
        'long-mixed'          = '=COUNTA({' + ((@('TRUE,#N/A,"' + [char]0x20AC + 'xyz",1') * 400) -join ';') + '})'
        'two-long'            = '=SUM(' + (& $column 600) + ',' + (& $column 600) + ')'
        # Third series: the class under other calls.
        'sum-match'           = '=SUM(MATCH({1,2},{1,2},0))'
        'sum-round'           = '=SUM(ROUND(ABS({1,2}),0))'
        'sum-op-val'          = '=SUM(ABS({1,2})+1)'
        'abs-sum-abs'         = '=ABS(SUM(ABS({1,2})))'
        'if-branch-val'       = '=IF(1,ABS({1,2}))'
        'choose-branch-val'   = '=CHOOSE(1,ABS({1,2}))'
        'val-of-if'           = '=ABS(IF(1,{1,2}))'
        'val-of-index'        = '=ABS(INDEX({1,2},1))'
        'index-val'           = '=INDEX(A1:B2,ABS({1}))'
        'sum-index-val'       = '=SUM(INDEX(A1:B2,ABS({1})))'
        'sum-paren-val'       = '=SUM((ABS({1,2})))'
        'if-cond-outer'       = '=IF({1,0},ABS({1,2}),ABS({3,4}))'
        'if-cond-nested'      = '=IF(ABS(ABS({1,0})+1),1,2)'
        'choose-index-val'    = '=CHOOSE(ABS({1,2}),3,4)'
        'transpose-val'       = '=SUM(TRANSPOSE(ABS({1,2})))'
        'sumproduct-nested'   = '=SUMPRODUCT(ABS(ABS({1,2})))'
        'sumproduct-sum'      = '=SUMPRODUCT(SUM(ABS({1,2})))'
        'takes-array-nested'  = '=SUM(MMULT(ABS({1,2}),ABS({3;4})))'
        'if-in-sum'           = '=SUM(IF(ABS({1,0}),ABS({2}),3))'
        'val-in-if-in-val'    = '=ABS(IF(ABS({1}),1,2))'
    }
    $arrays = [ordered]@{
        'cse-root'  = '={1,2}*2'
        'cse-sum'   = '=SUM({1,2}*A1)'
        'cse-val'   = '=ABS({1,2})'
        'cse-match' = '=MATCH(1,{1,2},0)'
        'cse-if'    = '=IF({1,0},1,2)'
        'cse-long'  = '=SUM(' + (& $column 950) + '*A1)'
    }
    $row = 1
    foreach ($id in @($probes.Keys) + @($arrays.Keys)) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        try {
            if ($arrays.Contains($id)) { Set-FormulaArray $ws.Cells.Item($row, 3) $arrays[$id] }
            else { $ws.Cells.Item($row, 3).Formula = $probes[$id] }
        } catch {
            $log.notes += "array-constants: Excel refused $id"
            Write-Warning "array-constants: Excel refused $id"
        }
        $row++
    }
    $xl.CalculateFull()
    Save-All $wb 'array-constants' @('xls')
    $wb.Close($false)
}

# --- styles ----------------------------------------------------------------
function Build-Styles {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'styles'
    $row = @{ n = 1 }
    function Label($text) { Set-Value $ws.Cells.Item([int]$row.n, 1) ($text); $c = $ws.Cells.Item([int]$row.n, 2); Set-Value $c ('Sample 123'); $row.n++; $c }

    $c = Label 'font Arial 14';        $c.Font.Name = 'Arial'; $c.Font.Size = 14
    $c = Label 'font bold';            $c.Font.Bold = $true
    $c = Label 'font italic';          $c.Font.Italic = $true
    $c = Label 'font underline single'; $c.Font.Underline = 2
    $c = Label 'font underline double'; $c.Font.Underline = -4119
    $c = Label 'font strike';          $c.Font.Strikethrough = $true
    $c = Label 'font color #FF0000';   $c.Font.Color = 0x0000FF   # BGR
    $c = Label 'fill rgb #FFC000';     $c.Interior.Color = 0x00C0FF
    $c = Label 'fill theme accent1 +0.4'; $c.Interior.ThemeColor = 5; $c.Interior.TintAndShade = 0.4
    $c = Label 'fill indexed 3';       $c.Interior.ColorIndex = 3
    $c = Label 'fill pattern gray50';  $c.Interior.Pattern = -4125  # out of v1 scope: read as null

    $borders = [ordered]@{
        'thin' = @($xlContinuous, $xlThin); 'medium' = @($xlContinuous, $xlMedium); 'thick' = @($xlContinuous, $xlThick)
        'hair' = @($xlContinuous, $xlHairline); 'dashed' = @($xlDash, $xlThin); 'mediumDashed' = @($xlDash, $xlMedium)
        'dotted' = @($xlDot, $xlThin); 'double' = @($xlDouble, $xlThick); 'dashDot' = @($xlDashDot, $xlThin)
        'mediumDashDot' = @($xlDashDot, $xlMedium); 'dashDotDot' = @($xlDashDotDot, $xlThin)
        'mediumDashDotDot' = @($xlDashDotDot, $xlMedium); 'slantDashDot' = @($xlSlantDashDot, $xlMedium)
    }
    foreach ($k in $borders.Keys) {
        $c = Label "border bottom $k"
        $b = $c.Borders.Item($xlEdgeBottom); $b.LineStyle = $borders[$k][0]; $b.Weight = $borders[$k][1]
    }
    $c = Label 'border per side (L red thin, T blue thick, R dotted, B double)'
    $b = $c.Borders.Item($xlEdgeLeft); $b.LineStyle = $xlContinuous; $b.Weight = $xlThin; $b.Color = 0x0000FF
    $b = $c.Borders.Item($xlEdgeTop); $b.LineStyle = $xlContinuous; $b.Weight = $xlThick; $b.Color = 0xFF0000
    $b = $c.Borders.Item($xlEdgeRight); $b.LineStyle = $xlDot; $b.Weight = $xlThin
    $b = $c.Borders.Item($xlEdgeBottom); $b.LineStyle = $xlDouble; $b.Weight = $xlThick

    $h = [ordered]@{ general = 1; left = -4131; center = -4108; right = -4152; fill = 5; justify = -4130; centerContinuous = 7; distributed = -4117 }
    foreach ($k in $h.Keys) { $c = Label "halign $k"; $c.HorizontalAlignment = $h[$k] }
    $v = [ordered]@{ top = -4160; center = -4108; bottom = -4107; justify = -4130; distributed = -4117 }
    foreach ($k in $v.Keys) { $c = Label "valign $k"; $c.VerticalAlignment = $v[$k]; $c.RowHeight = 30 }
    $c = Label 'wrap';   $c.WrapText = $true; Set-Value $c ('a long text that should wrap inside the cell')
    $c = Label 'shrink'; $c.ShrinkToFit = $true; Set-Value $c ('a long text that should shrink')
    foreach ($deg in 45, 90, -90, -45) { $c = Label "rotation $deg"; $c.Orientation = $deg }
    $c = Label 'rotation vertical'; $c.Orientation = -4166
    $c = Label 'unlocked';      $c.Locked = $false
    $c = Label 'formula hidden'; $c.FormulaHidden = $true

    $formats = [ordered]@{
        'builtin 0.00' = '0.00'; 'builtin #,##0' = '#,##0'; 'builtin 0%' = '0%'; 'builtin 0.00E+00' = '0.00E+00'
        'builtin @' = '@'; 'custom euro' = '#,##0.00 [$€-410]'; 'custom it date' = '[$-410]dddd d mmmm yyyy'
        'custom sections' = '#,##0.00;[Red]-#,##0.00;"zero";"text: "@'; 'custom fraction' = '# ?/?'
        'custom elapsed' = '[mm]:ss'
    }
    foreach ($k in $formats.Keys) { $c = Label "numfmt $k"; Set-Value $c (-1234.5); Set-NumberFormat $c $formats[$k] }
    $c = Label 'numfmt local (Italian UI)'; Set-Value $c (0.25); $c.NumberFormatLocal = '0,0%'

    $ws.Columns.Item(1).AutoFit() | Out-Null
    $ws.Columns.Item(2).ColumnWidth = 30
    Save-All $wb 'styles' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- underline (#792 10.9 R18) ---------------------------------------------
# The four underlines of Excel (spec §5.3), each on a String and on a Number.
function Build-Underline {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'underline'
    $underlines = [ordered]@{ 'single' = 2; 'double' = -4119; 'single accounting' = 4; 'double accounting' = 5 }
    $r = 0
    foreach ($k in $underlines.Keys) {
        $r++
        Set-Value $ws.Cells.Item($r, 1) ($k)
        Set-Value $ws.Cells.Item($r, 2) (12.5)
        foreach ($column in 1, 2) { $ws.Cells.Item($r, $column).Font.Underline = $underlines[$k] }
    }
    Save-All $wb 'underline' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- merged ----------------------------------------------------------------
function Build-Merged {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'merged'
    Set-Value $ws.Range('A1') ('A1:C1'); $ws.Range('A1:C1').Merge()
    Set-Value $ws.Range('A3') ('A3:A6'); $ws.Range('A3:A6').Merge()
    Set-Value $ws.Range('C3') ('C3:E5'); $ws.Range('C3:E5').Merge()
    Set-Value $ws.Range('A10') ('A10:Z2000'); $ws.Range('A10:Z2000').Merge()
    Save-All $wb 'merged' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- column-widths ---------------------------------------------------------
function Build-ColumnWidths {
    $widths = 0, 0.5, 1, 2, 8.43, 10, 15.5, 50, 100, 255
    $variants = @(
        @{ name = 'column-widths-calibri11';  font = 'Calibri';     size = 11; formats = @('xlsx', 'ods') },
        @{ name = 'column-widths-arial10';    font = 'Arial';       size = 10; formats = @('xls', 'xlsx') },
        @{ name = 'column-widths-aptosnarrow11'; font = 'Aptos Narrow'; size = 11; formats = @('xlsx') }
    )
    foreach ($v in $variants) {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'widths'
        Set-NormalFont $wb $v.font $v.size
        for ($i = 0; $i -lt $widths.Count; $i++) {
            $col = $ws.Columns.Item($i + 1)
            $col.ColumnWidth = [double]$widths[$i]   # mixed int/double would trip the COM binder cache
            Set-Value $ws.Cells.Item(1, $i + 1) ($widths[$i])
            $log.columnWidths += [ordered]@{
                file = $v.name; font = "$($v.font) $($v.size)"; requested = $widths[$i]
                columnWidth = $col.ColumnWidth; widthPoints = $col.Width
                pixels = [math]::Round($col.Width * 96 / 72, 2)
            }
        }
        $log.columnWidths += [ordered]@{
            file = $v.name; font = "$($v.font) $($v.size)"; requested = 'default'
            columnWidth = $ws.StandardWidth; widthPoints = $ws.Columns.Item(20).Width
            pixels = [math]::Round($ws.Columns.Item(20).Width * 96 / 72, 2)
        }
        Save-All $wb $v.name $v.formats
        $wb.Close($false)
    }
}

# --- rich-errors (phase 4, 4.22) -------------------------------------------
# What Excel writes for the facts spec §5.2 and §9.1 leave to this fixture:
# the new Error Values, stored as Rich Values ([MS-XLSX] 2.3.6.1.3), as a
# Cached Result and as a value (the fallback <v>, the richData parts); the
# file form of `A1#` and `@`; a Formula on two lines (LF in <f>, 4.19).
# A label in A, the case in B; Formula2 gives the dynamic-array meaning.
function Build-RichErrors {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'errors'
    Set-Value $ws.Range('A1') ('case'); Set-Value $ws.Range('B1') ('cell')
    for ($i = 0; $i -lt 3; $i++) { Set-Value $ws.Cells.Item(2 + $i, 4) ($i + 1) }   # D2:D4 = 1, 2, 3
    $ws.Range('F2').Formula2 = '=SEQUENCE(3)'                                      # spills F2:F4
    # (row, label, Formula). An [ordered] dictionary would index an integer
    # key by position, so the rows are a plain list.
    $rows = @(
        @(2, 'spill: #SPILL! as Cached Result', '=SEQUENCE(1,2)'),                 # C2 blocks it
        @(3, 'single: @ on a range', '=@D2:D4'),
        @(4, 'calc: #CALC! as Cached Result', '=FILTER(D2:D4,D2:D4>100)'),
        @(5, 'anchor: spill reference F2#', '=SUM(F2#)'),
        @(8, 'two lines: LF inside the Formula', "=SUM(D2,`nD3)"),
        @(9, 'single on a function', '=@INDEX(D2:D4,0)')
    )
    foreach ($case in $rows) {
        Set-Value $ws.Cells.Item($case[0], 1) ($case[1])
        $ws.Cells.Item($case[0], 2).Formula2 = $case[2]
    }
    Set-Value $ws.Range('C2') ('blocker')
    # `@` inside a Formula that spills: there Excel cannot store a legacy
    # Formula, so `@` must be in the file (`_xlfn.SINGLE`?). Label in G.
    Set-Value $ws.Range('G2') ('single in a spilling Formula (H2:H4)')
    $ws.Range('H2').Formula2 = '=D2:D4+@F2:F4'
    Set-Value $ws.Range('G3') ('single as an argument of a spilling Formula (J3:J4)')
    $ws.Range('J3').Formula2 = '=SEQUENCE(@D2:D4)'
    # The new errors as values: Paste Special > Values of the Cells above.
    Set-Value $ws.Range('A6') ('spill as a value (pasted values of B2)')
    $ws.Range('B2').Copy() | Out-Null; [void]$ws.Range('B6').PasteSpecial($xlPasteValues)
    Set-Value $ws.Range('A7') ('calc as a value (pasted values of B4)')
    $ws.Range('B4').Copy() | Out-Null; [void]$ws.Range('B7').PasteSpecial($xlPasteValues)
    foreach ($address in @('B2', 'B3', 'B4', 'B5', 'B6', 'B7', 'B8', 'B9', 'H2', 'J3')) {
        $c = $ws.Range($address)
        $log.notes += "rich-errors ${address}: shows '$($c.Text)', Formula2 '$($c.Formula2)'"
    }
    Save-All $wb 'rich-errors' @('xlsx')
    $wb.Close($false)
}

# --- sst-rich-continue (phase 4, 4.26c) ------------------------------------
# Where the Continue records of the SST restart with the fHighByte flag
# when they break inside the format runs (rgRun) or the phonetic data
# (ExtRst) of an XLUnicodeRichExtendedString: [MS-XLS] 2.5.293 and the
# OpenOffice.org documentation disagree. Column A: 300 unique rich strings
# of 120 characters, bold every other pair of characters (about 60 runs,
# 240 bytes of rgRun each), so many of the SST's breaks fall in rgRun.
# Column B: 200 strings with a phonetic guide (ExtRst). The texts are
# deterministic: the reader test rebuilds them.
function Build-SstRichContinue {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'sst'
    $filler = 'abcdefghij' * 12
    for ($r = 1; $r -le 300; $r++) {
        $text = ('r{0:D4} ' -f $r) + $filler
        $text = $text.Substring(0, 120)
        $c = $ws.Cells.Item($r, 1)
        Set-Value $c ($text)
        for ($start = 1; $start -le 120; $start += 4) {
            $c.Characters($start, 2).Font.Bold = $true
        }
    }
    $refused = 0
    for ($r = 1; $r -le 200; $r++) {
        $c = $ws.Cells.Item($r, 2)
        Set-Value $c ("東京$r")
        try { [void]$c.Phonetics.Add(1, 2, 'トウキョウ') } catch { $refused++ }
    }
    if ($refused -gt 0) { $log.notes += "sst-rich-continue: $refused phonetic guides refused by Excel" }
    Save-All $wb 'sst-rich-continue' @('xls')
    $wb.Close($false)
}

# --- formula-names (phase 4, 4.31f) ----------------------------------------
# How Excel stores names in xls: Lbl and PtgName for names of the Workbook and
# of a Sheet (also built-in ones: Print_Area, Print_Titles, _FilterDatabase),
# ExternName and PtgNameX for functions Excel 97 did not have (_xlfn.),
# Analysis ToolPak, unknown functions and another Workbook; a reference to a
# deleted Sheet; spaces (issue #233). Same layout as formula-probes: one probe
# per row of `names`, A the id, B the text, C the formula.
# The other Workbook is saved next to this one, so Excel stores a relative
# path, and deleted at the end: only its name travels in the SupBook.
function Build-FormulaNames {
    $otherName = 'formula-names-other.xls'
    $otherPath = Join-Path $Out $otherName
    $other = New-Book; $ext = $other.Worksheets.Item(1); $ext.Name = 'ext'
    Set-Value $ext.Range('A1') (7); Set-Value $ext.Range('A2') (8)
    [void]$other.Names.Add('ExtName', '=ext!$A$1')
    Save-As $other $otherName $xlExcel8

    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'names'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    $alt = $wb.Worksheets.Add([Type]::Missing, $data); $alt.Name = 'Altro foglio'
    $gone = $wb.Worksheets.Add([Type]::Missing, $alt); $gone.Name = 'gone'
    foreach ($sheet in @($data, $alt, $gone)) {
        for ($i = 1; $i -le 3; $i++) {
            Set-Value $sheet.Cells.Item($i, 1) ($i)
            Set-Value $sheet.Cells.Item($i, 2) ($i + 3)
        }
    }
    [void]$wb.Names.Add('Rate', '=data!$A$1')
    [void]$wb.Names.Add('Range3', '=data!$A$1:$A$3')
    [void]$wb.Names.Add('Answer', '=42')
    [void]$wb.Names.Add('Double', '=Rate*2')
    [void]$wb.Names.Add('my.rate', '=data!$A$2')
    [void]$wb.Names.Add('Tàssa', '=data!$A$3')
    [void]$wb.Names.Add('\back', '=data!$B$1')
    [void]$wb.Names.Add('Hidden', '=data!$B$2', $false)
    [void]$wb.Names.Add('OnGone', '=gone!$A$1')
    [void]$ws.Names.Add('Local', '=data!$B$3')
    [void]$alt.Names.Add('Local', '=data!$A$1')
    [void]$alt.Names.Add('Other', '=data!$B$1')
    $ws.PageSetup.PrintArea = '$A$1:$C$40'
    $ws.PageSetup.PrintTitleRows = '$1:$1'
    [void]$data.Range('A1:B3').AutoFilter()

    $probes = [ordered]@{
        'name-workbook'       = '=Rate'
        'name-range'          = '=SUM(Range3)'
        'name-const'          = '=Answer+1'
        'name-of-name'        = '=Double'
        'name-dot'            = '=my.rate'
        'name-non-ascii'      = '=Tàssa'
        'name-backslash'      = '=\back'
        'name-hidden'         = '=Hidden'
        'name-sheet'          = '=Local'
        'name-sheet-explicit' = '=names!Local'
        'name-sheet-other'    = '=''Altro foglio''!Local'
        'name-sheet-only-other' = '=''Altro foglio''!Other'
        'name-print-area'     = '=ROWS(Print_Area)'
        'name-on-gone'        = '=OnGone'
        'name-undefined'      = '=Nowhere+1'
        'name-isect-sheet'    = '=SUM(Range3 data!A2)'
        'name-isect-quoted'   = '=SUM(Range3 ''Altro foglio''!A2)'
        'fn-iferror'          = '=IFERROR(1/0,2)'
        'fn-concat'           = '=CONCAT("a","b")'
        'fn-xlookup'          = '=XLOOKUP(2,data!A1:A3,data!B1:B3)'
        'fn-edate'            = '=EDATE(data!A1,1)'
        'fn-networkdays'      = '=NETWORKDAYS(1,10)'
        'fn-unknown'          = '=MYFUNC(1)'
        'fn-unknown-two'      = '=MYFUNC(2)+OTHERFUNC()'
        'ext-cell'            = "='[$otherName]ext'!A1"
        'ext-area'            = "=SUM('[$otherName]ext'!A1:A2)"
        'ext-name'            = "='$otherName'!ExtName"
        'gone-cell'           = '=gone!A1'
        'gone-area'           = '=SUM(gone!A1:A2)'
        'gone-3d'             = '=SUM(data:gone!A1)'
        'space-args'          = '=SUM( 1 , 2 )'
        'space-ops'           = '= 1 +  2'
        'space-newline'       = "=1+`n2"
        'space-before-paren'  = '=SUM(1,2 )'
        'space-names'         = '=Rate + Answer'
    }
    $row = 1
    foreach ($id in $probes.Keys) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $probes[$id]
        try {
            $ws.Cells.Item($row, 3).Formula = $probes[$id]
        } catch {
            $log.notes += "formula-names: Excel refused $id ($($probes[$id]))"
            Write-Warning "formula-names: Excel refused $id"
        }
        $row++
    }
    $gone.Delete()
    $xl.CalculateFull()
    $ws.Activate()
    Save-All $wb 'formula-names' @('xls')
    $wb.Close($false)
    $other.Close($false)
    Remove-Item $otherPath -Force
}

# --- shared-formulas (phase 4, 4.33) ---------------------------------------
# When and how Excel writes ShrFmla and PtgExp in xls: which formulas it
# shares, how PtgRefN/PtgAreaN hold negative offsets, and what it does with the
# Ptgs [MS-XLS] 2.5.198.118 forbids in a shared formula (other Sheets, names,
# union, intersection, Mem tokens, array constants). One probe per block of
# `shared`: C the id, D the text of the top left formula, E:F three rows filled
# from E with Ctrl+R and Ctrl+D (FillRight, FillDown), as a person would. Data
# in A:B and H:I. formulas.xls shows that Range.Formula on a range is not
# shared at the first save, so the workbook is also reopened and saved again
# (shared-formulas-resaved.xls).
function Build-SharedFormulas {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'shared'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    $data2 = $wb.Worksheets.Add([Type]::Missing, $data); $data2.Name = 'data2'
    for ($i = 1; $i -le 120; $i++) {
        Set-Value $ws.Cells.Item($i, 1) ($i)
        Set-Value $ws.Cells.Item($i, 2) ($i * 2)
        Set-Value $ws.Cells.Item($i, 8) ($i * 3)
        Set-Value $ws.Cells.Item($i, 9) ($i * 4)
    }
    foreach ($sheet in @($data, $data2)) {
        for ($i = 1; $i -le 10; $i++) {
            for ($j = 1; $j -le 3; $j++) { Set-Value $sheet.Cells.Item($i, $j) ($i * 10 + $j) }
        }
    }
    [void]$wb.Names.Add('Rate', '=data!$A$1')

    # Each probe: the formula of the top left Cell of its block at row $r.
    $probes = [ordered]@{
        'rel-left-up'     = { param($r) "=A$($r - 1)" }
        'rel-right-down'  = { param($r) "=H$($r + 1)" }
        'mixed'           = { param($r) "=`$A$r+A`$1+`$A`$1" }
        'area'            = { param($r) "=SUM(A$($r - 1):B$r)" }
        'area-mixed'      = { param($r) "=SUM(`$A$($r):B`$2)" }
        'whole-columns'   = { param($r) '=SUM(A:A)' }
        'whole-rows'      = { param($r) "=SUM($($r):$($r))" }
        'abs-only'        = { param($r) '=$A$1*2' }
        'no-reference'    = { param($r) '=1+2' }
        'other-sheet'     = { param($r) '=data!A1' }
        'other-sheet-area' = { param($r) '=SUM(data!A1:B2)' }
        'three-d'         = { param($r) '=SUM(data:data2!A1)' }
        'name'            = { param($r) "=Rate+A$r" }
        'string-result'   = { param($r) "=IF(A$r>0,`"p`"&A$r,`"n`")" }
        'union'           = { param($r) "=SUM((A$r,B$r))" }
        'intersection'    = { param($r) "=SUM(A$($r):B$r B$($r):B$($r + 1))" }
        'array-constant'  = { param($r) "=SUM(A$r*{1,2})" }
        'mem-func'        = { param($r) "=SUM(INDEX(A$($r):B$($r + 1),1,1):B$($r + 1))" }
        'edge-row'        = { param($r) '=A65535' }
        'edge-column'     = { param($r) '=IV1' }
        'gap'             = { param($r) "=A$r*10" }
        'overwritten'     = { param($r) "=A$r*100" }
        'range-formula'   = { param($r) "=A$r*1000" }
        'pair'            = { param($r) "=B$r+1" }
    }
    $r = 2
    foreach ($id in $probes.Keys) {
        $text = & $probes[$id] $r
        $ws.Cells.Item($r, 3).Formula = "'$id"
        $ws.Cells.Item($r, 4).Formula = "'$text"
        try {
            switch ($id) {
                'range-formula' { $ws.Range("E$($r):F$($r + 2)").Formula = $text }
                'pair' { $ws.Range("E$r").Formula = $text; $ws.Range("E$($r):E$($r + 1)").FillDown() }
                default {
                    $ws.Range("E$r").Formula = $text
                    $ws.Range("E$($r):F$r").FillRight()
                    $ws.Range("E$($r):F$($r + 2)").FillDown()
                }
            }
            if ($id -eq 'gap') { $ws.Range("F$($r + 1)").ClearContents() }
            if ($id -eq 'overwritten') { $ws.Range("E$($r + 1)").Formula = '=1+1' }
        } catch {
            $log.notes += "shared-formulas: Excel refused $id ($text)"
            Write-Warning "shared-formulas: Excel refused $id"
        }
        $r += 4
    }
    $xl.CalculateFull()
    $ws.Activate()
    Save-All $wb 'shared-formulas' @('xls')
    $wb.Close($false)

    $again = $xl.Workbooks.Open((Join-Path $Out 'shared-formulas.xls'))
    Save-As $again 'shared-formulas-resaved.xls' $xlExcel8
    $again.Close($false)
}

# --- array-formulas (phase 4, 4.34) ----------------------------------------
# How Excel writes data tables (Table, PtgTbl) and array formulas (Array,
# PtgExp) in xls, and the same workbook in xlsx (t="dataTable", t="array")
# for a comparison. Sheet `arrays`: data in A1:B10; in F:J three data tables
# on the input cells H1 and H2 (one variable by column, one by row, two
# variables); in K:L array formulas.
function Build-ArrayFormulas {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'arrays'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    for ($i = 1; $i -le 10; $i++) {
        Set-Value $ws.Cells.Item($i, 1) ($i)
        Set-Value $ws.Cells.Item($i, 2) ($i * 2)
        Set-Value $data.Cells.Item($i, 1) ($i * 100)
    }
    Set-Value $ws.Range('H1') (1)
    Set-Value $ws.Range('H2') (2)

    # One variable, column input: inputs F3:F6, formula G2, results G3:G6.
    for ($i = 1; $i -le 4; $i++) { Set-Value $ws.Cells.Item(2 + $i, 6) ($i) }
    $ws.Range('G2').Formula = '=$H$1*10'
    [void]$ws.Range('F2:G6').Table([Type]::Missing, $ws.Range('H1'))
    # One variable, row input: inputs G9:J9, formula F10, results G10:J10.
    for ($i = 1; $i -le 4; $i++) { Set-Value $ws.Cells.Item(9, 6 + $i) ($i) }
    $ws.Range('F10').Formula = '=$H$1+100'
    [void]$ws.Range('F9:J10').Table($ws.Range('H1'))
    # Two variables: row inputs G13:I13, column inputs F14:F16, formula F13.
    for ($i = 1; $i -le 3; $i++) {
        Set-Value $ws.Cells.Item(13, 6 + $i) ($i)
        Set-Value $ws.Cells.Item(13 + $i, 6) ($i * 10)
    }
    $ws.Range('F13').Formula = '=$H$1*$H$2'
    [void]$ws.Range('F13:I16').Table($ws.Range('H1'), $ws.Range('H2'))

    # A refused array is logged and skipped, so the others are still saved.
    $arrays = @(
        @('K1:L3', '=A1:B3*2', 'array'),                        # several columns
        @('K5', '=SUM(A1:A3*B1:B3)', 'array'),                  # 1x1
        @('K7:K8', '=IF(A1:A2>1,"big","small")', 'array'),     # String results
        @('K10:K11', '=data!A1:A2+1', 'array'),                 # other Sheet
        @('K13', '=SEQUENCE(2,2)', 'dynamic'),                  # spills K13:L14
        @('K16:K18', '=TRANSPOSE(A1:C1)', 'array')              # wider than the source
    )
    foreach ($a in $arrays) {
        try {
            if ($a[2] -eq 'dynamic') { $ws.Range($a[0]).Formula2 = $a[1] }
            else { Set-FormulaArray $ws.Range($a[0]) $a[1] }
        } catch {
            $log.notes += "array-formulas: Excel refused $($a[0]) $($a[1]): $($_.Exception.Message)"
            Write-Warning "array-formulas: Excel refused $($a[0]) $($a[1])"
        }
    }

    $xl.CalculateFull()
    $ws.Activate()
    Save-All $wb 'array-formulas' @('xlsx', 'xls')
    $wb.Close($false)
}

# --- array-kinds (#176, 10.7a) ---------------------------------------------
# Classic (CSE) and dynamic array formulas of one Cell and more, typed in Excel
# and saved in the three formats; and `array-kinds-written.xlsx`, written by the
# script, for what Excel does with each shape of `<f>` when it opens it. What it
# shows goes to `arrayKinds` in the log.
function Get-ArrayReport($ws, [string[]] $addresses) {
    $report = [ordered]@{}
    foreach ($a in $addresses) {
        $c = $ws.Range($a)
        $range = if ($c.HasSpill) { "spill $($c.SpillingToRange.Address($false, $false))" }
            elseif ($c.HasArray) { "array $($c.CurrentArray.Address($false, $false))" } else { 'single' }
        $texts = @(0..2 | ForEach-Object { $c.Offset($_, 0).Text }) -join ','
        $report[$a] = "Formula2 '$($c.Formula2)', $range, texts $texts"
    }
    $report
}

function Build-ArrayKinds {
    $result = [ordered]@{}
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'kinds'
    for ($i = 0; $i -lt 3; $i++) { Set-Value $ws.Cells.Item($i + 1, 1) (@(3, 1, 2)[$i]) }
    Set-FormulaArray $ws.Range('C1') '=SUM(A1:A3*A1:A3)'        # classic, one Cell
    Set-FormulaArray $ws.Range('E1:E3') '=A1:A3*2'              # classic, more Cells
    $ws.Range('G1').Formula2 = '=SORT(A1:A3)'                   # dynamic, spills G1:G3
    $ws.Range('I1').Formula2 = '=SUM(A1:A3*A1:A3)'              # dynamic, one Cell
    $ws.Range('K1').Formula2 = '=SEQUENCE(2,2)'                 # dynamic, spills K1:L2
    $cells = 'C1', 'E1', 'G1', 'I1', 'K1'
    $xl.CalculateFull()
    $result['typed'] = Get-ArrayReport $ws $cells
    Save-All $wb 'array-kinds' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    foreach ($f in 'array-kinds.ods', 'array-kinds.xls') {
        $wb = $xl.Workbooks.Open((Join-Path $Out $f))
        $result[$f] = Get-ArrayReport $wb.Worksheets.Item(1) $cells
        $wb.Close($false)
    }

    $sort = '_xlfn._xlws.SORT(A1:A3)'
    $shapes = [ordered]@{
        C = "<c r=`"C1`"><f>$sort</f></c>"                                             # not an array
        E = "<c r=`"E1`" cm=`"1`"><f t=`"array`" ref=`"E1`">$sort</f></c>"             # dynamic, ref of one Cell
        G = "<c r=`"G1`" cm=`"1`"><f t=`"array`" ref=`"G1:G3`">$sort</f></c>"          # dynamic, whole ref
        I = "<c r=`"I1`"><f t=`"array`" ref=`"I1:I3`">$sort</f></c>"                   # classic
        K = "<c r=`"K1`"><f t=`"array`" ref=`"K1`">$sort</f></c>"                      # classic, ref of one Cell
    }
    $rows = "<row r=`"1`"><c r=`"A1`"><v>3</v></c>$($shapes.Values -join '')</row>" +
        '<row r="2"><c r="A2"><v>1</v></c></row><row r="3"><c r="A3"><v>2</v></c></row>'
    $path = Join-Path $Out 'array-kinds-written.xlsx'
    if (Test-Path $path) { Remove-Item $path -Force }
    Write-CellstreamLikeXlsx $path $rows (Get-ZipText (Join-Path $Out 'array-kinds.xlsx') 'xl/metadata.xml')
    $wb = $xl.Workbooks.Open($path)
    $result['written'] = Get-ArrayReport $wb.Worksheets.Item(1) 'C1', 'E1', 'G1', 'I1', 'K1'
    $wb.Close($false)
    $log['arrayKinds'] = $result
    foreach ($f in 'array-kinds.xlsx', 'array-kinds.ods') {
        $personal = @(Find-InOds (Join-Path $Out $f) $env:USERNAME)
        if ($personal.Count -gt 0) { Write-Warning "array-kinds: '$env:USERNAME' in $f ($($personal -join ', '))" }
    }
}

# --- written-arrays (#792 10.9 R19) -----------------------------------------
# The array formulas and the merged ranges that cellstream writes, with 99 as
# every Cached Result (the `written_arrays` example), opened, recalculated and
# saved again by Excel, each in its own format. The log has what Excel shows.
function Build-WrittenArrays {
    $temp = Join-Path $env:TEMP 'cellstream-written-arrays'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example written_arrays -- $temp
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example written_arrays failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $result = [ordered]@{}
    $formats = [ordered]@{ xlsx = $xlOpenXMLWorkbook; xls = $xlExcel8; ods = $xlOpenDocumentSpreadsheet }
    foreach ($extension in $formats.Keys) {
        $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
        $wb = $xl.Workbooks.Open((Join-Path $temp "written-arrays.$extension"))
        $wb.RemovePersonalInformation = $true
        $xl.CalculateFull()
        $report = [ordered]@{
            repairLogs = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name } | ForEach-Object Name)
            arrays = Get-ArrayReport $wb.Worksheets.Item('arrays') 'C1', 'E1', 'G1', 'I1', 'M1'
        }
        Save-As $wb "written-arrays-resaved.$extension" $formats[$extension]
        $wb.Close($false)
        $result[$extension] = $report
    }

    # Merged ranges over arrays, which the Writers refuse (spec §5.2): the
    # script writes them, with the parts of cellstream. E1:E3 and D3:E4, a
    # classic array of one Cell in G1:G2, a dynamic one in I1:I2.
    $sum = 'SUM(A1:A3)'
    $rows = "<row r=`"1`"><c r=`"A1`"><v>3</v></c><c r=`"E1`"><f t=`"array`" ref=`"E1:E3`">A1:A3*2</f></c>" +
        "<c r=`"G1`"><f t=`"array`" ref=`"G1`">$sum</f></c><c r=`"I1`" cm=`"1`"><f t=`"array`" ref=`"I1`">A1:A3*2</f></c></row>" +
        '<row r="2"><c r="A2"><v>1</v></c></row><row r="3"><c r="A3"><v>2</v></c></row>'
    $merges = '<mergeCells count="3"><mergeCell ref="D3:E4"/><mergeCell ref="G1:G2"/><mergeCell ref="I1:I2"/></mergeCells>'
    $merged = Join-Path $temp 'merged.xlsx'
    Write-CellstreamLikeXlsx $merged $rows (Get-ZipText (Join-Path $Out 'array-kinds.xlsx') 'xl/metadata.xml') -after $merges
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    $wb = $xl.Workbooks.Open($merged)
    $wb.RemovePersonalInformation = $true
    $xl.CalculateFull()
    $result['merged'] = [ordered]@{
        repairLogs = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name } | ForEach-Object Name)
        arrays = Get-ArrayReport $wb.Worksheets.Item(1) 'D1', 'E1', 'G1', 'I1'
    }
    Save-As $wb 'merged-arrays-resaved.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    $log['writtenArrays'] = $result
    Remove-Item $temp -Recurse -Force
    foreach ($f in 'written-arrays-resaved.xlsx', 'written-arrays-resaved.ods') {
        $personal = @(Find-InOds (Join-Path $Out $f) $env:USERNAME)
        if ($personal.Count -gt 0) { Write-Warning "written-arrays: '$env:USERNAME' in $f ($($personal -join ', '))" }
    }
}

# --- wildcards (#827 11.13a, #856) ------------------------------------------
# The `wildcards` example, COUNTIF and MATCH of "Ind*" with 99 as every Cached
# Result, opened, recalculated and saved again as xlsx. The log has the Values.
function Build-Wildcards {
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example wildcards -- $Out
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example wildcards failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $wb = $xl.Workbooks.Open((Join-Path $Out 'wildcards-written.ods'), 0, $true)
    $wb.RemovePersonalInformation = $true
    $xl.CalculateFull()
    $ws = $wb.Worksheets.Item(1)
    $log['wildcards'] = @($ws.Range('C1').Value2, $ws.Range('D1').Value2)
    Save-As $wb 'wildcards-written-resaved.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
}

# --- compact-records (#66, #827 11.5d) --------------------------------------
# The RK, MulRk and MulBlank records that cellstream writes (the
# `compact_records` example), opened by Excel and saved again in xls and xlsx,
# whose text has every digit of the numbers Excel read.
function Build-CompactRecords {
    $temp = Join-Path $env:TEMP 'cellstream-compact-records'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example compact_records -- $temp
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example compact_records failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    $wb = $xl.Workbooks.Open((Join-Path $temp 'compact-records.xls'))
    $wb.RemovePersonalInformation = $true
    $log['compactRecords'] = [ordered]@{
        repairLogs = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name } | ForEach-Object Name)
    }
    Save-As $wb 'compact-records-resaved.xls' $xlExcel8
    Save-As $wb 'compact-records-resaved.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    Remove-Item $temp -Recurse -Force
}

# --- array-classes (#176, 10.7e) -------------------------------------------
# The Ptg classes Excel writes in the rgce of an `Array` record: one classic
# (CSE) array formula of one Cell per row of `probes` (A the label, B the
# text, C the formula), saved as xls. The dump is array-classes-dump.txt:
#   python -I scripts/xls_formula_dump.py array-classes.xls > array-classes-dump.txt
function Build-ArrayClasses {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'probes'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    for ($i = 1; $i -le 3; $i++) {
        Set-Value $data.Cells.Item($i, 1) ($i)
        Set-Value $data.Cells.Item($i, 2) ($i + 3)
    }
    $probes = [ordered]@{
        'root-area'     = '=data!A1:A3'
        'root-op'       = '=data!A1:A3*2'
        'root-val'      = '=ABS(data!A1:A3)'
        'root-refval'   = '=SUM(data!A1:A3)'
        'sum-op'        = '=SUM(data!A1:A3*data!B1:B3)'
        'sum-val'       = '=SUM(ABS(data!A1:A3-2))'
        'sum-len'       = '=SUM(LEN(data!A1:A3))'
        'sum-unary'     = '=SUM(-data!A1:A3)'
        'sum-percent'   = '=SUM(data!A1:A3%)'
        'sum-paren'     = '=SUM((data!A1:A3))'
        'sum-paren-op'  = '=SUM((data!A1:A3*2))'
        'sum-scalar'    = '=SUM(ROUND(data!A1:A3/2,0))'
        'max-if'        = '=MAX(IF(data!A1:A3>1,data!A1:A3,0))'
        'sum-if'        = '=SUM(IF(data!A1:A3>1,data!A1:A3))'
        'root-if'       = '=IF(data!A1:A3>1,data!A1:A3,0)'
        'sum-choose'    = '=SUM(CHOOSE(1,data!A1:A3)*2)'
        'root-choose'   = '=CHOOSE(1,data!A1:A3)'
        'sum-index'     = '=SUM(INDEX(data!A1:A3*2,0))'
        'root-index'    = '=INDEX(data!A1:B3,0,1)'
        'sum-offset'    = '=SUM(OFFSET(data!A1,0,0,3)*2)'
        'sum-nested'    = '=SUM(SUM(data!A1:A3)*data!A1:A3)'
        'sumproduct'    = '=SUMPRODUCT((data!A1:A3>1)*data!A1:A3)'
        'sum-compare'   = '=SUM(--(data!A1:A3>1))'
        'sum-concat'    = '=SUM(LEN(data!A1:A3&"x"))'
        'root-transpose' = '=TRANSPOSE(data!A1:A3)'
        'sum-mmult'     = '=SUM(MMULT(data!A1:B3,data!A1:B2))'
        'sum-union'     = '=SUM((data!A1,data!A2))'
        'sum-isect'     = '=SUM(data!A1:A2 data!A2:A3)'
        'sum-range-op'  = '=SUM(data!A1:INDEX(data!A1:A3,2)*2)'
        'sum-row'       = '=SUM(ROW(data!A1:A3))'
        'countif'       = '=SUM(COUNTIF(data!A1:A3,data!A1:A3))'
        'vlookup'       = '=SUM(VLOOKUP(data!A1:A3,data!A1:B3,2,FALSE))'
        'and'           = '=AND(data!A1:A3>0)'
        'local'         = '=SUM(A1:A2*2)'
        # Second series: conditions, and operators in val params at the root.
        'root-val-op'   = '=ABS(data!A1:A3*2)'
        'root-val-val'  = '=ABS(ABS(data!A1:A3))'
        'root-round-op' = '=ROUND(data!A1:A3*2,0)'
        'root-unary'    = '=-data!A1:A3'
        'root-if-ref'   = '=IF(data!A1:A3,1,2)'
        'sum-if-ref'    = '=SUM(IF(data!A1:A3,1))'
        'sum-if-val'    = '=SUM(IF(ABS(data!A1:A3),1))'
        'root-choose-ix' = '=CHOOSE(data!A1:A3,1,2,3)'
        'sum-choose-ix' = '=SUM(CHOOSE(data!A1:A3*1,1,2,3))'
        'sum-if-branch' = '=SUM(IF(data!A1:A3>1,data!A1:A3*2,-data!A1:A3))'
        'sum-vlookup-op' = '=SUM(VLOOKUP(data!A1:A3*1,data!A1:B3,2,FALSE))'
        'countif-op'    = '=SUM(COUNTIF(data!A1:A3,data!A1:A3*1))'
        'val-of-ref'    = '=ABS(SUM(data!A1:A3*2))'
        'sum-index-arg' = '=SUM(INDEX(data!A1:A3,data!A1:A3))'
        'root-index-op' = '=INDEX(data!A1:A3*2,1)'
        'sum-scalar-ref' = '=SUM(ABS(data!A1))'
        'sum-const'     = '=SUM(1,2*3,ABS(4))'
        'sum-mixed'     = '=SUM(data!A1,data!A1:A3*2,PI())'
        'root-if-both'  = '=IF(data!A1>1,data!A1:A3*2,SUM(data!A1:A3*2))'
        'sum-isref'     = '=SUM(--ISREF(data!A1:A3))'
        # Third series: the `val` parameters of the lookup functions.
        'sum-match'     = '=SUM(MATCH(data!A1:A3,data!A1:A3,0))'
        'sum-match-type' = '=SUM(MATCH(1,data!A1:A3,data!A1:A3))'
        'sum-lookup'    = '=SUM(LOOKUP(data!A1:A3,data!A1:A3))'
        'sum-hlookup'   = '=SUM(HLOOKUP(data!A1:A3,data!A1:B3,2,FALSE))'
        'sum-vlookup-col' = '=SUM(VLOOKUP(1,data!A1:B3,data!A1:A3,data!A1:A3))'
        'sum-hlookup-row' = '=SUM(HLOOKUP(1,data!A1:B3,data!A1:A3,data!A1:A3))'
        'root-vlookup'  = '=VLOOKUP(data!A1:A3*1,data!A1:B3,2,FALSE)'
        'sum-rank'      = '=SUM(RANK(data!A1:A3,data!A1:A3,data!A1:A3))'
        'sum-small'     = '=SUM(SMALL(data!A1:A3,data!A1:A3))'
        'sum-sumif'     = '=SUM(SUMIF(data!A1:A3,data!A1:A3,data!B1:B3))'
        'sum-left'      = '=SUM(LEN(LEFT(data!A1:A3,data!B1:B3)))'
        'sum-percentile' = '=SUM(PERCENTILE(data!A1:A3,data!A1:A3/10))'
    }
    $row = 1
    foreach ($id in $probes.Keys) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $probes[$id]
        Set-FormulaArray $ws.Cells.Item($row, 3) $probes[$id]
        $row++
    }
    $xl.CalculateFull()
    Save-All $wb 'array-classes' @('xls')
    $wb.Close($false)
}

# --- theme-colors (phase 4, 4.22) ------------------------------------------
# Theme colors with tints, as fill (B..I) and as font (K..R), on the 12
# XlThemeColor values (rows 2..13), saved in xlsx, xls and ods: the ods holds the
# RGB Excel resolves, the xlsx the theme index and tint. Confirms HLSMAX 240
# of spec §5.3 (4.8), the order of the theme index and sysClr -> lastClr
# (4.14).
function Build-ThemeColors {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'theme'
    # All doubles: the COM binder keeps the type of the first value assigned
    # to TintAndShade (see Set-Value), and an integer 0 would make the rest
    # fail.
    [double[]] $tints = @(0.0, -0.5, -0.25, -0.1, 0.25, 0.4, 0.6, 0.8)
    $names = @('dark1', 'light1', 'dark2', 'light2', 'accent1', 'accent2', 'accent3', 'accent4', 'accent5', 'accent6', 'hyperlink', 'followed hyperlink')
    Set-Value $ws.Range('A1') ('XlThemeColor \ tint (fill B..I, font K..R)')
    for ($t = 0; $t -lt $tints.Count; $t++) {
        Set-Value $ws.Cells.Item(1, 2 + $t) ([string]$tints[$t])
        Set-Value $ws.Cells.Item(1, 11 + $t) ([string]$tints[$t])
    }
    for ($k = 1; $k -le 12; $k++) {
        $row = $k + 1
        Set-Value $ws.Cells.Item($row, 1) ("$k $($names[$k - 1])")
        for ($t = 0; $t -lt $tints.Count; $t++) {
            # The UI offers only theme colors 1..10: Excel may refuse 11
            # and 12 through COM; the log says which ones.
            try {
                $fill = $ws.Cells.Item($row, 2 + $t).Interior
                $fill.ThemeColor = $k; $fill.TintAndShade = $tints[$t]
            } catch { $log.notes += "theme-colors: fill $k tint $($tints[$t]) refused: $($_.Exception.Message)" }
            $font = $ws.Cells.Item($row, 11 + $t)
            Set-Value $font ('Aa')
            try {
                $font.Font.ThemeColor = $k; $font.Font.TintAndShade = $tints[$t]
            } catch { $log.notes += "theme-colors: font $k tint $($tints[$t]) refused: $($_.Exception.Message)" }
        }
    }
    Save-All $wb 'theme-colors' @('xlsx', 'xls', 'ods')
    $wb.Close($false)
}

# --- function-names (phase 6, 6.2) -----------------------------------------
# The names Excel gives each function in OpenFormula (COM.MICROSOFT.*,
# LEGACY.*, ...): no public source has the table (spec §9.3, Q21). One call
# per row of `functions` for every function of the function-list and of the
# future function table of [MS-XLSX], read from the generated functions.rs:
# A the name, B the formula as text, C the formula. Excel refuses a call with
# too few or too many arguments, so the script tries 0, 1, 2, ... arguments
# (constants, then ranges, then strings) until Excel takes it; the log lists what Excel stored and the
# functions it refused at every count (macro-sheet functions, for instance).
# Functions that reach the network, the cloud or the system sit in a branch
# of IF(FALSE, ...) that Excel never evaluates.
$FunctionsRs = Join-Path $PSScriptRoot '..\..\..\src\formula\functions.rs'
function Get-FunctionNames {
    $text = Get-Content -Raw -Encoding UTF8 $FunctionsRs
    $list = [regex]::Match($text, '(?s)const FUNCTIONS: &\[&str\] = &\[(.*?)\n\];').Groups[1].Value
    $future = [regex]::Match($text, '(?s)const FUTURE: &\[\(&str, Prefix\)\] = &\[(.*?)\n\];').Groups[1].Value
    if (-not $list -or -not $future) { throw "function lists not found in $FunctionsRs" }
    $names = @([regex]::Matches($list, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    $names += @([regex]::Matches($future, '\("([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    @($names | Sort-Object -Unique)
}

function Build-FunctionNames {
    $guarded = @('CALL', 'REGISTER.ID', 'EXEC', 'EXECUTE', 'FILES', 'DIRECTORY', 'FOPEN', 'SEND.KEYS',
        'RTD', 'PY', 'WEBSERVICE', 'FILTERXML', 'HYPERLINK', 'CUBEKPIMEMBER', 'CUBEMEMBER',
        'CUBEMEMBERPROPERTY', 'CUBERANKEDMEMBER', 'CUBESET', 'CUBESETCOUNT', 'CUBEVALUE')
    # Calls the arity search cannot find: a name where the grammar wants one.
    $fixed = @{ 'LET' = '=LET(x,1,x)'; 'LAMBDA' = '=LAMBDA(x,x)'; 'PY' = '=IF(FALSE,PY("1",0))' }
    # Constants first; then references (COUNTIF, OFFSET, the D functions
    # want a range), then strings.
    $argSets = @('1', 'Z1:Z2', '"a"')
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'functions'
    $stored = @(); $refused = @()
    $row = 1
    foreach ($name in Get-FunctionNames) {
        $candidates = if ($fixed.ContainsKey($name)) { @($fixed[$name]) } else {
            foreach ($arg in $argSets) {
                foreach ($n in 0..9) {
                    $call = "$name(" + ((@($arg) * $n) -join ',') + ')'
                    if ($guarded -contains $name) { "=IF(FALSE,$call)" } else { "=$call" }
                }
            }
        }
        $cell = $ws.Cells.Item($row, 3)
        $taken = $null
        foreach ($formula in $candidates) {
            try { $cell.Formula2 = $formula; $taken = $formula; break } catch { }
        }
        if ($null -eq $taken) { $refused += $name; continue }
        $ws.Cells.Item($row, 1).Formula = "'$name"
        $ws.Cells.Item($row, 2).Formula = "'$taken"
        $stored += [ordered]@{ row = $row; name = $name; typed = $taken; formula2 = $cell.Formula2 }
        $row++
    }
    $log['functionNames'] = [ordered]@{ stored = $stored; refused = $refused }
    Write-Host "  $($stored.Count) calls, $($refused.Count) functions refused"
    Save-All $wb 'function-names' @('xlsx', 'ods')
    $wb.Close($false)
}

# --- number-formats (phase 6, 6.2) -----------------------------------------
# The data style Excel writes in ods for each Number Format, next to the same
# format in xlsx: the oracle of the Number Format <-> data style translator
# (spec §5.3, Q25-Q27). One format per row of `formats`: A the id, B the
# format as text, C..F the values 1234.5678, -1234.5678, 0 and "abc" in that
# format (the four sections). Covers the translated subset, the approximations
# of `?`, `_x` and `*x`, languages and currencies, and formats outside the
# subset (#350): Excel may refuse some, and the log says which. The log also
# has the format Excel reports back for each row.
function Build-NumberFormats {
    $formats = [ordered]@{
        'general'            = 'General'
        'int'                = '0'
        'dec2'               = '0.00'
        'thousands'          = '#,##0'
        'thousands-dec2'     = '#,##0.00'
        'hash'               = '#'
        'hash-dec'           = '#.##'
        'leading-zeros'      = '000.0'
        'scale-thousands'    = '#,##0,'
        'scale-millions'     = '0.0,,'
        'percent'            = '0%'
        'percent-dec2'       = '0.00%'
        'sci'                = '0.00E+00'
        'sci-engineering'    = '##0.0E+0'
        'sci-minus'          = '0.00E-00'
        'fraction-1'         = '# ?/?'
        'fraction-2'         = '# ??/??'
        'fraction-quarters'  = '# ?/4'
        'fraction-hundredths' = '# ??/100'
        'fraction-improper'  = '?/?'
        'text'               = '@'
        'text-literal'       = '"text: "@'
        'text-suffix'        = '@" suffix"'
        'literal-quoted'     = '"EUR "0.00'
        'literal-backslash'  = '\$0.00'
        'literal-unit'       = '0.00" kg"'
        'sections-2'         = '0;-0'
        'sections-2-paren'   = '0;(0)'
        'sections-2-red'     = '0.00;[Red]-0.00'
        'sections-3'         = '0;-0;"zero"'
        'sections-4'         = '0;-0;"zero";"text "@'
        'sections-hide-all'  = ';;;'
        'sections-empty-neg' = '0;;0'
        'colors-4'           = '[Blue]0;[Red]-0;[Green]0;[Magenta]@'
        'colors-other'       = '[Black]0;[White]-0;[Yellow]0;[Cyan]@'
        'color-only'         = '[Red]0.00'
        'condition-2'        = '[>100]0.00;[<=-100]-0.0;0'
        'condition-scale'    = '[>=1000]#,##0,"K";0'
        'condition-text'     = '[<0]"neg";[=0]"zero";0'
        'date-dmy'           = 'd/m/yyyy'
        'date-dmy-short'     = 'dd/mm/yy'
        'date-iso'           = 'yyyy-mm-dd'
        'date-mmm'           = 'd mmm yyyy'
        'date-long'          = 'dddd d mmmm yyyy'
        'date-ddd'           = 'ddd'
        'date-mmm-yy'        = 'mmm-yy'
        'date-mmmm'          = 'mmmm'
        'date-yy'            = 'yy'
        'date-default'       = 'mm-dd-yy'
        'datetime-default'   = 'm/d/yy h:mm'
        'datetime-iso'       = 'yyyy-mm-dd hh:mm:ss'
        'datetime-ms'        = 'd/m/yyyy h:mm:ss.000'
        'time-hm'            = 'h:mm'
        'time-hms'           = 'hh:mm:ss'
        'time-ampm'          = 'h:mm AM/PM'
        'time-ampm-seconds'  = 'h:mm:ss am/pm'
        'time-tenths'        = 'hh:mm:ss.0'
        'time-ms'            = 'hh:mm:ss.000'
        'time-ms-minutes'    = 'mm:ss.00'
        'elapsed-h'          = '[h]:mm:ss'
        'elapsed-h-short'    = '[h]:mm'
        'elapsed-m'          = '[mm]:ss'
        'elapsed-s'          = '[ss]'
        'elapsed-ms'         = '[h]:mm:ss.00'
        'pad-underscore'     = '0_);(0)'
        'pad-accounting'     = '#,##0.00_);[Red](#,##0.00)'
        'accounting-euro'    = '_-* #,##0.00 [$€-410]_-;-* #,##0.00 [$€-410]_-;_-* "-"?? [$€-410]_-;_-@_-'
        'question-dec'       = '0.0??'
        'question-int'       = '??0.0'
        'fill-before'        = '*-0'
        'fill-after'         = '0*.'
        'lang-it-date'       = '[$-410]dddd d mmmm yyyy'
        'lang-us-date'       = '[$-409]mmmm d, yyyy'
        'lang-de-day'        = '[$-407]dddd'
        'lang-ja-date'       = '[$-411]yyyy"年"m"月"d"日"'
        'lang-unknown'       = '[$-1FFF]0.00'
        'currency-euro-it'   = '[$€-410] #,##0.00'
        'currency-dollar-us' = '[$$-409]#,##0.00'
        'currency-pound-gb'  = '[$£-809]#,##0.00'
        'currency-no-lcid'   = '[$€]#,##0.00'
        'out-mmmmm'          = 'mmmmm'
        'out-ap'             = 'h:mm A/P'
        'out-dbnum'          = '[DBNum1]0'
        'out-sysdate'        = '[$-F800]dddd, mmmm dd, yyyy'
        'out-systime'        = '[$-F400]h:mm:ss AM/PM'
        'out-era-ja'         = '[$-411]ggge"年"m"月"d"日"'
        'out-buddhist'       = '[$-41E]bbbb'
        'out-calendar'       = '[$-1010409]d/m/yyyy'
        'out-condition-3'    = '[>100]0;[>10]0.0;[>1]0.00;@'
    }
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'formats'
    $back = @()
    $row = 1
    foreach ($id in $formats.Keys) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $formats[$id]
        Set-Value $ws.Cells.Item($row, 3) (1234.5678)
        Set-Value $ws.Cells.Item($row, 4) (-1234.5678)
        Set-Value $ws.Cells.Item($row, 5) (0.0)
        Set-Value $ws.Cells.Item($row, 6) ('abc')
        $range = $ws.Range($ws.Cells.Item($row, 3), $ws.Cells.Item($row, 6))
        try {
            Set-NumberFormat $range $formats[$id]
            $back += [ordered]@{ row = $row; id = $id; numberFormat = (Get-NumberFormat $ws.Cells.Item($row, 3)) }
        } catch {
            $log.notes += "number-formats: Excel refused $id ($($formats[$id]))"
            Write-Warning "number-formats: Excel refused $id"
        }
        $row++
    }
    $log['numberFormats'] = $back
    $ws.Columns.Item(1).AutoFit() | Out-Null
    $ws.Columns.Item(2).AutoFit() | Out-Null
    Save-All $wb 'number-formats' @('xlsx', 'ods')
    $wb.Close($false)
}

# --- properties ------------------------------------------------------------
function Build-Properties {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'properties'
    Set-Value $ws.Range('A1') ('see document properties')
    # DocumentProperties is an Office type PowerShell cannot late-bind: go through IDispatch.
    $props = $wb.BuiltinDocumentProperties
    $flags = [Reflection.BindingFlags]
    function Set-DocProperty([string] $name, [string] $value) {
        $item = [System.__ComObject].InvokeMember('Item', $flags::GetProperty, $null, $props, @($name))
        [void][System.__ComObject].InvokeMember('Value', $flags::SetProperty, $null, $item, @($value))
    }
    $emoji = [char]::ConvertFromUtf32(0x1F600)
    Set-DocProperty 'Title'    "Titolo è € 日本語 $emoji"
    Set-DocProperty 'Subject'  'Oggetto àèìòù'
    Set-DocProperty 'Author'   'Autore Ünïcödé'
    Set-DocProperty 'Keywords' 'uno, due, tre'
    Set-DocProperty 'Comments' "Descrizione su`ndue righe"
    Save-All $wb 'properties' @('xlsx', 'ods', 'xls')
    $log.notes += 'properties: Author and Last Author are empty (RemovePersonalInformation); Creation Date and Last Save Time are set by Excel on save.'
    $wb.Close($false)
}

# --- sheets ----------------------------------------------------------------
function Build-Sheets {
    foreach ($fmt in 'xlsx', 'xls') {
        $wb = New-Book
        $s1 = $wb.Worksheets.Item(1); $s1.Name = 'first'; Set-Value $s1.Range('A1') ('first')
        $names = @('Foglio con spazi', 'àèé 日本', 'empty', 'hidden', 'veryhidden', 'corner')
        $prev = $s1
        foreach ($n in $names) { $s = $wb.Worksheets.Add([Type]::Missing, $prev); $s.Name = $n; $prev = $s }
        Set-Value $wb.Worksheets.Item('Foglio con spazi').Range('B2') ('spaces')
        Set-Value $wb.Worksheets.Item('àèé 日本').Range('A1') ('non-ascii')
        Set-Value $wb.Worksheets.Item('hidden').Range('A1') ('hidden')
        Set-Value $wb.Worksheets.Item('veryhidden').Range('A1') ('veryhidden')
        $corner = $wb.Worksheets.Item('corner')
        Set-Value $corner.Range('A1') ('top-left')
        $cornerCell = if ($fmt -eq 'xlsx') { 'XFD1048576' } else { 'IV65536' }
        Set-Value $corner.Range($cornerCell) ('bottom-right')
        $wb.Worksheets.Item('hidden').Visible = $xlSheetHidden
        $wb.Worksheets.Item('veryhidden').Visible = $xlSheetVeryHidden
        $s1.Activate()
        Save-All $wb 'sheets' @($fmt)
        $wb.Close($false)
    }
}

# --- sheet-visibility (#827 11.7a, #473) ------------------------------------
# What Excel does with a Workbook without a visible Sheet, which it cannot save:
# Sheet `Aa` of a Workbook with `Bb` hidden and `Cc` very hidden (hidden in ods)
# is hidden in the bytes. The log has `Visible` of each Sheet, or null if Excel
# does not open the file. Also the ods of `sheets.xlsx`.
function Build-SheetVisibility {
    $dir = Join-Path $Out 'sheet-visibility'
    [void](New-Item -ItemType Directory -Force $dir)
    $result = [ordered]@{}
    foreach ($fmt in 'xlsx', 'xls', 'ods') {
        $wb = New-Book
        $s = $wb.Worksheets.Item(1); $s.Name = 'Aa'; Set-Value $s.Range('A1') ('Aa')
        foreach ($n in 'Bb', 'Cc') {
            $s = $wb.Worksheets.Add([Type]::Missing, $s); $s.Name = $n; Set-Value $s.Range('A1') ($n)
        }
        $wb.Worksheets.Item('Bb').Visible = $xlSheetHidden
        $wb.Worksheets.Item('Cc').Visible = if ($fmt -eq 'ods') { $xlSheetHidden } else { $xlSheetVeryHidden }
        $wb.Worksheets.Item('Aa').Activate()
        Save-All $wb "sheet-visibility\base" @($fmt)
        $wb.Close($false)
        $path = Join-Path $dir "hidden.$fmt"
        Copy-Item (Join-Path $dir "base.$fmt") $path -Force
        if ($fmt -eq 'xlsx') {
            $xml = Get-ZipText $path 'xl/workbook.xml'
            if (-not $xml.Contains('name="Aa"')) { throw "no Sheet Aa in $xml" }
            Set-ZipText $path 'xl/workbook.xml' $xml.Replace('name="Aa"', 'name="Aa" state="hidden"')
        } elseif ($fmt -eq 'xls') {
            # BoundSheet8 of `Aa`: hsState is 2 bytes before its name.
            $bytes = [IO.File]::ReadAllBytes($path)
            $at = [Text.Encoding]::GetEncoding(28591).GetString($bytes).IndexOf("$([char]2)$([char]0)Aa", [StringComparison]::Ordinal)
            if ($at -lt 10 -or $bytes[$at - 10] -ne 0x85) { throw "no BoundSheet8 of Aa in $path" }
            $bytes[$at - 2] = 1
            [IO.File]::WriteAllBytes($path, $bytes)
        } else {
            # `Aa` takes the table style of `Bb`, which hides it.
            $xml = Get-ZipText $path 'content.xml'
            if ($xml -notmatch 'table:name="Bb" table:style-name="([^"]+)"') { throw "no table Bb in $xml" }
            $hidden = $Matches[1]
            $new = $xml -replace '(table:name="Aa" table:style-name=")[^"]+', "`${1}$hidden"
            if ($new -ceq $xml) { throw "no table Aa to hide in $xml" }
            Set-ZipText $path 'content.xml' $new
        }
        foreach ($name in "base.$fmt", "hidden.$fmt") {
            try {
                $wb = $xl.Workbooks.Open((Join-Path $dir $name), 0, $true)
                $result[$name] = @{ visible = @($wb.Sheets | ForEach-Object { $_.Visible }) }
                $wb.Close($false)
            } catch { $result[$name] = @{ visible = $null; error = $_.Exception.Message } }
        }
    }
    $log['sheetVisibility'] = $result
    $wb = $xl.Workbooks.Open((Join-Path $Out 'sheets.xlsx'), 0, $true)
    $wb.RemovePersonalInformation = $true
    Save-All $wb 'sheets' @('ods')
    $wb.Close($false)
}

# --- protection ------------------------------------------------------------
function Build-Protection {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'secret'
    Set-Value $ws.Range('A1') ('encrypted')
    Save-As $wb 'protection-encrypted.xlsx' $xlOpenXMLWorkbook 'cellstream'
    Save-As $wb 'protection-encrypted.xls' $xlExcel8 'cellstream'
    $wb.Close($false)

    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'locked'
    Set-Value $ws.Range('A1') ('protected sheet, readable')
    $ws.Protect('cellstream')
    Save-All $wb 'protection-sheet' @('xlsx', 'xls')
    $wb.Close($false)
}

# --- macro -----------------------------------------------------------------
function Build-Macro {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'macro'
    Set-Value $ws.Range('A1') ('workbook with a macro')
    try {
        $module = $wb.VBProject.VBComponents.Add(1)
        $module.CodeModule.AddFromString("Sub Hello()`r`n    MsgBox ""hello""`r`nEnd Sub")
    } catch {
        $wb.Close($false)
        $log.notes += 'macro: skipped, enable "Trust access to the VBA project object model" and rerun with -Only macro.'
        Write-Warning 'macro.xlsm skipped: enable Trust Center > Macro Settings > "Trust access to the VBA project object model".'
        return
    }
    Save-As $wb 'macro.xlsm' $xlOpenXMLWorkbookMacroEnabled
    $wb.Close($false)
}

# --- csv-probes --------------------------------------------------------------
# Excel as the oracle of the csv reader (phase 5, 5.2): it opens small csv
# files, malformed or ambiguous, as a person would with File > Open; each
# opened sheet is copied into csv-probes.xlsx, and the log records, cell by
# cell, what Excel made of them. The probes are written to csv-probes/ and are
# the input of the oracle tests too.
# 'en' opens with Local = false (`,` and `.`, like an English Excel); 'it' with
# Local = true (the Windows list and decimal separators, like a double click).
# In the probe text {CRLF} {CR} {LF} {TAB} {BOM} stand for the control
# characters and U+FEFF. A probe without BOM is ASCII: Excel reads it as ANSI.
$EnUsGet = [Reflection.BindingFlags]::GetProperty
function Get-NumberFormat($range) {
    $range.GetType().InvokeMember('NumberFormat', $EnUsGet, $null, $range, $null, $null, $EnUs, $null)
}

function Build-CsvProbes {
    $dir = Join-Path $Out 'csv-probes'
    if (-not (Test-Path $dir)) { [void](New-Item -ItemType Directory $dir) }
    # One field per row: row n of the sheet is line n.
    $types = @(
        '0', '01', '00', '-0', '42', '-7.25', '0.5', '.5', '1.', '-.5',
        '1e5', '1E5', '1e-7', '1E-07', '1E+21', '1e400', '+1', '"1,000"', '1000000',
        '9007199254740992', '9007199254740993', '0.1000000000000000055511151231257827',
        '5%', '$5', ' 1', '1 ', '"1"', '"01"', 'NaN', 'inf',
        'TRUE', 'true', 'False', '"TRUE"',
        '#N/A', '#n/a', '#DIV/0!', '#NULL!', '#VALUE!', '#REF!', '#NAME?', '#NUM!',
        '#GETTING_DATA', '#SPILL!', '#CALC!', '#FOO',
        '2024-03-01', '0099-01-01', '1899-12-31', '2024-02-30',
        '2024-03-01 13:45:00', '2024-03-01T13:45:00', '2024-03-01 13:45', '2024-03-01 13:45:00.5',
        '2024-03-01 13:45:00.123456789', '2024-03-01 24:00:00', '2024-03-01T13:45:00Z',
        '12:30', '12:30:00', '36:30:00', '-1:00:00', '-36:30:00', '0:30:00', '01:00:00',
        '1:60:00', '1:00:00.5',
        '=1+1', '''=1+1', '+x', '-x', '@x'
    )
    $typesIt = @(
        '-7,25', '0,5', '1,5E+3', '1,5e3', '1.5', '1.000', '1.000,5', '-0', '01',
        'VERO', 'FALSO', 'TRUE', '#N/D', '#N/A', '#VALORE!',
        '2024-03-01', '01/03/2024', '1/3/2024', '2024-03-01 13:45:00', '01/03/2024 13:45',
        '13:45', '13:45:00', '36:30:00', '-1:00:00'
    )
    $probes = @(
        # Guard: 'en' must split on the comma (checked below).
        @('guard-en', 'en', 'a,b{CRLF}'),
        # Tolerances: a second row shows whether the parser is back in step.
        @('quote-then-text', 'en', '"a"b,x{CRLF}y,z{CRLF}'),
        @('quote-text-quote', 'en', '"a"b"c",d{CRLF}y,z{CRLF}'),
        @('quote-then-space', 'en', '"a" ,x{CRLF}y,z{CRLF}'),
        @('space-then-quote', 'en', ' "a",x{CRLF}y,z{CRLF}'),
        @('quote-inside', 'en', 'a"b,x{CRLF}a""b,x{CRLF}y,z{CRLF}'),
        @('unclosed-quote', 'en', 'a,"b{CRLF}c,d{CRLF}e,f{CRLF}'),
        @('unclosed-at-eof', 'en', 'a,b{CRLF}c,"d'),
        @('cr-only', 'en', 'a,b{CR}c,d{CR}'),
        @('mixed-endings', 'en', 'a{CRLF}b{LF}c{CR}d{LF}{CR}e'),
        @('quoted-newlines', 'en', '"x{CRLF}y","p{CR}q","m{LF}n"{CRLF}z{CRLF}'),
        @('backslash', 'en', '"a\"b",c{CRLF}"a\\",d{CRLF}y,z{CRLF}'),
        @('doubled-quotes', 'en', '"a""b","",""""{CRLF}'),
        @('empty-records', 'en', 'a{CRLF}{CRLF},,{CRLF}b{CRLF}'),
        @('spaces', 'en', ' a , b {CRLF}{TAB}c{TAB},d{CRLF}'),
        @('no-final-newline', 'en', 'a,b{CRLF}c,d'),
        @('ragged', 'en', 'a{CRLF}b,c,d{CRLF}e,f{CRLF}'),
        @('bom-utf8', 'en', "{BOM}$([char]0xE0)$([char]0xE9)$([char]0x20AC),b{CRLF}"),
        # Type Inference.
        @('types', 'en', (($types -join '{CRLF}') + '{CRLF}')),
        @('types-it', 'it', (($typesIt -join '{CRLF}') + '{CRLF}')),
        # The sep= line.
        @('sep-semicolon', 'en', 'sep=;{CRLF}a;b{CRLF}1;2{CRLF}'),
        @('sep-comma-it', 'it', 'sep=,{CRLF}a,b{CRLF}'),
        @('sep-bom', 'en', '{BOM}sep=;{CRLF}a;b{CRLF}'),
        @('sep-upper', 'en', 'SEP=;{CRLF}a;b{CRLF}'),
        @('sep-space-after', 'en', 'sep=; {CRLF}a;b{CRLF}'),
        @('sep-space-before', 'en', ' sep=;{CRLF}a;b{CRLF}'),
        @('sep-eof', 'en', 'sep=;'),
        @('sep-lf', 'en', 'sep=;{LF}a;b{LF}'),
        @('sep-cr', 'en', 'sep=;{CR}a;b{CR}'),
        @('sep-tab', 'en', 'sep={TAB}{CRLF}a{TAB}b{CRLF}'),
        @('sep-pipe', 'en', 'sep=|{CRLF}a|b{CRLF}'),
        @('sep-two-chars', 'en', 'sep=;;{CRLF}a;b{CRLF}'),
        @('sep-quote', 'en', 'sep="{CRLF}a"b{CRLF}'),
        @('sep-quoted', 'en', '"sep=;"{CRLF}a;b{CRLF}'),
        @('sep-second-line', 'en', 'a,b{CRLF}sep=;{CRLF}c;d{CRLF}'),
        # SYLK: last, because Excel may answer with a dialog.
        @('id-quoted', 'en', '"ID",name{CRLF}1,x{CRLF}'),
        @('id-lower', 'en', 'id,name{CRLF}1,x{CRLF}'),
        @('id-prefix', 'en', 'IDENT,name{CRLF}1,x{CRLF}'),
        @('id-upper', 'en', 'ID,name{CRLF}1,x{CRLF}')
    )
    $utf8 = New-Object Text.UTF8Encoding $false
    $book = New-Book
    $first = $book.Worksheets.Item(1)
    $results = @()
    foreach ($p in $probes) {
        $name, $mode, $raw = $p
        $text = $raw.Replace('{CRLF}', "`r`n").Replace('{CR}', "`r").Replace('{LF}', "`n").Replace('{TAB}', "`t").Replace('{BOM}', [string][char]0xFEFF)
        if (-not $raw.StartsWith('{BOM}') -and $text -match '[^\x00-\x7F]') { throw "csv probe $name is not ASCII" }
        $path = Join-Path $dir "$name.csv"
        [IO.File]::WriteAllBytes($path, $utf8.GetBytes($text))
        $entry = [ordered]@{ probe = $name; open = $mode; input = $raw }
        try {
            # Through IDispatch COM passes the caller's locale, and with
            # Local = false Excel parses the csv with it: on an Italian Windows
            # a plain call splits on `;` (2026-11-25). en-US makes Local = false
            # English. InvokeMember refuses Type.Missing (DISP_E_TYPEMISMATCH),
            # so the arguments go by name, with explicit types.
            $openArgs = [object[]]@([string]$path, $true, $false, [bool]($mode -eq 'it'))
            $openNames = [string[]]@('Filename', 'ReadOnly', 'AddToMru', 'Local')
            $src = $xl.Workbooks.GetType().InvokeMember('Open', [Reflection.BindingFlags]::InvokeMethod, $null, $xl.Workbooks, $openArgs, $null, $EnUs, $openNames)
        } catch {
            $entry['refused'] = $_.Exception.Message
            $log.notes += "csv-probes: Excel refused $name`: $($_.Exception.Message)"
            $results += $entry
            continue
        }
        $sheet = $src.Worksheets.Item(1)
        if ($name -eq 'guard-en' -and $sheet.Range('B1').Value2 -ne 'b') {
            $a1 = $sheet.Range('A1').Value2
            $src.Close($false)
            throw "Excel did not split guard-en.csv on the comma: A1 is '$a1'"
        }
        $cells = @()
        foreach ($c in $sheet.UsedRange.Cells) {
            $v = $c.Value2
            if ($null -eq $v -and -not $c.HasFormula) { continue }
            $shown = if ($v -is [double]) { $v.ToString('R', [Globalization.CultureInfo]::InvariantCulture) } else { "$v" }
            $cell = [ordered]@{
                cell = $c.Address($false, $false)
                type = if ($null -eq $v) { 'Null' } else { $v.GetType().Name }
                value2 = $shown
                numberFormat = Get-NumberFormat $c
                text = $c.Text
            }
            if ($c.HasFormula) { $cell['formula'] = $c.Formula }
            $cells += $cell
        }
        $entry['cells'] = $cells
        $sheet.Copy([Type]::Missing, $book.Worksheets.Item($book.Worksheets.Count))
        $book.Worksheets.Item($book.Worksheets.Count).Name = $name
        $src.Close($false)
        $results += $entry
        Write-Host "  opened $name.csv ($($cells.Count) cells)"
    }
    if ($book.Worksheets.Count -eq 1) { throw 'Excel refused every csv probe: see the notes in the log' }
    $first.Delete()
    Save-As $book 'csv-probes.xlsx' $xlOpenXMLWorkbook
    $book.Close($false)
    $log['csvProbes'] = $results
}

# --- ods-formulas and ods-reopened (phase 6, 6.6) ---------------------------
# ods-formulas: the syntax of OpenFormula as Excel writes it, one probe per
# row of `probes` (A the id, B the formula as text, C the formula), saved in
# xlsx and ods. ods-reopened: Excel opens the ods it saved (function-names,
# formulas, ods-formulas) and saves them again in xlsx; the <f> of these
# files are the oracle of the OpenFormula parser (spec §9.3), and decide which
# Excel name a LEGACY.* or NORMDIST read from ods gets (user decision 6.6).
function Build-OdsFormulas {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'probes'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    $other = $wb.Worksheets.Add([Type]::Missing, $data); $other.Name = 'Altro foglio'
    $apostrophe = $wb.Worksheets.Add([Type]::Missing, $other); $apostrophe.Name = "It's"
    $s3 = $wb.Worksheets.Add([Type]::Missing, $apostrophe); $s3.Name = 'S3'
    foreach ($sheet in @($data, $other, $apostrophe, $s3)) {
        for ($i = 1; $i -le 3; $i++) {
            Set-Value $sheet.Cells.Item($i, 1) ($i)
            Set-Value $sheet.Cells.Item($i, 2) ($i + 3)
        }
    }
    [void]$wb.Names.Add('Rate', '=data!$A$1')
    [void]$wb.Names.Add('my.rate', '=data!$A$2')
    [void]$data.Names.Add('Local', '=data!$B$1')
    $probes = [ordered]@{
        'local-cell'        = '=A1'
        'local-area'        = '=SUM(A1:B2)'
        'absolute'          = '=$A$1+A$1+$A1'
        'other-sheet'       = '=data!A1'
        'other-sheet-area'  = '=SUM(data!A1:B2)'
        'sheet-quoted'      = '=''Altro foglio''!A1'
        'sheet-apostrophe'  = '=''It''''s''!A1'
        'sheet-3d'          = '=SUM(data:S3!A1:B2)'
        'sheet-3d-quoted'   = '=SUM(''data:Altro foglio''!A1)'
        'columns'           = '=SUM(A:B)'
        'columns-sheet'     = '=SUM(data!A:B)'
        'rows'              = '=SUM(1:2)'
        'rows-sheet'        = '=SUM(data!$1:$2)'
        'edge'              = '=XFD1048576'
        'name'              = '=Rate*2'
        'name-dot'          = '=my.rate'
        'name-local'        = '=data!Local'
        'union'             = '=SUM((data!A1,data!B1))'
        'intersection'      = '=SUM(data!A1:A2 data!A2:A3)'
        'range-op'          = '=SUM(data!A1:INDEX(data!A1:A3,2))'
        'array'             = '=SUM({1,2;3,4})'
        'array-mixed'       = '=INDEX({1,"a";TRUE,#N/A},2,2)'
        'array-negative'    = '=SUM({-1,0.5})'
        'string-quote'      = '="a""b"'
        'string-empty'      = '=""'
        'bool'              = '=TRUE'
        'bool-in-call'      = '=IF(TRUE,1,0)'
        'error'             = '=#N/A'
        'error-ref'         = '=#REF!+1'
        'error-ref-sheet'   = '=''Altro foglio''!#REF!'
        'error-ref-range'   = '=SUM(A1:#REF!)'
        'unary'             = '=-A1'
        'unary-plus'        = '=+A1'
        'unary-double'      = '=--A1'
        'power'             = '=-2^2'
        'percent'           = '=50%'
        'compare'           = '=A1<>1'
        'compare-le'        = '=A1<=1'
        'concat'            = '="a"&A1'
        'number-exponent'   = '=1E+300+1.5E-5'
        'missing-arg'       = '=IF(A1,,1)'
        'missing-last'      = '=IF(A1,1,)'
        'space'             = '=SUM( A1 , A2 )'
        'newline'           = "=1+`n2"
        'nested'            = '=ROUND(PI(),2)'
        'function-no-args'  = '=NOW()'
        'future'            = '=CONCAT("a","b")'
        'renamed'           = '=STDEV.S(A1:A3)+NORM.S.INV(0.5)'
        'let'               = '=LET(x,1,x+1)'
        'lambda'            = '=LAMBDA(x,x+1)(1)'
    }
    $row = 1
    foreach ($id in $probes.Keys) {
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $probes[$id]
        try {
            $ws.Cells.Item($row, 3).Formula2 = $probes[$id]
        } catch {
            $log.notes += "ods-formulas: Excel refused $id ($($probes[$id]))"
            Write-Warning "ods-formulas: Excel refused $id"
        }
        $row++
    }
    # A spill and its reference, and an implicit intersection.
    $ws.Range('E1').Formula2 = '=SEQUENCE(2)'
    $ws.Range('F1').Formula2 = '=SUM(E1#)'
    $ws.Range('G1').Formula2 = '=@A1:A3'
    Save-All $wb 'ods-formulas' @('xlsx', 'ods')
    $wb.Close($false)
}

function Build-OdsReopened {
    foreach ($base in 'function-names', 'formulas', 'ods-formulas') {
        $source = Join-Path $Out "$base.ods"
        if (-not (Test-Path $source)) { throw "$base.ods is missing: build $base first" }
        # UpdateLinks 0, ReadOnly: the ods stays as Excel saved it.
        $wb = $xl.Workbooks.Open($source, 0, $true)
        $wb.RemovePersonalInformation = $true
        Save-As $wb "$base-reopened.xlsx" $xlOpenXMLWorkbook
        $wb.Close($false)
    }
}

# --- ods-checklist (phase 6, 6.24) -----------------------------------------
# Not built by Excel: cellstream writes the ods of the checklist (the
# `ods_checklist` example), Excel opens each one, the log says whether it
# repaired it and what it shows, and the file Excel saves again as ods
# becomes the fixture `excel-<name>.ods` (Q18 of the phase 6 grilling).
# Everything happens in a folder without the user name, because Excel may
# write the path into the file; the copies go to $Out at the end.
$ChecklistDir = 'C:\cellstream-fixtures\checklist-ods'

# The rows of column $column of $ws from row $first down to the first empty
# label in A, as "row: text".
function Get-ColumnTexts($ws, [int] $first, [int] $column) {
    $texts = @()
    for ($row = $first; $ws.Cells.Item($row, 1).Text -ne ''; $row++) {
        $texts += "${row}: $($ws.Cells.Item($row, $column).Text)"
    }
    $texts
}

# The checks of column D of the Sheet Formulas that do not say `ok`, with
# the Formula of A.
function Get-FormulaDiffs($wb) {
    $ws = $wb.Worksheets.Item('Formulas')
    $diffs = @()
    for ($row = 2; $ws.Cells.Item($row, 1).Text -ne ''; $row++) {
        $check = $ws.Cells.Item($row, 4).Text
        if ($check -ne 'ok') { $diffs += "${row}: $($ws.Cells.Item($row, 1).Text) -> B '$($ws.Cells.Item($row, 2).Text)', D '$check'" }
    }
    $diffs
}

# The decompressed parts of the ods at $path that contain $needle, ignoring
# case: the guard against personal data before the commit.
function Find-InOds([string] $path, [string] $needle) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($path)
    try {
        $found = @()
        foreach ($entry in $zip.Entries) {
            $reader = New-Object IO.StreamReader($entry.Open())
            try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
            if ($text.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $found += $entry.FullName }
        }
        $found
    } finally { $zip.Dispose() }
}

function Build-OdsChecklist {
    # Only 01-properties keeps its personal data, as in phases 1-3: Excel
    # stamps the last author with the user name, which must be `cellstream`.
    if ($xl.UserName -ne 'cellstream') {
        throw "Excel user name is '$($xl.UserName)': set File > Options > General > User name to cellstream, with 'Always use these values regardless of sign in to Office', and rerun."
    }
    if (Test-Path $ChecklistDir) { Remove-Item $ChecklistDir -Recurse -Force }
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example ods_checklist -- $ChecklistDir
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example ods_checklist failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $results = [ordered]@{}
    foreach ($file in Get-ChildItem $ChecklistDir -Filter '*.ods' | Sort-Object Name) {
        $name = $file.Name
        Write-Host "  $name"
        $result = [ordered]@{ opened = $false; repairLogs = @() }
        # With DisplayAlerts off Excel shows no repair dialog: a repair leaves
        # its report as error*.xml in %TEMP%, and the window caption changes.
        $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
        try {
            $wb = $xl.Workbooks.Open($file.FullName)
        } catch {
            $result['refused'] = $_.Exception.Message
            $results[$name] = $result
            Write-Warning "ods-checklist: Excel refused $name"
            continue
        }
        $result.opened = $true
        foreach ($report in Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name }) {
            $result.repairLogs += [ordered]@{ file = $report.Name; text = (Get-Content $report.FullName -Raw) }
        }
        $result['caption'] = $wb.Windows.Item(1).Caption
        $result['sheets'] = @($wb.Worksheets | ForEach-Object Name)
        switch -Wildcard ($name) {
            '01-*' {
                # Through IDispatch, as in Build-Properties.
                $builtin = $wb.BuiltinDocumentProperties
                $flags = [Reflection.BindingFlags]
                $props = [ordered]@{}
                foreach ($p in 'Title', 'Subject', 'Author', 'Keywords', 'Comments', 'Last Author', 'Creation Date', 'Last Save Time') {
                    try {
                        $item = [System.__ComObject].InvokeMember('Item', $flags::GetProperty, $null, $builtin, @($p))
                        $props[$p] = "$([System.__ComObject].InvokeMember('Value', $flags::GetProperty, $null, $item, $null))"
                    } catch { $props[$p] = "(unset: $($_.Exception.InnerException.Message))" }
                }
                $result['properties'] = $props
            }
            '02-*' {
                $ws = $wb.Worksheets.Item(1)
                $result['shown'] = @(Get-ColumnTexts $ws 1 2)
                $result['formulas'] = @(for ($row = 1; $ws.Cells.Item($row, 1).Text -ne ''; $row++) {
                    $c = $ws.Cells.Item($row, 2)
                    if ($c.HasFormula) { "${row}: $($c.Formula)" }
                })
            }
            '05-*' {
                $ws = $wb.Worksheets.Item(1)
                $result['widthsPx'] = @(for ($col = 1; $col -le 10; $col++) {
                    $c = $ws.Columns.Item($col)
                    "$($ws.Cells.Item(1, $col).Text): $($c.ColumnWidth) ch, $([math]::Round($c.Width * $dpi / 72)) px, hidden $($c.Hidden)"
                })
            }
            '06-*' {
                $result['mergedA1'] = $wb.Worksheets.Item('Merged').Range('A1').MergeArea.Address($false, $false)
                $result['mergedA10'] = $wb.Worksheets.Item('Merged').Range('A10').MergeArea.Address($false, $false)
            }
            '11-*' {
                $result['diffsAtOpen'] = @(Get-FormulaDiffs $wb)
                $result['recalcAtOpen'] = $wb.Worksheets.Item('Recalc').Range('B1').Text
            }
        }
        if ($name -notlike '01-*') { $wb.RemovePersonalInformation = $true }
        $copy = Join-Path $ChecklistDir "excel-$name"
        $wb.SaveAs($copy, $xlOpenDocumentSpreadsheet)
        if ($name -like '11-*') {
            # After saving: Ctrl+Alt+F9 must not change any check.
            $xl.CalculateFull()
            $result['diffsAfterRecalc'] = @(Get-FormulaDiffs $wb)
        }
        $wb.Close($false)
        $result['personalData'] = @(Find-InOds $copy $env:USERNAME)
        if ($result.personalData.Count -gt 0) { Write-Warning "ods-checklist: '$env:USERNAME' in excel-$name ($($result.personalData -join ', '))" }
        Copy-Item $copy (Join-Path $Out "excel-$name") -Force
        Write-Host "  saved excel-$name"
        $results[$name] = $result
    }
    $log['odsChecklist'] = $results
}

# --- xlpm-probes (#575, 575.1) ---------------------------------------------
# Two questions before the canonical text loses `xlpm.` and gains `@`, `#`
# and long constants. (a) Does Excel accept a defined name `xlpm.x`, and what
# does it store for `=xlpm.x`? (b) Does an xlsx shaped like cellstream's
# output (no calcFeatures, no `cm`, no metadata.xml) with `_xlfn.SINGLE`,
# `_xlfn.ANCHORARRAY` and `_xlfn._LONGTEXT` open without repair, and as what?
# Not part of a full run. Everything goes to `xlpmProbes` in the log.
$ProbeDir = 'C:\cellstream-fixtures\xlpm-probes'

function Get-ZipText([string] $path, [string] $entryName) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($path)
    try {
        $entry = $zip.GetEntry($entryName)
        if ($null -eq $entry) { return $null }
        $reader = New-Object IO.StreamReader($entry.Open())
        try { $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $zip.Dispose() }
}

# The parts cellstream writes for a one-sheet workbook (16-let-xlpm.xlsx of
# the xlsx checklist), with $sheetData as the cells and inline-string labels.
function Write-CellstreamLikeXlsx([string] $path, [string] $sheetData, [string] $metadata, [string] $before = '', [string] $after = '', [string] $format = '') {
    $decl = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    $parts = [ordered]@{
        '[Content_Types].xml' = $decl + '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>'
        '_rels/.rels' = $decl + '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>'
        'xl/workbook.xml' = $decl + '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Probes" sheetId="1" r:id="rId1"/></sheets></workbook>'
        'xl/_rels/workbook.xml.rels' = $decl + '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>'
        'xl/styles.xml' = $decl + '<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>'
        'xl/worksheets/sheet1.xml' = $decl + '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">' + $before + '<sheetData>' + $sheetData + '</sheetData>' + $after + '</worksheet>'
    }
    if ($metadata) {
        $parts['[Content_Types].xml'] = $parts['[Content_Types].xml'].Replace('</Types>', '<Override PartName="/xl/metadata.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml"/></Types>')
        $parts['xl/_rels/workbook.xml.rels'] = $parts['xl/_rels/workbook.xml.rels'].Replace('</Relationships>', '<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata" Target="metadata.xml"/></Relationships>')
        $parts['xl/metadata.xml'] = $metadata
    }
    if ($format) {
        # The second XF, s="1", has this Number Format.
        $numFmts = '<numFmts count="1"><numFmt numFmtId="164" formatCode="' + [Security.SecurityElement]::Escape($format) + '"/></numFmts>'
        $parts['xl/styles.xml'] = $parts['xl/styles.xml'].Replace('<fonts ', "$numFmts<fonts ").Replace('<cellXfs count="1">', '<cellXfs count="2">').Replace('</cellXfs>', '<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>')
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $utf8 = New-Object Text.UTF8Encoding($false)
    $zip = [IO.Compression.ZipFile]::Open($path, 'Create')
    try {
        foreach ($name in $parts.Keys) {
            $w = New-Object IO.StreamWriter($zip.CreateEntry($name).Open(), $utf8)
            try { $w.Write($parts[$name]) } finally { $w.Dispose() }
        }
    } finally { $zip.Dispose() }
}

# Formula, Formula2 and Text of each cell in $addresses.
function Get-CellReport($ws, [string[]] $addresses) {
    $report = [ordered]@{}
    foreach ($a in $addresses) {
        $c = $ws.Range($a)
        $report[$a] = "HasFormula $($c.HasFormula), Formula '$($c.Formula)', Formula2 '$($c.Formula2)', Text '$($c.Text)'"
    }
    $report
}

function Build-XlpmProbes {
    if (Test-Path $ProbeDir) { Remove-Item $ProbeDir -Recurse -Force }
    New-Item -ItemType Directory $ProbeDir | Out-Null
    $result = [ordered]@{}

    # (a) Names typed into Excel.
    $a = [ordered]@{ names = [ordered]@{}; formulas = [ordered]@{} }
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1)
    foreach ($n in 'xlpm.x', '_xlpm.x', 'xlpm.', 'plain.x') {
        try { [void]$wb.Names.Add($n, '=1'); $a.names[$n] = 'accepted' } catch { $a.names[$n] = "refused: $($_.Exception.Message)" }
    }
    $a['namesInWorkbook'] = @($wb.Names | ForEach-Object { "$($_.Name) $($_.RefersTo)" })
    $typed = [ordered]@{
        A1 = '=xlpm.x'; A2 = '=_xlpm.x'; A3 = '=xlpm.x(1)'; A4 = '=LET(xlpm.x,1,xlpm.x+1)'
        A5 = '=LET(x,1,x+1)'; A6 = '=LAMBDA(xlpm.y,xlpm.y+1)(2)'; A7 = '=plain.x'
    }
    foreach ($addr in $typed.Keys) {
        try { $ws.Range($addr).Formula2 = $typed[$addr]; $a.formulas[$addr] = "typed '$($typed[$addr])'" } catch { $a.formulas[$addr] = "refused '$($typed[$addr])': $($_.Exception.Message)" }
    }
    $xl.CalculateFull()
    $a['cells'] = Get-CellReport $ws @($typed.Keys)
    $wb.RemovePersonalInformation = $true
    $path = Join-Path $ProbeDir 'xlpm-names.xlsx'
    $wb.SaveAs($path, $xlOpenXMLWorkbook)
    $wb.Close($false)
    $a['workbookXml'] = Get-ZipText $path 'xl/workbook.xml'
    $a['sheetXml'] = Get-ZipText $path 'xl/worksheets/sheet1.xml'
    $result['a'] = $a

    # (b) An xlsx as cellstream would write it, opened by Excel.
    $long = 'a' * 255
    $cells = [ordered]@{
        B1 = '_xlfn.SINGLE(D1:D3)'; B2 = 'SUM(_xlfn.SINGLE(D1:D3))'; B3 = '_xlfn.SINGLE(D1:D3)+1'
        B4 = '_xlfn.ANCHORARRAY(E1)'; B5 = 'SUM(_xlfn.ANCHORARRAY(E1))'
        B6 = "_xlfn._LONGTEXT(`"$long`",`"b`")"; B7 = 'LEN(B6)'; B8 = "_xlfn._LONGTEXT(`"$long`",`"$long`",`"c`")"; B9 = 'LEN(B8)'
    }
    $rows = ''
    for ($r = 1; $r -le 9; $r++) {
        $row = "<c r=`"B$r`"><f>$($cells["B$r"])</f></c>"
        if ($r -le 3) { $row += "<c r=`"D$r`"><v>$r</v></c>" }
        if ($r -eq 1) { $row += '<c r="E1"><v>5</v></c>' }
        $rows += "<row r=`"$r`">$row</row>"
    }
    $source = Join-Path $ProbeDir 'dynamic-forms.xlsx'
    Write-CellstreamLikeXlsx $source $rows
    $b = [ordered]@{ written = $cells; opened = $false; repairLogs = @() }
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    try { $wb = $xl.Workbooks.Open($source) } catch { $b['refused'] = $_.Exception.Message; $result['b'] = $b; $log['xlpmProbes'] = $result; return }
    $b.opened = $true
    foreach ($report in Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name }) {
        $b.repairLogs += [ordered]@{ file = $report.Name; text = (Get-Content $report.FullName -Raw) }
    }
    $b['caption'] = $wb.Windows.Item(1).Caption
    $ws = $wb.Worksheets.Item(1)
    $b['atOpen'] = Get-CellReport $ws @($cells.Keys)
    $xl.CalculateFull()
    $b['afterRecalc'] = Get-CellReport $ws @($cells.Keys)
    $wb.RemovePersonalInformation = $true
    $copy = Join-Path $ProbeDir 'excel-dynamic-forms.xlsx'
    $wb.SaveAs($copy, $xlOpenXMLWorkbook)
    $wb.Close($false)
    $b['savedWorkbookXml'] = Get-ZipText $copy 'xl/workbook.xml'
    $b['savedSheetXml'] = Get-ZipText $copy 'xl/worksheets/sheet1.xml'
    $b['savedMetadata'] = Get-ZipText $copy 'xl/metadata.xml'
    $result['b'] = $b
    $log['xlpmProbes'] = $result
    foreach ($f in 'xlpm-names.xlsx', 'dynamic-forms.xlsx', 'excel-dynamic-forms.xlsx') {
        Copy-Item (Join-Path $ProbeDir $f) (Join-Path $Out "xlpm-probes-$f") -Force
    }
}

# --- spill-probes (#523 8.16) ----------------------------------------------
# `#` as an operand of `:`, `,` and the intersection: the parser takes
# `_xlfn.ANCHORARRAY` there only if it is a function that returns a
# reference. (a) What does Excel store for these Formulas typed in? (b) Does
# an xlsx shaped like cellstream's output with `_xlfn.ANCHORARRAY(E1):F5`
# and the like open without repair, and as what? E1 spills SEQUENCE(3).
# Not part of a full run. Everything goes to `spillProbes` in the log.
$SpillDir = 'C:\cellstream-fixtures\spill-probes'

function Build-SpillProbes {
    if (Test-Path $SpillDir) { Remove-Item $SpillDir -Recurse -Force }
    New-Item -ItemType Directory $SpillDir | Out-Null
    $result = [ordered]@{}

    # (a) Typed into Excel.
    $typed = [ordered]@{
        B1 = '=SUM(E1#:F5)'; B2 = '=SUM(D1:E1#)'; B3 = '=SUM((E1#,D1))'; B4 = '=SUM(E1# E2:F2)'
        B5 = '=SUM(E1#:E1#)'; B6 = '=SUM((E1#):F5)'; B7 = '=ROWS(E1#:F5)'; B8 = '=SUM(INDEX(E1#,1):F5)'
    }
    $a = [ordered]@{ formulas = [ordered]@{} }
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1)
    $ws.Range('E1').Formula2 = '=SEQUENCE(3)'
    $ws.Range('D1').Value2 = 10
    foreach ($addr in $typed.Keys) {
        try { $ws.Range($addr).Formula2 = $typed[$addr]; $a.formulas[$addr] = "typed '$($typed[$addr])'" } catch { $a.formulas[$addr] = "refused '$($typed[$addr])': $($_.Exception.Message)" }
    }
    $xl.CalculateFull()
    $a['cells'] = Get-CellReport $ws @($typed.Keys)
    $wb.RemovePersonalInformation = $true
    $path = Join-Path $SpillDir 'typed.xlsx'
    $wb.SaveAs($path, $xlOpenXMLWorkbook)
    $wb.Close($false)
    $a['sheetXml'] = Get-ZipText $path 'xl/worksheets/sheet1.xml'
    $result['a'] = $a

    # (b) As cellstream writes them, with E1:E3 = 1, 2, 3 as plain values.
    $cells = [ordered]@{
        B1 = 'SUM(_xlfn.ANCHORARRAY(E1):F5)'; B2 = 'SUM(D1:_xlfn.ANCHORARRAY(E1))'; B3 = 'SUM((D1,_xlfn.ANCHORARRAY(E1)))'
        B4 = 'SUM(_xlfn.ANCHORARRAY(E1) E2:F2)'; B5 = 'SUM((_xlfn.ANCHORARRAY(E1)):F5)'
    }
    $rows = ''
    for ($r = 1; $r -le 5; $r++) {
        $row = "<c r=`"B$r`"><f>$($cells["B$r"])</f></c>"
        if ($r -eq 1) { $row += '<c r="D1"><v>10</v></c>' }
        if ($r -le 3) { $row += "<c r=`"E$r`"><v>$r</v></c>" }
        $rows += "<row r=`"$r`">$row</row>"
    }
    $source = Join-Path $SpillDir 'written.xlsx'
    Write-CellstreamLikeXlsx $source $rows
    $b = [ordered]@{ written = $cells; opened = $false; repairLogs = @() }
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    try { $wb = $xl.Workbooks.Open($source) } catch { $b['refused'] = $_.Exception.Message; $result['b'] = $b; $log['spillProbes'] = $result; return }
    $b.opened = $true
    foreach ($report in Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name }) {
        $b.repairLogs += [ordered]@{ file = $report.Name; text = (Get-Content $report.FullName -Raw) }
    }
    $b['caption'] = $wb.Windows.Item(1).Caption
    $ws = $wb.Worksheets.Item(1)
    $b['atOpen'] = Get-CellReport $ws @($cells.Keys)
    $xl.CalculateFull()
    $b['afterRecalc'] = Get-CellReport $ws @($cells.Keys)
    $wb.RemovePersonalInformation = $true
    $copy = Join-Path $SpillDir 'excel-written.xlsx'
    $wb.SaveAs($copy, $xlOpenXMLWorkbook)
    $wb.Close($false)
    $b['savedSheetXml'] = Get-ZipText $copy 'xl/worksheets/sheet1.xml'
    $result['b'] = $b
    $log['spillProbes'] = $result
    foreach ($f in 'typed.xlsx', 'written.xlsx', 'excel-written.xlsx') {
        Copy-Item (Join-Path $SpillDir $f) (Join-Path $Out "spill-probes-$f") -Force
    }
}

# --- limits (#792 10.9 R16) ------------------------------------------------
# What Excel does not open, or changes, at the limits the writers keep: the
# files go to limits/ and the answers to `limits` in the log. The tests of
# the writers read both.

# `<c>` of a Formula that Excel has no Cached Result for.
function Get-FormulaRow([string] $formula) { '<row r="1"><c r="A1"><f>' + [Security.SecurityElement]::Escape($formula) + '</f></c></row>' }

# $item joined by $join, then $pad to exactly $length characters.
function Get-LongFormula([string] $item, [string] $join, [int] $length, [string] $pad) {
    $text = $item
    while ($text.Length + $join.Length + $item.Length + $pad.Length + 3 -le $length) { $text += $join + $item }
    $text + $join + '"' + ($pad * ($length - $text.Length - $join.Length - 2)) + '"'
}

function Write-FormulaOds([string] $path, [string] $formula) {
    $mime = 'application/vnd.oasis.opendocument.spreadsheet'
    $ns = 'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"'
    $parts = [ordered]@{
        'mimetype' = $mime
        'META-INF/manifest.xml' = '<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.4"><manifest:file-entry manifest:full-path="/" manifest:media-type="' + $mime + '"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>'
        'content.xml' = '<?xml version="1.0" encoding="UTF-8"?><office:document-content ' + $ns + ' office:version="1.4"><office:body><office:spreadsheet><table:table table:name="Probes"><table:table-column/><table:table-row><table:table-cell table:formula="of:=' + [Security.SecurityElement]::Escape($formula) + '" office:value-type="float" office:value="7"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>'
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $utf8 = New-Object Text.UTF8Encoding($false)
    $zip = [IO.Compression.ZipFile]::Open($path, 'Create')
    try {
        foreach ($name in $parts.Keys) {
            $w = New-Object IO.StreamWriter($zip.CreateEntry($name, 'NoCompression').Open(), $utf8)
            try { $w.Write($parts[$name]) } finally { $w.Dispose() }
        }
    } finally { $zip.Dispose() }
}

function Get-NumberFormatEnUs($cell) {
    $cell.GetType().InvokeMember('NumberFormat', [Reflection.BindingFlags]::GetProperty, $null, $cell, $null, $null, $EnUs, $null)
}

function Build-Limits {
    $dir = Join-Path $Out 'limits'
    if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
    New-Item -ItemType Directory $dir | Out-Null
    $files = [ordered]@{}

    # <f> of 8,192 and 8,193 characters: with the `_xlfn.` prefixes, and
    # counted before the `_x005F_` escape (R4).
    foreach ($n in 8192, 8193) {
        Write-CellstreamLikeXlsx (Join-Path $dir "prefixed-$n.xlsx") (Get-FormulaRow (Get-LongFormula '_xlfn.CONCAT("abcdefg")' '&' $n 'a'))
        $escaped = Get-LongFormula ('"' + ('_x0041_' * 36) + '"') '&' $n 'a'
        Write-CellstreamLikeXlsx (Join-Path $dir "escaped-$n.xlsx") (Get-FormulaRow $escaped).Replace('_x0041_', '_x005F_x0041_')
    }
    # In ods, where Excel stops one character earlier.
    foreach ($n in 8191, 8192, 8193) {
        Write-FormulaOds (Join-Path $dir "formula-$n.ods") (Get-LongFormula ('"' + ('x' * 100) + '"') '&' $n 'a')
    }
    $merge = '<mergeCells count="1"><mergeCell ref="A1:B2"/></mergeCells>'
    $text = '<row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>'
    Write-CellstreamLikeXlsx (Join-Path $dir 'merge-before.xlsx') $text '' -before $merge
    Write-CellstreamLikeXlsx (Join-Path $dir 'merge-after.xlsx') $text '' -after $merge

    # The numbers of a condition around what `excel_holds` takes: one xlsx
    # each, since Excel refuses the whole file.
    $numbers = '9.99999999999999999E+307', '-9.99999999999999E+307', '1E+308', '-1E+308', '0.1E+309', '0.1E+308', '10E+307',
        '0.00000000000000000000001E+330', '1E-309', '10E-310', '1E-310', '0E+308', '0E+309', '0E-308', '0E-310',
        '1E+00000000000000000000001', '1E+999999999999999999999'
    for ($i = 0; $i -lt $numbers.Count; $i++) {
        Write-CellstreamLikeXlsx (Join-Path $dir "condition-$i.xlsx") '<row r="1"><c r="A1" s="1"><v>1</v></c></row>' '' -format "[<=$($numbers[$i])]0;0"
    }

    foreach ($file in Get-ChildItem $dir | Sort-Object Name) {
        $entry = [ordered]@{ opened = $false }
        try {
            $wb = $xl.Workbooks.Open($file.FullName, 0, $true)
            $ws = $wb.Worksheets.Item(1)
            $c = $ws.Range('A1')
            $entry.opened = $true
            $entry['hasFormula'] = [bool]$c.HasFormula
            if ($file.Name -like 'condition-*') {
                $entry['number'] = $numbers[[int]($file.BaseName -replace 'condition-')]
                $entry['numberFormat'] = Get-NumberFormatEnUs $c
            }
            if ($file.Name -like 'merge-*') { $entry['merged'] = $c.MergeArea.Address($false, $false) }
            $wb.Close($false)
        } catch {
            if ($file.Name -like 'condition-*') { $entry['number'] = $numbers[[int]($file.BaseName -replace 'condition-')] }
        }
        $files[$file.Name] = $entry
    }

    # The same numbers in an xls: Excel saves a text of the same length as
    # each format, and the bytes are then changed.
    $wb = New-Book; $wb.CheckCompatibility = $false
    $ws = $wb.Worksheets.Item(1)
    $placeholders = @()
    for ($i = 0; $i -lt $numbers.Count; $i++) {
        $format = "[<=$($numbers[$i])]0;0"
        $placeholders += '"' + ([string][char](97 + $i) * ($format.Length - 3)) + '"0'
        $c = $ws.Cells.Item($i + 1, 1)
        Set-Value $c 1
        Set-NumberFormat $c $placeholders[$i]
    }
    $path = Join-Path $dir 'conditions.xls'
    $wb.SaveAs($path, $xlExcel8)
    $wb.Close($false)
    $latin = [Text.Encoding]::GetEncoding(28591)
    $bytes = $latin.GetString([IO.File]::ReadAllBytes($path))
    for ($i = 0; $i -lt $numbers.Count; $i++) {
        $found = [regex]::Matches($bytes, [regex]::Escape($placeholders[$i])).Count
        if ($found -ne 1) { throw "conditions.xls: $($placeholders[$i]) found $found times" }
        $bytes = $bytes.Replace($placeholders[$i], "[<=$($numbers[$i])]0;0")
    }
    [IO.File]::WriteAllBytes($path, $latin.GetBytes($bytes))
    $entry = [ordered]@{ opened = $false; formats = [ordered]@{} }
    $wb = $xl.Workbooks.Open($path, 0, $true)
    $entry.opened = $true
    $ws = $wb.Worksheets.Item(1)
    for ($i = 0; $i -lt $numbers.Count; $i++) { $entry.formats[$numbers[$i]] = Get-NumberFormatEnUs $ws.Cells.Item($i + 1, 1) }
    $wb.Close($false)
    $files['conditions.xls'] = $entry

    # CONCAT with 30 and 31 arguments, 31 and 32 `cparams` with the name.
    $wb = New-Book; $wb.CheckCompatibility = $false
    $ws = $wb.Worksheets.Item(1)
    $entry = [ordered]@{ typed = [ordered]@{} }
    foreach ($n in 30, 31) {
        $c = $ws.Cells.Item($n - 29, 1)
        try { $c.Formula = '=CONCAT(' + ((1..$n) -join ',') + ')'; $entry.typed["$n"] = 'accepted' } catch { $entry.typed["$n"] = 'refused' }
    }
    $path = Join-Path $dir 'concat.xls'
    $wb.SaveAs($path, $xlExcel8)
    $wb.Close($false)
    $wb = $xl.Workbooks.Open($path, 0, $true)
    $entry['reopened'] = Get-CellReport $wb.Worksheets.Item(1) @('A1', 'A2')
    $wb.Close($false)
    $files['concat.xls'] = $entry

    $log['limits'] = $files
}

# --- sheet-kinds (#738 9.1) ------------------------------------------------
# The tab order of every kind of sheet (spec §6 SheetKind, #736 Q14):
# worksheet, chartsheet, dialog sheet, Excel 4 macro sheet, worksheet; in
# xls also a VB module. The log keeps the workbook.xml of the xlsx; an xlsx
# that does not keep the macro sheet as such is saved again as xlsm.
$xlWorksheet = -4167; $xlChart = -4109; $xlDialogSheet = -4116; $xlExcel4MacroSheet = 3
function Build-SheetKinds {
    $result = [ordered]@{}
    foreach ($fmt in 'xlsx', 'xls') {
        $wb = New-Book
        $w1 = $wb.Worksheets.Item(1); $w1.Name = 'work1'
        Set-Value $w1.Range('A1') 1; Set-Value $w1.Range('A2') 2; Set-Value $w1.Range('A3') 3
        $prev = $w1
        foreach ($kind in @(@('chart', $xlChart), @('dialog', $xlDialogSheet), @('macro4', $xlExcel4MacroSheet), @('work2', $xlWorksheet))) {
            $s = $wb.Sheets.Add([Type]::Missing, $prev, 1, $kind[1]); $s.Name = $kind[0]; $prev = $s
        }
        # Sheets.Add puts the chartsheet before work1 even with After.
        $w1.Move($wb.Sheets.Item(1))
        $wb.Sheets.Item('chart').SetSourceData($w1.Range('A1:A3'))
        Set-Value $wb.Sheets.Item('macro4').Range('A1') ('macro sheet')
        Set-Value $wb.Sheets.Item('work2').Range('A1') ('work2')
        if ($fmt -eq 'xls') {
            try {
                $module = $wb.VBProject.VBComponents.Add(1)
                $module.Name = 'Module1'
                $module.CodeModule.AddFromString("Sub Hello()`r`n    MsgBox ""hello""`r`nEnd Sub")
            } catch { $result['vbModule'] = "skipped: $($_.Exception.Message)" }
        }
        Add-Type -AssemblyName Microsoft.VisualBasic
        $result["$fmt-tabs"] = @($wb.Sheets | ForEach-Object { "$($_.Name) $([Microsoft.VisualBasic.Information]::TypeName($_))" })
        $w1.Activate()
        Save-All $wb 'sheet-kinds' @($fmt)
        # Excel locks the file it saved last: the xlsm, kept only if needed, frees the xlsx.
        if ($fmt -eq 'xlsx') { Save-As $wb 'sheet-kinds.xlsm' $xlOpenXMLWorkbookMacroEnabled }
        $wb.Close($false)
        if ($fmt -eq 'xlsx') {
            foreach ($ext in 'xlsx', 'xlsm') {
                $file = Join-Path $Out "sheet-kinds.$ext"
                $result["$ext-workbookXml"] = Get-ZipText $file 'xl/workbook.xml'
                $result["$ext-workbookRels"] = Get-ZipText $file 'xl/_rels/workbook.xml.rels'
            }
            if ($result['xlsx-workbookRels'] -match 'xlMacrosheet') { Remove-Item (Join-Path $Out 'sheet-kinds.xlsm') }
        }
    }
    $log['sheetKinds'] = $result
}

# --- whole-grid (#738 9.1, #265) -------------------------------------------
# What Excel stores and shows in xls for areas that cover whole rows and
# whole columns at once. Typed into a workbook reopened from xls, so that the
# grid is 256 x 65536 (compatibility mode). Row N of sheet `probes` is probe N.
function Build-WholeGrid {
    $probes = @(
        '=A:IV', '=1:65536', '=$A:$IV', '=$1:$65536', '=A:$IV', '=$1:65536',
        '=data!A:IV', '=data!1:65536', '=ROWS(data!A:IV)', '=SUM(data!A:IV)', '=SUM(data!1:65536)',
        '=data!A:A', '=data!1:1', '=data!A1:IV65536', '=data!$A$1:$IV$65536'
    )
    $wb = New-Book
    $wb.Worksheets.Item(1).Name = 'data'
    Set-Value $wb.Worksheets.Item(1).Range('B2') 5
    $p = $wb.Worksheets.Add([Type]::Missing, $wb.Worksheets.Item(1)); $p.Name = 'probes'
    Save-As $wb 'whole-grid.xls' $xlExcel8
    $wb.Close($false)

    $path = Join-Path $Out 'whole-grid.xls'
    $wb = $xl.Workbooks.Open($path)
    $result = [ordered]@{ rows = $wb.Worksheets.Item(1).Rows.Count; columns = $wb.Worksheets.Item(1).Columns.Count; typed = [ordered]@{} }
    $ws = $wb.Worksheets.Item('probes')
    $addresses = @()
    for ($i = 0; $i -lt $probes.Count; $i++) {
        $a = "A$($i + 1)"; $addresses += $a
        try { $ws.Range($a).Formula = $probes[$i]; $result.typed[$a] = "typed '$($probes[$i])'" } catch { $result.typed[$a] = "refused '$($probes[$i])': $($_.Exception.Message)" }
    }
    $xl.CalculateFull()
    $result['typedCells'] = Get-CellReport $ws $addresses
    $wb.Save()
    $wb.Close($false)

    $wb = $xl.Workbooks.Open($path)
    $result['reopenedCells'] = Get-CellReport $wb.Worksheets.Item('probes') $addresses
    $wb.Close($false)
    $log['wholeGrid'] = $result
}

# --- reference-operators (#792 10.1b, #366) --------------------------------
# Which of the union and the intersection binds tighter, on K1:K3 = 1, 10,
# 100, and a Bool in a constant array (#615). The log keeps what Excel shows.
function Build-ReferenceOperators {
    $formulas = @(
        '=SUM((K1:K3,K1:K2 K2:K3))', '=SUM(((K1:K3,K1:K2) K2:K3))',
        '=SUM((K1:K2 K2:K3,K1:K3))', '=SUM((K1:K3,(K1:K2 K2:K3)))', '={TRUE,0}'
    )
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'operators'
    Set-Value $ws.Range('K1') 1; Set-Value $ws.Range('K2') 10; Set-Value $ws.Range('K3') 100
    for ($i = 1; $i -le $formulas.Count; $i++) { $ws.Range("A$i").Formula2 = $formulas[$i - 1] }
    $xl.CalculateFull()
    $log['referenceOperators'] = Get-CellReport $ws @(1..$formulas.Count | ForEach-Object { "A$_" })
    Save-All $wb 'reference-operators' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- sheet-names (#792 10.4b, #601) ----------------------------------------
# Which names Excel takes for the same Sheet. Row N of sheet `names`: two
# names in A and B, and in C whether Excel refuses B in a workbook that has A.
# Every name starts with N, and those that Excel accepts stay as Sheets.
function Build-SheetNames {
    $pairs = @(
        @('é', 'É'), @('Straße', 'STRASSE'), @('Straße', 'STRAẞE'), @('ﬁn', 'FIN'), @('ŉ', 'ʼN'), @('ΐ', "Ϊ$([char]0x301)"),
        @('Σ', 'ς'), @('σ', 'ς'), @('Ǆ', 'ǅ'), @('ǆ', 'ǅ'),
        @('ı', 'I'), @('ı', 'i'), @('İ', 'i'), @('İ', 'I'), @('İ', 'ı'), @('İ', "i$([char]0x307)"),
        @('k', [string][char]0x212A), @('å', [string][char]0x212B), @('ω', [string][char]0x2126), @('S', 'ſ'),
        @([string][char]0xB5, [string][char]0x3BC), @([string][char]0xB5, [string][char]0x39C),
        @('Β', 'ϐ'), @('Θ', 'ϑ'), @('Θ', 'ϴ'), @('Ε', 'ϵ'), @([string][char]0x1FBE, [string][char]0x399), @('ᾳ', 'ᾼ'), @('Ⅷ', 'ⅷ'),
        @([string][char]0xE9, "e$([char]0x301)"), @('A', 'Ａ'), @('Ａ', 'ａ'), @('あ', 'ア'),
        @('а', 'А'), @([string][char]0x10D0, [string][char]0x1C90), @([string][char]0x13A0, [string][char]0xAB70),
        @([string][char]0x261, [string][char]0xA7AC), @([char]::ConvertFromUtf32(0x10428), [char]::ConvertFromUtf32(0x10400))
    )
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'names'
    $row = 0
    foreach ($pair in $pairs) {
        $row++
        $last = $wb.Worksheets.Item($wb.Worksheets.Count)
        $first = $wb.Worksheets.Add([Type]::Missing, $last); $first.Name = "$row $($pair[0])"
        $second = $wb.Worksheets.Add([Type]::Missing, $first)
        $same = $false
        try { $second.Name = "$row $($pair[1])" } catch { $same = $true }
        if ($same) {
            # Refused for the other Sheet, not for its characters.
            $first.Name = 'free'; $second.Name = "$row $($pair[1])"; $second.Delete() | Out-Null
            $first.Name = "$row $($pair[0])"
        }
        Set-Value $ws.Cells.Item($row, 1) "$row $($pair[0])"
        Set-Value $ws.Cells.Item($row, 2) "$row $($pair[1])"
        Set-Value $ws.Cells.Item($row, 3) $same
    }
    Save-All $wb 'sheet-names' @('xlsx')
    $wb.Close($false)
}

# --- empty-string (#792 10.4d, #74) ----------------------------------------
# An empty String in A1 (the value of ="", pasted), nothing in A2, and in B
# what ISBLANK says of them. The log keeps what it says in the reopened files.
function Build-EmptyString {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'empty'
    $ws.Range('A1').Formula = '=""'
    [void]$ws.Range('A1').Copy(); [void]$ws.Range('A1').PasteSpecial($xlPasteValues)
    $ws.Range('B1').Formula = '=ISBLANK(A1)'; $ws.Range('B2').Formula = '=ISBLANK(A2)'
    Save-All $wb 'empty-string' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    $result = [ordered]@{}
    foreach ($f in 'xlsx', 'ods', 'xls') {
        $wb = $xl.Workbooks.Open((Join-Path $Out "empty-string.$f"))
        $xl.CalculateFull()
        $ws = $wb.Worksheets.Item(1)
        $result[$f] = "ISBLANK(A1) $($ws.Range('B1').Value2), ISBLANK(A2) $($ws.Range('B2').Value2)"
        $wb.Close($false)
    }
    $log['emptyString'] = $result
    # Not saved by Excel and not rebuilt here (README): a LabelSst to an empty
    # entry of the SST, with 7 and with 0 as the versions of the BOF.
    $versions = [ordered]@{}
    foreach ($f in 'empty-sst-bof7', 'empty-sst-bof0') {
        try {
            $wb = $xl.Workbooks.Open((Join-Path $Out "$f.xls"))
            $xl.CalculateFull()
            $ws = $wb.Worksheets.Item(1)
            $versions[$f] = "ISBLANK(A1) $($ws.Range('B1').Value2), C1 '$($ws.Range('C1').Text)'"
            $wb.Close($false)
        } catch { $versions[$f] = "not opened: $($_.Exception.Message)" }
    }
    $log['emptySstEntry'] = $versions
}

# --- external-links (#792 10.7g, #174) --------------------------------------
# References to a Workbook that cannot be reached: an xlsx with its
# externalLink part, without and with the cache of the values of the other
# Workbook. Excel opens both and saves the first one as xlsx, xls and ods.
function Set-ZipText([string] $path, [string] $entryName, [string] $text) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::Open($path, 'Update')
    try {
        $entry = $zip.GetEntry($entryName)
        if ($null -ne $entry) { $entry.Delete() }
        $writer = New-Object IO.StreamWriter($zip.CreateEntry($entryName).Open(), (New-Object Text.UTF8Encoding($false)))
        try { $writer.Write($text) } finally { $writer.Dispose() }
    } finally { $zip.Dispose() }
}

function Build-ExternalLinks {
    $decl = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    $main = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'
    $rels = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships'
    $row = '<row r="1"><c r="A1"><f>[1]Dati!A1</f><v>42</v></c><c r="B1"><f>[1]Dati!A1+1</f><v>42</v></c><c r="C1"><f>[1]!Nome</f><v>42</v></c></row>'
    $caches = [ordered]@{
        'external-links'       = ''
        'external-links-cache' = '<sheetDataSet><sheetData sheetId="0"><row r="1"><cell r="A1"><v>7</v></cell></row></sheetData></sheetDataSet>'
    }
    $result = [ordered]@{}
    $ask = $xl.AskToUpdateLinks
    $xl.AskToUpdateLinks = $false
    foreach ($name in $caches.Keys) {
        $path = Join-Path $Out "$name.xlsx"
        if (Test-Path $path) { Remove-Item $path -Force }
        Write-CellstreamLikeXlsx $path $row ''
        Set-ZipText $path 'xl/workbook.xml' ((Get-ZipText $path 'xl/workbook.xml').Replace('</sheets>', '</sheets><externalReferences><externalReference r:id="rId5"/></externalReferences>'))
        Set-ZipText $path 'xl/_rels/workbook.xml.rels' ((Get-ZipText $path 'xl/_rels/workbook.xml.rels').Replace('</Relationships>', "<Relationship Id=`"rId5`" Type=`"$rels/externalLink`" Target=`"externalLinks/externalLink1.xml`"/></Relationships>"))
        Set-ZipText $path '[Content_Types].xml' ((Get-ZipText $path '[Content_Types].xml').Replace('</Types>', '<Override PartName="/xl/externalLinks/externalLink1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml"/></Types>'))
        Set-ZipText $path 'xl/externalLinks/externalLink1.xml' "$decl<externalLink xmlns=`"$main`"><externalBook xmlns:r=`"$rels`" r:id=`"rId1`"><sheetNames><sheetName val=`"Dati`"/></sheetNames>$($caches[$name])</externalBook></externalLink>"
        Set-ZipText $path 'xl/externalLinks/_rels/externalLink1.xml.rels' "$decl<Relationships xmlns=`"http://schemas.openxmlformats.org/package/2006/relationships`"><Relationship Id=`"rId1`" Type=`"$rels/externalLinkPath`" Target=`"file:///C:/cartella/Altro%20file.xlsx`" TargetMode=`"External`"/></Relationships>"
        $wb = $xl.Workbooks.Open($path, 0)
        $result[$name] = Get-CellReport $wb.Worksheets.Item(1) @('A1', 'B1', 'C1')
        if ($name -eq 'external-links') {
            $wb.RemovePersonalInformation = $true
            Save-All $wb 'external-links-resaved' @('xlsx', 'ods', 'xls')
        }
        $wb.Close($false)
    }
    $xl.AskToUpdateLinks = $ask
    $log['externalLinks'] = $result
}

# --- active-sheet (#827 11.11 R24) ------------------------------------------
# The files of active-sheet/ are not saved by Excel and never rewritten: Excel
# opens them, and the log says which Sheet it shows, or that it refuses one.
function Build-ActiveSheet {
    $result = [ordered]@{}
    foreach ($f in Get-ChildItem (Join-Path $Out 'active-sheet') -File | Sort-Object Name) {
        try { $wb = $xl.Workbooks.Open($f.FullName, 0, $true) }
        catch { $result[$f.Name] = [ordered]@{ refused = $_.Exception.Message }; continue }
        $result[$f.Name] = [ordered]@{ active = $wb.ActiveSheet.Name }
        $wb.Close($false)
    }
    $log['activeSheet'] = $result
}

# --- corpus-probes (#792 10.3c, 10.3d) --------------------------------------
# Two files of the corpus, so only in the log: Excel asks the password of one
# and opens the other, whose ColInfo come after the data.
function Build-CorpusProbes {
    $corpus = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..\corpus\files')).Path
    $result = [ordered]@{}
    $encrypted = Join-Path $corpus 'readxl\tests\testthat\sheets\encryptSHA512.xlsx'
    if (-not (Test-Path $encrypted)) { throw "missing $encrypted (cargo xtask corpus fetch)" }
    try {
        $wb = $xl.Workbooks.Open($encrypted, 0, $true, $Missing, 'wrong')
        $result['encryptSHA512.xlsx'] = 'opened with a wrong password'
        $wb.Close($false)
    } catch { $result['encryptSHA512.xlsx'] = "with a wrong password: $($_.Exception.Message)" }
    $wb = $xl.Workbooks.Open((Join-Path $corpus 'poi\test-data\spreadsheet\53984.xls'), 0, $true)
    $ws = $wb.Worksheets.Item(1)
    $widths = @(1..8 | ForEach-Object { $ws.Columns.Item($_).ColumnWidth }) -join ' '
    $result['53984.xls'] = "opened: $($wb.Worksheets.Count) sheet(s), used range $($ws.UsedRange.Address($false, $false)), widths of A:H $widths"
    $wb.Close($false)
    $log['corpusProbes'] = $result
}

# --- repeated-cells (#792 10.3d, #273) --------------------------------------
# Which Cell Excel keeps when an xls, not written by Excel, holds two at one
# place or has them out of order. Excel saves a Workbook, the row or column of
# some Cell records is changed in its bytes, and Excel opens the result
# (`repeated-cells.xls`) and saves it as xlsx.
function Build-RepeatedCells {
    $red = 0x0000FF; $yellow = 0x00FFFF; $green = 0x00FF00; $blue = 0xFF0000
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'repeated'
    # Address, colour, content.
    $cells = @(
        @('A1', $red, $null), @('C1', $yellow, $null),
        @('A2', $red, $null), @('C2', $yellow, 'second'),
        @('A3', $red, 'first'), @('C3', $yellow, $null),
        @('A4', $red, 'first'), @('C4', $yellow, 'second'),
        @('A5', $red, 1), @('C5', $yellow, '=1+1'),
        @('A6', $red, '=1+1'), @('C6', $yellow, 1),
        @('A7', $red, '="a"&"b"'), @('C7', $yellow, 'second'),
        @('A8', $red, 'first'), @('C8', $yellow, '="a"&"b"'),
        @('A9', $red, $null), @('C9', $yellow, $null), @('D9', $green, $null), @('E9', $blue, $null),
        @('A10', $red, 'first'), @('C10', $yellow, 1), @('D10', $green, 2), @('E10', $blue, 3),
        @('A11', $red, $null), @('C11', $yellow, $null), @('E11', $green, $null),
        @('A12', $red, 'row 12'), @('A13', $yellow, 'row 13'),
        @('A14', $red, $null), @('A15', $green, 'between'), @('A16', $yellow, $null),
        @('A17', $red, $null), @('A18', $green, 'between'), @('A19', $yellow, 'late'),
        @('A20', $red, 'early'), @('A21', $green, 'between'), @('A22', $yellow, 'late'),
        # A MulRk and a MulBlank, moved to A:C, whose second entry is taken.
        @('B23', $yellow, 'taken'), @('D23', $red, 1), @('E23', $green, 2), @('F23', $blue, 3),
        @('B24', $yellow, 'taken'), @('D24', $red, $null), @('E24', $green, $null), @('F24', $blue, $null)
    )
    foreach ($cell in $cells) {
        $range = $ws.Range($cell[0]); $range.Interior.Color = $cell[1]
        if ($null -ne $cell[2]) { $range.Formula = [string]$cell[2] }
    }
    Save-As $wb 'repeated-cells.xls' $xlExcel8
    $wb.Close($false)

    # Record type, row and column (0-based), then the new row and column.
    $blank = 0x0201; $label = 0x00FD; $rk = 0x027E; $formula = 0x0006; $mulBlank = 0x00BE; $mulRk = 0x00BD
    $moves = @(
        @($blank, 0, 2, 0, 0), @($label, 1, 2, 1, 0), @($blank, 2, 2, 2, 0), @($label, 3, 2, 3, 0),
        @($formula, 4, 2, 4, 0), @($rk, 5, 2, 5, 0), @($label, 6, 2, 6, 0), @($formula, 7, 2, 7, 0),
        @($mulBlank, 8, 2, 8, 0), @($mulRk, 9, 2, 9, 0),
        @($blank, 10, 2, 10, 0), @($blank, 10, 4, 10, 0),
        @($label, 11, 0, 12, 0), @($label, 12, 0, 11, 0),
        @($blank, 15, 0, 13, 0), @($label, 18, 0, 16, 0), @($label, 21, 0, 19, 0),
        @($mulRk, 22, 3, 22, 0), @($mulBlank, 23, 3, 23, 0)
    )
    $path = Join-Path $Out 'repeated-cells.xls'
    $bytes = [IO.File]::ReadAllBytes($path)
    # Latin-1 maps each byte to one character, to search them as text.
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    $text = $latin1.GetString($bytes)
    foreach ($move in $moves) {
        $type, $row, $column, $newRow, $newColumn = $move
        $head = [regex]::Escape($latin1.GetString([BitConverter]::GetBytes([uint16]$type)))
        $at = [regex]::Escape($latin1.GetString([byte[]]([BitConverter]::GetBytes([uint16]$row) + [BitConverter]::GetBytes([uint16]$column))))
        $found = [regex]::Matches($text, "$head[\x06-\x40]\x00$at", 'Singleline')
        if ($found.Count -ne 1) { throw "record $type at row $row, column ${column}: $($found.Count) found" }
        $offset = $found[0].Index + 4
        [BitConverter]::GetBytes([uint16]$newRow).CopyTo($bytes, $offset)
        [BitConverter]::GetBytes([uint16]$newColumn).CopyTo($bytes, $offset + 2)
        if ($type -eq $mulBlank -or $type -eq $mulRk) {
            # `colLast`, the last two bytes of the record.
            $size = [BitConverter]::ToUInt16($bytes, $offset - 2)
            [BitConverter]::GetBytes([uint16]($newColumn + 2)).CopyTo($bytes, $offset + $size - 2)
        }
    }
    [IO.File]::WriteAllBytes($path, $bytes)

    $wb = $xl.Workbooks.Open($path)
    $ws = $wb.Worksheets.Item(1)
    $names = @{ $red = 'red'; $yellow = 'yellow'; $green = 'green'; $blue = 'blue' }
    $report = [ordered]@{}
    foreach ($row in 1..24) {
        foreach ($column in 'A', 'B', 'C', 'D', 'E') {
            $cell = $ws.Range("$column$row")
            $color = $names[[int]$cell.Interior.Color]
            if ($null -ne $color -or $cell.Formula -ne '') { $report["$column$row"] = "$color '$($cell.Formula)' '$($cell.Text)'" }
        }
    }
    $log['repeatedCells'] = $report
    Save-As $wb 'repeated-cells.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
}

# --- formula-spaces (#792 10.8a, #99, #233) --------------------------------
# Spaces and line breaks in every position of a Formula. Each position of a
# probe has its own number of spaces, so the count of a PtgAttrSpace tells
# which position it comes from. The log keeps the text as typed, as Excel
# shows it once entered, and as it shows it when it opens the xls again.
function Build-FormulaSpaces {
    $s = { param($n) ' ' * $n }
    $probes = [ordered]@{
        # Start and end.
        'none'                  = '=J1+J2'
        'start'                 = '=  J1'
        'start-lf'              = "=`nJ1"
        'start-function'        = '=  SUM(J1:J2)'
        'start-paren'           = '=  (J1)'
        'start-constant'        = '=  5'
        'end'                   = '=J1  '
        'end-lf'                = "=J1`n"
        'end-function'          = '=SUM(J1:J2)  '
        'end-paren'             = '=(J1)  '
        'before-equals'         = '  =J1'
        # Binary operators.
        'binary-before'         = '=J1  +J2'
        'binary-after'          = '=J1+  J2'
        'binary-both'           = '=J1  +   J2'
        'binary-lf-before'      = "=J1`n+J2"
        'binary-lf-after'       = "=J1+`nJ2"
        'binary-start-both'     = '=  J1   +    J2     '
        'binary-chain'          = '=  J1   +    J2     *      J3'
        'binary-chain-left'     = '=  J1   *    J2     +      J3'
        'binary-paren'          = '=  (   J1    +     J2      )       *        J3'
        'binary-power'          = '=J1  ^   J2'
        'binary-concat'         = '=J1  &   J2'
        'binary-less-equal'     = '=J1  <=   J2'
        'binary-not-equal'      = '=J1  <>   J2'
        'binary-split-operator' = '=J1<  =J2'
        # Unary operators.
        'minus-before'          = '=  -J1'
        'minus-after'           = '=-  J1'
        'minus-both'            = '=  -   J1'
        'minus-lf-after'        = "=-`nJ1"
        'minus-minus'           = '=  -   -    J1'
        'minus-paren'           = '=  -   (    J1     )'
        'plus-both'             = '=  +   J1'
        'minus-in-binary'       = '=J1  +   -    J2'
        'percent-before'        = '=J1  %'
        'percent-after'         = '=J1%  +J2'
        'percent-both'          = '=  J1   %    %     +      J2'
        # PtgParen.
        'paren-open-inside'     = '=(  J1)'
        'paren-close-inside'    = '=(J1  )'
        'paren-close-after'     = '=(J1)  +J2'
        'paren-all'             = '=  (   J1    )     '
        'paren-lf'              = "=`n(`n`nJ1`n`n`n)"
        'paren-nested'          = '=  (   (    J1     )      )'
        'paren-operand'         = '=J1+  (   J2    )'
        'paren-of-function'     = '=  (   SUM(    J1     )      )'
        # Calls.
        'call-name-paren'       = '=SUM  (J1,J2)'
        'call-open'             = '=SUM(  J1,J2)'
        'call-comma-before'     = '=SUM(J1  ,J2)'
        'call-comma-after'      = '=SUM(J1,  J2)'
        'call-close'            = '=SUM(J1,J2  )'
        'call-all'              = '=  SUM(   J1    ,     J2      )       '
        'call-lf-open'          = "=SUM(`nJ1,J2)"
        'call-lf-comma-before'  = "=SUM(J1`n,J2)"
        'call-lf-comma-after'   = "=SUM(J1,`nJ2)"
        'call-lf-close'         = "=SUM(J1,J2`n)"
        'call-lf-all'           = "=`nSUM(`n`nJ1`n`n`n,`n`n`n`nJ2`n`n`n`n`n)"
        'call-one-argument'     = '=  SUM(   J1    )'
        'call-fixed'            = '=  ABS(   J1    )'
        'call-fixed-two'        = '=  ROUND(   J1    ,     0      )'
        'call-no-argument'      = '=PI(  )'
        'call-no-argument-lf'   = "=PI(`n)"
        'call-no-argument-all'  = '=  PI(   )    +     1'
        'call-nested'           = '=  SUM(   ABS(    J1     )      ,       J2        )'
        'call-expression'       = '=SUM(  J1   +    J2     )'
        'call-paren-argument'   = '=SUM(  (   J1    )     )'
        'call-binary-after'     = '=SUM(J1)  +   J2'
        'if'                    = '=  IF(   J1    ,     J2      ,       J3        )'
        'if-lf'                 = "=IF(J1,`nJ2,`nJ3`n)"
        'if-two'                = '=IF(  J1   ,    J2     )'
        'choose'                = '=  CHOOSE(   1    ,     J2      ,       J3        )'
        'volatile-start'        = '=  NOW()'
        'volatile-start-lf'     = "=`nNOW()"
        'volatile-close'        = '=NOW(  )'
        'volatile-argument'     = '=  OFFSET(   J1    ,     0      ,       0        )'
        'future-function'       = '=  IFERROR(   J1    ,     J2      )'
        'unknown-function'      = '=  NOSUCH(   J1    ,     J2      )'
        # Missing arguments.
        'missing-first'         = '=SUM(  ,J1)'
        'missing-middle'        = '=IF(J1,  ,J2)'
        'missing-last'          = '=IF(J1,J2,  )'
        'missing-all'           = '=SUM(  ,   )'
        'missing-around'        = '=IF(  J1   ,    ,     )'
        'missing-lf'            = "=IF(J1,`n,J2)"
        # Reference operators.
        'range-before'          = '=SUM(J1  :J2)'
        'range-after'           = '=SUM(J1:  J2)'
        'range-both'            = '=SUM(  J1   :    J2     )'
        'range-lf'              = "=SUM(J1`n:`n`nJ2)"
        'range-operator'        = '=SUM(  J1   :    INDEX(J1:J3,2)     )'
        'range-operator-lf'     = "=SUM(J1`n:`n`nINDEX(J1:J3,2))"
        'intersect'             = '=SUM(J1:J2 J2:J3)'
        'intersect-two'         = '=SUM(J1:J2  J2:J3)'
        'intersect-all'         = '=SUM(  J1:J2    J2:J3     )'
        'intersect-lf'          = "=SUM(J1:J2`nJ2:J3)"
        'intersect-space-lf'    = "=SUM(J1:J2 `nJ2:J3)"
        'intersect-lf-space'    = "=SUM(J1:J2`n J2:J3)"
        'intersect-top'         = '=  J1:J2    J2:J3     '
        'intersect-chain'       = '=SUM(J1:J2  J2:J3   J1:J3)'
        'intersect-paren'       = '=SUM(J1:J2  (   J2:J3    ))'
        'intersect-paren-only'  = '=SUM((J1:J2)(J2:J3))'
        'intersect-name'        = '=SUM(  Column_J    J2:J3     )'
        'union'                 = '=SUM(  (   J1    ,     J2      )       )'
        'union-lf'              = "=SUM((J1`n,`n`nJ2))"
        'absolute'              = '=  $J$1   +    J$2'
        'sheet'                 = '=  data!A1   +    data!A2'
        'sheet-after-bang'      = '=data!  A1'
        'sheet-before-bang'     = '=data  !A1'
        'sheet-3d'              = '=SUM(  data:S3!A1    )'
        'name'                  = '=  Rate   +    Rate'
        'ref-error'             = '=  #REF!   +    1'
        # Constants.
        'string'                = '=  "a  b"   &    "c"'
        'number'                = '=  1.5   +    2'
        'bool'                  = '=  TRUE   +    FALSE'
        'error'                 = '=  #N/A   +    1'
        'array-open'            = '={  1,2}'
        'array-before-comma'    = '={1  ,2}'
        'array-after-comma'     = '={1,  2}'
        'array-semicolon'       = '={1  ;   2}'
        'array-close'           = '={1,2  }'
        'array-minus'           = '={  -   1}'
        'array-lf'              = "={1,`n2}"
        'array-around'          = '=SUM(  {1,2}   )'
        # Spaces and line breaks in a row.
        'mixed-space-lf'        = "=J1+  `nJ2"
        'mixed-lf-space'        = "=J1+`n  J2"
        'mixed-alternate'       = "=J1+  `n`n   `n    J2"
        'mixed-before'          = "=J1  `n   +J2"
        'mixed-start'           = "=  `n   J1"
        'mixed-start-function'  = "=  `n   SUM(J1)"
        'mixed-paren-open'      = "=J1+  `n   (J2)"
        'mixed-paren-close'     = "=(J1  `n   )"
        'mixed-call-close'      = "=SUM(J1  `n   )"
        'mixed-comma-before'    = "=SUM(J1  `n   ,J2)"
        'mixed-missing'         = "=SUM(  `n   ,J1)"
        'crlf'                  = "=J1+`r`nJ2"
        'cr'                    = "=J1+`rJ2"
        'tab'                   = "=J1+`tJ2"
        'no-break-space'        = "=J1+$([char]0xA0)J2"
        'count-255'             = '=J1+' + (& $s 255) + 'J2'
        'count-256'             = '=J1+' + (& $s 256) + 'J2'
        'count-600'             = '=J1+' + (& $s 600) + 'J2'
        'count-lf-256'          = '=J1+' + ("`n" * 256) + 'J2'
        'count-paren-300'       = '=(J1' + (& $s 300) + ')'
        # Volatile Formulas: which token is the PtgAttrSpaceSemi.
        'volatile-both'         = '=  NOW(   )'
        'volatile-inner'        = '=J1+  NOW()'
        'volatile-later-space'  = '=NOW()+  J1'
        'volatile-mixed'        = "=`n  NOW()"
        # Functions that xls calls through a name or an add-in.
        'future-start'          = '=  IFERROR(J1,J2)'
        'future-open'           = '=IFERROR(  J1,J2)'
        'future-open-lf'        = "=IFERROR(`n  J1,J2)"
        'future-open-paren'     = '=IFERROR(  (   J1    ),J2)'
        'future-open-function'  = '=IFERROR(  ABS(   J1    ),J2)'
        'future-open-binary'    = '=IFERROR(  J1   +    J2,J3)'
        'future-open-minus'     = '=IFERROR(  -   J1,J2)'
        'future-open-missing'   = '=IFERROR(  ,J2)'
        'future-nested'         = '=  IFERROR(   IFERROR(    J1,J2),J3)'
        'future-no-argument'    = '=  SHEET(   )'
        'add-in'                = '=  EDATE(   J1    ,     1      )'
        'add-in-open-function'  = '=EDATE(  ABS(   J1    ),1)'
        'unknown-open-function' = '=NOSUCH(  ABS(   J1    ),1)'
        # The range operator, whose two spaces do not come back as typed.
        'range-operator-before' = '=SUM(J1  :INDEX(J1:J3,2))'
        'range-operator-after'  = '=SUM(J1:  INDEX(J1:J3,2))'
        'range-operator-left'   = '=SUM(INDEX(J1:J3,2)  :   J3)'
        'range-operator-paren'  = '=SUM((J1)  :   J3)'
        # The intersection: one of the spaces is the operator.
        'intersect-lf-two'      = "=SUM(J1:J2`n  J2:J3)"
        'intersect-around-lf'   = "=SUM(J1:J2  `n   J2:J3)"
        'ref-error-argument'    = '=SUM(  #REF!   ,    J1)'
        'ref-error-lf'          = "=`n#REF!"
        'if-last-function'      = '=IF(J1,J2,  ABS(   J3    )     )'
        'call-last-missing'     = '=SUM(J1,  )'
    }
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'probes'
    $data = $wb.Worksheets.Add([Type]::Missing, $ws); $data.Name = 'data'
    $s3 = $wb.Worksheets.Add([Type]::Missing, $data); $s3.Name = 'S3'
    $special = $wb.Worksheets.Add([Type]::Missing, $s3); $special.Name = 'special'
    foreach ($sheet in @($data, $s3)) { Set-Value $sheet.Range('A1') 1; Set-Value $sheet.Range('A2') 2 }
    foreach ($sheet in @($ws, $special)) { for ($i = 1; $i -le 3; $i++) { Set-Value $sheet.Cells.Item($i, 10) $i } }
    [void]$wb.Names.Add('Rate', '=  data!$A$1   +    1')
    [void]$wb.Names.Add('Column_J', '=probes!$J$1:$J$3')

    $entries = [ordered]@{}
    $row = 1
    foreach ($id in $probes.Keys) {
        $entry = [ordered]@{ id = $id; typed = $probes[$id]; entered = $null; reopened = $null }
        $ws.Cells.Item($row, 1).Formula = "'$id"
        $ws.Cells.Item($row, 2).Formula = "'" + $probes[$id]
        try { $ws.Cells.Item($row, 3).Formula = $probes[$id]; $entries["probes!C$row"] = $entry }
        catch { $log.notes += "formula-spaces: Excel refused $id"; $entry['refused'] = $_.Exception.Message; $entries["probes!C$row"] = $entry }
        $row++
    }
    # An array formula, and a block that Excel saves as a shared formula.
    $array = '=  J1:J3   *    2'
    Set-FormulaArray $special.Range('A1:A3') $array
    $entries['special!A1'] = [ordered]@{ id = 'array-formula'; typed = $array; entered = $null; reopened = $null }
    $shared = '=  SUM(   J1    ,     1      )'
    $special.Range('C1').Formula = $shared
    [void]$special.Range('C1:C3').FillDown()
    $entries['special!C1'] = [ordered]@{ id = 'shared-formula'; typed = $shared; entered = $null; reopened = $null }

    $xl.CalculateFull()
    $show = {
        param($book, $field)
        foreach ($cell in $entries.Keys) {
            $sheetName, $address = $cell -split '!'
            $entries[$cell][$field] = [string]$book.Worksheets.Item($sheetName).Range($address).Formula
        }
    }
    & $show $wb 'entered'
    $result = [ordered]@{ nameEntered = $wb.Names.Item('Rate').RefersTo }
    Save-All $wb 'formula-spaces' @('xls')
    $wb.Close($false)

    $wb = $xl.Workbooks.Open((Join-Path $Out 'formula-spaces.xls'), 0, $true)
    & $show $wb 'reopened'
    $result['nameReopened'] = $wb.Names.Item('Rate').RefersTo
    $wb.Close($false)
    $result['cells'] = $entries
    $log['formulaSpaces'] = $result
}

# --- ods-probes (#792 10.2a) -----------------------------------------------
# An ods that Excel did not write (scripts/ods_probes.py): dates, durations,
# borders, hidden columns and Error Values in the forms the ods Writer uses or
# may use. Excel opens it, the log says what it understood, row by row, and it
# saves it as xlsx and ods. The Sheet `typed` is what Excel writes itself for
# negative durations and for `#N/A` as a constant and as a Formula.
$OdsProbesDir = 'C:\cellstream-fixtures\ods-probes'

function Build-OdsProbes {
    if (Test-Path $OdsProbesDir) { Remove-Item $OdsProbesDir -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $OdsProbesDir)
    $source = Join-Path $OdsProbesDir 'ods-probes.ods'
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\ods_probes.py') $source
    if ($LASTEXITCODE -ne 0) { throw "scripts/ods_probes.py failed ($LASTEXITCODE)" }
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    $wb = $xl.Workbooks.Open($source)
    $wb.RemovePersonalInformation = $true
    $repairs = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name } | ForEach-Object Name)

    $typed = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $typed.Name = 'typed'
    $row = 0
    foreach ($days in (1 / 24), 1.5, (-1 / 24), -1.5) {
        foreach ($format in '[h]:mm:ss', '[mm]:ss', '[ss]', '[h]:mm:ss.000', 'h:mm:ss', '0.00') {
            $row++
            Set-Value $typed.Cells.Item($row, 1) "number $($days.ToString('R', $EnUs)) $format"
            Set-Value $typed.Cells.Item($row, 2) ([double]$days)
            Set-NumberFormat $typed.Cells.Item($row, 2) $format
        }
    }
    foreach ($formula in '=#N/A', '=NA()', '=(#N/A)', '=1/0') {
        $row++
        Set-Value $typed.Cells.Item($row, 1) "typed $($formula.Substring(1))"
        $typed.Cells.Item($row, 2).Formula = $formula
    }
    # The constant: the value of `=#N/A`, pasted.
    $row++
    Set-Value $typed.Cells.Item($row, 1) 'constant #N/A'
    [void]$typed.Cells.Item($row - 4, 2).Copy()
    [void]$typed.Cells.Item($row, 2).PasteSpecial($xlPasteValues)

    $shown = [ordered]@{}
    foreach ($name in 'probes', 'typed') {
        $ws = $wb.Worksheets.Item($name)
        [void]$ws.Columns.Item(2).AutoFit()
        $shown[$name] = @(for ($r = 1; $ws.Cells.Item($r, 1).Text -ne ''; $r++) {
            $c = $ws.Cells.Item($r, 2)
            $label = "${r}: $($ws.Cells.Item($r, 1).Value2)"
            if ($label -like '*: border *') {
                $b = $c.Borders.Item($xlEdgeLeft)
                "$label -> line $($b.LineStyle), weight $($b.Weight)"
            } else {
                $format = $c.GetType().InvokeMember('NumberFormat', [Reflection.BindingFlags]::GetProperty, $null, $c, $null, $null, $EnUs, $null)
                "$label -> '$($c.Text)', value $($c.Value2), format $format, formula $($c.HasFormula) '$($c.Formula)'"
            }
        })
    }
    $ws = $wb.Worksheets.Item('columns')
    $shown['columns'] = @(for ($i = 1; $i -le 10; $i++) {
        "$($ws.Cells.Item(1, $i).Value2) -> hidden $($ws.Columns.Item($i).Hidden), width $($ws.Columns.Item($i).ColumnWidth)"
    })
    $log['odsProbes'] = [ordered]@{ repairLogs = $repairs; shown = $shown }
    Save-All $wb 'ods-probes' @('xlsx', 'ods')
    $wb.Close($false)
    foreach ($extension in 'xlsx', 'ods') {
        $personal = @(Find-InOds (Join-Path $Out "ods-probes.$extension") $env:USERNAME)
        if ($personal.Count -gt 0) { Write-Warning "ods-probes: '$env:USERNAME' in ods-probes.$extension ($($personal -join ', '))" }
    }
}

# --- text-sections (#792 10.5a, #631) --------------------------------------
# Which section Excel uses when `@` is in the second or third one. One format
# per row: A the format, B..E the values 1234.5678, -1234.5678, 0 and "abc" in
# it. The marks A, B, C, D in the sections say which one shows. The log has
# what Excel shows as typed, and what it shows in the reopened files.
function Build-TextSections {
    $formats = @(
        '0.00;@', '0.00;-0.00;@', '@;0.00', '0.00;@;0.0', '@;@', '@;@;@', '0.00;-0.00;0.0;@',
        '"A "0.00;"B "@', '"A "0.00;"B "0.00;"C "@', '"A "0.00;"B "@;"C "0.0', '"A "@;"B "0.00',
        '"A "@;"B "0.00;"C "0.0', '"A "@;"B "@', '"A "@;"B "@;"C "@', '"A "0.00;"B "@;"C "@',
        '"A "0.00;"B "0.00;"C "0.0;"D "@', '"A "0.00;"B "0.00', '"A "0.00;"B "0.00;"C "0.0',
        '[>100]"A "0.00;"B "@', '[>100]"A "0.00;[<-100]"B "0.00;"C "@', '"A "yyyy;"B "@', '"A "General;"B "@'
    )
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'sections'
    $row = 0
    foreach ($format in $formats) {
        $row++
        $ws.Cells.Item($row, 1).Formula = "'$format"
        Set-Value $ws.Cells.Item($row, 2) (1234.5678)
        Set-Value $ws.Cells.Item($row, 3) (-1234.5678)
        Set-Value $ws.Cells.Item($row, 4) (0.0)
        Set-Value $ws.Cells.Item($row, 5) ('abc')
        try { Set-NumberFormat $ws.Range($ws.Cells.Item($row, 2), $ws.Cells.Item($row, 5)) $format }
        catch { $log.notes += "text-sections: Excel refused $format" }
    }
    [void]$ws.Columns.Item('A:E').AutoFit()
    $show = {
        param($sheet)
        @(for ($r = 1; $r -le $formats.Count; $r++) {
            $texts = @(2..5 | ForEach-Object { "'$($sheet.Cells.Item($r, $_).Text)'" }) -join ' | '
            "$($formats[$r - 1]) -> $texts, format $(Get-NumberFormat $sheet.Cells.Item($r, 2))"
        })
    }
    $result = [ordered]@{ typed = (& $show $ws) }
    Save-All $wb 'text-sections' @('xlsx', 'ods')
    $wb.Close($false)
    foreach ($f in 'xlsx', 'ods') {
        $wb = $xl.Workbooks.Open((Join-Path $Out "text-sections.$f"))
        $result[$f] = (& $show $wb.Worksheets.Item(1))
        $wb.Close($false)
    }
    # cellstream applies the first section of `0;-0;@` with `value()>0`, not
    # with the `value()>=0` of Excel: the same ods with that condition.
    $bySign = Join-Path $env:TEMP 'text-sections-by-sign.ods'
    Copy-Item (Join-Path $Out 'text-sections.ods') $bySign -Force
    $styles = Get-ZipText $bySign 'styles.xml'
    $changed = $styles -replace 'value\(\)&gt;=0("[^>]*><style:map style:condition="value\(\)&lt;0")', 'value()&gt;0$1'
    if ($changed -eq $styles) { throw 'text-sections: no first section of three to change' }
    $zip = [IO.Compression.ZipFile]::Open($bySign, 'Update')
    try {
        $zip.GetEntry('styles.xml').Delete()
        $writer = New-Object IO.StreamWriter($zip.CreateEntry('styles.xml').Open())
        try { $writer.Write($changed) } finally { $writer.Dispose() }
    } finally { $zip.Dispose() }
    $wb = $xl.Workbooks.Open($bySign)
    $wb.RemovePersonalInformation = $true
    $result['bySign'] = (& $show $wb.Worksheets.Item(1))
    Save-All $wb 'text-sections-by-sign' @('xlsx')
    $wb.Close($false)
    Remove-Item $bySign
    $log['textSections'] = $result
}

# --- immediate-calls (#792 10.9 R15) ---------------------------------------
# The forms of an immediate call, of LET and of LAMBDA that Excel accepts
# (README, "Chiamate immediate"), typed in and saved as xlsx, xls and ods: A
# the text, B 1, 2, 3, C the Formula. Then the xlsx that cellstream writes
# from that one, with 99 as every Cached Result (the `immediate_calls`
# example), opened and saved by Excel again. The log has the forms Excel
# refuses and what Excel reads of `{TRUE();1}` in an ods.
$ImmediateDir = 'C:\cellstream-fixtures\immediate-calls'

function Build-ImmediateCalls {
    if (Test-Path $ImmediateDir) { Remove-Item $ImmediateDir -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $ImmediateDir)
    # Excel writes `='S1'!g(1)` to ods as a reference to the file itself, path
    # and all: everything is saved in a folder without the user name, then
    # copied. Save-All reads this $Out.
    $Out = $ImmediateDir
    $accepted = @(
        '=LAMBDA(x,x)(1)', '=(LAMBDA(x,x))(1)', '=LET(f,LAMBDA(x,x),f)(1)', '=IF(TRUE,LAMBDA(x,x),1)(1)',
        '=INDEX(B1:B2,1)(1)', '=LAMBDA(1)()', '=LAMBDA(x,x)( 1 )', '=LET(f,LAMBDA(x,LAMBDA(y,x+y)),f(1)(2))',
        '=g(1)(2)', '=myUdf(1)(1)', '=B1(1)', '=(B1)(1)', '=B1:B2(1)', '=B:B(1)', '=(B1,B2)(1)',
        '=''S1''!B1(1)', '=''S1''!g(1)', '=#REF!(1)', '=B1#(1)#', '=LAMBDA(x,LAMBDA(y,x+y))(1)(2)',
        '=SUM(LAMBDA(x,B1:B2)(1):B3)', '=SUM((LAMBDA(x,B1)(1),B2))', '=SUM(LAMBDA(x,B1:B2)(1) B2:B3)',
        '=LAMBDA(x,B1)(1)#', '=LAMBDA(x,x)(1)%', '=@LAMBDA(x,x)(1)',
        '=LET(x,2,y,x+1,y*x)', '=LET(area,LAMBDA(x,y,x*y),area(3,4))', '=SUM(MAP({1,2,3},LAMBDA(a,a*2)))',
        '=REDUCE(0,{1,2,3},LAMBDA(acc,v,acc+v))', '=LET(sum,1,SUM(2,3)+sum)'
    )
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'calls'
    $s1 = $wb.Worksheets.Add([Type]::Missing, $ws); $s1.Name = 'S1'
    Set-Value $s1.Range('B1') (1)
    # Names.Add parses in the caller's locale and refuses `,` in Italian; the
    # RefersTo set through IDispatch in en-US takes it.
    $name = $wb.Names.Add('g', '=1')
    [void]$name.GetType().InvokeMember('RefersTo', [Reflection.BindingFlags]::SetProperty, $null, $name, @('=LAMBDA(x,LAMBDA(y,x+y))'), $null, $EnUs, $null)
    for ($i = 1; $i -le 3; $i++) { Set-Value $ws.Cells.Item($i, 2) ($i) }
    $row = 0
    foreach ($formula in $accepted) {
        $row++
        $ws.Cells.Item($row, 1).Formula = "'" + $formula
        try { $ws.Cells.Item($row, 3).Formula2 = $formula }
        catch { $log.notes += "immediate-calls: Excel refused $formula" }
    }
    $refused = [ordered]@{}
    foreach ($formula in '=SUM(1)(1)', '=ABS(1)(1)', '=LOG10(1)(1)', '=''S1''!SUM(1)', '=1(1)', '="a"(1)', '={1,2}(1)', '=LAMBDA(x,x) (1)') {
        try { $ws.Range('E1').Formula2 = $formula; $refused[$formula] = 'accepted'; [void]$ws.Range('E1').ClearContents() }
        catch { $refused[$formula] = 'refused' }
    }
    $xl.CalculateFull()
    $cells = @(1..$accepted.Count | ForEach-Object { "C$_" })
    $result = [ordered]@{ refused = $refused; typed = (Get-CellReport $ws $cells) }
    Save-All $wb 'immediate-calls' @('xlsx', 'ods', 'xls')
    $wb.Close($false)

    # cellstream writes it back; Excel recalculates.
    $written = Join-Path $ImmediateDir 'immediate-calls-written.xlsx'
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example immediate_calls -- (Join-Path $Out 'immediate-calls.xlsx') $written
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example immediate_calls failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    $wb = $xl.Workbooks.Open($written)
    $wb.RemovePersonalInformation = $true
    $result['repairLogs'] = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $before -notcontains $_.Name } | ForEach-Object Name)
    $xl.CalculateFull()
    $result['resaved'] = Get-CellReport $wb.Worksheets.Item('calls') $cells
    Save-As $wb 'immediate-calls-resaved.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    # `{TRUE();1}`: the ods of `={TRUE,1}` with the constant turned into the
    # call, as cellstream does not write it (#615).
    $wb = New-Book
    $wb.Worksheets.Item(1).Range('A1').Formula2 = '=SUM({TRUE,1})'
    $patched = Join-Path $ImmediateDir 'true-in-array.ods'
    $wb.SaveAs($patched, $xlOpenDocumentSpreadsheet)
    $wb.Close($false)
    $content = Get-ZipText $patched 'content.xml'
    $changed = $content.Replace('{TRUE;1}', '{TRUE();1}')
    if ($changed -eq $content) { throw 'immediate-calls: no {TRUE;1} in the ods' }
    $zip = [IO.Compression.ZipFile]::Open($patched, 'Update')
    try {
        $zip.GetEntry('content.xml').Delete()
        $writer = New-Object IO.StreamWriter($zip.CreateEntry('content.xml').Open())
        try { $writer.Write($changed) } finally { $writer.Dispose() }
    } finally { $zip.Dispose() }
    $wb = $xl.Workbooks.Open($patched)
    $result['trueInArray'] = Get-CellReport $wb.Worksheets.Item(1) @('A1')
    $wb.Close($false)
    foreach ($file in 'immediate-calls.xlsx', 'immediate-calls.ods', 'immediate-calls.xls', 'immediate-calls-written.xlsx', 'immediate-calls-resaved.xlsx') {
        Copy-Item (Join-Path $ImmediateDir $file) (Join-Path $PSScriptRoot $file) -Force
    }
    $log['immediateCalls'] = $result
}

# --- optional-parameters (#827 11.1e, #616) ---------------------------------
# The optional parameters of LAMBDA, typed in and saved as xlsx, xls and ods, in
# the columns of immediate-calls; then the xlsx that cellstream writes from that
# one, opened by Excel. The log has the forms that Excel takes or refuses typed,
# and those that it opens in a File, one xlsx saved by Excel patched for each.
function Build-OptionalParameters {
    $wb = New-Book
    $ws = $wb.Worksheets.Item(1); $ws.Name = 'calls'
    for ($i = 1; $i -le 3; $i++) { Set-Value $ws.Cells.Item($i, 2) ($i) }
    $result = [ordered]@{ typed = [ordered]@{}; opened = [ordered]@{} }
    $probes = @(
        '=LAMBDA(a,[ b ],a)(1)', '=LAMBDA([a],b,a)(1,2)', '=LAMBDA(a, [b] ,a)(1)', '=LAMBDA([b])', '=LET([x],1,x)',
        '=LAMBDA([1],1)(1)', '=LAMBDA([A1],1)(1)', '=LAMBDA([a.b],1)(1)', '=LAMBDA([sum],sum)(1)', '=LAMBDA(a,A1:[b],1)(1)',
        '=LAMBDA(_xlop.b,1)(1)', '=LAMBDA(xlop.b,1)(1)', '=LAMBDA([_xlop.b],1)(1)', '=LAMBDA([xlop.b],1)(1)',
        '=LAMBDA([_xlpm.b],1)(1)', '=LAMBDA([xlpm.b],1)(1)', '=LAMBDA([b],_xlop.b)(1)', '=LAMBDA([b],xlop.b)(1)',
        '=LAMBDA([b],_xlpm.b)(1)', '=LAMBDA(b,_xlop.b)(1)', '=LET(_xlop.x,1,_xlop.x)', '=LAMBDA(a.b,1)(1)', '=LAMBDA(A1,1)(1)', '=LET(xlop.x,1,xlop.x)', '=_xlop.x'
    )
    foreach ($formula in $probes) {
        try {
            $ws.Range('E1').Formula2 = $formula
            $result.typed[$formula] = "accepted: $($ws.Range('E1').Formula2) = $($ws.Range('E1').Text)"
        } catch { $result.typed[$formula] = 'refused' }
        [void]$ws.Range('E1').ClearContents()
    }
    $log['optionalParameters'] = $result

    $accepted = @(
        '=LAMBDA(a,[b],IF(ISOMITTED(b),a,a+b))(5)', '=LAMBDA(a,[b],IF(ISOMITTED(b),a,a+b))(5,3)', '=LAMBDA([a],[b],1)()',
        '=LET(f,LAMBDA(x,[y],IF(ISOMITTED(y),x,y)),f(1)+f(1,2))', '=SUM(MAP(B1:B3,LAMBDA(x,[y],x*2)))',
        '=LAMBDA([f],IF(ISOMITTED(f),1,f(2)))(LAMBDA(x,[y],x+1))'
    )
    $row = 0
    foreach ($formula in $accepted) {
        $row++
        $ws.Cells.Item($row, 1).Formula = "'" + $formula
        $ws.Cells.Item($row, 3).Formula2 = $formula
    }
    $cells = @(1..$accepted.Count | ForEach-Object { "C$_" })
    $result['cells'] = Get-CellReport $ws $cells
    Save-All $wb 'optional-parameters' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    foreach ($extension in 'xls', 'ods') {
        $wb = $xl.Workbooks.Open((Join-Path $Out "optional-parameters.$extension"), 0, $true)
        $result["reopened $extension"] = Get-CellReport $wb.Worksheets.Item('calls') $cells
        $wb.Close($false)
    }

    $temp = Join-Path $env:TEMP 'cellstream-optional-parameters'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $base = Join-Path $temp 'base.xlsx'; $case = Join-Path $temp 'case.xlsx'
    $wb = New-Book; $wb.Worksheets.Item(1).Range('A1').Formula2 = '=LAMBDA(a,[b],a)(1)'
    $wb.SaveAs($base, $xlOpenXMLWorkbook); $wb.Close($false)
    $part = 'xl/worksheets/sheet1.xml'
    $saved = '_xlfn.LAMBDA(_xlpm.a,_xlop.b,_xlpm.a)(1)'
    $xml = Get-ZipText $base $part
    if (-not $xml.Contains($saved)) { throw "optional-parameters: no $saved in the base" }
    foreach ($text in $saved, '_xlfn.LAMBDA(_xlop.a,_xlpm.b,_xlpm.a)(1,2)', '_xlfn.LAMBDA(_xlpm.a,_XLOP.b,_xlpm.b)(1,2)',
        '_xlfn.LAMBDA(_xlpm.a,xlop.b,_xlpm.b)(1,2)', '_xlfn.LAMBDA(_xlpm.a,xlop.b,xlpm.b)(1,2)', '_xlfn.LAMBDA(_xlpm.a,_xlop.b,_xlop.b)(1,2)',
        '_xlfn.LAMBDA(_xlpm.a,_xlop.b,b)(1,2)', '_xlfn.LAMBDA(_xlpm.a,[b],_xlpm.b)(1,2)', '_xlfn.LAMBDA(_xlpm.a,_xlpm._xlop.b,_xlpm._xlop.b)(1,2)',
        '_xlfn.LAMBDA(_xlpm.a, _xlop.b ,_xlpm.b)(1,2)', '_xlfn.LAMBDA(_xlpm.a,_xlop._xlpm.b,1)(1,2)',
        '_xlfn.LAMBDA(_xlop.8,1)(1)', '_xlfn.LAMBDA(_xlop.a.b,1)(1)', '_xlfn.LAMBDA(_xlpm.a.b,1)(1)', '_xlfn.LAMBDA(_xlop.A1,1)(1)', '_xlfn.LAMBDA(_xlpm.A1,1)(1)', '_xlfn.LAMBDA(_xlop._xlop.b,1)(1)', '_xlfn.LET(_xlop.x,1,_xlpm.x)', '_xlfn.LET(_xlpm._xlop.x,1,_xlpm._xlop.x)') {
        Copy-Item $base $case -Force
        Set-ZipText $case $part $xml.Replace($saved, $text)
        try {
            $wb = $xl.Workbooks.Open($case, 0, $true)
            $xl.CalculateFull()
            $cell = $wb.Worksheets.Item(1).Range('A1')
            $result.opened[$text] = "HasFormula $($cell.HasFormula): $($cell.Formula2) = $($cell.Text)"
            $wb.Close($false)
        } catch { $result.opened[$text] = 'not opened' }
    }
    Remove-Item $temp -Recurse -Force

    # cellstream writes it back; Excel recalculates.
    $written = Join-Path $Out 'optional-parameters-written.xlsx'
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example immediate_calls -- (Join-Path $Out 'optional-parameters.xlsx') $written
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example immediate_calls failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $wb = $xl.Workbooks.Open($written, 0, $true)
    $xl.CalculateFull()
    $result['written'] = Get-CellReport $wb.Worksheets.Item('calls') $cells
    $wb.Close($false)
}

# --- xf-ext (#792 10.9 R17) ------------------------------------------------
# The rules of XFCRC, XFExt and an empty Theme (spec §9.2). Excel saves a
# workbook of exact colours, scripts/xf_ext_probes.py changes its records, one
# xls per rule of the workbook and `cells` for those of a Cell, and Excel opens
# each and saves it as xlsx: the colours it shows.
function Build-XfExt {
    $dir = Join-Path $Out 'xf-ext'
    if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $dir)
    $temp = Join-Path $env:TEMP 'cellstream-xf-ext'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)

    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'xf-ext'
    $wb.CheckCompatibility = $false
    $labels = 'control', 'two XFExt, same property', 'two XFExt, another property', 'automatic, type 0', 'automatic, type 4', 'gradient'
    for ($r = 1; $r -le $labels.Count; $r++) {
        Set-Value $ws.Cells.Item($r, 1) ($labels[$r - 1])
        # BGR, out of the palette: 123457 in row 1.
        $rgb = 0x563412 + $r * 0x10000
        Set-Value $ws.Cells.Item($r, 2) ('x')
        if ($r -eq 6) {
            $fill = $ws.Cells.Item($r, 2).Interior
            $fill.Pattern = 4000
            $fill.Gradient.ColorStops.Clear()
            $fill.Gradient.ColorStops.Add(0).Color = 0x0000FF
            $fill.Gradient.ColorStops.Add(1).Color = 0xFF0000
            continue
        }
        $ws.Cells.Item($r, 2).Interior.Color = $rgb
        # Row 3 has a font of its own in B too, not the one of Normal: Excel
        # gives the colour of an XFExt only to such a font.
        if ($r -eq 3) { $ws.Cells.Item($r, 2).Font.Color = $rgb }
        Set-Value $ws.Cells.Item($r, 3) ('x')
        $ws.Cells.Item($r, 3).Font.Color = $rgb
        Set-Value $ws.Cells.Item($r, 4) ('x')
        $border = $ws.Cells.Item($r, 4).Borders.Item($xlEdgeLeft)
        $border.LineStyle = $xlContinuous; $border.Color = $rgb
    }
    Set-Value $ws.Range('E1') ('x')
    $ws.Range('E1').Interior.ThemeColor = 5
    $ws.Range('E1').Interior.TintAndShade = 0.4
    $base = Join-Path $temp 'base.xls'
    $wb.SaveAs($base, $xlExcel8)
    $wb.Close($false)

    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\xf_ext_probes.py') $base $dir
    if ($LASTEXITCODE -ne 0) { throw "scripts/xf_ext_probes.py failed ($LASTEXITCODE)" }
    foreach ($file in Get-ChildItem $dir -Filter *.xls) {
        $wb = $xl.Workbooks.Open($file.FullName)
        $wb.RemovePersonalInformation = $true
        Save-As $wb "xf-ext\$($file.BaseName).xlsx" $xlOpenXMLWorkbook
        $wb.Close($false)
    }
    Remove-Item $temp -Recurse -Force
}

# --- indent (#827 11.3b, #40) ----------------------------------------------
# Indents and diagonal lines, one form per row, in files that Excel did not
# write (scripts/indent_probes.py), opened and saved by Excel. indent-limits
# has no xls: with an indent above 250 Excel saves one it cannot open.
# indent-ods.ods is the hand-written one, its xlsx what Excel reads in it.
function Build-Indent {
    $temp = Join-Path $env:TEMP 'cellstream-indent'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\indent_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/indent_probes.py failed ($LASTEXITCODE)" }
    $shown = [ordered]@{}
    foreach ($source in @('indent.xlsx', @('xlsx', 'xls', 'ods')), @('indent-limits.xlsx', @('xlsx', 'ods')), @('indent-ods.ods', @('xlsx'))) {
        $wb = $xl.Workbooks.Open((Join-Path $temp $source[0]))
        $wb.RemovePersonalInformation = $true
        $wb.CheckCompatibility = $false
        $ws = $wb.Worksheets.Item(1)
        $shown[$source[0]] = @(for ($r = 1; $ws.Cells.Item($r, 1).Text -ne ''; $r++) {
            $c = $ws.Cells.Item($r, 1)
            # xlDiagonalDown 5, xlDiagonalUp 6.
            $down = $c.Borders.Item(5); $up = $c.Borders.Item(6)
            "$($c.Text) -> alignment $($c.HorizontalAlignment), indent $($c.IndentLevel), down $($down.LineStyle)/$($down.Weight), up $($up.LineStyle)/$($up.Weight)"
        })
        Save-All $wb ([IO.Path]::GetFileNameWithoutExtension($source[0])) $source[1]
        $wb.Close($false)
    }
    Copy-Item (Join-Path $temp 'indent-ods.ods') (Join-Path $Out 'indent-ods.ods') -Force
    $log['indent'] = $shown
    Remove-Item $temp -Recurse -Force
}

# --- script (#827 11.9a, #35) ------------------------------------------------
# Superscripts and subscripts of whole Cells; `script-ods.ods`, written by hand
# (scripts/indent_probes.py), has one form of style:text-position per row and
# script-ods.xlsx is what Excel reads in it.
function Build-Script {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'script'
    $scripts = [ordered]@{ 'superscript' = 'Superscript'; 'subscript' = 'Subscript'; 'superscript, underlined and struck out' = 'Superscript'; 'none' = '' }
    $r = 0
    foreach ($k in $scripts.Keys) {
        $r++
        Set-Value $ws.Cells.Item($r, 1) ($k)
        Set-Value $ws.Cells.Item($r, 2) (12.5)
        foreach ($column in 1, 2) {
            $font = $ws.Cells.Item($r, $column).Font
            if ($scripts[$k]) { $font.($scripts[$k]) = $true }
            if ($r -eq 3) { $font.Underline = 2; $font.Strikethrough = $true }
        }
    }
    Save-All $wb 'script' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    $temp = Join-Path $env:TEMP 'cellstream-script'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\indent_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/indent_probes.py failed ($LASTEXITCODE)" }
    $wb = $xl.Workbooks.Open((Join-Path $temp 'script-ods.ods'))
    $wb.RemovePersonalInformation = $true
    $ws = $wb.Worksheets.Item(1)
    $log['script'] = @(for ($r = 1; $ws.Cells.Item($r, 1).Text -ne ''; $r++) {
        $c = $ws.Cells.Item($r, 1)
        "$($c.Text) -> superscript $($c.Font.Superscript), subscript $($c.Font.Subscript)"
    })
    Save-All $wb 'script-ods' @('xlsx')
    $wb.Close($false)
    Copy-Item (Join-Path $temp 'script-ods.ods') (Join-Path $Out 'script-ods.ods') -Force
    Remove-Item $temp -Recurse -Force
}

# --- rich-text (#827 11.9c, #35) --------------------------------------------
# The runs of a string with their own font, typed in Excel, and the forms that
# only other programs write (scripts/rich_text_probes.py): rich-text-written
# is written by the script, rich-text-written-resaved what Excel reads in it,
# and the log the fonts it shows.
function Build-RichText {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'runs'
    $c = $ws.Range('A1'); Set-Value $c ('normal bold red'); $c.Characters(8, 4).Font.Bold = $true; $c.Characters(13, 3).Font.Color = 255
    $c = $ws.Range('A2'); Set-Value $c ('H2O and m2'); $c.Characters(2, 1).Font.Subscript = $true; $c.Characters(10, 1).Font.Superscript = $true
    $c = $ws.Range('A3'); Set-Value $c ('bold, italic, struck, not bold'); $c.Font.Bold = $true
    $c.Characters(7, 6).Font.Italic = $true; $c.Characters(15, 6).Font.Strikethrough = $true; $c.Characters(23, 8).Font.Bold = $false
    $c = $ws.Range('A4'); Set-Value $c ('underlined, not underlined, twice'); $c.Font.Underline = 2
    $c.Characters(13, 14).Font.Underline = -4142; $c.Characters(29, 5).Font.Underline = -4119
    $c = $ws.Range('A5'); Set-Value $c ("line`nbelow  spaces "); $c.Characters(6, 5).Font.Name = 'Arial'; $c.Characters(6, 5).Font.Size = 16
    $c = $ws.Range('A6'); Set-Value $c ('theme and black'); $c.Font.Color = 255; $c.Characters(1, 5).Font.ThemeColor = 5; $c.Characters(11, 5).Font.ColorIndex = -4105
    $c = $ws.Range('A7'); Set-Value $c ('all bold'); $c.Characters(1, 8).Font.Bold = $true
    Save-All $wb 'rich-text' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    $temp = Join-Path $env:TEMP 'cellstream-rich-text'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\rich_text_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/rich_text_probes.py failed ($LASTEXITCODE)" }
    $wb = $xl.Workbooks.Open((Join-Path $temp 'rich-text-written.xlsx'))
    $wb.RemovePersonalInformation = $true
    $ws = $wb.Worksheets.Item(1)
    $log['richText'] = @(for ($r = 1; $ws.Cells.Item($r, 4).Text -ne ''; $r++) {
        foreach ($column in 1, 2, 3) {
            $c = $ws.Cells.Item($r, $column)
            $fonts = foreach ($at in 1, ([string]$c.Value2).Length) {
                $f = $c.Characters($at, 1).Font
                "$($f.Name) $($f.Size) bold $($f.Bold) italic $($f.Italic) underline $($f.Underline) struck $($f.Strikethrough) color $($f.Color)/$($f.ColorIndex) superscript $($f.Superscript)"
            }
            "$($ws.Cells.Item($r, 4).Text), $($c.Address($false, $false)) '$($c.Value2)': $($fonts -join ' | ')"
        }
    })
    Save-All $wb 'rich-text-written-resaved' @('xlsx')
    $wb.Close($false)
    Copy-Item (Join-Path $temp 'rich-text-written.xlsx') (Join-Path $Out 'rich-text-written.xlsx') -Force
    # A run without text (`<r>` with no `<t>`, `<t></t>`, `<t/>`), in the middle
    # and at the end: what Excel opens. The pair with `<t></t>` is a fixture.
    $log['emptyRun'] = @(foreach ($place in 'middle', 'end') {
        foreach ($at in 0..2) {
            $form = @('no <t>', '<t></t>', '<t/>')[$at]
            try {
                $wb = $xl.Workbooks.Open((Join-Path $temp "empty-run-$place-$at.xlsx"), 0, $true)
                "$place, ${form}: '$($wb.Worksheets.Item(1).Range('A1').Value2)'"
                $wb.Close($false)
            } catch { "$place, ${form}: Excel does not open it" }
        }
        Copy-Item (Join-Path $temp "empty-run-$place-1.xlsx") (Join-Path $Out "rich-text-empty-run-$place.xlsx") -Force
    })
    Remove-Item $temp -Recurse -Force
}

# --- default-width (#827 11.3d, #175) ---------------------------------------
# The default column width, one form per Sheet, in files that Excel did not
# write (scripts/default_width_probes.py), opened and saved by Excel:
# default-width-written.xlsx, default-width-xls.xls and default-width-ods.ods
# are the hand-written ones, the others what Excel reads in them.
function Build-DefaultWidth {
    $temp = Join-Path $env:TEMP 'cellstream-default-width'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $script = Join-Path $PSScriptRoot '..\..\..\..\..\scripts\default_width_probes.py'
    & python -I $script $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/default_width_probes.py failed ($LASTEXITCODE)" }
    $wb = $xl.Workbooks.Open((Join-Path $temp 'base.xlsx'))
    $wb.RemovePersonalInformation = $true
    $wb.CheckCompatibility = $false
    $base = Join-Path $temp 'base.xls'
    $wb.SaveAs($base, $xlExcel8)
    $wb.Close($false)
    & python -I $script $temp $base
    if ($LASTEXITCODE -ne 0) { throw "scripts/default_width_probes.py failed ($LASTEXITCODE)" }
    $shown = [ordered]@{}
    foreach ($source in @('default-width.xlsx', @('xlsx', 'xls', 'ods')), @('default-width-xls.xls', @('xlsx')), @('default-width-ods.ods', @('xlsx'))) {
        $wb = $xl.Workbooks.Open((Join-Path $temp $source[0]))
        $wb.RemovePersonalInformation = $true
        $wb.CheckCompatibility = $false
        $shown[$source[0]] = @(foreach ($ws in $wb.Worksheets) {
            $widths = foreach ($c in 1, 2, 3, $ws.Columns.Count) { [math]::Round($ws.Columns.Item($c).Width * 96 / 72, 2) }
            "$($ws.Name) -> A, B, C and the last column: $($widths -join ', ') px"
        })
        Save-All $wb ([IO.Path]::GetFileNameWithoutExtension($source[0])) $source[1]
        $wb.Close($false)
    }
    Copy-Item (Join-Path $temp 'default-width.xlsx') (Join-Path $Out 'default-width-written.xlsx') -Force
    foreach ($name in 'default-width-xls.xls', 'default-width-ods.ods') { Copy-Item (Join-Path $temp $name) (Join-Path $Out $name) -Force }
    $log['defaultWidth'] = $shown
    Remove-Item $temp -Recurse -Force
}

# --- merge-values (#889 12.8c) ----------------------------------------------
# What Excel does with the Value that a merge covers: merged by hand, and left
# in the file; which merges a range splits; the forms of `<mergeCells>` that
# it refuses, in the log only.
function Build-MergeValues {
    $temp = Join-Path $env:TEMP 'cellstream-merge-values'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\merge_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/merge_probes.py failed ($LASTEXITCODE)" }
    $source = Join-Path $temp 'merge-values.xlsx'
    $wb = $xl.Workbooks.Open($source)
    $wb.RemovePersonalInformation = $true
    $shown = [ordered]@{}
    $wb.Worksheets.Item('by hand').Range('D1:D2').Merge()
    $xl.CalculateFull()
    foreach ($name in 'by hand', 'kept') {
        $ws = $wb.Worksheets.Item($name)
        $area = $ws.Range('D1').MergeArea.Address($false, $false)
        $shown[$name] = "merged $area, SUM(D1:D2) = $($ws.Range('A1').Value2), D2 = [$($ws.Range('D2').Value2)]"
    }
    $ws = $wb.Worksheets.Item('unmerge')
    $ws.Range('B2:C2').UnMerge()
    $shown['unmerge'] = "B2:C2 unmerged: " + (@(foreach ($a in 'A1', 'C1', 'F1') { $ws.Range($a).MergeArea.Address($false, $false) }) -join ', ')
    Save-As $wb 'merge-values-excel.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    foreach ($f in Get-ChildItem (Join-Path $temp 'alone') -File) {
        try { $wb = $xl.Workbooks.Open($f.FullName, 0, $true); $wb.Close($false); $shown[$f.BaseName] = 'opened' }
        catch { $shown[$f.BaseName] = 'refused' }
    }
    Copy-Item $source (Join-Path $Out 'merge-values.xlsx') -Force
    $log['mergeValues'] = $shown
    Remove-Item $temp -Recurse -Force
}

# --- rename-sheets (#889 12.8f) ---------------------------------------------
# A Workbook that cites its Sheets in every way that this script can make, and
# the same one after Excel has renamed four of them by hand. No consolidation:
# Excel writes the path of the file with it.
function Build-RenameSheets {
    $wb = New-Book; $wb.CheckCompatibility = $false
    $data = $wb.Worksheets.Item(1); $data.Name = 'data'
    $use = $wb.Worksheets.Add($Missing, $data); $use.Name = 'use'
    $end = $wb.Worksheets.Add($Missing, $use); $end.Name = 'end'
    $pivots = $wb.Worksheets.Add($Missing, $end); $pivots.Name = 'pivots'
    Set-Value $data.Range('A1') ('key'); Set-Value $data.Range('B1') ('value')
    foreach ($r in 2..4) { Set-Value $data.Cells.Item($r, 1) ("k$r"); Set-Value $data.Cells.Item($r, 2) ([double]($r - 1)) }
    Set-Value $end.Range('B2') (10.0)
    [void]$wb.Names.Add('total', '=data!$B$2:$B$4'); [void]$data.Names.Add('own', '=data!$B$2')
    $data.PageSetup.PrintArea = '$A$1:$B$9'; $data.PageSetup.PrintTitleRows = '$1:$1'; $data.PageSetup.PrintTitleColumns = '$A:$A'
    # Formulas of the Cells: one that is shared, one that cites its own
    # Sheet, a text that only looks like a citation.
    $data.Range('D5').Formula = '=data!B2*2'
    $formulas = '=data!B2', '=SUM(data:end!B2)', '=INDIRECT("data!B2")', '=SUM(data!B2:B4,end!B2)&" data!B2"', '=SUM(data!B2:data!B4)', '=SUM(total)+data!own', '=pivots!A1&end!A1'
    foreach ($i in 0..($formulas.Count - 1)) { $use.Cells.Item($i + 1, 1).Formula = $formulas[$i] }
    $use.Range('B1:B4').Formula = '=data!B2+1'
    Set-FormulaArray $use.Range('A10:A12') '=data!B2:B4*2'
    # Validations and conditional formats.
    [void]$use.Range('C1').Validation.Add(3, 1, 1, '=data!$A$2:$A$4')
    [void]$use.Range('C2').Validation.Add(7, 1, 1, '=data!$B$2>1')
    [void]$data.Range('C1').Validation.Add(1, 1, 1, '=data!$B$2', '=data!$B$4')
    [void]$use.Range('D1:D3').FormatConditions.Add(2, $Missing, '=data!$B$2>1'); $use.Range('D1:D3').FormatConditions.Item(1).Font.Bold = $true
    [void]$data.Range('B2:B4').FormatConditions.Add(1, 5, '=data!$B$2'); $data.Range('B2:B4').FormatConditions.Item(1).Font.Bold = $true
    $scale = $use.Range('E1:E3').FormatConditions.AddColorScale(2)
    $scale.ColorScaleCriteria.Item(1).Type = 4; $scale.ColorScaleCriteria.Item(1).Value = '=data!$B$2'
    # A chart that is a Sheet: with a pivot table there, Excel fails.
    $graph = $wb.Charts.Add($Missing, $wb.Sheets.Item($wb.Sheets.Count)); $graph.Name = 'graph'; $graph.SetSourceData($data.Range('A1:B4')); $use.Activate()
    # Links of a Cell and of a shape, a shape that shows a Cell, sparklines.
    [void]$use.Hyperlinks.Add($use.Range('F1'), '', 'data!A1', '', 'go')
    $linked = $use.Shapes.AddShape(1, 400, 10, 60, 20)
    [void]$use.Hyperlinks.Add($linked, '', 'data!A1')
    $shows = $use.Shapes.AddShape(1, 470, 10, 60, 20); $shows.DrawingObject.Formula = '=data!$B$2'
    [void]$use.Range('G1').SparklineGroups.Add(1, 'data!B2:B4')
    # A form control; Excel does not insert an ActiveX one from a script.
    $list = $use.Shapes.AddFormControl(6, 540, 10, 60, 60)
    $list.ControlFormat.ListFillRange = 'data!$A$2:$A$4'; $list.ControlFormat.LinkedCell = 'data!$D$1'
    # A linked picture of a range.
    [void]$data.Range('A1:B4').Copy(); $use.Activate(); [void]$use.Range('A30').Select(); [void]$use.Pictures().Paste($true)
    # A table with a computed column and a total.
    Set-Value $use.Range('I1') ('n'); Set-Value $use.Range('J1') ('twice'); Set-Value $use.Range('I2') (1.0); Set-Value $use.Range('I3') (2.0)
    $table = $use.ListObjects.Add(1, $use.Range('I1:J3'), $Missing, 1)
    $use.Range('J2').Formula = '=data!$B$2*2'; $table.ShowTotals = $true
    $use.Range('J4').Formula = '=SUM(data!$B$2:$B$4)'
    # A chart with a linked title, one of Excel 2016.
    $chart = $use.Shapes.AddChart2(-1, 51, 10, 250, 200, 120).Chart; $chart.SetSourceData($data.Range('A1:B4'))
    $chart.HasTitle = $true; $chart.ChartTitle.Formula = '=data!$B$1'
    $data.Activate(); [void]$data.Range('A1:B4').Select(); [void]$data.Shapes.AddChart2(-1, 119, 300, 50, 200, 120)
    # A pivot table and its chart.
    $cache = $wb.PivotCaches().Create(1, 'data!R1C1:R4C2')
    $pivot = $cache.CreatePivotTable('pivots!R3C1', 'pivot')
    $pivot.PivotFields('key').Orientation = 1; [void]$pivot.AddDataField($pivot.PivotFields('value'))
    $pivots.Activate(); [void]$pivots.Range('A3').Select()
    $chart = $pivots.Shapes.AddChart2(-1, 51, 200, 10, 200, 120).Chart; $chart.SetSourceData($pivot.TableRange1)
    $use.Activate()
    Save-As $wb 'rename-sheets.xlsx' $xlOpenXMLWorkbook
    # An end of the 3D range, a name to quote and one with an apostrophe.
    $data.Name = 'Dati 2027'; $end.Name = 'Fine'; $pivots.Name = "it's"; $graph.Name = 'Graph 1'
    $xl.CalculateFull()
    $shown = [ordered]@{}
    foreach ($r in 1..$formulas.Count) { $c = $use.Cells.Item($r, 1); $shown["A$r"] = "$($c.Formula) -> $($c.Text)" }
    $shown['link of the Cell'] = $use.Range('F1').Hyperlinks.Item(1).SubAddress
    $shown['link of the shape'] = $linked.Hyperlink.SubAddress
    Save-As $wb 'rename-sheets-excel.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    $log['renameSheets'] = $shown
}

# --- rename-sheets-xls (#889 12.8t) -----------------------------------------
# rename-sheets.xlsx as an xls, with what only an xls says by the name of a
# Sheet: every kind of source of an old pivot table, a consolidation, a query
# table, links of every form; and the same one after the same renames.
function Build-RenameSheetsXls {
    $text = Join-Path $env:PUBLIC 'cellstream-import.txt'
    Set-Content $text "a`tb`r`n1`t2" -Encoding ascii
    try {
        $wb = $xl.Workbooks.Open((Join-Path $Out 'rename-sheets.xlsx')); $wb.CheckCompatibility = $false; $wb.RemovePersonalInformation = $true
        $data = $wb.Worksheets.Item('data'); $use = $wb.Worksheets.Item('use'); $end = $wb.Worksheets.Item('end')
        [void]$data.Names.Add('source', '=data!$A$1:$B$4'); [void]$wb.Names.Add('global', '=data!$A$1:$B$4')
        $ranges = New-Object 'object[,]' 2, 2
        $ranges[0, 0] = 'data!R1C1:R4C2'; $ranges[0, 1] = 'one'; $ranges[1, 0] = 'end!R1C1:R4C2'; $ranges[1, 1] = 'two'
        $row = 20
        foreach ($source in 'data!R1C1:R4C2', 'data!source', 'global') {
            $pivot = $wb.PivotCaches().Create(1, $source, 1).CreatePivotTable("pivots!R${row}C1", "old$row", $true, 1)
            $pivot.PivotFields('key').Orientation = 1; [void]$pivot.AddDataField($pivot.PivotFields('value')); $row += 10
        }
        [void]$wb.PivotCaches().Create(3, $ranges, 1).CreatePivotTable('pivots!R50C1', 'multi', $true, 1)
        [void]$end.Range('H1').Consolidate([object[]]@('data!R1C1:R4C2'), -4157, $true, $true, $false)
        $query = $data.QueryTables.Add("TEXT;$text", $data.Range('H1')); $query.Name = 'import'; [void]$query.Refresh($false)
        [void]$use.Hyperlinks.Add($use.Range('F2'), '', "'data'!A1", 'tip data!A1', 'data!A1')
        [void]$use.Hyperlinks.Add($use.Range('F3'), 'other.xls', 'data!A1', '', 'x')
        [void]$use.Hyperlinks.Add($use.Range('F4'), 'http://example.com/', 'data!A1', '', 'z')
        [void]$use.Hyperlinks.Add($use.Range('F5'), '', 'end!A1:B2', '', 'w')
        [void]$use.Hyperlinks.Add($use.Range('F6'), '', 'data!own', '', 'w')
        $use.Activate()
        Save-As $wb 'rename-sheets.xls' $xlExcel8
        $wb.Close($false)
        $wb = $xl.Workbooks.Open((Join-Path $Out 'rename-sheets.xls')); $wb.CheckCompatibility = $false
        $wb.Sheets.Item('data').Name = 'Dati 2027'; $wb.Sheets.Item('end').Name = 'Fine'
        $wb.Sheets.Item('pivots').Name = "it's"; $wb.Sheets.Item('graph').Name = 'Graph 1'
        Save-As $wb 'rename-sheets-excel.xls' $xlExcel8
        $wb.Close($false)
    } finally { Remove-Item $text -Force }
    $log['renameSheetsXls'] = 'rename-sheets.xls, rename-sheets-excel.xls'
}

# --- remove-sheets (#889 12.8g) ---------------------------------------------
# A Sheet that others cite only in ways that Excel mends, before and after it
# is removed by hand; the custom view that opens on it, too.
function Build-RemoveSheets {
    $wb = New-Book; $wb.CheckCompatibility = $false
    $sheets = @{}
    $last = $wb.Worksheets.Item(1); $last.Name = 'uno'; $sheets['uno'] = $last
    foreach ($name in 'due', 'tre', 'quattro', 'cinque') {
        $last = $wb.Worksheets.Add($Missing, $last); $last.Name = $name; $sheets[$name] = $last
    }
    $n = 1.0
    foreach ($name in 'uno', 'due', 'tre', 'quattro') {
        Set-Value $sheets[$name].Range('A1') ($n); Set-Value $sheets[$name].Range('B1') ("text of $name"); $n *= 10
    }
    $tre = $sheets['tre']; $use = $sheets['cinque']
    $formulas = '=SUM(uno:tre!A1)', '=SUM(due:tre!A1)', '=SUM(tre:quattro!A1)', '=SUM(uno:quattro!A1)', '=INDIRECT("tre!A1")', '=globale+quattro!locale', '=SHEETS()'
    [void]$wb.Names.Add('globale', '=due!$A$1'); [void]$wb.Names.Add('solo', '=tre!$A$1'); [void]$wb.Names.Add('tutti', '=uno:tre!$A$1')
    [void]$tre.Names.Add('locale', '=tre!$A$1'); [void]$sheets['quattro'].Names.Add('locale', '=quattro!$A$1')
    $tre.PageSetup.PrintArea = '$A$1:$B$2'; $sheets['quattro'].PageSetup.PrintArea = '$A$1:$B$3'
    foreach ($i in 0..($formulas.Count - 1)) { $use.Cells.Item($i + 1, 1).Formula = $formulas[$i] }
    [void]$use.Hyperlinks.Add($use.Range('B1'), '', 'tre!A1', '', 'go')
    # What only `tre` has: a chart, a pivot table with its cache, a comment.
    Set-Value $tre.Range('D1') ('key'); Set-Value $tre.Range('E1') ('value')
    foreach ($r in 2..4) { Set-Value $tre.Cells.Item($r, 4) ("k$r"); Set-Value $tre.Cells.Item($r, 5) ([double]$r) }
    [void]$tre.Shapes.AddChart2(-1, 51, 300, 50, 200, 120).Chart.SetSourceData($tre.Range('D1:E4'))
    $pivot = $wb.PivotCaches().Create(1, 'tre!R1C4:R4C5').CreatePivotTable('tre!R12C1', 'pivot')
    $pivot.PivotFields('key').Orientation = 1; [void]$pivot.AddDataField($pivot.PivotFields('value'))
    [void]$tre.Range('A1').AddComment('of tre')
    # A chart that is a Sheet, after the others.
    $graph = $wb.Charts.Add($Missing, $use); $graph.Name = 'grafico'; $graph.SetSourceData($sheets['due'].Range('A1:B1'))
    $tre.Activate(); [void]$wb.CustomViews.Add('vista')
    Save-As $wb 'remove-sheets.xlsx' $xlOpenXMLWorkbook
    [void]$tre.Delete()
    $xl.CalculateFull()
    $shown = [ordered]@{}
    foreach ($r in 1..$formulas.Count) { $c = $use.Cells.Item($r, 1); $shown["A$r"] = "$($c.Formula) -> $($c.Text)" }
    foreach ($name in $wb.Names) { $shown["name $($name.Name)"] = $name.RefersTo }
    $shown['active'] = $wb.ActiveSheet.Name
    $shown['link'] = $use.Range('B1').Hyperlinks.Item(1).SubAddress
    Save-As $wb 'remove-sheets-excel.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    $log['removeSheets'] = $shown
}

# --- insert-cells (#889 12.9b) ----------------------------------------------
# What new rows and columns look like, and what goes with the deleted ones:
# the same file before and after. Then what Excel refuses at the end of the
# grid, in the log only.
function Step-InsertCells($wb) {
    $r = $wb.Worksheets.Item('rows')
    # From the bottom, so that each number is that of the file.
    foreach ($row in 12, 10, 8, 6, 4) { [void]$r.Rows.Item($row).Insert() }
    [void]$r.Range('3:4').Insert(); [void]$r.Rows.Item(1).Insert()
    $c = $wb.Worksheets.Item('columns')
    foreach ($column in 12, 10, 8, 6, 4) { [void]$c.Columns.Item($column).Insert() }
    [void]$c.Range('C:D').Insert(); [void]$c.Columns.Item(1).Insert()
    $d = $wb.Worksheets.Item('delete')
    [void]$d.Range('3:4').Delete(); [void]$d.Columns.Item(2).Delete(); [void]$d.Rows.Item(1).Delete()
}
function Build-InsertCells {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -lt 3) { [void]$wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)) }
    $r = $wb.Worksheets.Item(1); $r.Name = 'rows'; $c = $wb.Worksheets.Item(2); $c.Name = 'columns'; $d = $wb.Worksheets.Item(3); $d.Name = 'delete'
    foreach ($i in 1..13) { $r.Cells.Item($i, 1).Value2 = "r$i"; $c.Cells.Item(1, $i).Value2 = "c$i" }
    # 2: Cells of every kind of Style and a height.
    $r.Range('B2').Interior.Color = 255; $r.Range('C2').Value2 = 45000; $r.Range('C2').NumberFormat = 'yyyy\-mm\-dd'
    $r.Range('D2').Value2 = 'b'; $r.Range('D2').Font.Bold = $true; $r.Range('E2').Borders.LineStyle = $xlContinuous; $r.Rows.Item(2).RowHeight = 40
    $c.Range('B2').Interior.Color = 255; $c.Range('B3').Value2 = 45000; $c.Range('B3').NumberFormat = 'yyyy\-mm\-dd'
    $c.Range('B4').Value2 = 'b'; $c.Range('B4').Font.Bold = $true; $c.Range('B5').Borders.LineStyle = $xlContinuous; $c.Columns.Item(2).ColumnWidth = 30
    # 3: the whole row or column, with a Cell of another Style; 5: hidden; 7: of
    # a group; 9: with the whole column or row of another Style; 11: nothing but
    # the width or the height.
    $r.Rows.Item(3).Interior.Color = 65280; $r.Range('C3').Interior.Color = 255; $r.Rows.Item(5).Hidden = $true; $r.Rows.Item(7).OutlineLevel = 2
    $c.Columns.Item(3).Interior.Color = 65280; $c.Range('C3').Interior.Color = 255; $c.Columns.Item(5).Hidden = $true; $c.Columns.Item(7).OutlineLevel = 2
    $r.Columns.Item(7).Interior.Color = 16711680; $r.Range('G9').ClearFormats() | Out-Null; $r.Rows.Item(11).RowHeight = 30
    $c.Rows.Item(7).Interior.Color = 16711680; $c.Range('I7').ClearFormats() | Out-Null; $c.Columns.Item(11).ColumnWidth = 20
    foreach ($row in 1..6) { foreach ($column in 1..4) { $d.Cells.Item($row, $column).Value2 = "$row.$column" } }
    $d.Range('B3').Interior.Color = 255; $d.Rows.Item(5).RowHeight = 33; $d.Columns.Item(2).ColumnWidth = 25; $d.Columns.Item(3).ColumnWidth = 12
    Save-As $wb 'insert-cells.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'insert-cells.xlsx'))
    Step-InsertCells $wb
    Save-As $wb 'insert-cells-excel.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    $shown = [ordered]@{}
    $cases = [ordered]@{
        'row: value in the last' = { param($s) $s.Range('C1048576').Value2 = 1 }
        'row: colour in the last' = { param($s) $s.Range('C1048576').Interior.Color = 255 }
        'row: colour of the whole last row' = { param($s) $s.Rows.Item(1048576).Interior.Color = 255 }
        'row: height of the last' = { param($s) $s.Rows.Item(1048576).RowHeight = 40 }
        'row: hidden last' = { param($s) $s.Rows.Item(1048576).Hidden = $true }
        'row: colour of a whole column' = { param($s) $s.Columns.Item(3).Interior.Color = 255 }
        'row: colour of the whole Sheet' = { param($s) $s.Cells.Interior.Color = 255 }
        'row: value then emptied' = { param($s) $s.Range('C1048576').Value2 = 1; [void]$s.Range('C1048576').ClearContents() }
        'column: value in the last' = { param($s) $s.Range('XFD3').Value2 = 1 }
        'column: colour in the last' = { param($s) $s.Range('XFD3').Interior.Color = 255 }
        'column: colour of the whole last column' = { param($s) $s.Columns.Item(16384).Interior.Color = 255 }
        'column: width of the last' = { param($s) $s.Columns.Item(16384).ColumnWidth = 30 }
        'column: hidden last' = { param($s) $s.Columns.Item(16384).Hidden = $true }
        'column: colour of a whole row' = { param($s) $s.Rows.Item(3).Interior.Color = 255 }
        'column: colour of the whole Sheet' = { param($s) $s.Cells.Interior.Color = 255 }
        'column: width of the whole Sheet' = { param($s) $s.Cells.ColumnWidth = 20 }
        'column: colour of the columns from C on' = { param($s) $s.Range('C:XFD').Interior.Color = 255 }
    }
    foreach ($name in $cases.Keys) {
        $wb = $xl.Workbooks.Add(); $s = $wb.Worksheets.Item(1); $s.Range('A1').Value2 = 'a'
        & $cases[$name] $s
        $isRow = $name.StartsWith('row')
        try {
            if ($isRow) { [void]$s.Rows.Item(1).Insert() } else { [void]$s.Columns.Item(1).Insert() }
            $last = if ($isRow) { $s.Range('C1048576') } else { $s.Range('XFD3') }
            $new = $s.Range('A1')
            $shown[$name] = "inserted; last: colour $($last.Interior.Color) height $($last.RowHeight) width $($last.ColumnWidth); new: colour $($new.Interior.Color)"
        } catch { $shown[$name] = 'refused' }
        $wb.Close($false)
    }
    $log['insertCells'] = $shown
}

# --- move-formulas (#889 12.9c) ---------------------------------------------
# What the Formulas and the defined names cite once rows and columns are
# inserted and deleted: the same file before and after. Then, in the log only,
# what is left of what cites deleted Cells, and of what is relative or is in
# more Sheets.
function Step-MoveFormulas($wb) {
    $d = $wb.Worksheets.Item('data')
    [void]$d.Range('5:6').Insert(); [void]$d.Rows.Item(1).Insert(); [void]$d.Columns.Item(2).Insert(); [void]$d.Columns.Item(5).Delete()
    [void]$wb.Worksheets.Item('end').Range('1:2').Delete(); [void]$wb.Worksheets.Item('use').Rows.Item(2).Insert()
}
function Build-MoveFormulas {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -lt 3) { [void]$wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)) }
    $d = $wb.Worksheets.Item(1); $d.Name = 'data'; $u = $wb.Worksheets.Item(2); $u.Name = 'use'; $e = $wb.Worksheets.Item(3); $e.Name = 'end'
    foreach ($i in 1..12) { foreach ($c in 1..4) { $d.Cells.Item($i, $c).Value2 = [double]"$($i)e$($c - 1)" }; $e.Cells.Item($i, 1).Value2 = $i }
    $u.Activate(); [void]$u.Range('A1').Select()
    [void]$wb.Names.Add('total', '=data!$A$3:$A$6'); [void]$wb.Names.Add('relative', '=data!A5'); [void]$wb.Names.Add('mixed', '=data!$A5')
    [void]$wb.Names.Add('list', ('=data!$A$3:$A$4', 'data!$C$3:$C$6' -join $xl.International(5))); [void]$u.Names.Add('own', '=data!$B$5+total')
    $d.PageSetup.PrintArea = '$A$1:$D$10'; $d.PageSetup.PrintTitleRows = '$1:$2'; $d.PageSetup.PrintTitleColumns = '$A:$A'
    # Shared Formulas in the Sheet that moves, and in one that stays.
    $d.Range('F3:F10').Formula = '=A3*2'; $d.Range('G3:G10').Formula = '=SUM($A$3:A3)'; $d.Range('H3:H10').Formula = '=A5+end!A3'
    $u.Range('C3:C10').Formula = '=data!A3*2'; $u.Range('D3:D10').Formula = '=end!A3*2'
    $formulas = '=SUM(data!A3:A6)', '=data!A5', '=INDIRECT("data!A5")', '=SUM(data!A:A)', '=SUM(data!A5:A5)', '=SUM(data!3:6)', '=SUM(data!A3:data!A6)',
        '=data!$A5+data!A$5', '=LOG10(data!A5)&"data!A5"', '=SUM(total)', '=SUM(data!C3:D6,data!A1)', '=SUM(data!A1048570:A1048576)',
        '=COUNT(data!B2:INDEX(data!B:B,6))', '=end!A5', '=relative', '=mixed', '=own', '=SUM(list)', '=SUM(data!A5,A5)', '=SUM(data!B4:B12)'
    foreach ($i in 1..$formulas.Count) { $u.Cells.Item($i, 1).Formula = $formulas[$i - 1] }
    Save-As $wb 'move-formulas.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-formulas.xlsx'))
    Step-MoveFormulas $wb
    Save-As $wb 'move-formulas-excel.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    $shown = [ordered]@{}
    $cases = [ordered]@{
        'nothing' = { param($wb, $d) }
        'insert row 3' = { param($wb, $d) [void]$d.Rows.Item(3).Insert() }
        'insert row 5' = { param($wb, $d) [void]$d.Rows.Item(5).Insert() }
        'insert column A' = { param($wb, $d) [void]$d.Columns.Item(1).Insert() }
        'insert row 3 in end' = { param($wb, $d) [void]$wb.Worksheets.Item('end').Rows.Item(3).Insert() }
        'insert row 3 in all the Sheets' = { param($wb, $d) foreach ($s in 'data', 'use', 'end') { [void]$wb.Worksheets.Item($s).Rows.Item(3).Insert() } }
        'delete row 5' = { param($wb, $d) [void]$d.Rows.Item(5).Delete() }
        'delete rows 1 and 2' = { param($wb, $d) [void]$d.Range('1:2').Delete() }
        'delete column A' = { param($wb, $d) [void]$d.Columns.Item(1).Delete() }
        'delete rows 3 and 4' = { param($wb, $d) [void]$d.Range('3:4').Delete() }
        'delete rows 1 to 10' = { param($wb, $d) [void]$d.Range('1:10').Delete() }
        'print area of two, the second deleted' = { param($wb, $d) [void]$d.Range('6:8').Delete() }
    }
    foreach ($name in $cases.Keys) {
        $wb = $xl.Workbooks.Open((Join-Path $Out 'move-formulas.xlsx')); $d = $wb.Worksheets.Item('data'); $u = $wb.Worksheets.Item('use')
        $u.Activate(); [void]$u.Range('A1').Select()
        $u.Range('G1').Formula = '=SUM(data:end!A5)'; $u.Range('G2').Formula = '=data!A1048576'; $u.Range('G3').Formula = '=SUM(data!A1048570:A1048576)'
        if ($name.StartsWith('print')) { $d.PageSetup.PrintArea = '$A$1:$B$4,$A$6:$B$8' }
        & $cases[$name] $wb $d
        $found = [ordered]@{}
        # Seen from the first Cell, whatever row was inserted.
        $u.Activate(); [void]$u.Range('A1').Select()
        foreach ($n in $wb.Names) { $found[$n.Name] = $n.RefersTo }
        $cells = $u.UsedRange.Cells | Where-Object { $_.HasFormula -and $_.Column -in 1, 7 }
        $found['formulas'] = @($cells | ForEach-Object { "$($_.Address($false, $false)) $($_.Formula) -> $($_.Text)" })
        $shown[$name] = $found
        $wb.Close($false)
    }
    $log['moveFormulas'] = $shown
}

# --- move-applied (#889 12.9c2) ---------------------------------------------
# Where conditional formats and validations go, and what they cite, once rows
# and columns are inserted and deleted: one Sheet for each case, the same file
# before and after. The file has a Formula for the first row and the first
# column of all its Cells. Changes: `r+3` inserts a row before the row 3, `c-5:6` deletes the
# columns 5 and 6, `d` is a row of the Sheet `data`.
function New-Applied($wb, [string] $name, $case) {
    $s = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $s.Name = $name
    foreach ($i in 1..12) { $s.Cells.Item($i, 1).Value2 = $i }
    $s.Activate(); $range = $s.Range($case[0].Replace(',', $xl.International(5))); [void]$s.Range($case[1]).Select()
    # In the language of Excel, for the active Cell.
    $cell = $s.Range($case[1]); $cell.Formula = "=$($case[2])"; $local = $cell.FormulaLocal; [void]$cell.ClearContents()
    $format = $range.FormatConditions.Add(2, 0, $local); $format.Interior.Color = 255
    [void]$range.Validation.Add(7, 1, 1, $local)
}
function Step-Applied($wb, [string] $name, [string] $changes) {
    foreach ($change in $changes.Split(' ')) {
        $s = if ($change[0] -eq 'd') { $wb.Worksheets.Item('data') } else { $wb.Worksheets.Item($name) }
        $first, $last = $change.Substring(2).Split(':'); if ($null -eq $last) { $last = $first }
        # Not in a $( ), which would go through every row.
        if ($change[0] -eq 'c') { $lines = $s.Range($s.Columns.Item([int]$first), $s.Columns.Item([int]$last)) } else { $lines = $s.Range($s.Rows.Item([int]$first), $s.Rows.Item([int]$last)) }
        if ($change[1] -eq '+') { [void]$lines.Insert() } else { [void]$lines.Delete() }
    }
}
# What the parts of the Sheets of `path` say, by the name of the Sheet.
function Read-Applied([string] $path) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($path); $found = [ordered]@{}
    $text = { param($name) $reader = New-Object IO.StreamReader($zip.GetEntry($name).Open()); $all = $reader.ReadToEnd(); $reader.Close(); $all }
    $at = 0
    foreach ($sheet in [regex]::Matches((& $text 'xl/workbook.xml'), '<sheet name="([^"]+)"')) {
        $at++; $xml = & $text "xl/worksheets/sheet$at.xml"
        $items = foreach ($m in [regex]::Matches($xml, '(?s)<(?:x14:)?(conditionalFormatting|dataValidation)[ >].*?</(?:x14:)?\1>')) {
            $cells = [regex]::Match($m.Value, 'sqref="([^"]*)"|<xm:sqref>(.*?)<').Groups
            $formulas = [regex]::Matches($m.Value, '<(?:formula1?|xm:f)>(.*?)<') | ForEach-Object { [Net.WebUtility]::HtmlDecode($_.Groups[1].Value) }
            "$($m.Groups[1].Value) $($cells[1].Value)$($cells[2].Value) $($formulas -join ' ')"
        }
        $found[$sheet.Groups[1].Value] = @($items)
    }
    $zip.Dispose(); $found
}
function Build-MoveApplied {
    # The Cells, the one that the Formula is typed for, the Formula, the changes.
    $cases = [ordered]@{
        'c01' = 'E3:E6', 'E3', '$A3>4', 'r+3'; 'c02' = 'E3:E6', 'E3', '$A3>4', 'r+7'; 'c03' = 'E3:E6', 'E3', '$A3>4', 'r-3:6'
        'c04' = 'E3:E6', 'E3', 'E2>0', 'r+3'; 'c05' = 'E3:E6', 'E3', 'E2>0', 'r+4'; 'c06' = 'E3:E6', 'E3', 'A5>0', 'r-4:4'
        'c07' = 'E3:E6', 'E3', 'SUM(A3:A4)>0', 'r+4'; 'c08' = 'E3:E6,G1:G2', 'E3', 'A3>0', 'r-1:1'; 'c09' = 'E3:F6', 'E3', 'E$1>0', 'c-5:5'
        'c10' = 'E1:E1048576', 'E1', 'A1>0', 'r-1:1'; 'c11' = 'E3:E6', 'E3', 'COUNT(data!$A$3:$A$6)>0', 'r+3'; 'c12' = 'E3:E6', 'E3', 'data!$A$3+E2>0', 'r+3'
        'c13' = 'E3:E6', 'E3', '$A3>4', 'r+7 r-3:6'; 'c14' = 'E3:E6', 'E3', 'SUM($A$3:$A$6)>0', 'r-5:5'
    }
    $new = {
        param($cases)
        $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
        while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
        $d = $wb.Worksheets.Item(1); $d.Name = 'data'; foreach ($i in 1..12) { $d.Cells.Item($i, 1).Value2 = $i }
        foreach ($name in $cases.Keys) { New-Applied $wb $name $cases[$name] }
        $wb
    }
    $wb = & $new $cases
    $s = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $s.Name = 'scales'
    foreach ($i in 1..12) { $s.Cells.Item($i, 1).Value2 = $i; $s.Cells.Item($i, 5).Value2 = $i; $s.Cells.Item($i, 6).Value2 = $i }
    $scale = $s.Range('E3:E6').FormatConditions.AddColorScale(2); $scale.ColorScaleCriteria.Item(1).Type = 0; $scale.ColorScaleCriteria.Item(1).Value = '=$A$5'
    $bar = $s.Range('F3:F6').FormatConditions.AddDatabar(); $bar.MinPoint.Modify(0, '=$A$4')
    [void]$s.Range('H3:H6').Validation.Add(3, 1, 1, '=data!$A$3:$A$6'); [void]$s.Range('I3:I6').Validation.Add(1, 1, 1, '=$A$3', '=$A$6')
    $s.Activate(); [void]$s.Range('A1').Select()
    Save-As $wb 'move-applied.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-applied.xlsx'))
    foreach ($name in $cases.Keys) { Step-Applied $wb $name $cases[$name][3] }
    Step-Applied $wb 'scales' 'r+4'; Step-Applied $wb 'data' 'd+4'
    Save-As $wb 'move-applied-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    # In the log only: what loses a reference, and where Excel makes some Cells
    # cite others than before.
    $more = [ordered]@{}
    foreach ($line in @(
            'E3:E6 E3 $A3>4 r+4', 'E3:E6 E3 $A3>4 r-3:3', 'E3:E6 E3 $A3>4 r-3:4', 'E3:E6 E3 $A3>4 r-6:6',
            'E3:E6 E3 E2>0 r-3:3', 'E3:E6 E3 E2>0 r-2:2', 'E3:E6 E3 E2>0 r+4 r-4:4', 'E3:E6 E3 A5>0 r+4',
            'E3:E6 E3 A5>0 r+5', 'E3:E6 E3 A5>0 r+7', 'E3:E6 E3 A5>0 r-5:5', 'E3:E6 E3 $A$5>0 r+5',
            'E3:E6 E3 $A$5>0 r-5:5', 'E3:E6 E3 SUM(A3:A4)>0 r-4:4', 'E3:E6 E3 SUM(A3:A4)>0 r-3:4', 'E3:E6 E3 $A3<>$A2 r+5',
            'E3:E6,G1:G2 E3 A3>0 r+3', 'E3:E6,G1:G2 E3 A3>0 r-1:2', 'E3:E6,G1:G2 E3 A3>0 c-5:5', 'E3:E4,E7:E8 E3 A3>0 r+5',
            'E3:F6 E3 E$1>0 c+5', 'E3:F6 E3 E$1>0 c+6', 'E3:F6 E3 E$1>0 c+7', 'C3:F6 C3 B$3>0 c+5',
            'E1:E1048576 E1 A1>0 r+5', 'E1:E1048576 E1 A1>0 r+1', 'E2:E1048576 E2 E1>0 r+5', 'E1048570:E1048576 E1048570 A1048570>0 r+1',
            'E1048576 E1048576 $A$1>0 r+3', 'E1:E10 E1 A1048576>0 r+5', 'E1:E3 E1 SUM($A$1:A4)>0 r-4:6', 'E3:E6 E3 data!A3>0 r+3',
            'E3:E6 E3 data!A3>0 r-3:3'
        )) { $more["l$($more.Count)"] = $line.Split(' ', 4) }
    $shown = [ordered]@{}
    $temp = Join-Path ([IO.Path]::GetTempPath()) 'cellstream-move-applied.xlsx'
    $run = {
        param($cases)
        $wb = & $new $cases
        foreach ($name in $cases.Keys) { Step-Applied $wb $name $cases[$name][3] }
        if (Test-Path $temp) { Remove-Item $temp -Force }
        $wb.SaveAs($temp, $xlOpenXMLWorkbook); $wb.Close($false)
        $found = Read-Applied $temp; Remove-Item $temp -Force
        foreach ($name in $cases.Keys) { $case = $cases[$name]; $shown["$($case[0]) $($case[2]) $($case[3])"] = $found[$name] }
    }
    & $run $cases
    & $run $more
    # Those that change `data`, each in a file of its own.
    foreach ($change in 'd+4', 'd-3:3') { & $run ([ordered]@{ 'x' = 'E3:E6', 'E3', 'data!A3>0', $change }) }
    & $run ([ordered]@{ 'x' = 'E3:E6', 'E3', 'COUNT(data!$A$3:$A$6)>0', 'd+4' })
    $log['applied'] = $shown
}

# --- move-links (#889 12.9c3) -----------------------------------------------
# Where sparklines and links go, and what they cite, once rows and columns are
# inserted and deleted (`Step-Applied`): the same file before and after. No row
# is inserted right after a sparkline: Excel gives a new one to the new Cell,
# which is in the log only, with what loses its data and where a link leads.
function New-LinksSheet($wb, [string] $name) {
    $s = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $s.Name = $name
    foreach ($r in 1..12) { foreach ($c in 1..4) { $s.Cells.Item($r, $c).Value2 = $r * $c } }
    $s
}
# The sparklines of a Sheet, each with its group, its Cell, its data and the
# dates of the group, and its links.
function Read-Links($s) {
    $at = 0
    foreach ($group in $s.Cells.SparklineGroups) {
        $at++; $dates = try { $group.DateRange } catch { '' }
        foreach ($i in 1..$group.Count) { $line = $group.Item($i); "group $at $($line.Location.Address($false, $false)) $($line.SourceData) dates $dates".Trim() }
    }
    foreach ($link in $s.Hyperlinks) { "link $($link.Range.Address($false, $false)) $($link.Address)#$($link.SubAddress)" }
}
function Build-MoveLinks {
    $new = {
        $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
        while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
        $d = $wb.Worksheets.Item(1); $d.Name = 'data'; foreach ($r in 1..12) { foreach ($c in 1..4) { $d.Cells.Item($r, $c).Value2 = $r + $c } }
        [void]$wb.Names.Add('total', '=data!$A$3:$A$6')
        $wb
    }
    $wb = & $new
    $s = New-LinksSheet $wb 'lines'
    [void]$s.Range('F3:F5').SparklineGroups.Add(1, 'A3:D5')
    $dated = $s.Range('G9').SparklineGroups.Add(2, 'A9:D9'); $dated.DateRange = 'lines!A7:D7'
    [void]$s.Range('H9').SparklineGroups.Add(1, 'data!A3:A6'); [void]$s.Range('H11').SparklineGroups.Add(1, 'total')
    $s = New-LinksSheet $wb 'gone'
    [void]$s.Range('F3:F4').SparklineGroups.Add(1, 'A3:D4'); [void]$s.Hyperlinks.Add($s.Range('F4'), 'http://example.com/gone')
    $s = New-LinksSheet $wb 'links'
    foreach ($link in @(@('F1:G2', '', 'data!A5'), @('F4:G5', '', 'data!A5:B6'), @('F7', '', 'total'), @('F8', 'http://example.com/', ''), @('F9:F11', '', "'links'!A9"), @('G12', 'http://example.com/gone', ''))) {
        [void]$s.Hyperlinks.Add($s.Range($link[0]), $link[1], $link[2], '', 'link')
    }
    $s.Activate(); [void]$s.Range('A1').Select()
    Save-As $wb 'move-links.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-links.xlsx'))
    Step-Applied $wb 'lines' 'c+3 r-4:4 r+2 r-1:1'; Step-Applied $wb 'gone' 'r-3:4'; Step-Applied $wb 'links' 'r-12:12 r-10:10 r+6 r+2 c+1'
    Step-Applied $wb 'data' 'd+4'
    $shown = [ordered]@{}; $after = [ordered]@{}
    foreach ($name in 'lines', 'gone', 'links') { $after[$name] = @(Read-Links $wb.Worksheets.Item($name)) }
    $shown['after'] = $after
    Save-As $wb 'move-links-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    # The Cells of a group and its data, or else a link; the changes.
    foreach ($case in @(
            @('F3', 'A3:D3', 'r+4'), @('F3:F4', 'A3:D4', 'r+4'), @('F3:F4', 'data!A3:D4', 'r+4'), @('F3', 'A3:D3', 'c+7'), @('F3', 'total', 'r+4'),
            @('F9', 'A3:D3', 'r-3:3'), @('F9', 'A3:A6', 'r-2:4'), @('F9', 'data!A3:A6', 'd-3:6'),
            @('F3', '', 'r+4'), @('F3', '', 'd-5:5')
        )) {
        $wb = & $new; $s = New-LinksSheet $wb 'x'
        if ($case[1]) { [void]$s.Range($case[0]).SparklineGroups.Add(1, $case[1]) } else { [void]$s.Hyperlinks.Add($s.Range($case[0]), '', 'data!A5') }
        Step-Applied $wb 'x' $case[2]
        $shown["$($case -join ' ')"] = @(Read-Links $s)
        $wb.Close($false)
    }
    # Where each form of a place leads.
    $wb = & $new; $s = New-LinksSheet $wb 'x'
    foreach ($place in 'A5', 'data!A5:B6', 'data!5:5', 'data!R5C1', 'total', 'data!$A$5', 'data!A5:data!B6', 'data!A5,data!B7') {
        $s.Activate(); [void]$s.Range('H20').Select(); $link = $s.Hyperlinks.Add($s.Range('F1'), '', $place)
        try { [void]$link.Follow(); $shown["place $place"] = "$($xl.ActiveSheet.Name)!$($xl.Selection.Address($false, $false))" } catch { $shown["place $place"] = 'an error' }
    }
    $wb.Close($false)
    $log['moveLinks'] = $shown
}

# --- move-blocks (#889 12.9d) ----------------------------------------------
# Where merges, array Formulas and data tables go once rows and columns are
# inserted and deleted (`Step-Applied`): the same file before and after, and in
# the log what Excel refuses.
$blocks = [ordered]@{
    'merge' = { param($s) $s.Range('F3').Value2 = 7; [void]$s.Range('F3:H5').Merge() }
    'empty merge' = { param($s) [void]$s.Range('F3:H5').Merge() }
    'merge of two' = { param($s) $s.Range('F3').Value2 = 7; [void]$s.Range('F3:F4').Merge() }
    'last merge' = { param($s) [void]$s.Range('F1048575:F1048576').Merge() }
    'whole merge' = { param($s) $s.Range('F1').Value2 = 7; [void]$s.Range('F:G').Merge() }
    'array' = { param($s) $s.Range('F3:F5').FormulaArray = '=A3:A5*2' }
    'dynamic' = { param($s) $s.Range('F3').Formula2 = '=A3:A5*2' }
    'table' = { param($s) $s.Range('F2').Formula = '=A1*10'; foreach ($r in 3..5) { $s.Range("E$r").Value2 = $r }; [void]$s.Range('E2:F5').Table($Missing, $s.Range('A1')) }
    'table of two' = { param($s) $s.Range('E2').Formula = '=A9*10+B9'; foreach ($r in 3, 4) { $s.Range("E$r").Value2 = $r }; $s.Range('F2').Value2 = 5; $s.Range('G2').Value2 = 6; [void]$s.Range('E2:G4').Table($s.Range('A9'), $s.Range('B9')) }
}
# The blocks of a Sheet, from the column E on.
function Read-Blocks($s) {
    foreach ($c in $s.UsedRange.Cells) {
        if ($c.Column -lt 5 -or $c.Row -gt 1048000) { continue }
        $at = $c.Address($false, $false)
        if ($c.MergeCells -and $c.MergeArea.Cells.Item(1, 1).Address($false, $false) -eq $at) { "merge $($c.MergeArea.Address($false, $false)) $($c.Formula)" }
        if ($c.HasSpill -and $c.SpillParent.Address($false, $false) -eq $at) { "dynamic $($c.SpillingToRange.Address($false, $false)) $($c.Formula2)" }
        elseif ($c.HasArray -and $c.CurrentArray.Cells.Item(1, 1).Address($false, $false) -eq $at) { "array $($c.CurrentArray.Address($false, $false)) $($c.Formula)" }
    }
}
function Build-MoveBlocks {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
    $wb.Worksheets.Item(1).Name = 'data'
    $s = New-LinksSheet $wb 'merges'
    foreach ($merge in 'F2:G4', 'F6:G8', 'I2:K2', 'I6:I7', 'K9:K10') { $s.Range($merge).Cells.Item(1, 1).Value2 = 7; [void]$s.Range($merge).Merge() }
    $s = New-LinksSheet $wb 'arrays'
    $s.Range('F2:F4').FormulaArray = '=A2:A4*2'; $s.Range('F7').Formula2 = '=A7:A9*2'; $s.Range('F12').Formula2 = '=A12:C12*2'; $s.Range('H2').FormulaArray = '=A2:A4*3'
    $s = New-LinksSheet $wb 'gone'
    $s.Range('F2:F4').FormulaArray = '=A2:A4*2'; $s.Range('F7').Formula2 = '=A7:A9*2'
    & $blocks['table'] (New-LinksSheet $wb 'table'); & $blocks['table of two'] (New-LinksSheet $wb 'two')
    & $blocks['table'] (New-LinksSheet $wb 'gone table')
    $s.Activate(); [void]$s.Range('A1').Select()
    Save-As $wb 'move-blocks.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-blocks.xlsx'))
    Step-Applied $wb 'merges' 'r+3 r-8:9 c+10 r+1'; Step-Applied $wb 'arrays' 'r+8 r+2 c+1 r-14:14'; Step-Applied $wb 'gone' 'r-2:4 r-4:4'
    Step-Applied $wb 'table' 'r+1 r+7 c+2'; Step-Applied $wb 'two' 'r+5 c+2 r-7:8'; Step-Applied $wb 'gone table' 'r-3:5'
    Save-As $wb 'move-blocks-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    $shown = [ordered]@{}
    foreach ($line in @(
            'merge|r+6', 'merge|c+9', 'merge|r+4', 'merge|r-3:3', 'empty merge|r-3:3', 'merge|r-3:5', 'merge of two|r-4:4', 'last merge|r+1', 'whole merge|r+3',
            'array|r+3', 'array|r+4', 'array|r+6', 'array|c+6', 'array|r-3:3', 'array|r-3:4', 'array|r-3:5', 'array|r-2:6',
            'dynamic|r+3', 'dynamic|r+4', 'dynamic|r+6', 'dynamic|r-3:3', 'dynamic|r-4:4', 'dynamic|r-3:5',
            'table|r+2', 'table|r+3', 'table|r+4', 'table|r+6', 'table|c+5', 'table|c+6', 'table|r-1:1', 'table|r-2:2', 'table|r-4:4', 'table|r-3:5', 'table|r-2:5', 'table|c-5:5', 'table|c-6:6',
            'table of two|c+7', 'table of two|r-9:9', 'table of two|c-6:7', 'table of two|c-7:7'
        )) {
        $name, $changes = $line.Split('|')
        $wb = $xl.Workbooks.Add(); $s = New-LinksSheet $wb 'x'; & $blocks[$name] $s
        try { Step-Applied $wb 'x' $changes; $shown["$name $changes"] = @(Read-Blocks $s) } catch { $shown["$name $changes"] = 'refused' }
        $wb.Close($false)
    }
    $log['moveBlocks'] = $shown
}

# --- move-pivots (#889 12.9d2) ---------------------------------------------
# Where pivot tables and their sources go once rows and columns are inserted
# and deleted (`Step-Applied`): the same file before and after, and in the log
# what Excel refuses. A source of more ranges is only in the log: without the
# personal information Excel links it to the path of its own file.
$pivotRows = @('key', 'value', 'other', 'zone'), @('a', 1, 'x', 'n'), @('b', 2, 'y', 's'), @('a', 3, 'x', 'n'), @('b', 4, 'y', 's'), @('c', 5, 'x', 'n'), @('c', 6, 'y', 's')
# A Workbook whose first Sheet, `data`, has the source in B2:E8.
function New-PivotsBook {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
    $s = $wb.Worksheets.Item(1); $s.Name = 'data'
    foreach ($r in 0..6) { foreach ($c in 0..3) { $cell = $s.Cells.Item($r + 2, $c + 2); if ($r -gt 0 -and $c -eq 1) { $cell.Value2 = [double]$pivotRows[$r][$c] } else { $cell.Value2 = [string]$pivotRows[$r][$c] } } }
    $wb
}
# The Sheet `name` with a pivot table at each of `places`, of one cache: the
# filters `pages` are one below the other, or side by side if they go `over`.
function New-PivotsSheet($wb, [string] $name, $source, [string[]] $places, [string[]] $pages = @(), [bool] $over = $false) {
    $s = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $s.Name = $name
    $ranges = $source -is [array]
    $cache = $wb.PivotCaches().Create($(if ($ranges) { 3 } else { 1 }), $source); $at = 0
    foreach ($place in $places) {
        $at++; $pivot = $cache.CreatePivotTable("${name}!$place", "$name$at")
        if ($ranges) { continue }
        if ($over) { $pivot.PageFieldOrder = 2; $pivot.PageFieldWrapCount = 2 }
        $pivot.PivotFields('key').Orientation = 1; [void]$pivot.AddDataField($pivot.PivotFields('value'))
        foreach ($page in $pages) { $pivot.PivotFields($page).Orientation = 3 }
    }
    $s
}
$pivotSource = 'data!R2C2:R8C5'
$pivotRanges = @('data!R2C2:R5C3', 'one'), @('data!R6C2:R8C3', 'two')
$pivotSheets = @{
    'plain' = { param($wb) New-PivotsSheet $wb 'x' $pivotSource 'R4C3' }
    'filter' = { param($wb) New-PivotsSheet $wb 'x' $pivotSource 'R6C3' 'other' }
    'filters' = { param($wb) New-PivotsSheet $wb 'x' $pivotSource 'R7C3' 'other', 'zone' }
    'over' = { param($wb) New-PivotsSheet $wb 'x' $pivotSource 'R6C3' 'other', 'zone' $true }
    'name' = { param($wb) [void]$wb.Names.Add('total', '=data!$B$2:$E$8'); New-PivotsSheet $wb 'x' 'total' 'R4C3' }
    'ranges' = { param($wb) New-PivotsSheet $wb 'x' $pivotRanges 'R6C3' }
}
function Build-MovePivots {
    $wb = New-PivotsBook
    [void]$wb.Names.Add('total', '=data!$B$2:$E$8')
    $s = New-PivotsSheet $wb 'filters' $pivotSource 'R6C3' 'other', 'zone' $true
    $s.Activate(); [void]$s.PivotTables(1).PivotSelect('', 0, $true)
    $s = New-PivotsSheet $wb 'two' $pivotSource 'R4C3', 'R4C8'
    $s = New-PivotsSheet $wb 'named' 'total' 'R4C3'
    $s.Activate(); [void]$s.Range('A1').Select()
    Save-As $wb 'move-pivots.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-pivots.xlsx'))
    Step-Applied $wb 'data' 'r+4 r-7:7 c+3 r+1 c+1'; Step-Applied $wb 'filters' 'r+4 c+8 r-1:2 c+3'
    Step-Applied $wb 'two' 'c+7 r+9 r-2:2 c+1'; Step-Applied $wb 'named' 'c+3 r-1:1'
    Save-As $wb 'move-pivots-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    $shown = [ordered]@{}
    foreach ($line in @(
            'plain|r+4', 'plain|r+5', 'plain|r+8', 'plain|r+9', 'plain|c+3', 'plain|c+4', 'plain|c+5', 'plain|r-3:3', 'plain|r-4:4', 'plain|r-5:5', 'plain|r-3:4', 'plain|c-4:4', 'plain|r-4:8', 'plain|c-3:4',
            'filter|r+4', 'filter|r+5', 'filter|r+6', 'filter|r-5:5', 'filter|r-4:5', 'filter|r-6:10', 'filter|r-4:10', 'filters|r+5', 'filters|r+4', 'over|c+5', 'over|c+6', 'over|c+7', 'over|c+8', 'over|c-6:7', 'over|c-8:8',
            'plain|dr+2', 'plain|dr+4', 'plain|dr+9', 'plain|dc+3', 'plain|dc+6', 'plain|dr-4:5', 'plain|dr-2:2', 'plain|dr-3:8', 'plain|dc-3:3', 'plain|dr-1:9', 'name|dr+4', 'name|dr-2:8', 'ranges|dr+4', 'ranges|dr-5:6', 'ranges|dr-6:8'
        )) {
        $name, $changes = $line.Split('|')
        $wb = New-PivotsBook; $s = & $pivotSheets[$name] $wb
        if ($changes[0] -eq 'd') { $of = 'data'; $change = $changes.Substring(1) } else { $of = 'x'; $change = $changes }
        try {
            Step-Applied $wb $of $change
            $shown["$name $changes"] = @(foreach ($pivot in $s.PivotTables()) { $pivot.TableRange2.Address($false, $false); $pivot.SourceData; try { [void]$pivot.PivotCache().Refresh() } catch { 'it does not refresh' } })
        } catch { $shown["$name $changes"] = 'refused' }
        $wb.Close($false)
    }
    $log['movePivots'] = $shown
}

# --- move-tables (#889 12.9e) ---------------------------------------------
# Where tables, their filters and their Formulas go once rows and columns are
# inserted and deleted (`Step-Applied`): the same file before and after, and in
# the log what is left of each table, one Workbook for each case, or `refused`.
# The table `name` in C4 of `$s`, or at another place, of five rows of data.
function New-Table($s, [string] $name, [string[]] $heads = @('h1', 'h2', 'h3', 'h4'), [int] $top = 4, [int] $left = 3, [int] $rows = 5) {
    foreach ($c in 0..($heads.Count - 1)) {
        $s.Cells.Item($top, $left + $c).Value2 = [string]$heads[$c]
        foreach ($r in 1..$rows) { $s.Cells.Item($top + $r, $left + $c).Value2 = [double](10 * $r + $c) }
    }
    $table = $s.ListObjects.Add(1, $s.Range($s.Cells.Item($top, $left), $s.Cells.Item($top + $rows, $left + $heads.Count - 1)), $Missing, 1)
    $table.Name = $name; $table
}
$tableSheets = @{
    'plain' = { param($s) [void](New-Table $s 'Tab') }
    'total' = { param($s) $t = New-Table $s 'Tab'; $t.ShowTotals = $true }
    'nohead' = { param($s) $t = New-Table $s 'Tab'; $t.ShowHeaders = $false }
    'nohead total' = { param($s) $t = New-Table $s 'Tab'; $t.ShowTotals = $true; $t.ShowHeaders = $false }
    'taken' = { param($s) [void](New-Table $s 'Tab' 'h1', 'Column1', 'Colonna1', 'h4') }
    'beside' = { param($s) [void](New-Table $s 'Tab'); [void](New-Table $s 'Side' 'k1', 'k2' 6 8 2) }
    'below' = { param($s) [void](New-Table $s 'Tab'); [void](New-Table $s 'Side' 'k1', 'k2', 'k3', 'k4' 14 3 4) }
}
function Build-MoveTables {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
    $s = $wb.Worksheets.Item(1); $s.Name = 'data'
    $add = { param($name) $n = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $n.Name = $name; $n }
    # A filter, an order, two calculated columns and a totals row.
    $t = New-Table $s 'Tab' 'key', 'h2', 'h3', 'h4', 'h5'
    $s.Range('A1').Value2 = [double]2; $s.Range('B12').Value2 = 'below'
    $s.Range('F5:F9').Formula = '=Tab[[#This Row],[key]]*$A$1'; $s.Range('G5:G9').Formula = '=N(G4)+D5'
    $t.ShowTotals = $true; $t.ListColumns.Item(5).TotalsCalculation = 0
    $s.Range('C10').Value2 = 'Tot'; $s.Range('D10').Formula = '=MAX(D5:D9)*$A$1'; $t.ListColumns.Item(3).TotalsCalculation = 1
    [void]$t.Sort.SortFields.Add($s.Range('D5:D9'), 0, 1); $t.Sort.Header = 1; $t.Sort.Apply()
    [void]$t.Range.AutoFilter(2, '>5')
    $s = & $add 'empty'; [void](New-Table $s 'Empty'); $s.Range('H5').Value2 = 'beside'; $s.Range('C11').Value2 = 'below'
    $s = & $add 'gone'; [void](New-Table $s 'Gone'); [void](New-Table $s 'Left' 'k1', 'k2' 14)
    $s = & $add 'totals'; $t = New-Table $s 'Sums'; $t.ShowTotals = $true
    $s = & $add 'bare'; $t = New-Table $s 'Bare'; $t.ShowHeaders = $false
    $s = & $add 'use'; $n = 0
    foreach ($f in '=SUM(Tab[h2])', '=SUM(Tab[[h2]:[h4]])', '=SUM(Tab)', '=ROWS(Empty)', '=SUM(data!D5:D9)', '=SUM(Tab[#All])') { $n++; $s.Cells.Item($n, 1).Formula = [string]$f }
    $s = & $add 'pivot'
    $pivot = $wb.PivotCaches().Create(1, 'Left').CreatePivotTable('pivot!R4C3', 'p')
    $pivot.PivotFields('k1').Orientation = 1; [void]$pivot.AddDataField($pivot.PivotFields('k2'))
    Save-As $wb 'move-tables.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-tables.xlsx'))
    Step-Applied $wb 'data' 'r+7 r-10:10 r+2 c+2 r+13'; Step-Applied $wb 'empty' 'r-5:9'
    Step-Applied $wb 'gone' 'r-3:10 r+7'; Step-Applied $wb 'totals' 'r+10 r-9:11'; Step-Applied $wb 'bare' 'r+5 r+7 r-6:6 c-1:1'
    Save-As $wb 'move-tables-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    $shown = [ordered]@{}
    foreach ($line in @(
            'plain|r+4', 'plain|r+5', 'plain|r+7', 'plain|r+9', 'plain|r+10', 'plain|r+7:9', 'plain|r-6:6', 'plain|r-5:5', 'plain|r-9:9', 'plain|r-5:8', 'plain|r-5:9', 'plain|r-5:11', 'plain|r-8:10',
            'plain|r-4:4', 'plain|r-4:6', 'plain|r-3:4', 'plain|r-4:9', 'plain|r-3:10', 'plain|r-5:9 r-5:5', 'plain|r-5:9 r+5',
            'plain|c+3', 'plain|c+4', 'plain|c+5:6', 'plain|c+6', 'plain|c+7', 'plain|c+4 c+6', 'plain|c-3:3', 'plain|c-4:5', 'plain|c-6:8', 'plain|c-3:6', 'plain|c+4 c-4:4 c+5', 'taken|c+4', 'taken|c+4:5',
            'total|r+10', 'total|r+11', 'total|r-10:10', 'total|r-9:10', 'total|r-5:9', 'total|r-5:10', 'total|r-4:10',
            'nohead|r+5', 'nohead|r+6', 'nohead|r+10', 'nohead|r-5:5', 'nohead|r-5:9', 'nohead|c+4', 'nohead total|r-5:9', 'nohead total|r-3:9', 'nohead total|r-5:10',
            'beside|r+4', 'beside|r+5', 'beside|r+6', 'beside|r+7', 'beside|r+9', 'beside|r-5:5', 'beside|r-7:7', 'beside|r-6:8', 'beside|r-9:9', 'beside|r-5:9', 'beside|r-4:9',
            'below|c+3', 'below|c+4', 'below|c-4:4', 'below|c-3:6', 'below|r-4:9', 'below|r-9:13', 'below|r-8:18', 'below|r-4:18'
        )) {
        $name, $changes = $line.Split('|')
        $wb = $xl.Workbooks.Add(); $s = $wb.Worksheets.Item(1); $s.Name = 'x'; & $tableSheets[$name] $s
        try {
            Step-Applied $wb 'x' $changes
            $shown["$name $changes"] = @(foreach ($t in $s.ListObjects) { "$($t.Name) $($t.Range.Address($false, $false)) $(@($t.ListColumns | ForEach-Object { $_.Name }) -join ' ')$(if ($t.ShowTotals) { ' with totals' })" })
        } catch { $shown["$name $changes"] = 'refused' }
        $wb.Close($false)
    }
    $log['moveTables'] = $shown
}

# --- move-table-columns (#889 12.9e2) ---------------------------------------
# Columns inserted in tables and deleted from them, before and after; the cases
# are in the log of `move-tables`. Excel names a new column after the one on its
# left, or in the language of its interface.
function Build-MoveTableColumns {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
    $s = $wb.Worksheets.Item(1); $s.Name = 'data'
    $add = { param($name) $n = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)); $n.Name = $name; $n }
    # Two filters, an order by two columns, two calculated columns and a totals row.
    $t = New-Table $s 'Tab' 'key', 'h2', 'h3', 'h4', 'h5'
    $s.Range('A1').Value2 = [double]2; $s.Range('B12').Value2 = 'below'; $s.Range('J6').Value2 = 'right'
    $s.Range('C4').Interior.Color = 65535
    $s.Range('F5:F9').Formula = '=Tab[[#This Row],[key]]*$A$1'; $s.Range('G5:G9').Formula = '=N(G4)+D5'
    $t.ShowTotals = $true; $t.ListColumns.Item(5).TotalsCalculation = 0
    $s.Range('C10').Value2 = 'Tot'; $s.Range('D10').Formula = '=MAX(D5:D9)*$A$1'; $t.ListColumns.Item(3).TotalsCalculation = 1
    [void]$t.Sort.SortFields.Add($s.Range('D5:D9'), 0, 1); [void]$t.Sort.SortFields.Add($s.Range('E5:E9'), 0, 2); $t.Sort.Header = 1; $t.Sort.Apply()
    [void]$t.Range.AutoFilter(2, '>15'); [void]$t.Range.AutoFilter(5, '<140')
    $s = & $add 'few'; $t = New-Table $s 'Few'; [void]$t.Range.AutoFilter(2, '>15')
    $s = & $add 'bare'; $t = New-Table $s 'Bare'; $t.ShowHeaders = $false
    $s = & $add 'use'; $n = 0
    foreach ($f in '=SUM(Tab[h2])', '=SUM(Tab[[h2]:[h4]])', '=SUM(Tab)', '=Tab[[#Headers],[h2]]', '=SUM(data!D5:D9)', '=SUM(Tab[#All])', '=SUM(Few[h4])', '=SUM(Few)') { $n++; $s.Cells.Item($n, 1).Formula = [string]$f }
    [void]$wb.Names.Add('second', '=Tab[h2]')
    Save-As $wb 'move-table-columns.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-table-columns.xlsx'))
    Step-Applied $wb 'data' 'c+5 c+4:5 c-8:8 c+1'; Step-Applied $wb 'few' 'c-4:5'; Step-Applied $wb 'bare' 'c+4 c-3:3'
    Save-As $wb 'move-table-columns-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
}

# --- move-drawings (#889 12.9f) ---------------------------------------------
# Shapes of each placement, in the middle of the Cells (`mid`) and on their
# edges (`edge`), lines without a height, and charts, before and after rows and
# columns are inserted and deleted; `ends` in the log is what Excel does with a
# shape at the end of the grid.
function Add-Placed($s) {
    foreach ($i in 1..20) { $s.Cells.Item($i, 1).Value2 = [double]$i; $s.Cells.Item($i, 2).Value2 = [double]($i % 7) }
    $s.Rows.Item(6).RowHeight = 40; $s.Rows.Item(10).RowHeight = 25; $s.Rows.Item(12).Hidden = $true
    $s.Columns.Item(4).ColumnWidth = 20; $s.Columns.Item(7).ColumnWidth = 3; $s.Columns.Item(9).Hidden = $true
    $a = $s.Range('C4'); $b = $s.Range('F8')
    foreach ($p in 1, 2, 3) {
        $r = $s.Shapes.AddShape(1, $a.Left + 10, $a.Top + 5, $b.Left - $a.Left + 2, $b.Top - $a.Top + 1); $r.Name = "mid$p"; $r.Placement = $p
        $r = $s.Shapes.AddShape(1, $a.Left, $a.Top, $b.Left - $a.Left, $b.Top - $a.Top); $r.Name = "edge$p"; $r.Placement = $p
        $r = $s.Shapes.AddLine($a.Left, $a.Top, $b.Left, $a.Top); $r.Name = "line$p"; $r.Placement = $p
    }
    $r = $s.Shapes.AddShape(1, 700, 10, 50, 20); $r.Name = 'text'; $r.DrawingObject.Formula = "=$($s.Name)!`$B`$9"
    foreach ($name in 'inside', 'under') {
        $c = $s.ChartObjects().Add($a.Left, $a.Top + 5, 150, $(if ($name -eq 'inside') { 60 } else { 200 })); $c.Name = $name; $c.Chart.ChartType = 51
        while ($c.Chart.SeriesCollection().Count) { [void]$c.Chart.SeriesCollection(1).Delete() }
        $q = $c.Chart.SeriesCollection().NewSeries(); $q.Values = $s.Range($(if ($name -eq 'inside') { 'B4:B7' } else { 'B4:B12' })); $q.XValues = $s.Range('A4:A12')
    }
}
function Build-MoveDrawings {
    $wb = $xl.Workbooks.Add(); $wb.RemovePersonalInformation = $true
    while ($wb.Worksheets.Count -gt 1) { [void]$wb.Worksheets.Item(2).Delete() }
    foreach ($name in 'rows', 'columns', 'both', 'gone') {
        if ($name -eq 'rows') { $s = $wb.Worksheets.Item(1) } else { $s = $wb.Worksheets.Add($Missing, $wb.Worksheets.Item($wb.Worksheets.Count)) }
        $s.Name = $name; Add-Placed $s
    }
    Save-As $wb 'move-drawings.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'move-drawings.xlsx'))
    Step-Applied $wb 'rows' 'r+5:6 r-8:8 r+2 r+4'; Step-Applied $wb 'columns' 'c+4 c-6:6 c+2:3 c+3'
    Step-Applied $wb 'both' 'r-3:6 c-3:3 r+1 c+4'; Step-Applied $wb 'gone' 'r-4:8'
    Save-As $wb 'move-drawings-excel.xlsx' $xlOpenXMLWorkbook; $wb.Close($false)

    $shown = [ordered]@{}
    foreach ($case in @('A1048574', 'C1048575', '2:'), @('A1048574', 'C1048576', '2:'), @('XFB3', 'XFC5', 'A:'), @('XFB3', 'XFD5', 'A:')) {
        foreach ($p in 1, 2, 3) {
            foreach ($count in 1, 2) {
                $wb = $xl.Workbooks.Add(); $s = $wb.Worksheets.Item(1); $a = $s.Range($case[0]); $b = $s.Range($case[1])
                $r = $s.Shapes.AddShape(1, $a.Left + 2, $a.Top + 2, $b.Left - $a.Left + 5, $b.Top - $a.Top + 5); $r.Placement = $p
                $last = if ($case[2] -eq '2:') { 1 + $count } else { 'AB'[$count - 1] }
                try { [void]$s.Range("$($case[2])$last").Insert(); $end = 'moves' } catch { $end = 'refused' }
                $shown["$($case[0]):$($case[1]) placement $p, $count inserted"] = $end
                $wb.Close($false)
            }
        }
    }
    $log['ends'] = $shown
}

# --- remove-sheets-xls (#889 12.8u) -----------------------------------------
# remove-sheets.xlsx as an xls, before and after the same Sheet is removed.
function Build-RemoveSheetsXls {
    $wb = $xl.Workbooks.Open((Join-Path $Out 'remove-sheets.xlsx')); $wb.CheckCompatibility = $false; $wb.RemovePersonalInformation = $true
    Save-As $wb 'remove-sheets.xls' $xlExcel8
    $wb.Close($false)
    $wb = $xl.Workbooks.Open((Join-Path $Out 'remove-sheets.xls')); $wb.CheckCompatibility = $false
    [void]$wb.Sheets.Item('tre').Delete()
    $xl.CalculateFull()
    $use = $wb.Worksheets.Item('cinque'); $shown = [ordered]@{}
    foreach ($r in 1..7) { $c = $use.Cells.Item($r, 1); $shown["A$r"] = "$($c.Formula) -> $($c.Text)" }
    foreach ($name in $wb.Names) { $shown["name $($name.Name)"] = $name.RefersTo }
    $shown['active'] = $wb.ActiveSheet.Name
    $shown['link'] = $use.Range('B1').Hyperlinks.Item(1).SubAddress
    Save-As $wb 'remove-sheets-excel.xls' $xlExcel8
    $wb.Close($false)
    $log['removeSheetsXls'] = $shown
}

# --- column-elements (#889 12.8b) -------------------------------------------
# What Excel shows of each form of `<cols>`, and which columns take another
# default width (`StandardWidth`); the forms that it refuses, in the log only.
function Build-ColumnElements {
    $temp = Join-Path $env:TEMP 'cellstream-column-elements'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    & python -I (Join-Path $PSScriptRoot '..\..\..\..\..\scripts\column_element_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/column_element_probes.py failed ($LASTEXITCODE)" }
    $source = Join-Path $temp 'column-elements.xlsx'
    $wb = $xl.Workbooks.Open($source)
    $wb.RemovePersonalInformation = $true
    $shown = [ordered]@{}
    foreach ($ws in $wb.Worksheets) {
        $before, $after = foreach ($standard in $null, 30) {
            if ($standard) { $ws.StandardWidth = $standard }
            @(foreach ($c in 1..8) { [math]::Round($ws.Columns.Item($c).Width * 96 / 72, 2) }) -join ', '
        }
        $shown[$ws.Name] = "A to H: $before px; StandardWidth 30: $after px"
    }
    Save-As $wb 'column-elements-standard.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)
    foreach ($f in Get-ChildItem (Join-Path $temp 'alone') -File) {
        try { $wb = $xl.Workbooks.Open($f.FullName, 0, $true); $wb.Close($false); $shown[$f.BaseName] = 'opened' }
        catch { $shown[$f.BaseName] = 'refused' }
    }
    Copy-Item $source (Join-Path $Out 'column-elements.xlsx') -Force
    $log['columnElements'] = $shown
    Remove-Item $temp -Recurse -Force
}

# --- custom-properties (#827 11.4a, #47) ------------------------------------
# A custom Document Property of each type Excel gives (msoPropertyType: number
# 1, Boolean 2, date 3, string 4, float 5), saved in the three formats. The
# date is an instant: Excel takes it in the local time.
function Build-CustomProperties {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'custom-properties'
    Set-Value $ws.Range('A1') ('see custom document properties')
    $custom = $wb.CustomDocumentProperties
    foreach ($property in @(
        @('Text', 4, "è 日本語`nline"), @('Integer', 1, 42), @('Large', 5, 3e9), @('Yes', 2, $true),
        @('Date', 3, [datetime]::new(2026, 12, 24, 9, 30, 0, [DateTimeKind]::Utc).ToLocalTime()),
        @('Empty', 4, ''), @('Long', 4, ('x' * 300)))) {
        [void][System.__ComObject].InvokeMember('Add', [Reflection.BindingFlags]::InvokeMethod, $null, $custom, @($property[0], $false, $property[1], $property[2]))
    }
    Save-All $wb 'custom-properties' @('xlsx', 'ods', 'xls')
    $wb.Close($false)

    # What Excel reads of the forms that it does not write, one file each
    # (scripts/custom_property_probes.py), and of the files of cellstream (the
    # `custom_properties` example).
    $temp = Join-Path $env:TEMP 'cellstream-custom-properties'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    & python -I (Join-Path $repo 'scripts\custom_property_probes.py') $temp
    if ($LASTEXITCODE -ne 0) { throw "scripts/custom_property_probes.py failed ($LASTEXITCODE)" }
    Push-Location $repo
    try {
        & cargo run --quiet --example custom_properties -- $temp
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example custom_properties failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $read = [ordered]@{}
    foreach ($line in Get-Content (Join-Path $temp 'labels.txt') -Encoding UTF8) {
        $file, $label = $line -split "`t", 2
        $extension = [IO.Path]::GetExtension($file).Substring(1)
        # Before and After are only the neighbours of the form.
        $read["$extension, $label"] = @(Read-CustomProperties (Join-Path $temp $file) | Where-Object { $_ -notmatch '^(Before|After): ' }) -join '; '
    }
    $log['read'] = $read
    $written = [ordered]@{}
    foreach ($extension in 'xlsx', 'xls', 'ods') { $written[$extension] = @(Read-CustomProperties (Join-Path $temp "written.$extension")) }
    $log['written'] = $written
    Copy-Item (Join-Path $temp 'forms.json') (Join-Path $Out 'custom-property-forms.json') -Force
    Remove-Item $temp -Recurse -Force
}

# The custom properties that Excel reads in $path, as `name: type value`: a
# date in UTC, a long name or text as its length.
function Read-CustomProperties([string] $path) {
    try { $wb = $xl.Workbooks.Open($path) } catch { return 'Excel does not open it' }
    $get = [Reflection.BindingFlags]::GetProperty
    $custom = $wb.CustomDocumentProperties
    $count = [System.__ComObject].InvokeMember('Count', $get, $null, $custom, $null)
    for ($at = 1; $at -le $count; $at++) {
        $item = [System.__ComObject].InvokeMember('Item', $get, $null, $custom, @($at))
        $name, $type, $value = foreach ($member in 'Name', 'Type', 'Value') { [System.__ComObject].InvokeMember($member, $get, $null, $item, $null) }
        if ($name.Length -gt 60) { $name = "name of $($name.Length)" }
        if ($value -is [datetime]) { $value = $value.ToUniversalTime().ToString('s') + 'Z' }
        elseif ($value -is [string] -and $value.Length -gt 60) { $value = "text of $($value.Length)" }
        else { $value = [Convert]::ToString($value, [Globalization.CultureInfo]::InvariantCulture) }
        "${name}: $type $value"
    }
    $wb.Close($false)
}

# --- office-properties (#827 11.4b, #48) ------------------------------------
# The category, manager, company and status, saved in the three formats: Excel
# loses them in ods.
function Build-OfficeProperties {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'office-properties'
    # Without personal information Excel saves the manager and the company empty:
    # the author is then the user name, which must not be a person's.
    if ($xl.UserName -ne 'cellstream') { throw "Excel user name is '$($xl.UserName)', not cellstream" }
    $wb.RemovePersonalInformation = $false
    Set-Value $ws.Range('A1') ('see document properties')
    foreach ($property in @(@('Category', 'Categoria è'), @('Manager', '日本語 😀'), @('Company', "Rossi & C. <srl>`nMilano"), @('Content status', 'Bozza'))) {
        $item = [System.__ComObject].InvokeMember('Item', [Reflection.BindingFlags]::GetProperty, $null, $wb.BuiltinDocumentProperties, @($property[0]))
        [void][System.__ComObject].InvokeMember('Value', [Reflection.BindingFlags]::SetProperty, $null, $item, @($property[1]))
    }
    # Then Excel writes also the folder in the xlsx (x15ac:absPath): one whose
    # path has no user name. Save-All reads this $Out.
    $final = $Out; $Out = 'C:\cellstream-fixtures-office'
    [void](New-Item -ItemType Directory -Path $Out)
    try {
        Save-All $wb 'office-properties' @('xlsx', 'ods', 'xls')
        $wb.Close($false)
        Move-Item (Join-Path $Out 'office-properties.*') $final -Force
    } finally { Remove-Item $Out -Recurse -Force }
}

# --- strict (#827 11.6a, #51) -----------------------------------------------
# The same workbook saved as xlsx Strict (format 61) and Transitional, so that
# the second says how the first must read. The dates are not here: Excel
# writes them with another base in Strict (README).
function Build-Strict {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'cells'
    # As office-properties: the manager and the company need the personal
    # information, and then the path of the folder must have no user name.
    if ($xl.UserName -ne 'cellstream') { throw "Excel user name is '$($xl.UserName)', not cellstream" }
    $wb.RemovePersonalInformation = $false
    Set-Value $ws.Range('A1') ("testo è 日本語")
    Set-Value $ws.Range('A2') ('bold and red'); $ws.Range('A2').Characters(1, 4).Font.Bold = $true
    Set-Value $ws.Range('A3') (-7.25)
    Set-Value $ws.Range('A4') ($true)
    $ws.Range('A5').Formula = '=1/0'
    $ws.Range('A6').Formula2 = '=SEQUENCE(2)'
    $ws.Range('A8').Formula2 = '=SEQUENCE(2)'; Set-Value $ws.Range('A9') ('x')   # #SPILL!
    $ws.Range('A10').Formula = '=A3*2'
    $c = $ws.Range('C2'); Set-Value $c ('borders')
    $at = 0
    foreach ($edge in $xlEdgeLeft, $xlEdgeRight, $xlEdgeTop, $xlEdgeBottom) {
        $c.Borders.Item($edge).LineStyle = ($xlContinuous, $xlDouble, $xlDash, $xlDot)[$at]
        $c.Borders.Item($edge).Color = (0x0000FF, 0x00FF00, 0xFF0000, 0x808080)[$at]
        $at++
    }
    $c = $ws.Range('C4'); Set-Value $c ('font'); $c.Font.ThemeColor = 5; $c.Font.Italic = $true; $c.Font.Size = 14
    $c = $ws.Range('C5'); Set-Value $c ('fill'); $c.Interior.Color = 0x00FFFF; $c.HorizontalAlignment = -4152; $c.WrapText = $true
    $c = $ws.Range('C6'); Set-NumberFormat $c '#,##0.00 "kg"'; Set-Value $c (1234.5); $c.Locked = $false
    $ws.Range('E1:F2').Merge(); Set-Value $ws.Range('E1') ('merged')
    $ws.Columns.Item(3).ColumnWidth = 20; $ws.Columns.Item(8).Hidden = $true
    $hidden = $wb.Worksheets.Add($Missing, $ws); $hidden.Name = 'hidden'; $hidden.Visible = $xlSheetHidden
    $chart = $wb.Charts.Add($Missing, $wb.Sheets.Item($wb.Sheets.Count)); $chart.Name = 'chart'
    foreach ($property in @(@('Title', 'Titolo'), @('Category', 'Categoria'), @('Manager', 'Responsabile'), @('Company', 'Azienda'))) {
        $item = [System.__ComObject].InvokeMember('Item', [Reflection.BindingFlags]::GetProperty, $null, $wb.BuiltinDocumentProperties, @($property[0]))
        [void][System.__ComObject].InvokeMember('Value', [Reflection.BindingFlags]::SetProperty, $null, $item, @($property[1]))
    }
    foreach ($property in @(@('Text', 4, 'testo'), @('Integer', 1, 42), @('Yes', 2, $true))) {
        [void][System.__ComObject].InvokeMember('Add', [Reflection.BindingFlags]::InvokeMethod, $null, $wb.CustomDocumentProperties, @($property[0], $false, $property[1], $property[2]))
    }
    $final = $Out; $Out = 'C:\cellstream-fixtures-strict'
    [void](New-Item -ItemType Directory -Path $Out)
    try {
        Save-As $wb 'strict-transitional.xlsx' $xlOpenXMLWorkbook
        Save-As $wb 'strict.xlsx' $xlOpenXMLStrictWorkbook
        $wb.Close($false)
        Move-Item (Join-Path $Out 'strict*.xlsx') $final -Force
    } finally { Remove-Item $Out -Recurse -Force }
}

# --- strict-dates (#827 11.6a, #51) -----------------------------------------
# The same dates saved as xlsx Strict and Transitional. `same` must read the
# same in the two; in `early`, before 1 March 1900, Excel shows other dates in
# Strict (README).
function Build-StrictDates {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'same'
    $row = 1
    foreach ($serial in 61, 61.25, 46380, 46380.4375, 46380.123456789, 46380.99999999, 2958465, -3, -0.5) {
        $column = 1
        foreach ($format in 'yyyy-mm-dd', 'yyyy-mm-dd hh:mm:ss', 'hh:mm:ss', 'General') {
            $c = $ws.Cells.Item($row, $column); Set-NumberFormat $c $format; Set-Value $c ([double]$serial); $column++
        }
        $c = $ws.Cells.Item($row, 5); Set-NumberFormat $c 'yyyy-mm-dd hh:mm:ss'; $c.Formula = "=D$row+0"
        $row++
    }
    # Excel writes the elapsed times to the millisecond.
    foreach ($serial in 0, 0.25, 1, 1.5, 60, 46380.4375, -0.5) {
        $c = $ws.Cells.Item($row, 1); Set-NumberFormat $c 'hh:mm:ss'; Set-Value $c ([double]$serial)
        $c = $ws.Cells.Item($row, 2); Set-NumberFormat $c '[h]:mm:ss'; Set-Value $c ([double]$serial)
        $row++
    }
    $early = $wb.Worksheets.Add($Missing, $ws); $early.Name = 'early'
    $row = 1
    foreach ($serial in 0, 0.25, 1, 1.5, 59, 60, 60.5) {
        $c = $early.Cells.Item($row, 1); Set-NumberFormat $c 'yyyy-mm-dd'; Set-Value $c ([double]$serial)
        $c = $early.Cells.Item($row, 2); Set-NumberFormat $c 'yyyy-mm-dd hh:mm:ss'; Set-Value $c ([double]$serial)
        $row++
    }
    Save-As $wb 'strict-dates-transitional.xlsx' $xlOpenXMLWorkbook
    Save-As $wb 'strict-dates.xlsx' $xlOpenXMLStrictWorkbook
    $wb.Close($false)
}

# --- strict-conformance (#827 11.11 R35) ------------------------------------
# The two files of strict-dates with `workbook@conformance` crossed over: the
# Strict one without it, the Transitional one with it. Each as Excel saves it
# again, Transitional, says what Excel read.
function Build-StrictConformance {
    $final = $Out; $folder = 'C:\cellstream-fixtures-conformance'
    [void](New-Item -ItemType Directory -Path $folder)
    try {
        foreach ($case in @(
                @('strict-dates', 'strict-without-conformance', ' conformance="strict"', ''),
                @('strict-dates-transitional', 'transitional-with-conformance', '<fileVersion ', ' conformance="strict"><fileVersion '))) {
            $path = Join-Path $final "$($case[1]).xlsx"
            Copy-Item (Join-Path $final "$($case[0]).xlsx") $path -Force
            $xml = Get-ZipText $path 'xl/workbook.xml'
            $old = $case[2]; $new = $case[3]
            # The attribute closes the start tag of the root, before `><fileVersion `.
            if ($new) { $old = '><fileVersion ' }
            if (-not $xml.Contains($old)) { throw "$($case[0]): $old is not in workbook.xml" }
            Set-ZipText $path 'xl/workbook.xml' $xml.Replace($old, $new)
            $wb = $xl.Workbooks.Open($path, 0, $true)
            $wb.RemovePersonalInformation = $true
            # What Excel shows: a serial stays the same number when saved, so
            # only the text says which base it has.
            $early = $wb.Worksheets.Item('early'); $early.Columns.Item(1).ColumnWidth = 30
            $log["shown-$($case[1])"] = @(1..7 | ForEach-Object { $c = $early.Cells.Item($_, 1); "$($c.Value2) $($c.Text)" })
            $Out = $folder
            Save-As $wb "$($case[1])-resaved.xlsx" $xlOpenXMLWorkbook
            $Out = $final
            $wb.Close($false)
        }
        Move-Item (Join-Path $folder '*.xlsx') $final -Force
    } finally { $Out = $final; Remove-Item $folder -Recurse -Force }
}

# --- unread-contents (#827 11.7f, #835) -------------------------------------
# What a workbook holds and cellstream does not read, each kind a known number
# of times, with the look-alikes that do not count: a shape, a button, the
# picture of a page header, an autofilter, the print settings, a hidden name.
# unread-contents-modern has what only an xlsx holds.
function New-Picture([string] $path) {
    Add-Type -AssemblyName System.Drawing
    $bitmap = New-Object System.Drawing.Bitmap 8, 8
    $bitmap.SetPixel(2, 2, [System.Drawing.Color]::Red)
    $bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); $bitmap.Dispose()
}

function Build-UnreadContents {
    # No user name in the path, which Excel can write in the file.
    $folder = 'C:\cellstream-fixtures-unread'; [void](New-Item -ItemType Directory -Path $folder)
    $picture = Join-Path $folder 'dot.png'
    New-Picture $picture
    try {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'one'; $wb.CheckCompatibility = $false
        Set-Value $ws.Range('A1') ('key'); Set-Value $ws.Range('B1') ('value')
        foreach ($r in 2..5) { Set-Value $ws.Cells.Item($r, 1) ("k$r"); Set-Value $ws.Cells.Item($r, 2) ([double]$r) }
        $two = $wb.Worksheets.Add($Missing, $ws); $two.Name = 'two'
        Set-Value $two.Range('A1') ('h'); Set-Value $two.Range('A2') (1.0); Set-Value $two.Range('A3') (2.0)
        # 1 table.
        [void]$ws.ListObjects.Add(1, $ws.Range('A1:B5'), $Missing, 1)
        # 3 comments, before the charts: with a chart sheet active Excel crashes.
        [void]$ws.Range('D1').AddComment('first'); [void]$ws.Range('D2').AddComment('second'); [void]$two.Range('D1').AddComment('third')
        # 4 images: a file shown twice, one in a group, a background.
        [void]$ws.Shapes.AddPicture($picture, 0, -1, 300, 10, 20, 20)
        [void]$ws.Shapes.AddPicture($picture, 0, -1, 330, 10, 20, 20)
        $grouped = $ws.Shapes.AddPicture($picture, 0, -1, 360, 10, 20, 20); $grouped.Name = 'grouped'
        $box = $ws.Shapes.AddShape(1, 390, 10, 20, 20); $box.Name = 'box'
        [void]$ws.Shapes.Range(@('grouped', 'box')).Group()
        $two.SetBackgroundPicture($picture)
        $two.PageSetup.CenterHeaderPicture.Filename = $picture; $two.PageSetup.CenterHeader = '&G'
        # Not counted: a shape and a button.
        [void]$ws.Shapes.AddShape(1, 420, 10, 20, 20)
        [void]$ws.Shapes.AddFormControl(0, 450, 10, 40, 20)
        # 3 charts: two on a sheet, one that is a sheet.
        foreach ($top in 50, 200) {
            $chart = $ws.Shapes.AddChart2(-1, 51, 300, $top, 200, 120).Chart; $chart.SetSourceData($ws.Range('A1:B5'))
        }
        $sheet = $wb.Charts.Add($Missing, $wb.Sheets.Item($wb.Sheets.Count)); $sheet.Name = 'chart'
        $sheet.SetSourceData($ws.Range('A1:B5'))
        # 3 validations, one of a list of another sheet.
        [void]$ws.Range('F1:F3').Validation.Add(1, 1, 1, '1', '10')
        [void]$ws.Range('F5').Validation.Add(3, 1, 1, '=two!$A$2:$A$3')
        [void]$two.Range('F1').Validation.Add(6, 1, 1, '1', '5')
        # 5 conditional formats: two rules of a range, a color scale, a data
        # bar, icons.
        [void]$ws.Range('H1:H5').FormatConditions.Add(1, 5, '=3'); $ws.Range('H1:H5').FormatConditions.Item(1).Font.Bold = $true
        [void]$ws.Range('H1:H5').FormatConditions.Add(2, $Missing, '=$H1=1'); $ws.Range('H1:H5').FormatConditions.Item(2).Interior.Color = 255
        [void]$ws.Range('I1:I5').FormatConditions.AddColorScale(3)
        [void]$two.Range('H1:H5').FormatConditions.AddDatabar()
        [void]$two.Range('I1:I5').FormatConditions.AddIconSetCondition()
        # 2 pivot tables of the same cache.
        $pivots = $wb.Worksheets.Add($Missing, $two); $pivots.Name = 'pivots'
        $cache = $wb.PivotCaches().Create(1, 'one!R1C1:R5C2')
        foreach ($at in 'pivots!R3C1', 'pivots!R3C6') {
            $pivot = $cache.CreatePivotTable($at)
            $pivot.PivotFields('key').Orientation = 1
            [void]$pivot.AddDataField($pivot.PivotFields('value'))
        }
        # 3 defined names, one of a sheet; not counted a hidden one, the
        # print area and titles, the autofilter.
        [void]$wb.Names.Add('first_name', '=one!$A$1'); [void]$wb.Names.Add('a_constant', '=42')
        [void]$two.Names.Add('of_the_sheet', '=two!$A$1')
        [void]$wb.Names.Add('hidden_name', '=one!$A$2', $false)
        $two.PageSetup.PrintArea = '$A$1:$B$9'; $two.PageSetup.PrintTitleRows = '$1:$1'
        [void]$two.Range('A1:A3').AutoFilter()
        Save-All $wb 'unread-contents' @('xlsx', 'ods', 'xls')
        $wb.Close($false)

        # 1 image, 1 chart of Excel 2016, 2 conditional formats: a data bar and
        # a rule that names another sheet. No image in a cell: from a script
        # Excel does not place it.
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'modern'
        $two = $wb.Worksheets.Add($Missing, $ws); $two.Name = 'two'
        Set-Value $ws.Range('A1') ('key'); Set-Value $ws.Range('B1') ('value')
        foreach ($r in 2..5) { Set-Value $ws.Cells.Item($r, 1) ("k$r"); Set-Value $ws.Cells.Item($r, 2) ([double]$r) }
        [void]$ws.Shapes.AddPicture($picture, 0, -1, 500, 10, 20, 20)
        # The new charts take the selection: they have no SetSourceData.
        $ws.Activate(); [void]$ws.Range('A1:B5').Select(); [void]$ws.Shapes.AddChart2(-1, 119, 300, 50, 200, 120)
        [void]$ws.Range('B2:B5').FormatConditions.AddDatabar()
        [void]$ws.Range('F1:F5').FormatConditions.Add(2, $Missing, '=two!$A$1=1'); $ws.Range('F1:F5').FormatConditions.Item(1).Font.Bold = $true
        Save-All $wb 'unread-contents-modern' @('xlsx')
        $wb.Close($false)
    } finally { Remove-Item $folder -Recurse -Force }
}

# --- array-continue (#827 11.11 R32, #122) ----------------------------------
# An xlsx saved by Excel, its array formula patched with 950 array constants:
# Excel opens it, saves it as xls with an `Array` record that goes on in
# `Continue` records, and does not open that xls again.
function Build-ArrayContinue {
    $temp = Join-Path $env:TEMP 'cellstream-array-continue'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $path = Join-Path $temp 'long.xlsx'
    $wb = New-Book; Set-FormulaArray $wb.Worksheets.Item(1).Range('C1') '=SUM({1;1})'
    $wb.SaveAs($path, $xlOpenXMLWorkbook); $wb.Close($false)
    $part = 'xl/worksheets/sheet1.xml'
    $xml = Get-ZipText $path $part
    if (-not $xml.Contains('SUM({1;1})')) { throw 'array-continue: no SUM({1;1}) in the base' }
    Set-ZipText $path $part $xml.Replace('SUM({1;1})', 'SUM({' + ((@('1') * 950) -join ';') + '})')
    $wb = $xl.Workbooks.Open($path, 0, $false)
    $result = [ordered]@{ 'xlsx' = "opened, C1 '$($wb.Worksheets.Item(1).Range('C1').Text)'" }
    $wb.CheckCompatibility = $false
    $wb.RemovePersonalInformation = $true
    Save-As $wb 'array-continue.xls' $xlExcel8
    $wb.Close($false)
    $result['xls'] = Get-OpenOutcome (Join-Path $Out 'array-continue.xls')
    $log['arrayContinue'] = $result
    Remove-Item $temp -Recurse -Force
}

# --- libreoffice-reopen (#827 11.11 R32, #799) ------------------------------
# What Excel shows in the Formulas of an ods that LibreOffice converted: its
# lowercase `_xlfn.` names give #NAME? (the exception of the ods reader).
function Build-LibreOfficeReopen {
    $source = (Resolve-Path (Join-Path $Out '..\libreoffice\spill-probes-typed.ods')).Path
    $wb = $xl.Workbooks.Open($source, 0, $true)
    $xl.CalculateFull()
    $ws = $wb.Worksheets.Item(1)
    $ws.Columns.Item(2).ColumnWidth = 20
    $log['spillProbesTyped'] = Get-CellReport $ws @(1..8 | ForEach-Object { "B$_" })
    $wb.Close($false)
}

# --- argument-counts (#827 11.1a, #113) -------------------------------------
# Whether Excel opens a File whose Formula calls a function with a number of
# arguments, each `D1`: every line of argument-counts.txt is `NAME TEXT COUNT
# VERDICT`, TEXT being the name with the prefix of the file. An xlsx saved by
# Excel is patched for each line, and the verdict is rewritten: `yes` or `no`.
# argument-counts-ods.txt is the same for an ods, TEXT being the OpenFormula name.
function Test-ArgumentCounts([string] $name, [int] $format, [string] $part, [string] $old, [string] $new, [string] $argument, [string] $separator) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $temp = Join-Path $env:TEMP "cellstream-$name"
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $extension = if ($format -eq $xlOpenXMLWorkbook) { 'xlsx' } else { 'ods' }
    $base = Join-Path $temp "base.$extension"
    $wb = New-Book; $wb.Worksheets.Item(1).Range('A1').Formula = '=ABS(D1)'
    $wb.SaveAs($base, $format); $wb.Close($false)
    $list = Join-Path $Out "$name.txt"
    $case = Join-Path $temp "case.$extension"
    $lines = foreach ($line in [IO.File]::ReadAllLines($list)) {
        $function, $text, $count, $null = $line.Split(' ')
        Copy-Item $base $case -Force
        $zip = [IO.Compression.ZipFile]::Open($case, 'Update')
        try {
            $entry = $zip.GetEntry($part)
            $reader = New-Object IO.StreamReader($entry.Open())
            $xml = $reader.ReadToEnd(); $reader.Dispose()
            if (-not $xml.Contains($old)) { throw "$name`: no $old in the base" }
            $call = "$text($((@($argument) * [int]$count) -join $separator))"
            $entry.Delete()
            $writer = New-Object IO.StreamWriter($zip.CreateEntry($part).Open())
            try { $writer.Write($xml.Replace($old, $new.Replace('CALL', $call))) } finally { $writer.Dispose() }
        } finally { $zip.Dispose() }
        $verdict = 'no'
        try {
            $wb = $xl.Workbooks.Open($case, 0, $true)
            # A repair that drops the Formula counts as a refusal.
            if ($wb.Worksheets.Item(1).Range('A1').HasFormula) { $verdict = 'yes' }
            $wb.Close($false)
        } catch { }
        "$function $text $count $verdict"
    }
    [IO.File]::WriteAllText($list, (($lines -join "`n") + "`n"))
    Remove-Item $temp -Recurse -Force
}

function Build-ArgumentCounts {
    Test-ArgumentCounts 'argument-counts' $xlOpenXMLWorkbook 'xl/worksheets/sheet1.xml' '<f>ABS(D1)</f>' '<f>CALL</f>' 'D1' ','
}

function Build-ArgumentCountsOds {
    Test-ArgumentCounts 'argument-counts-ods' $xlOpenDocumentSpreadsheet 'content.xml' 'table:formula="of:=ABS([.D1])"' 'table:formula="of:=CALL"' '[.D1]' ';'
}

# --- palette-checklist (#812, 11.3e) ---------------------------------------
# Not built by Excel: cellstream writes `04-palette-57.xls` of the phase 1
# checklist (the `xls_checklist` example), with the XFExt records of the
# colours beyond the palette, and Excel saves it again.
function Build-PaletteChecklist {
    if ($xl.UserName -ne 'cellstream') { throw "Excel user name is '$($xl.UserName)', not cellstream: see Build-OdsChecklist" }
    $dir = Join-Path $Out 'checklist-xls'
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    Push-Location $repo
    try {
        & cargo run --quiet --release --example xls_checklist -- $dir
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example xls_checklist failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $wb = $xl.Workbooks.Open((Join-Path $dir '04-palette-57.xls'))
    $wb.RemovePersonalInformation = $true
    Save-As $wb 'excel-04-palette-57.xls' $xlExcel8
    $wb.Close($false)
    Remove-Item $dir -Recurse -Force
}

# --- normal-font (#827 11.3c, #39) ------------------------------------------
# The Normal font decides the pixels of a width: the fonts of spec §5.4 as
# Excel saves them, one below and one past the table, then Workbooks that name
# more than one font (scripts/normal_font_probes.py), kept as written. The log
# says the pixels that Excel shows.
function Build-NormalFont {
    $log['normalFont'] = @(foreach ($f in @('Calibri', 11), @('Calibri', 12), @('Aptos Narrow', 11), @('Aptos Narrow', 12), @('Arial', 10), @('Arial', 11), @('Verdana', 10), @('Calibri', 20)) {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $wb.CheckCompatibility = $false
        Set-NormalFont $wb $f[0] $f[1]
        Set-Value $ws.Range('A1') ('x')
        $i = 1
        $shown = foreach ($w in 0, 0.5, 1, 2, 8.43, 10, 15.5, 50, 100, 255) {
            $column = $ws.Columns.Item($i); $column.ColumnWidth = [double]$w; $i++
            [math]::Round($column.Width * 96 / 72, 2)
        }
        $base = "normal-font-$($f[0] -replace ' ', '')$($f[1])".ToLowerInvariant()
        "$base -> $($shown -join ', ') px, default $([math]::Round($ws.Columns.Item(20).Width * 96 / 72, 2)) px, row $($ws.StandardHeight) pt"
        Save-All $wb $base @(if ($f[0] -eq 'Verdana') { 'xlsx', 'xls', 'ods' } else { 'xlsx' })
        $wb.Close($false)
    })
    $temp = Join-Path $env:TEMP 'cellstream-normal-font'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $script = Join-Path $PSScriptRoot '..\..\..\..\..\scripts\normal_font_probes.py'
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $wb.CheckCompatibility = $false
    Set-NormalFont $wb 'Calibri' 11
    Set-Value $ws.Range('A1') ('x')
    Set-Value $ws.Range('B1') ('x'); $ws.Range('B1').Font.Name = 'Verdana'; $ws.Range('B1').Font.Size = 10
    Set-Value $ws.Range('C1') ('x'); $ws.Range('C1').Font.Size = 20
    $ws.Columns.Item(2).ColumnWidth = 10.0
    $base = Join-Path $temp 'base.xls'
    $wb.SaveAs($base, $xlExcel8)
    $wb.Close($false)
    foreach ($arguments in @($temp), @($temp, $base)) {
        & python -I $script @arguments
        if ($LASTEXITCODE -ne 0) { throw "scripts/normal_font_probes.py failed ($LASTEXITCODE)" }
    }
    $log['normalFontWritten'] = @(foreach ($file in Get-ChildItem (Join-Path $temp 'normal-font-*') | Sort-Object Name) {
        $wb = $xl.Workbooks.Open($file.FullName)
        $ws = $wb.Worksheets.Item(1)
        $shown = foreach ($c in 1, 2) { [math]::Round($ws.Columns.Item($c).Width * 96 / 72, 2) }
        "$($file.Name) -> A, B: $($shown -join ', ') px, row 5 $($ws.Rows.Item(5).Height) pt"
        $wb.Close($false)
        Copy-Item $file.FullName (Join-Path $Out $file.Name) -Force
    })
    Remove-Item $temp -Recurse -Force
}

# --- frozen-panes (#827 11.11 R25) ------------------------------------------
# One Sheet for each case, frozen or split as in the window of Excel, saved in
# the three formats. Then the forms that Excel does not write
# (scripts/frozen_panes_probes.py): the log has the `<pane>` that Excel saves
# of what it reads in the first Sheet of each, or that it refuses the file.
function Build-FrozenPanes {
    $wb = New-Book
    # name, rows, columns, scroll before the split, frozen
    $sheets = @(
        @('both', 2, 1, 1, $true), @('row', 1, 0, 1, $true), @('column', 0, 1, 1, $true),
        @('scrolled', 2, 0, 5, $true), @('split', 3, 0, 1, $false))
    for ($i = 0; $i -lt $sheets.Count; $i++) {
        $name, $rows, $columns, $scroll, $frozen = $sheets[$i]
        if ($i -gt 0) { [void]$wb.Worksheets.Add($Missing, $wb.Worksheets.Item($i)) }
        $ws = $wb.Worksheets.Item($i + 1); $ws.Name = $name
        Set-Value $ws.Range('A1') ($name)
        $ws.Activate()
        $window = $wb.Windows.Item(1)
        $window.ScrollRow = $scroll
        if ($frozen) {
            # As the user does: select the first Cell that scrolls, then
            # Freeze Panes. A split set first would save `frozenSplit`.
            [void]$ws.Cells.Item($scroll + $rows, 1 + $columns).Select()
            $window.FreezePanes = $true
        } else {
            $window.SplitRow = $rows
        }
    }
    $wb.Worksheets.Item(1).Activate()
    Save-All $wb 'frozen-panes' @('xlsx', 'ods', 'xls')
    $wb.Close($false)

    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    $cases = Join-Path $Out 'frozen-panes'
    & python -I (Join-Path $repo 'scripts\frozen_panes_probes.py') $cases (Join-Path $Out 'frozen-panes.xls')
    if ($LASTEXITCODE -ne 0) { throw "scripts/frozen_panes_probes.py failed ($LASTEXITCODE)" }
    $copy = Join-Path $env:TEMP 'cellstream-frozen-panes.xlsx'
    $result = [ordered]@{}
    foreach ($f in Get-ChildItem $cases -File | Sort-Object Name) {
        try { $wb = $xl.Workbooks.Open($f.FullName, 0, $true) }
        catch { $result[$f.Name] = [ordered]@{ refused = $true }; continue }
        if (Test-Path $copy) { Remove-Item $copy -Force }
        $wb.SaveAs($copy, $xlOpenXMLWorkbook)
        $wb.Close($false)
        $pane = [regex]::Match((Get-ZipText $copy 'xl/worksheets/sheet1.xml'), '<pane [^>]*/>').Value
        $result[$f.Name] = [ordered]@{ pane = $pane }
    }
    if (Test-Path $copy) { Remove-Item $copy -Force }
    $log['frozenPanes'] = $result
}

# --- page-orientation (#827 11.11 R26) --------------------------------------
# Three Sheets: the orientation never set, portrait and landscape.
function Build-PageOrientation {
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'none'
    foreach ($case in @{ name = 'portrait'; orientation = 1 }, @{ name = 'landscape'; orientation = 2 }) {
        $ws = $wb.Worksheets.Add($Missing, $ws); $ws.Name = $case.name
        $ws.PageSetup.Orientation = $case.orientation
    }
    foreach ($s in $wb.Worksheets) { Set-Value $s.Range('A1') ($s.Name) }
    $wb.Worksheets.Item(1).Activate()
    Save-All $wb 'page-orientation' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
}

# --- number-format-verdicts (#827 11.11 R27) --------------------------------
# What Excel does with each Number Format of the example of the same name, one
# per file, in xlsx and in xls: `opens`, `drops` (it opens as General) or
# `refused`, and the text the xlsx shows.
function Build-NumberFormatVerdicts {
    $temp = Join-Path $env:TEMP 'cellstream-number-format-verdicts'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    Push-Location $PSScriptRoot
    try {
        & cargo run --quiet --release --example number_format_verdicts -- $temp
        if ($LASTEXITCODE -ne 0) { throw "cargo run --example number_format_verdicts failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $formats = [IO.File]::ReadAllLines((Join-Path $temp 'formats.txt'))
    $lines = New-Object System.Collections.Generic.List[string]
    for ($i = 0; $i -lt $formats.Count; $i++) {
        $verdicts = @(); $shown = ''
        foreach ($extension in 'xlsx', 'xls') {
            try {
                $wb = $xl.Workbooks.Open((Join-Path $temp "$i.$extension"), 0, $true)
                $c = $wb.Worksheets.Item(1).Range('A1')
                [void]$c.EntireColumn.AutoFit()
                $read = $c.GetType().InvokeMember('NumberFormat', [Reflection.BindingFlags]::GetProperty, $null, $c, $null, $null, $EnUs, $null)
                $verdicts += if ($read -eq 'General' -and $formats[$i] -ne 'General') { 'drops' } else { 'opens' }
                if ($extension -eq 'xlsx') { $shown = $c.Text }
                $wb.Close($false)
            } catch { $verdicts += 'refused' }
        }
        $lines.Add((@($formats[$i]) + $verdicts + $shown) -join "`t")
    }
    # UTF-8 without BOM, LF.
    [IO.File]::WriteAllText((Join-Path $Out 'number-format-verdicts.txt'), ($lines -join "`n") + "`n")
    Remove-Item $temp -Recurse -Force
}

# --- editing (#889 12.0b) ----------------------------------------------------
# The facts of Editing (spec §9.6): Excel saves the files of editing/,
# scripts/editing_probes.py changes copies of them by hand as an Editor would
# or must not, and the log says what Excel and LibreOffice show of each one.
function Get-EditingReport([object] $ws, [string[]] $refs) {
    $report = [ordered]@{}
    foreach ($ref in $refs) {
        $c = $ws.Range($ref)
        $report[$ref] = "value '$($c.Value2)', text '$($c.Text)', formula '$($c.Formula.Replace("$Out\", ''))'"
    }
    $report
}

function Build-Editing {
    $cases = Join-Path $Out 'editing'
    if (Test-Path $cases) { Remove-Item $cases -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $cases)

    function New-Recalc {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'recalc'
        Set-Value $ws.Range('A1') (1234567.0078125)
        $ws.Range('B1').Formula = '=A1*2'
        $wb
    }
    $wb = New-Recalc
    Save-All $wb 'editing\recalc' @('xlsx', 'ods', 'xls')
    $wb.Close($false)
    $wb = New-Recalc
    Save-As $wb 'editing\strict.xlsx' $xlOpenXMLStrictWorkbook
    $wb.Close($false)

    # A table over A1:B2 and a row right under it; the second one has a totals row.
    foreach ($totals in $false, $true) {
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'table'
        Set-Value $ws.Range('A1') ('Nome'); Set-Value $ws.Range('B1') ('Totale')
        Set-Value $ws.Range('A2') ('x'); Set-Value $ws.Range('B2') (3)
        # Row 3 is typed first: typed after, Excel would widen the table to it.
        if (-not $totals) { Set-Value $ws.Range('A3') ('y'); Set-Value $ws.Range('B3') (4) }
        $list = $ws.ListObjects.Add(1, $ws.Range('A1:B2'), $null, 1)
        if ($totals) { $list.ShowTotals = $true }
        $name = if ($totals) { 'table-totals' } else { 'table' }
        Save-All $wb "editing\$name" @('xlsx', 'ods')
        $wb.Close($false)
    }

    # A classic array C1:C3, a dynamic one spilled over E1:E3 and a data table
    # H2:H4 over the input J1.
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'arrays'
    foreach ($i in 1..3) { Set-Value $ws.Cells.Item($i, 1) ($i) }
    Set-FormulaArray $ws.Range('C1:C3') '=A1:A3*2'
    $ws.Range('E1').Formula2 = '=A1:A3*3'
    Set-Value $ws.Range('J1') (1)
    foreach ($i in 2..4) { Set-Value $ws.Cells.Item($i, 7) ($i * 10) }
    $ws.Range('H1').Formula = '=J1*5'
    [void]$ws.Range('G1:H4').Table($Missing, $ws.Range('J1'))
    Save-As $wb 'editing\arrays.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    # A Formula that reads another Workbook, deleted before anyone opens ours.
    # Excel also stores the absolute path of the other Workbook: a public
    # folder, so that it carries no user name.
    $shared = Join-Path $env:PUBLIC 'cellstream-editing'
    [void](New-Item -ItemType Directory -Path $shared -Force)
    $other = $xl.Workbooks.Add()
    Set-Value $other.Worksheets.Item(1).Range('A1') (7)
    $otherPath = Join-Path $shared 'other.xlsx'
    $other.SaveAs($otherPath, $xlOpenXMLWorkbook)
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'external'
    $ws.Range('A1').Formula = "=[other.xlsx]$($other.Worksheets.Item(1).Name)!`$A`$1+1"
    $externalPath = Join-Path $shared 'external.xlsx'
    $wb.SaveAs($externalPath, $xlOpenXMLWorkbook)
    $wb.Close($false); $other.Close($false)
    Copy-Item $externalPath $cases
    Remove-Item $shared -Recurse -Force

    # What the copy must keep: a comment, a validation, a conditional format,
    # a chart and a pivot table.
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'data'
    $rows = @(@('k', 'v'), @('a', 1), @('b', 2), @('a', 3))
    foreach ($r in 0..3) { foreach ($c in 0..1) { Set-Value $ws.Cells.Item($r + 1, $c + 1) ($rows[$r][$c]) } }
    [void]$ws.Range('A2').AddComment('a comment')
    # AddComment signs with the account's name: RemovePersonalInformation takes it out.
    $ws.Range('D2').Validation.Add(1, 1, 1, '1', '10')
    $condition = $ws.Range('B2:B4').FormatConditions.Add(1, 5, '=1')
    $condition.Interior.Color = 0x00FFFF
    $chart = $ws.ChartObjects().Add(200, 20, 300, 200)
    $chart.Chart.SetSourceData($ws.Range('A1:B4'))
    $pivotSheet = $wb.Worksheets.Add($Missing, $ws); $pivotSheet.Name = 'pivot'
    $pivot = $wb.PivotCaches().Create(1, $ws.Range('A1:B4')).CreatePivotTable($pivotSheet.Range('A1'), 'p')
    $pivot.PivotFields('k').Orientation = 1
    [void]$pivot.AddDataField($pivot.PivotFields('v'))
    $ws.Activate()
    Save-As $wb 'editing\parts.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    # Column B and row 3 formatted as a whole, for the Style of a new Cell.
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'columns'
    $ws.Columns.Item(2).Interior.Color = 255; Set-NumberFormat $ws.Columns.Item(2) '0.00'
    $ws.Rows.Item(3).Interior.Color = 65280
    Set-Value $ws.Range('A1') (1)
    Save-All $wb 'editing\columns' @('xlsx', 'ods', 'xls')
    $wb.Close($false)

    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    $soffice = if ($env:CELLSTREAM_SOFFICE) { $env:CELLSTREAM_SOFFICE } else { 'C:\Program Files\LibreOffice\program\soffice.exe' }
    & python -I (Join-Path $repo 'scripts\editing_probes.py') $cases $soffice
    if ($LASTEXITCODE -ne 0) { throw "scripts/editing_probes.py failed ($LASTEXITCODE)" }

    $refs = @{
        recalc = 'A1', 'B1'; strict = 'A1', 'B1'; table = 'A1', 'B1', 'A3', 'B3', 'B4'
        arrays = 'C1', 'C2', 'C3', 'E1', 'E2', 'E3', 'H2', 'H3', 'H4'; external = @('A1'); parts = 'A1', 'B2'; columns = 'A1', 'B2', 'C3'
    }
    $result = [ordered]@{}
    $ask = $xl.AskToUpdateLinks
    $xl.AskToUpdateLinks = $false
    # Excel writes a log here when it repairs a file it opens.
    $before = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
    foreach ($f in Get-ChildItem $cases -File | Where-Object Extension -ne '.json' | Sort-Object Name) {
        try { $wb = $xl.Workbooks.Open($f.FullName, 0, $true) }
        catch { $result[$f.Name] = 'refused'; continue }
        $kind = $f.BaseName.Split('-')[0]
        $ws = $wb.Worksheets.Item(1)
        $result[$f.Name] = Get-EditingReport $ws $refs[$kind]
        if ($kind -eq 'table') {
            $list = $ws.ListObjects.Item(1)
            $result[$f.Name]['table'] = "$($list.Range.Address($false, $false)), totals $($list.ShowTotals)"
        }
        $wb.Close($false)
    }
    $xl.AskToUpdateLinks = $ask
    $result['repairLogs'] = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name | Where-Object { $before -notcontains $_ })
    $log['editing'] = $result

    # The Protected View, on a Formula without a Cached Result.
    $view = [ordered]@{}
    foreach ($name in 'recalc.xlsx', 'recalc-excel-novalue.xlsx', 'recalc-excel-edited.xlsx') {
        try {
            $window = $xl.ProtectedViewWindows.Open((Join-Path $cases $name))
            $view[$name] = Get-EditingReport $window.Workbook.Worksheets.Item(1) @('A1', 'B1')
            [void]$window.Close()
        } catch { $view[$name] = "not proved: $($_.Exception.Message)" }
    }
    $log['editingProtectedView'] = $view
}

# --- password-limits (#827 11.8a, #32) --------------------------------------
# What Excel does with an empty password, with the longest ones, counted in
# characters or in UTF-16 units, and with a password for a file that has none.
# Only the longest one it accepts stays as a fixture; its password is 254 `a`
# and a `b`, so a reader that cuts it is found out.
# --- encrypted files (#827 11.11 R30) ----------------------------------------
# The password of the encrypted fixtures: a-grave and euro, the file has no BOM.
$SharedPassword = 'p' + [char]0xE0 + 'ss' + [char]0x20AC + '1'
function Get-OpenOutcome([string] $path, $password = $Missing) {
    try {
        $wb = $xl.Workbooks.Open($path, 0, $true, 5, $password)
        $outcome = "opened, A1 '$($wb.Worksheets.Item(1).Range('A1').Text)'"
        $wb.Close($false)
        $outcome
    } catch { "not opened: $($_.Exception.Message)" }
}

function Build-Encrypted {
    $source = Join-Path $Out '..\libreoffice\written-encrypted\written.xlsx'
    $wb = $xl.Workbooks.Open((Resolve-Path $source).Path, 0, $false, 5, $SharedPassword)
    $wb.RemovePersonalInformation = $true
    Save-As $wb 'protection-encrypted-written-resaved.xlsx' $xlOpenXMLWorkbook
    $wb.Close($false)

    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'secret'
    Set-Value $ws.Range('A1') ('encrypted')
    Save-As $wb 'velvet-sweatshop.xlsx' $xlOpenXMLWorkbook 'VelvetSweatshop'
    Save-As $wb 'velvet-sweatshop.xls' $xlExcel8 'VelvetSweatshop'
    $wb.Close($false)

    $result = [ordered]@{}
    foreach ($name in 'velvet-sweatshop.xlsx', 'velvet-sweatshop.xls') {
        $path = Join-Path $Out $name
        $result["$name without a password"] = Get-OpenOutcome $path
        $result["$name with a wrong password"] = Get-OpenOutcome $path 'wrong'
    }
    $log['encrypted'] = $result
}

# Excel on the encrypted ods of LibreOffice, with their password.
function Build-EncryptedOds {
    $result = [ordered]@{}
    foreach ($name in 'aes256-cbc', 'argon2id', 'blowfish') {
        $path = (Resolve-Path (Join-Path $Out "..\libreoffice\encrypted\$name.ods")).Path
        $result["$name.ods"] = Get-OpenOutcome $path $SharedPassword
    }
    $log['encryptedOds'] = $result
}

# The two older encryptions of an xls (#827 11.11 R31), and Excel on them and
# on the Standard xlsx of LibreOffice, with their password and with another.
# Excel 16 has no option that asks for them, and its SaveAs replaces them with
# CryptoAPI, but its Save keeps them: it saves in place a file that has XOR
# (a clear one of Excel, obfuscated by scripts/xor_xls.py) and one that has
# RC4 of 40 bits (of LibreOffice, scripts/encrypted_fixtures.py).
function Build-Ciphers {
    $libre = (Resolve-Path (Join-Path $Out '..\libreoffice\encrypted')).Path
    $xor = Join-Path $Out 'protection-encrypted-xor.xls'
    $rc4 = Join-Path $Out 'protection-encrypted-rc4.xls'

    $clear = Join-Path $env:TEMP 'cellstream-ciphers-clear.xls'
    if (Test-Path $clear) { Remove-Item $clear -Force }
    $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'secret'
    Set-Value $ws.Range('A1') ('encrypted')
    $wb.SaveAs($clear, $xlExcel8)
    $wb.Close($false)
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
    & python -I (Join-Path $repo 'scripts\xor_xls.py') $clear $xor $SharedPassword
    if ($LASTEXITCODE -ne 0) { throw "scripts/xor_xls.py failed ($LASTEXITCODE)" }
    Remove-Item $clear -Force
    Copy-Item (Join-Path $libre 'rc4.xls') $rc4 -Force

    foreach ($path in $xor, $rc4) {
        $wb = $xl.Workbooks.Open($path, 0, $false, 5, $SharedPassword)
        $wb.RemovePersonalInformation = $true
        $wb.Save()
        $wb.Close($false)
        Write-Host "  saved $(Split-Path $path -Leaf)"
    }
    $result = [ordered]@{}
    foreach ($path in $xor, $rc4, (Join-Path $libre 'standard.xlsx')) {
        $name = Split-Path $path -Leaf
        $result["$name with its password"] = Get-OpenOutcome $path $SharedPassword
        $result["$name with a wrong password"] = Get-OpenOutcome $path 'wrong'
    }
    $log['ciphers'] = $result
}

function Build-PasswordLimits {
    $temp = Join-Path $env:TEMP 'cellstream-password-limits'
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $temp)
    $emoji = [char]::ConvertFromUtf32(0x1F600)
    $long = ('a' * 254) + 'b'
    $passwords = [ordered]@{
        'empty' = ''; '255 characters' = $long; '256 characters' = $long + 'c'
        '127 emoji, 254 units' = $emoji * 127; '128 emoji, 256 units' = $emoji * 128
    }
    $result = [ordered]@{}
    $i = 0
    foreach ($name in $passwords.Keys) {
        $path = Join-Path $temp "$i.xlsx"; $i++
        $wb = New-Book; $ws = $wb.Worksheets.Item(1); $ws.Name = 'secret'
        Set-Value $ws.Range('A1') ('encrypted')
        $saved = $true
        try { $wb.SaveAs($path, $xlOpenXMLWorkbook, $passwords[$name]) } catch { $saved = $false; $result[$name] = "not saved: $($_.Exception.Message)" }
        $wb.Close($false)
        if (-not $saved) { continue }
        $form = if ([IO.File]::ReadAllBytes($path)[0] -eq 0x50) { 'in clear' } else { 'encrypted' }
        $result[$name] = "saved $form"
        # The same password, then one with another last character.
        $last = if ($passwords[$name].Length -gt 0) { $passwords[$name].Substring(0, $passwords[$name].Length - 1) + 'z' } else { 'z' }
        foreach ($try in @('the same', $passwords[$name]), @('another last character', $last)) {
            try {
                $wb = $xl.Workbooks.Open($path, 0, $true, 5, $try[1])
                $result[$name] += "; with $($try[0]): opened, A1 '$($wb.Worksheets.Item(1).Range('A1').Text)'"
                $wb.Close($false)
            } catch { $result[$name] += "; with $($try[0]): not opened" }
        }
    }
    $log['passwordLimits'] = $result
    Copy-Item (Join-Path $temp '1.xlsx') (Join-Path $Out 'protection-encrypted-255.xlsx') -Force
    Remove-Item $temp -Recurse -Force
}

# --- main ------------------------------------------------------------------
$builders = [ordered]@{
    'values' = ${function:Build-Values}; 'dates-1904' = ${function:Build-Dates1904}; 'formulas' = ${function:Build-Formulas}; 'formula-probes' = ${function:Build-FormulaProbes}
    'styles' = ${function:Build-Styles}; 'merged' = ${function:Build-Merged}; 'column-widths' = ${function:Build-ColumnWidths}
    'properties' = ${function:Build-Properties}; 'sheets' = ${function:Build-Sheets}; 'sheet-visibility' = ${function:Build-SheetVisibility};'protection' = ${function:Build-Protection}
    'macro' = ${function:Build-Macro}; 'rich-errors' = ${function:Build-RichErrors}; 'theme-colors' = ${function:Build-ThemeColors}
    'sst-rich-continue' = ${function:Build-SstRichContinue}; 'formula-names' = ${function:Build-FormulaNames}
    'shared-formulas' = ${function:Build-SharedFormulas}; 'array-formulas' = ${function:Build-ArrayFormulas}
    'array-kinds' = ${function:Build-ArrayKinds}; 'array-classes' = ${function:Build-ArrayClasses}
    'array-constants' = ${function:Build-ArrayConstants}
    'csv-probes' = ${function:Build-CsvProbes}
    'function-names' = ${function:Build-FunctionNames}; 'number-formats' = ${function:Build-NumberFormats}
    'ods-formulas' = ${function:Build-OdsFormulas}; 'ods-reopened' = ${function:Build-OdsReopened}
    'sheet-kinds' = ${function:Build-SheetKinds}; 'whole-grid' = ${function:Build-WholeGrid}
    'reference-operators' = ${function:Build-ReferenceOperators}; 'sheet-names' = ${function:Build-SheetNames}
    'empty-string' = ${function:Build-EmptyString}
    'repeated-cells' = ${function:Build-RepeatedCells}; 'ods-probes' = ${function:Build-OdsProbes}
    'formula-spaces' = ${function:Build-FormulaSpaces}; 'text-sections' = ${function:Build-TextSections}
    'immediate-calls' = ${function:Build-ImmediateCalls}; 'limits' = ${function:Build-Limits}
    'xf-ext' = ${function:Build-XfExt}; 'underline' = ${function:Build-Underline}
    'written-arrays' = ${function:Build-WrittenArrays}; 'external-links' = ${function:Build-ExternalLinks}
    'compact-records' = ${function:Build-CompactRecords}; 'wildcards' = ${function:Build-Wildcards}
    'indent' = ${function:Build-Indent}; 'default-width' = ${function:Build-DefaultWidth}
    'column-elements' = ${function:Build-ColumnElements}
    'merge-values' = ${function:Build-MergeValues}
    'rename-sheets' = ${function:Build-RenameSheets}
    'rename-sheets-xls' = ${function:Build-RenameSheetsXls}
    'remove-sheets' = ${function:Build-RemoveSheets}
    'insert-cells' = ${function:Build-InsertCells}
    'move-formulas' = ${function:Build-MoveFormulas}
    'move-applied' = ${function:Build-MoveApplied}
    'move-links' = ${function:Build-MoveLinks}
    'move-blocks' = ${function:Build-MoveBlocks}
    'move-pivots' = ${function:Build-MovePivots}
    'move-tables' = ${function:Build-MoveTables}
    'move-table-columns' = ${function:Build-MoveTableColumns}
    'move-drawings' = ${function:Build-MoveDrawings}
    'remove-sheets-xls' = ${function:Build-RemoveSheetsXls}
    'normal-font' = ${function:Build-NormalFont}
    'custom-properties' = ${function:Build-CustomProperties}
    'office-properties' = ${function:Build-OfficeProperties}
    'strict' = ${function:Build-Strict}
    'strict-dates' = ${function:Build-StrictDates}
    'strict-conformance' = ${function:Build-StrictConformance}
    'active-sheet' = ${function:Build-ActiveSheet}
    'unread-contents' = ${function:Build-UnreadContents}
    'script' = ${function:Build-Script}; 'rich-text' = ${function:Build-RichText}
    'password-limits' = ${function:Build-PasswordLimits}
    'frozen-panes' = ${function:Build-FrozenPanes}
    'page-orientation' = ${function:Build-PageOrientation}
    'encrypted' = ${function:Build-Encrypted}; 'encrypted-ods' = ${function:Build-EncryptedOds}; 'ciphers' = ${function:Build-Ciphers}
}
# Not part of a full run: it needs cargo, and it opens some hundred files.
if ($Only -contains 'number-format-verdicts') { $builders['number-format-verdicts'] = ${function:Build-NumberFormatVerdicts} }
# Not part of a full run: it needs the corpus (`cargo xtask corpus fetch`).
if ($Only -contains 'corpus-probes') { $builders['corpus-probes'] = ${function:Build-CorpusProbes} }
# Not part of a full run: it needs cargo, and it saves files that cellstream
# wrote (README of the fixtures, phase 6 checklist).
if ($Only -contains 'ods-checklist') { $builders['ods-checklist'] = ${function:Build-OdsChecklist} }
if ($Only -contains 'palette-checklist') { $builders['palette-checklist'] = ${function:Build-PaletteChecklist} }
if ($Only -contains 'xlpm-probes') { $builders['xlpm-probes'] = ${function:Build-XlpmProbes} }
if ($Only -contains 'spill-probes') { $builders['spill-probes'] = ${function:Build-SpillProbes} }
if ($Only -contains 'optional-parameters') { $builders['optional-parameters'] = ${function:Build-OptionalParameters} }
if ($Only -contains 'array-continue') { $builders['array-continue'] = ${function:Build-ArrayContinue} }
if ($Only -contains 'libreoffice-reopen') { $builders['libreoffice-reopen'] = ${function:Build-LibreOfficeReopen} }
# Not part of a full run: it opens some thousand files.
# Not part of a full run: it needs LibreOffice.
if ($Only -contains 'editing') { $builders['editing'] = ${function:Build-Editing} }
if ($Only -contains 'argument-counts') { $builders['argument-counts'] = ${function:Build-ArgumentCounts} }
if ($Only -contains 'argument-counts-ods') { $builders['argument-counts-ods'] = ${function:Build-ArgumentCountsOds} }
# A fixture that fails does not stop the others: its error and line go to
# the log and to the screen, its open workbooks are closed, and the script
# ends with exit code 1, so that one run shows every problem (#311).
foreach ($k in $builders.Keys) {
    if (-not (Test-Wanted $k)) { continue }
    Write-Host $k
    try {
        & $builders[$k]
    } catch {
        $where = "line $($_.InvocationInfo.ScriptLineNumber)"
        $failed += "${k}: $where`: $($_.Exception.Message)"
        Write-Warning "$k failed at ${where}: $($_.Exception.Message)"
        foreach ($open in @($xl.Workbooks)) { $open.Close($false) }
    }
}
$log['failed'] = $failed

$logName = if ($Only.Count -eq 0) { 'generation-log.json' } else { "generation-log-$($Only -join '-').json" }
$log | ConvertTo-Json -Depth 5 | Set-Content -Path (Join-Path $Out $logName) -Encoding UTF8
Write-Host "log: $logName"

} finally {
    if ($null -ne $xl) {
        $xl.Quit()
        [System.Runtime.InteropServices.Marshal]::ReleaseComObject($xl) | Out-Null
        [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    }
    if ($null -ne $restoreGuess) {
        Write-Host "display scaling -> $startScale%"
        Restore-Dpi $startDpi $restoreGuess
    }
}
if ($failed.Count -gt 0) {
    Write-Warning "$($failed.Count) fixture(s) failed: $($failed -join '; ')"
    exit 1
}
