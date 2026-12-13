$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Use a disposable GitHub-hosted runner.' }
$root = Split-Path -Parent $PSScriptRoot
$msix = Get-Item "$root/release/Preview/*.msix"
$sample = (Get-Item "$root/build/solidcraft-0.60.1/docs/formats/samples/pmi-block.step").FullName
Add-AppxPackage -Path $msix.FullName -AllowUnsigned
$package = Get-AppxPackage -Name 'StepViewer.Preview'
if (!$package) { throw 'Preview package was not registered.' }
try {
    $state = Join-Path $env:LOCALAPPDATA "Packages\$($package.PackageFamilyName)\LocalState"
    $viewer = Start-Process -FilePath "$($package.InstallLocation)\StepViewer.exe" -ArgumentList """$sample""" -WindowStyle Hidden -PassThru
    try {
        $deadline = [datetime]::UtcNow.AddSeconds(45)
        $history = Join-Path $state 'recent.txt'
        while ([datetime]::UtcNow -lt $deadline -and !$viewer.HasExited) {
            if ((Test-Path $history) -and (Get-Content $history -Encoding UTF8 -TotalCount 1) -eq $sample) { break }
            Start-Sleep -Milliseconds 200
        }
        if ($viewer.HasExited -or !(Test-Path $history) -or (Get-Content $history -Encoding UTF8 -TotalCount 1) -ne $sample) {
            throw 'The installed MSIX did not open the STEP sample.'
        }
        if (!(Test-Path "$state/Settings.md")) { throw 'Missing editable MSIX settings.' }
        Write-Host 'MSIX opened the STEP sample and created editable settings in LocalState.'
    } finally {
        if (!$viewer.HasExited) { $viewer.Kill(); $viewer.WaitForExit() }
    }
} finally {
    Remove-AppxPackage -Package $package.PackageFullName
}
if (Get-AppxPackage -Name 'StepViewer.Preview') { throw 'MSIX uninstall failed.' }
