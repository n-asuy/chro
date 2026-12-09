param(
    [string]$Target = "x86_64-pc-windows-msvc"
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "verify-windows-signature.ps1")
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TempRoot = if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    [IO.Path]::GetTempPath()
} else {
    $env:RUNNER_TEMP
}
if ($Target -ne "x86_64-pc-windows-msvc") { throw "Unsupported Windows release target: $Target" }
Set-Location $RepoRoot

$Generated = Join-Path $RepoRoot "apps/desktop/packaging/generated"
New-Item -ItemType Directory -Force $Generated | Out-Null
$Assets = @{
    "icon.icns" = "374b7dcef1424c4b918af8a495fa48cfd4baba0901eab518b9d5cb6a6d6064ef"
    "icon.ico" = "9b1a7f1eb1ca4264d70ecc63c263901bf288e706a4dd423f6bfcaf83e72a566a"
    "icon.png" = "77006563f9d4b2dad50cce2072835f8f755d1c40e87eb0f1ac30e5cf05921342"
}
foreach ($Name in $Assets.Keys) {
    $Encoded = (Get-Content -Raw (Join-Path $RepoRoot "apps/desktop/packaging/assets/$Name.b64")) -replace '\s', ''
    $Output = Join-Path $Generated $Name
    [IO.File]::WriteAllBytes($Output, [Convert]::FromBase64String($Encoded))
    $Hash = (Get-FileHash -Algorithm SHA256 $Output).Hash.ToLowerInvariant()
    if ($Hash -ne $Assets[$Name]) { throw "bundle asset checksum mismatch for $Name" }
}

# The app binary includes chro-server and re-executes itself in headless mode.
cargo build --locked --release --target $Target -p app -p cli -p parity-harness
if ($LASTEXITCODE -ne 0) { throw "GPUI release build failed" }

$Cli = Join-Path $RepoRoot "target/$Target/release/chro.exe"
$App = Join-Path $RepoRoot "target/$Target/release/chro-gpui.exe"
$Verifier = Join-Path $RepoRoot "target/$Target/release/parity-harness.exe"

$Signing = -not [string]::IsNullOrWhiteSpace($env:ES_USERNAME)
if ($env:GITHUB_REF_TYPE -eq "tag" -and -not $Signing) { throw "Tagged releases require cloud signing credentials" }
$Payload = Join-Path $TempRoot ("chro-payload-" + [Guid]::NewGuid().ToString("N"))
$ExtractRoot = Join-Path $TempRoot ("chro-extract-" + [Guid]::NewGuid().ToString("N"))
try {
    New-Item -ItemType Directory -Force $Payload | Out-Null
    Copy-Item $App (Join-Path $Payload "chro-gpui.exe")
    Copy-Item $Cli (Join-Path $Payload "chro.exe")
    Copy-Item (Join-Path $RepoRoot "LICENSE.md") (Join-Path $Payload "LICENSE.md")
    Copy-Item (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md") (Join-Path $Payload "THIRD_PARTY_NOTICES.md")
    & $Verifier check-windows-binary (Join-Path $Payload "chro.exe")
    if ($LASTEXITCODE -ne 0) { throw "CLI release image verification failed" }
    & $Verifier check-windows-binary (Join-Path $Payload "chro-gpui.exe") --desktop-resources
    if ($LASTEXITCODE -ne 0) { throw "Desktop release image verification failed" }
    if ($Signing) {
        foreach ($Binary in @("chro-gpui.exe", "chro.exe")) {
            & (Join-Path $PSScriptRoot "sign-windows.ps1") (Join-Path $Payload $Binary)
        }
    }
    $VersionMatch = Select-String -Path (Join-Path $RepoRoot "apps/desktop/Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1
    $Version = $VersionMatch.Matches[0].Groups[1].Value
    if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Installer requires a stable version" }
    $Dist = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force $Dist | Out-Null
    $AssetName = python (Join-Path $PSScriptRoot "release.py") asset-name $Target installer
    if ($LASTEXITCODE -ne 0) { throw "Installer asset naming failed" }
    $Destination = Join-Path $Dist $AssetName
    $Parameters = @("/DVERSION=$Version", "/DOUTPUT=$Destination", "/DPAYLOAD=$Payload", "/DICON=$(Join-Path $Generated 'icon.ico')", "/DBROWSER_SCRIPT=$(Join-Path $PSScriptRoot 'install-browser-runtime.ps1')")
    if ($Signing) { $Parameters += "/DSIGN_SCRIPT=$(Join-Path $PSScriptRoot 'sign-windows.ps1')" }
    & makensis @Parameters (Join-Path $RepoRoot "apps/desktop/packaging/windows-installer.nsi")
    if ($LASTEXITCODE -ne 0) { throw "Installer packaging failed" }
    if ($Signing) { & (Join-Path $PSScriptRoot "sign-windows.ps1") $Destination }
    & 7z x "-o$ExtractRoot" $Destination
    if ($LASTEXITCODE -ne 0) { throw "Installer payload extraction failed" }
    foreach ($Required in @("chro-gpui.exe", "chro.exe", "LICENSE.md", "THIRD_PARTY_NOTICES.md")) {
        $Installed = @(Get-ChildItem $ExtractRoot -Recurse -File -Filter $Required)
        if ($Installed.Count -ne 1) { throw "Installer must contain exactly one $Required" }
        if ($Required.EndsWith(".exe")) {
            $ImageArguments = @($Installed[0].FullName)
            if ($Required -eq "chro-gpui.exe") { $ImageArguments += "--desktop-resources" }
            & $Verifier check-windows-binary @ImageArguments
            if ($LASTEXITCODE -ne 0) { throw "Installed release image verification failed" }
            if ($Signing) { Assert-WindowsSignature $Installed[0].FullName }
        }
    }
    Write-Output $Destination
} finally {
    foreach ($Directory in @($Payload, $ExtractRoot)) {
        if (Test-Path -LiteralPath $Directory) { Remove-Item -LiteralPath $Directory -Recurse -Force }
    }
}
