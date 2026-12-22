# What the php-windows step of scripts/check needs to build and test the PHP
# Binding on Windows (§7.3, #470), installed once and outside the repo:
#
#   powershell -ExecutionPolicy Bypass -File scripts/windows-php.ps1
#
# - PHP 8.3 and 8.5 NTS x64 and their devel pack from windows.php.net, in
#   %LOCALAPPDATA%\cellstream\php\<version> (the devel pack in devel\), with
#   a php.ini that turns on the extensions Composer and PHPUnit need;
# - composer.phar in %LOCALAPPDATA%\cellstream\php;
# - libclang and the clang headers of LLVM, for bindgen, from the archive of
#   the GitHub Releases of llvm-project in %LOCALAPPDATA%\cellstream\llvm
#   (no installer: the MSI is per machine and wants the elevation);
# - the nightly of rust-toolchain-windows, with clippy.
#
# Every version is pinned with the SHA256 its site publishes: to move to a new
# patch, copy path and sha256 from
# https://windows.php.net/downloads/releases/releases.json (nts-vs*-x64),
# from https://getcomposer.org/download/<version>/composer.phar.sha256sum and
# from the digest of the asset in
# `gh api repos/llvm/llvm-project/releases/tags/llvmorg-<version>`.
# A version already in place is left as it is; running again is safe.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$php = @(
    @{
        Version = '8.3.38'
        Zip     = 'php-8.3.38-nts-Win32-vs16-x64.zip'
        ZipSha  = '609140c75d5a7af995ab350be3f5a0013940b9c36bfb5d7396ce11c94a50ca03'
        Devel   = 'php-devel-pack-8.3.38-nts-Win32-vs16-x64.zip'
        DevelSha = '6e4b97d261ca88e39babe9c5d617e99949e50bcf05ce2f53581c7de3d9669f21'
    },
    @{
        Version = '8.5.14'
        Zip     = 'php-8.5.14-nts-Win32-vs17-x64.zip'
        ZipSha  = '4cebe0d74f4945e2713062466d5d7cd32c50868ea38bc5606fe95360d582d8ae'
        Devel   = 'php-devel-pack-8.5.14-nts-Win32-vs17-x64.zip'
        DevelSha = 'cc000cf49743fb548661a0a837bb21be41004a14c94ac84171db53831994c9a2'
    }
)
# The same in .github/workflows/build.yml: move both
# (scripts/duplicate_consts.py checks it).
$composer = @{
    Version = '2.11.4'
    Sha     = '564e8ef1c09f08d3e3244b652e61379ee5153a8ea014debce0490ac9f81ec8de'
}
$llvm = @{
    Version = '23.1.7'
    Sha     = '3e54d03209f260e806a303304766ce1c8451b931f846fbfb94938416c632eac0'
}

$root = Join-Path $env:LOCALAPPDATA 'cellstream\php'
New-Item -ItemType Directory -Force $root | Out-Null

# Downloads $url into a new empty directory and fails unless its SHA256 is $sha.
function Get-Verified([string]$url, [string]$sha) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory $dir | Out-Null
    $file = Join-Path $dir ([IO.Path]::GetFileName($url))
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
    $actual = (Get-FileHash -Algorithm SHA256 $file).Hash
    if ($actual -ne $sha) {
        throw "SHA256 of $url is $actual, expected $sha"
    }
    $file
}

# The archive of windows.php.net keeps a patch once a newer one is out.
function Get-PhpZip([string]$name, [string]$sha) {
    try {
        Get-Verified "https://windows.php.net/downloads/releases/$name" $sha
    } catch {
        Get-Verified "https://windows.php.net/downloads/releases/archives/$name" $sha
    }
}

foreach ($p in $php) {
    $minor = $p.Version -replace '^(\d+\.\d+)\..*$', '$1'
    $dir = Join-Path $root $minor
    $exe = Join-Path $dir 'php.exe'
    if ((Test-Path $exe) -and ((& $exe -n -r 'echo PHP_VERSION;') -eq $p.Version)) {
        Write-Output "ok   PHP $($p.Version) in $dir"
        continue
    }
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    Expand-Archive (Get-PhpZip $p.Zip $p.ZipSha) $dir
    $devel = Join-Path $dir 'devel'
    $unpacked = Join-Path $dir 'devel-unpacked'
    Expand-Archive (Get-PhpZip $p.Devel $p.DevelSha) $unpacked
    # The devel pack holds one folder, php-<version>-devel-<vs>-x64.
    Move-Item (Get-ChildItem $unpacked -Directory | Select-Object -First 1).FullName $devel
    Remove-Item -Recurse -Force $unpacked
    # Composer downloads with openssl and unpacks with zip; PHPUnit wants
    # mbstring. The scripts load cellstream with -d extension=.
    @(
        "extension_dir=`"$(Join-Path $dir 'ext')`""
        'extension=openssl'
        'extension=mbstring'
        'extension=zip'
        'extension=curl'
    ) | Set-Content -Encoding ascii (Join-Path $dir 'php.ini')
    Write-Output "ok   PHP $($p.Version) installed in $dir"
}

$phar = Join-Path $root 'composer.phar'
$pharOk = (Test-Path $phar) -and ((Get-FileHash -Algorithm SHA256 $phar).Hash -eq $composer.Sha)
if (-not $pharOk) {
    $file = Get-Verified "https://getcomposer.org/download/$($composer.Version)/composer.phar" $composer.Sha
    Move-Item -Force $file $phar
}
Write-Output "ok   Composer $($composer.Version) in $phar"

$llvmDir = Join-Path $env:LOCALAPPDATA 'cellstream\llvm'
$libclang = Join-Path $llvmDir 'bin\libclang.dll'
$llvmStamp = Join-Path $llvmDir 'version.txt'
$llvmOk = (Test-Path $libclang) -and (Test-Path $llvmStamp) -and
    ((Get-Content $llvmStamp -TotalCount 1) -eq $llvm.Version)
if (-not $llvmOk) {
    if (Test-Path $llvmDir) { Remove-Item -Recurse -Force $llvmDir }
    New-Item -ItemType Directory -Force $llvmDir | Out-Null
    $name = "clang+llvm-$($llvm.Version)-x86_64-pc-windows-msvc.tar.xz"
    $file = Get-Verified "https://github.com/llvm/llvm-project/releases/download/llvmorg-$($llvm.Version)/$name" $llvm.Sha
    # Only what bindgen loads: libclang and the headers it finds next to it.
    & (Join-Path $env:SystemRoot 'System32\tar.exe') -xf $file -C $llvmDir --strip-components 1 `
        '*/bin/libclang.dll' '*/lib/clang/*'
    if ($LASTEXITCODE -ne 0) { throw "tar -xf $name failed ($LASTEXITCODE)" }
    Remove-Item -Recurse -Force (Split-Path $file)
    if (-not (Test-Path $libclang)) { throw "$name has no bin/libclang.dll" }
    $llvm.Version | Set-Content -Encoding ascii $llvmStamp
}
Write-Output "ok   LLVM $($llvm.Version) in $(Split-Path $libclang)"

# The nightly ext-php-rs needs on Windows (vectorcall), the date of fuzz/.
$nightly = (Get-Content (Join-Path $PSScriptRoot '..\rust-toolchain-windows') -TotalCount 1).Trim()
rustup toolchain install $nightly --profile minimal --component clippy
if ($LASTEXITCODE -ne 0) { throw "rustup toolchain install $nightly failed ($LASTEXITCODE)" }
Write-Output "ok   Rust $nightly"
