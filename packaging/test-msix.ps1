$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Use a disposable GitHub-hosted runner.' }
$root = Split-Path -Parent $PSScriptRoot
$references = 'System.Windows.Forms','System.Drawing','UIAutomationClient','UIAutomationTypes','WindowsBase'
Add-Type -AssemblyName $references
Add-Type -Path "$PSScriptRoot/StepDrop.cs" -ReferencedAssemblies ($references | ForEach-Object {
    [Reflection.Assembly]::LoadWithPartialName($_).Location
})
$msix = Get-Item "$root/release/Preview/*.msix"
$sample = (Get-Item "$root/build/solidcraft-0.60.1/docs/formats/samples/pmi-block.step").FullName
Add-AppxPackage -Path $msix.FullName -AllowUnsigned
$package = Get-AppxPackage -Name 'StepViewer.Preview'
if (!$package) { throw 'Preview package was not registered.' }
try {
    $state = Join-Path $env:LOCALAPPDATA "Packages\$($package.PackageFamilyName)\LocalState"
    $viewer = Start-Process -FilePath "$($package.InstallLocation)\StepViewer.exe" -WindowStyle Normal -PassThru
    try {
        $deadline = [datetime]::UtcNow.AddSeconds(45)
        $history = Join-Path $state 'recent.txt'
        if (!$viewer.WaitForInputIdle(15000)) { throw 'No viewer window.' }
        $viewer.Refresh()
        if (!$viewer.MainWindowHandle -or (Test-Path $history)) { throw 'Expected a fresh viewer.' }
        Write-Host 'Testing an Explorer drag into the installed MSIX.'
        [StepDrop]::Drop($viewer.MainWindowHandle, $sample)
        while ([datetime]::UtcNow -lt $deadline -and !$viewer.HasExited) {
            if ((Test-Path $history) -and (Get-Content $history -Encoding UTF8 -TotalCount 1) -eq $sample -and [StepDrop]::ModelVisible($viewer.MainWindowHandle)) { break }
            Start-Sleep -Milliseconds 200
        }
        if ($viewer.HasExited -or !(Test-Path $history) -or (Get-Content $history -Encoding UTF8 -TotalCount 1) -ne $sample) {
            throw 'The installed MSIX did not open the STEP sample.'
        }
        if (!(Test-Path "$state/Settings.md")) { throw 'Missing editable MSIX settings.' }
        if (![StepDrop]::ModelVisible($viewer.MainWindowHandle)) { throw 'No shaded geometry after drop.' }
        Write-Host 'MSIX rendered the dropped STEP sample and created editable settings in LocalState.'
    } finally {
        if (!$viewer.HasExited) { $viewer.Kill(); $viewer.WaitForExit() }
    }
} finally {
    Remove-AppxPackage -Package $package.PackageFullName
}
if (Get-AppxPackage -Name 'StepViewer.Preview') { throw 'MSIX uninstall failed.' }
