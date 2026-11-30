# Regenerates kernels/*/generated/*.ptx from kernels/*/*.cu with nvcc.
# Requires the CUDA toolkit (CUDA_PATH or nvcc on PATH) and MSVC build tools.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cuda = if ($env:CUDA_PATH) { $env:CUDA_PATH } else { 'E:\CUDA\v12.9' }
$nvcc = Join-Path $cuda 'bin\nvcc.exe'
if (-not (Test-Path $nvcc)) { $nvcc = (Get-Command nvcc -ErrorAction Stop).Source }
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$cl = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\cl.exe", "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\cl.exe" -ErrorAction SilentlyContinue | Sort-Object FullName | Select-Object -Last 1
if (-not $cl) { throw 'cl.exe not found: install the Visual Studio C++ build tools' }
foreach ($cu in Get-ChildItem (Join-Path $root 'kernels') -Recurse -Filter *.cu) {
    $out = Join-Path $cu.DirectoryName ('generated\' + $cu.BaseName + '.ptx')
    New-Item -ItemType Directory -Force (Split-Path $out) | Out-Null
    & $nvcc -ccbin $cl.DirectoryName --ptx -arch=compute_60 -O3 --std=c++17 -Wno-deprecated-gpu-targets $cu.FullName -o $out
    if ($LASTEXITCODE -ne 0) { throw "nvcc failed on $($cu.Name)" }
    Write-Output "regenerated $out"
}
