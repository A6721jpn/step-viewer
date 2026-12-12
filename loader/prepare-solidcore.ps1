param([Parameter(Mandatory)][string]$Source)

$ErrorActionPreference = 'Stop'
$directory = Join-Path $Source 'solidcore/crates/solidcore-step/src'
$assembly = Join-Path $directory 'assembly.rs'
$text = [IO.File]::ReadAllText($assembly)
$original = '        for fi in 0..self.faces.len() {' + "`n" + '            match self.face_pcurves(fi) {'
$replacement = '        for (fi, face_result) in parallel_faces::solve(&mut self).into_iter().enumerate() {' + "`n" + '            match face_result {'
if (!$text.Contains('pub mod parallel_faces;')) {
    $flat = $text.Replace("`r`n", "`n")
    if (!$flat.Contains($original)) { throw 'Could not locate the SolidCore STEP face assembly loop.' }
    $text = $flat.Replace($original, $replacement) + "`n#[path = ""assembly/parallel_faces.rs""]`npub mod parallel_faces;`n"
    [IO.File]::WriteAllText($assembly, $text)
}
function Install-ViewerSource([string]$Name, [string]$Destination) {
    $sourceFile = Join-Path $PSScriptRoot $Name
    if (!(Test-Path -LiteralPath $Destination) -or
        (Get-FileHash -LiteralPath $sourceFile).Hash -ne (Get-FileHash -LiteralPath $Destination).Hash) {
        Copy-Item -LiteralPath $sourceFile -Destination $Destination -Force
    }
}
Install-ViewerSource 'parallel_faces.rs' (Join-Path $directory 'assembly/parallel_faces.rs')

# Use SolidCraft's own assembly traversal, before any editing bodies are built.
$kernel = Join-Path $Source 'crates/kernel-solidcore/src'
Install-ViewerSource 'stepviewer_layout.rs' (Join-Path $kernel 'step_in/stepviewer_layout.rs')
foreach ($patch in @(
    @{ File = 'step_in/mod.rs'; Line = 'include!("stepviewer_layout.rs");' },
    @{ File = 'lib.rs'; Line = 'pub use step_in::stepviewer_layout;' }
)) {
    $file = Join-Path $kernel $patch.File
    if (![IO.File]::ReadAllText($file).Contains($patch.Line)) {
        [IO.File]::AppendAllText($file, "`n" + $patch.Line + "`n")
    }
}
