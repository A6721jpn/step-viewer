param([switch]$Preview)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root 'dist'
$version = (Get-Content -LiteralPath "$root/VERSION" -Raw).Trim()
if ((Get-Item "$dist/StepViewer.exe").VersionInfo.ProductVersion -cne "V$version") {
    throw 'Rebuild StepViewer before packaging.'
}

[xml]$xml = [IO.File]::ReadAllText("$PSScriptRoot/msix/AppxManifest.xml")
$package = $xml.Package
$kind = 'Preview'
if (!$Preview) {
    if (!$env:STORE_IDENTITY_NAME -or !$env:STORE_PUBLISHER -or !$env:STORE_PUBLISHER_DISPLAY_NAME) {
        throw 'Set all Partner Center identity values or use -Preview for local validation.'
    }
    if ($env:STORE_IDENTITY_NAME -eq $package.Identity.Name -or $env:STORE_PUBLISHER -match 'OID\.2\.25\.311729368913984317654407730594956997722') {
        throw 'Test identities cannot be submitted to the Store.'
    }
    $name = if ($env:STORE_DISPLAY_NAME) { $env:STORE_DISPLAY_NAME } else { 'StepViewer' }
    $package.Identity.SetAttribute('Name', $env:STORE_IDENTITY_NAME)
    $package.Identity.SetAttribute('Publisher', $env:STORE_PUBLISHER)
    $package.Properties.PublisherDisplayName = $env:STORE_PUBLISHER_DISPLAY_NAME
    $package.Properties.DisplayName = $name
    $package.Applications.Application.VisualElements.SetAttribute('DisplayName', $name)
    $kind = 'Store'
}
$msixVersion = [version]$package.Identity.Version
if ($msixVersion.Major -lt 1 -or $msixVersion.Revision -ne 0) { throw 'Invalid Store package version.' }

$sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
$makeAppx = Get-ChildItem "$sdk/10.*/x64/makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$makeAppx) { throw 'Windows SDK with MakeAppx.exe is required.' }
$folder = Join-Path $root "release/$kind"
$work = Join-Path $root "build/msix-$kind"
New-Item -ItemType Directory -Path $folder, $work -Force | Out-Null
$xml.Save("$work/AppxManifest.xml")
$files = @(
    '[Files]'
    """$work\AppxManifest.xml"" ""AppxManifest.xml"""
    """$root\Settings.md"" ""Settings.md"""
    """$root\PRIVACY.md"" ""Licenses\PRIVACY.md"""
    foreach ($file in 'StepViewer.exe', 'SolidCoreLoader.exe', 'vcruntime140.dll') {
        """$dist\$file"" ""$file"""
    }
    foreach ($asset in Get-ChildItem "$PSScriptRoot/msix/Assets/*.png" -File) {
        """$($asset.FullName)"" ""Assets\$($asset.Name)"""
    }
    foreach ($license in Get-ChildItem "$dist/Licenses" -File) {
        """$($license.FullName)"" ""Licenses\$($license.Name)"""
    }
)
$files | Set-Content -LiteralPath "$work/files.txt" -Encoding Unicode
$stamp = [datetime]::UtcNow.ToString('yyyyMMdd-HHmmssfff')
$output = Join-Path $folder "StepViewer-$kind-$msixVersion-x64-$stamp.msix"
& $makeAppx.FullName pack /no /f "$work/files.txt" /p $output
if ($LASTEXITCODE -ne 0) { throw 'MSIX packaging failed.' }
Get-FileHash -LiteralPath $output -Algorithm SHA256
