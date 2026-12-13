param(
    [string]$Loader,
    [string]$Licenses
)

$ErrorActionPreference = 'Stop'
$dist = Join-Path $PSScriptRoot 'dist'
$intermediate = Join-Path $PSScriptRoot 'build'
New-Item -ItemType Directory -Path $dist, $intermediate -Force | Out-Null
$version = (Get-Content -LiteralPath "$PSScriptRoot/VERSION" -Raw).Trim()
if ($version -notmatch '^\d+\.\d+(\.\d+)?$') { throw 'Invalid VERSION.' }
$numbers = [version]$version
@"
#define STEPVIEWER_VERSION L"V$version"
#define STEPVIEWER_FILE_VERSION $($numbers.Major),$($numbers.Minor),$([Math]::Max(0, $numbers.Build)),0
"@ | Set-Content -LiteralPath "$intermediate/StepViewerVersion.h" -Encoding ascii
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$installer = Split-Path -Parent $vswhere
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Visual Studio C++ Build Tools are required.' }
$tools = Join-Path $vs 'VC/Auxiliary/Build/vcvars64.bat'
$batch = Join-Path $intermediate 'compile.cmd'
@"
@echo off
set "PATH=$installer;%PATH%"
call "$tools" > nul
if errorlevel 1 exit /b 1
cd /d "$intermediate"
rc /nologo /I . /I "$PSScriptRoot\src" /fo app.res "$PSScriptRoot\src\app.rc"
if errorlevel 1 exit /b 1
cl /nologo /std:c++20 /EHsc /O2 /MT /utf-8 /I. /DUNICODE /D_UNICODE /DNOMINMAX /DWIN32_LEAN_AND_MEAN "$PSScriptRoot\src\main.cpp" "$PSScriptRoot\src\load.cpp" "$PSScriptRoot\src\render.cpp" app.res /Fe:"$dist\StepViewer.exe" /link /SUBSYSTEM:WINDOWS /MANIFEST:EMBED user32.lib gdi32.lib shell32.lib opengl32.lib bcrypt.lib
exit /b %errorlevel%
"@ | Set-Content -LiteralPath $batch -Encoding ascii
& $batch
if ($LASTEXITCODE -ne 0) { throw 'StepViewer compilation failed.' }
$settings = Join-Path $dist 'Settings.md'
if (!(Test-Path -LiteralPath $settings)) { Copy-Item (Join-Path $PSScriptRoot 'Settings.md') $settings }
if ($Loader) {
    $runtime = Get-ChildItem "$vs/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT/vcruntime140.dll" |
        Sort-Object { [version]$_.Directory.Parent.Parent.Name } -Descending | Select-Object -First 1
    if (!$runtime) { throw 'The x64 Visual C++ redistributable runtime is required for the portable build.' }
    Copy-Item -LiteralPath $Loader -Destination (Join-Path $dist 'SolidCoreLoader.exe') -Force
    Copy-Item -LiteralPath $runtime.FullName -Destination $dist -Force
    if ($Licenses) {
        $target = Join-Path $dist 'Licenses'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Get-ChildItem -LiteralPath $Licenses -File | Copy-Item -Destination $target -Force
        @'
Microsoft Visual C++ Runtime (vcruntime140.dll)
Copyright Microsoft Corporation. All rights reserved.
https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution#visual-c-runtime-files
'@ | Set-Content -LiteralPath (Join-Path $target 'Microsoft-Visual-CPP-Runtime.txt') -Encoding ascii
    }
}
Get-Item (Join-Path $dist 'StepViewer.exe')
