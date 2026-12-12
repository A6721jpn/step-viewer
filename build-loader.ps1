$ErrorActionPreference = 'Stop'
$intermediate = Join-Path $PSScriptRoot 'build'
$source = Join-Path $intermediate 'solidcraft-0.60.1'
$archive = Join-Path $intermediate 'solidcraft-0.60.1-source.zip'
New-Item -ItemType Directory -Path $intermediate -Force | Out-Null
if (!(Test-Path -LiteralPath (Join-Path $source 'Cargo.toml'))) {
    & curl.exe -fLsS --retry 3 'https://codeload.github.com/tangency-labs/solidcraft/zip/refs/tags/v0.60.1' -o $archive
    if ($LASTEXITCODE -ne 0) { throw 'Could not download SolidCraft v0.60.1.' }
    if ((Get-FileHash -LiteralPath $archive).Hash -ne 'C92520CAB504962DDCAE3E5DDF85D936C56CE874CDDB215F04FA3876817A977C') {
        throw 'The SolidCraft source archive did not match the recorded checksum.'
    }
    & tar.exe -xf $archive -C $intermediate
    if ($LASTEXITCODE -ne 0) { throw 'Could not extract SolidCraft v0.60.1.' }
}

$worker = Join-Path $source 'stepviewer-loader'
& (Join-Path $PSScriptRoot 'loader/prepare-solidcore.ps1') -Source $source
New-Item -ItemType Directory -Path $worker -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'loader/Cargo.toml'), (Join-Path $PSScriptRoot 'loader/src') -Destination $worker -Recurse -Force
$manifest = Join-Path $source 'Cargo.toml'
$contents = Get-Content -LiteralPath $manifest -Raw -Encoding utf8
if ($contents -notmatch '"stepviewer-loader"') {
    $contents = $contents.Replace('members = [', 'members = ["stepviewer-loader", ')
    [IO.File]::WriteAllText($manifest, $contents)
}
$env:CARGO_PROFILE_RELEASE_LTO = 'false'
$env:CARGO_PROFILE_RELEASE_DEBUG = '0'
$env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
& cargo build --manifest-path $manifest --release -p solidcore-loader --jobs 4
if ($LASTEXITCODE -ne 0) { throw 'SolidCore loader compilation failed.' }

$licenses = Join-Path $intermediate 'licenses'
New-Item -ItemType Directory -Path $licenses -Force | Out-Null
foreach ($file in 'LICENSE-APACHE', 'LICENSE-MIT', 'NOTICE', 'ATTRIBUTION.md', 'THIRD-PARTY-LICENSES.txt') {
    Copy-Item -LiteralPath (Join-Path $source $file) -Destination (Join-Path $licenses "SolidCraft-$file") -Force
}
foreach ($file in 'LICENSE', 'NOTICE', 'ATTRIBUTION.md') {
    Copy-Item -LiteralPath (Join-Path $source "solidcore/$file") -Destination (Join-Path $licenses "SolidCore-$file") -Force
}
'StepViewer uses the SolidCore evaluator and tessellator for display. It exposes the SolidCraft assembly layout before conversion and modifies the SolidCore STEP importer to process independent faces in parallel under Apache-2.0.' |
    Set-Content -LiteralPath (Join-Path $licenses 'SolidCore-StepViewer-Changes.txt') -Encoding ascii
& (Join-Path $PSScriptRoot 'build.ps1') -Loader (Join-Path $source 'target/release/solidcore-loader.exe') -Licenses $licenses
