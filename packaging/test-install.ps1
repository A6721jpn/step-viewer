$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Use a disposable GitHub-hosted runner.' }
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content -LiteralPath "$root/VERSION" -Raw).Trim()
$setup = "$root/release/StepViewer-V$version-windows-x64-setup.exe"
$folder = Join-Path $env:RUNNER_TEMP 'StepViewer test'
$sample = (Get-Item "$root/build/solidcraft-0.60.1/docs/formats/samples/pmi-block.step").FullName
$silent = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-'
$install = Start-Process -FilePath $setup -ArgumentList "$silent /DIR=""$folder""" -WindowStyle Hidden -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Setup failed with exit code $($install.ExitCode)." }

foreach ($file in 'StepViewer.exe', 'SolidCoreLoader.exe', 'Settings.md', 'vcruntime140.dll',
                  'Licenses/SolidCore-LICENSE', 'Licenses/SolidCraft-THIRD-PARTY-LICENSES.txt') {
    if (!(Test-Path -LiteralPath "$folder/$file" -PathType Leaf)) { throw "Missing $file after installation." }
}
$history = Join-Path $env:LOCALAPPDATA 'StepViewer/recent.txt'
$viewer = Start-Process -FilePath "$folder/StepViewer.exe" -ArgumentList """$sample""" -WindowStyle Hidden -PassThru
try {
    $deadline = [datetime]::UtcNow.AddSeconds(45)
    while ([datetime]::UtcNow -lt $deadline -and !$viewer.HasExited) {
        if ((Test-Path -LiteralPath $history) -and (Get-Content -LiteralPath $history -First 1) -eq $sample) {
            Write-Host 'The installed viewer opened the STEP sample.'
            break
        }
        Start-Sleep -Milliseconds 200
    }
    if ($viewer.HasExited -or !(Test-Path -LiteralPath $history) -or
        (Get-Content -LiteralPath $history -First 1) -ne $sample) { throw 'The STEP sample did not open.' }
} finally {
    if (!$viewer.HasExited) { $viewer.Kill(); $viewer.WaitForExit() }
}
$uninstall = Start-Process -FilePath "$folder/unins000.exe" -ArgumentList $silent -WindowStyle Hidden -Wait -PassThru
if ($uninstall.ExitCode -ne 0 -or (Test-Path "$folder/StepViewer.exe")) { throw 'Uninstall failed.' }
