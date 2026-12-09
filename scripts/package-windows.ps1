param(
    [string]$Target = "x86_64-pc-windows-msvc"
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TempRoot = if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    [IO.Path]::GetTempPath()
} else {
    $env:RUNNER_TEMP
}
if ($Target -ne "x86_64-pc-windows-msvc") { throw "Unsupported Windows release target: $Target" }
Set-Location $RepoRoot
. (Join-Path $PSScriptRoot "verify-windows-signature.ps1")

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

# The browser client bundle (chro-web.zip from the web-bundle workflow) ships
# as web\ beside the app, where the embedded server looks for it.
$WebBundleZip = $env:CHRO_WEB_BUNDLE_ZIP
if ([string]::IsNullOrWhiteSpace($WebBundleZip) -or -not (Test-Path -LiteralPath $WebBundleZip -PathType Leaf)) {
    throw "CHRO_WEB_BUNDLE_ZIP must name the chro-web.zip to ship (got '$WebBundleZip')"
}

$Signing = -not [string]::IsNullOrWhiteSpace($env:ARTIFACT_SIGNING_METADATA)
if ($env:GITHUB_REF_TYPE -eq "tag" -and -not $Signing) { throw "Tagged releases require Azure Artifact Signing configuration" }
$Payload = Join-Path $TempRoot ("chro-payload-" + [Guid]::NewGuid().ToString("N"))
$ExtractRoot = Join-Path $TempRoot ("chro-extract-" + [Guid]::NewGuid().ToString("N"))
try {
    New-Item -ItemType Directory -Force $Payload | Out-Null
    Copy-Item $App (Join-Path $Payload "chro-gpui.exe")
    Copy-Item $Cli (Join-Path $Payload "chro.exe")
    Copy-Item (Join-Path $RepoRoot "LICENSE.md") (Join-Path $Payload "LICENSE.md")
    Copy-Item (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md") (Join-Path $Payload "THIRD_PARTY_NOTICES.md")
    $PayloadWeb = Join-Path $Payload "web"
    Expand-Archive -LiteralPath $WebBundleZip -DestinationPath $PayloadWeb
    $WebStamp = Join-Path $PayloadWeb "build.json"
    if (-not (Test-Path -LiteralPath $WebStamp -PathType Leaf)) { throw "chro-web.zip has no build.json at its root" }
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
    if ($Signing) {
        & (Join-Path $PSScriptRoot "sign-windows.ps1") $Destination
        Assert-WindowsSignature $Destination
    }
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
    # The installed bundle must be the one packaged, stamp and all.
    $Apps = @(Get-ChildItem $ExtractRoot -Recurse -File -Filter "chro-gpui.exe")
    $InstalledStamp = Join-Path $Apps[0].DirectoryName "web\build.json"
    if (-not (Test-Path -LiteralPath $InstalledStamp -PathType Leaf)) { throw "Installer must contain web\build.json beside chro-gpui.exe" }
    if ((Get-FileHash $InstalledStamp).Hash -ne (Get-FileHash $WebStamp).Hash) { throw "Installer web\build.json differs from the packaged bundle" }
    $PackagedFiles = @(Get-ChildItem $PayloadWeb -Recurse -File).Count
    $InstalledFiles = @(Get-ChildItem (Split-Path $InstalledStamp) -Recurse -File).Count
    if ($InstalledFiles -ne $PackagedFiles) { throw "Installer holds $InstalledFiles web bundle files; the payload has $PackagedFiles" }
    if ($Signing) {
        $Uninstallers = @(Get-ChildItem $ExtractRoot -Recurse -File -Filter "uninstall.exe")
        if ($Uninstallers.Count -ne 1) { throw "Installer must contain exactly one uninstaller" }
        Assert-WindowsSignature $Uninstallers[0].FullName
        $Log = Join-Path $TempRoot "sign-windows.log"
        if (-not (Test-Path $Log) -or (Select-String -Path $Log -Pattern "^ERROR: ")) {
            throw "Windows signing hook failed or did not run"
        }
    }
    Write-Output $Destination
} finally {
    foreach ($Directory in @($Payload, $ExtractRoot)) {
        if (Test-Path -LiteralPath $Directory) { Remove-Item -LiteralPath $Directory -Recurse -Force }
    }
}
