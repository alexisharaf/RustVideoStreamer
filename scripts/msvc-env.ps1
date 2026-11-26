# Выбирает рабочую связку MSVC 2022 + Windows SDK для текущего терминала.
# Нужно только если сборка по умолчанию падает с LNK1104: cannot open file 'msvcrt.lib'.
$ErrorActionPreference = 'Stop'

$vcRoot = 'C:\Program Files\Microsoft Visual Studio\2022'
$vc = Get-ChildItem -Path "$vcRoot\*\VC\Tools\MSVC\*" -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending |
    Select-Object -First 1
if (-not $vc) {
    throw "Не найден MSVC в $vcRoot. Установите C++ workload для Visual Studio 2022."
}

$sdkIncludeRoot = 'C:\Program Files (x86)\Windows Kits\10\include'
$sdk = Get-ChildItem -Path $sdkIncludeRoot -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
    Sort-Object Name -Descending |
    Select-Object -First 1
if (-not $sdk) {
    throw "Не найден Windows SDK в $sdkIncludeRoot"
}

$vcDir = $vc.FullName
$sdkLib = "C:\Program Files (x86)\Windows Kits\10\Lib\$($sdk.Name)"
$vcBin = "$vcDir\bin\HostX64\x64"

$env:VCToolsInstallDir = "$vcDir\"
$env:VCINSTALLDIR = (Split-Path -Path $vcDir -Parent | Split-Path -Parent | Split-Path -Parent) + '\'
$env:CC = "$vcBin\cl.exe"
$env:CXX = "$vcBin\cl.exe"
$env:INCLUDE = "$vcDir\include;$($sdk.FullName)\ucrt;$($sdk.FullName)\um;$($sdk.FullName)\shared;$($sdk.FullName)\winrt"
$env:LIB = "$vcDir\lib\x64;$sdkLib\um\x64;$sdkLib\ucrt\x64"
$env:PATH = "$vcBin;$env:PATH"

Write-Host "MSVC: $vcDir"
Write-Host "Windows SDK: $($sdk.Name)"
