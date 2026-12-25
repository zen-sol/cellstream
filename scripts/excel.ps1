# Opens workbooks in Excel desktop, says which ones Excel refuses or repairs,
# and compares the Values and the Formulas it shows, after a full
# recalculation, with those cellstream reads (spec 12 and 13, #50). Run before
# every release, on the Windows machine with Excel, with Excel closed:
#
#   powershell -ExecutionPolicy Bypass -File scripts/excel.ps1
#       the files of the xls, xlsx and ods checklists, written again by
#       cellstream (examples/*_checklist)
#   powershell -ExecutionPolicy Bypass -File scripts/excel.ps1 PATH...
#       these files, or the xlsx, xlsm, xls and ods of these folders
#
# The files are opened read-only and never changed: Excel saves an xlsx copy of
# each one in target/excel, and `cargo xtask excel compare` reads both. Ends
# with exit code 1 when a file does not open clean or a Cell differs, except,
# in the checklists, for the files made to go past a limit of Excel ($broken)
# and for the differences listed in scripts/excel-known.txt.
param([Parameter(ValueFromRemainingArguments = $true)][string[]] $Path = @())

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$out = Join-Path $repo 'target\excel'

# What Excel must not open clean: the copies that the xlsx checklist rewrites
# past a limit (README of tests/files/excel).
$broken = '08-number-format-128.xlsx', '12-formula-8193-characters.xlsx',
    '14-formula-256-arguments.xlsx', '16-let-xlpm.xlsx'

if (Get-Process -Name EXCEL -ErrorAction SilentlyContinue) {
    throw 'Excel is running: close every Excel window (and any EXCEL.EXE left in Task Manager), then rerun.'
}

function Invoke-Cargo([string[]] $Arguments) {
    # cargo writes its progress to stderr, an error for PowerShell 5.1 when
    # the output is redirected.
    $ErrorActionPreference = 'Continue'
    & cargo @Arguments | Out-Host
    $LASTEXITCODE
}

# This folder holds only what this script writes.
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
[void](New-Item -ItemType Directory $out)

$checklist = $Path.Count -eq 0
if ($checklist) {
    Push-Location $repo
    try {
        foreach ($format in 'xls', 'xlsx', 'ods') {
            $dir = Join-Path $out "written-$format"
            $code = Invoke-Cargo @('run', '--quiet', '--release', '--example', "${format}_checklist", '--', $dir)
            if ($code -ne 0) { throw "${format}_checklist failed ($code)" }
            $Path += $dir
        }
    } finally { Pop-Location }
}
$files = @(foreach ($item in $Path) {
    if (Test-Path -LiteralPath $item -PathType Container) {
        Get-ChildItem -LiteralPath $item -Recurse -File | Where-Object { $_.Extension -in '.xlsx', '.xlsm', '.xls', '.ods' }
    } else { Get-Item -LiteralPath $item }
})
if ($files.Count -eq 0) { throw 'no file to open' }

$unexpected = 0
$pairs = @()
$xl = $null; $wb = $null
try {
    $xl = New-Object -ComObject Excel.Application
    $xl.Visible = $false
    $xl.DisplayAlerts = $false
    $xl.ScreenUpdating = $false
    $xl.AutomationSecurity = 3   # no macro runs

    # By name through IDispatch: with every argument by position the first
    # calls fail at random (16.0.20625). With a password, a file that wants
    # one is an error and not a prompt; the others ignore it. CorruptLoad: 0
    # opens the file only as it is, 1 repairs it.
    function Open-Workbook([string] $File, [int] $CorruptLoad) {
        [System.__ComObject].InvokeMember('Open', [Reflection.BindingFlags]::InvokeMethod, $null, $xl.Workbooks,
            @($File, 0, $true, 'none', $CorruptLoad), $null, $null,
            @('Filename', 'UpdateLinks', 'ReadOnly', 'Password', 'CorruptLoad'))
    }

    Write-Host "Excel $($xl.Version).$($xl.Build), $($files.Count) files"
    foreach ($file in $files) {
        $reports = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | ForEach-Object Name)
        $outcome = 'opened'; $why = ''
        try {
            $wb = Open-Workbook $file.FullName 0
        } catch {
            $why = $_.Exception.InnerException.Message
            try { $wb = Open-Workbook $file.FullName 1; $outcome = 'REPAIRED' } catch { $wb = $null; $outcome = 'REFUSED' }
        }
        # A repair without an error leaves its report in %TEMP%.
        $report = @(Get-ChildItem $env:TEMP -Filter 'error*.xml' | Where-Object { $reports -notcontains $_.Name })
        if ($report.Count -gt 0) {
            if ($outcome -eq 'opened') { $outcome = 'REPAIRED' }
            $why += " $(Get-Content $report[0].FullName -Raw)"
        }
        if ($outcome -eq 'opened') {
            try {
                $xl.CalculateFull()
                $copy = Join-Path $out ('{0:d3}-{1}.xlsx' -f $pairs.Count, $file.Name)
                $wb.SaveAs($copy, 51)
                $pairs += "$($file.FullName)`t$copy"
            } catch { $outcome = 'NOT SAVED'; $why = $_.Exception.Message }
        }
        if ($null -ne $wb) { $wb.Close($false); $wb = $null }
        $wanted = $checklist -and $broken -contains $file.Name
        if ($wanted -eq ($outcome -eq 'opened')) { $unexpected++; $mark = '!!' } else { $mark = 'ok' }
        Write-Host "$mark $outcome $($file.Name) $why"
    }
} finally {
    if ($null -ne $xl) {
        $xl.Quit()
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($xl)
        $wb = $null; $xl = $null
        [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    }
}

# UTF-8 without BOM.
$list = Join-Path $out 'opened.tsv'
[IO.File]::WriteAllLines($list, [string[]]$pairs)
Push-Location $repo
$compare = @('run', '--quiet', '--release', '-p', 'xtask', '--', 'excel', 'compare', $list)
if ($checklist) { $compare += Join-Path $PSScriptRoot 'excel-known.txt' }
try { $code = Invoke-Cargo $compare } finally { Pop-Location }
Write-Host "$($files.Count) files, $unexpected not opened as expected"
if ($unexpected -gt 0 -or $code -ne 0) { exit 1 }
