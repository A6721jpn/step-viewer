$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content -LiteralPath "$root/VERSION" -Raw).Trim()
$dist = Join-Path $root 'dist'
$release = Join-Path $root 'release'
$base = "StepViewer-V$version-windows-x64"
if ((Get-Item -LiteralPath "$dist/StepViewer.exe").VersionInfo.ProductVersion -cne "V$version") {
    throw 'The executable does not match VERSION. Build StepViewer again.'
}
$compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'
if (!(Test-Path -LiteralPath $compiler)) { $compiler = (Get-Command ISCC.exe).Source }
New-Item -ItemType Directory -Path $release -Force | Out-Null
& $compiler /Qp "/DAppVersion=$version" "$PSScriptRoot/StepViewer.iss"
if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed.' }

$files = @("$dist/StepViewer.exe", "$dist/SolidCoreLoader.exe", "$dist/vcruntime140.dll",
           "$root/Settings.md", "$dist/Licenses")
Compress-Archive -LiteralPath $files -DestinationPath "$release/$base.zip" -Force
$hashes = foreach ($name in "$base-setup.exe", "$base.zip") {
    $hash = Get-FileHash -Algorithm SHA256 -LiteralPath "$release/$name"
    "$($hash.Hash.ToLowerInvariant())  $name"
}
[IO.File]::WriteAllLines("$release/SHA256SUMS.txt", $hashes, [Text.Encoding]::ASCII)
