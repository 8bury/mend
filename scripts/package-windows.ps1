param()

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$cargoToml = Get-Content -Raw Cargo.toml
if ($cargoToml -notmatch '(?m)^\[workspace\.package\]\r?\nversion = "([^"]+)"') {
    throw "Could not read the version from [workspace.package] in Cargo.toml"
}
$version = $Matches[1]

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
$appBinary = Join-Path $targetDir "release\mend-app.exe"
$cliBinary = Join-Path $targetDir "release\mend.exe"
if (-not (Test-Path $appBinary)) {
    throw "Binary not found: $appBinary"
}
if (-not (Test-Path $cliBinary)) {
    throw "Binary not found: $cliBinary"
}

$distDir = Join-Path $PWD "target\dist"
$workDir = Join-Path $PWD "target\packaging\windows"
$stageName = "mend-$version-windows-x86_64"
$stageDir = Join-Path $workDir $stageName

if (Test-Path $workDir) {
    Remove-Item -Recurse -Force $workDir
}
New-Item -ItemType Directory -Force -Path $distDir, $stageDir | Out-Null

Copy-Item $appBinary (Join-Path $stageDir "mend-app.exe")
Copy-Item $cliBinary (Join-Path $stageDir "mend.exe")
Copy-Item "packaging\icons\mend.ico" (Join-Path $stageDir "mend.ico")
Copy-Item "README.md" (Join-Path $stageDir "README.md")
if (Test-Path "LICENSE") {
    Copy-Item "LICENSE" (Join-Path $stageDir "LICENSE")
}

$stagedCli = Join-Path $stageDir "mend.exe"
$actualVersion = (& $stagedCli --version | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $actualVersion -ne "mend $version") {
    throw "Unexpected version: '$actualVersion' (expected 'mend $version')"
}

$zipOut = Join-Path $distDir "$stageName.zip"
if (Test-Path $zipOut) {
    Remove-Item -Force $zipOut
}
Compress-Archive -Path $stageDir -DestinationPath $zipOut -CompressionLevel Optimal
if (-not (Test-Path $zipOut)) {
    throw "Failed to create $zipOut"
}

$setupOut = Join-Path $distDir "$stageName-setup.exe"
if (Test-Path $setupOut) {
    Remove-Item -Force $setupOut
}
$makensis = Get-Command makensis -ErrorAction SilentlyContinue
if (-not $makensis) {
    $fallback = "C:\Program Files (x86)\NSIS\makensis.exe"
    if (Test-Path $fallback) {
        $makensis = $fallback
    } else {
        throw "makensis not found, cannot build the NSIS installer."
    }
}
& $makensis "/DVERSION=$version" "/DSTAGE_DIR=$stageDir" "/DOUT_FILE=$setupOut" "packaging\windows\installer.nsi"
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $setupOut)) {
    throw "Failed to build the NSIS installer"
}

$testInstallDir = Join-Path $workDir "installed-smoke"
$installProc = Start-Process -FilePath $setupOut -ArgumentList "/S", "/D=$testInstallDir" -Wait -PassThru
if ($installProc.ExitCode -ne 0) {
    throw "Silent NSIS install failed (exit $($installProc.ExitCode))"
}
$installedApp = Join-Path $testInstallDir "mend-app.exe"
$installedCli = Join-Path $testInstallDir "mend.exe"
$uninstaller = Join-Path $testInstallDir "uninstall.exe"
if (-not (Test-Path $installedApp) -or -not (Test-Path $installedCli) -or -not (Test-Path $uninstaller)) {
    throw "Expected files missing after the NSIS install in $testInstallDir"
}
$installedVersion = (& $installedCli --version | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $installedVersion -ne "mend $version") {
    throw "Installed binary reported an unexpected version: '$installedVersion'"
}
$uninstallProc = Start-Process -FilePath $uninstaller -ArgumentList "/S", "_?=$testInstallDir" -Wait -PassThru
if ($uninstallProc.ExitCode -ne 0) {
    throw "Silent NSIS uninstall failed (exit $($uninstallProc.ExitCode))"
}
Remove-Item -Recurse -Force $testInstallDir -ErrorAction SilentlyContinue

Write-Host "Built and validated:"
Write-Host "  $zipOut"
Write-Host "  $setupOut"
