$ErrorActionPreference = "Stop"
foreach ($File in Get-ChildItem $PSScriptRoot -Filter *.ps1) {
    $Tokens = $null
    $ParseErrors = $null
    [System.Management.Automation.Language.Parser]::ParseFile($File.FullName, [ref]$Tokens, [ref]$ParseErrors) | Out-Null
    if ($ParseErrors.Count -gt 0) { throw ($ParseErrors | Out-String) }
}
$Directory = Join-Path ([IO.Path]::GetTempPath()) ("chro-sign-test-" + [Guid]::NewGuid().ToString("N"))
$Names = @("SIGNTOOL_PATH", "ARTIFACT_SIGNING_DLIB", "ARTIFACT_SIGNING_METADATA", "AZURE_CLIENT_ID", "AZURE_TENANT_ID", "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN", "RUNNER_TEMP", "WINDOWS_SIGNER_SUBJECT")
$Previous = @{}
foreach ($Name in $Names) { $Previous[$Name] = [Environment]::GetEnvironmentVariable($Name) }
try {
    New-Item -ItemType Directory -Force $Directory | Out-Null
    foreach ($Name in $Names) { [Environment]::SetEnvironmentVariable($Name, "test-value") }
    $env:RUNNER_TEMP = $Directory
    $Tool = Join-Path $Directory "signtool.cmd"
    Set-Content -LiteralPath $Tool -Value "@echo off`r`nexit /b 17"
    $env:SIGNTOOL_PATH = $Tool
    function Invoke-RestMethod { return @{ value = "public-test-token" } }
    $Unsigned = Join-Path $Directory "unsigned.exe"
    [IO.File]::WriteAllBytes($Unsigned, [byte[]]@(77, 90))
    $Rejected = $false
    try { & (Join-Path $PSScriptRoot "sign-windows.ps1") $Unsigned } catch {
        if ($_.Exception.Message -notmatch "SignTool failed to sign") { throw }
        $Rejected = $true
    }
    if (-not $Rejected) { throw "Azure hook accepted a failing SignTool process" }
    if (Test-Path Env:AZURE_FEDERATED_TOKEN_FILE) { throw "Azure token environment was not cleared" }
    if (Get-ChildItem $Directory -Filter *.jwt) { throw "Azure token file was not removed" }
    . (Join-Path $PSScriptRoot "verify-windows-signature.ps1")
    $env:WINDOWS_SIGNER_SUBJECT = "Expected Publisher"
    function Get-AuthenticodeSignature { return $script:TestSignature }
    $script:TestSignature = [PSCustomObject]@{
        Status = "Valid"; StatusMessage = "test";
        SignerCertificate = [PSCustomObject]@{ Subject = "CN=Expected Publisher" };
        TimeStamperCertificate = [PSCustomObject]@{ Subject = "CN=Timestamp" }
    }
    Assert-WindowsSignature $Unsigned
    foreach ($Case in @("signer", "timestamp", "status")) {
        $Saved = $script:TestSignature.PSObject.Copy()
        switch ($Case) {
            "signer" { $script:TestSignature.SignerCertificate = [PSCustomObject]@{ Subject = "CN=Other Publisher" } }
            "timestamp" { $script:TestSignature.TimeStamperCertificate = $null }
            "status" { $script:TestSignature.Status = "NotSigned" }
        }
        $Rejected = $false
        try { Assert-WindowsSignature $Unsigned } catch { $Rejected = $true }
        if (-not $Rejected) { throw "Signature verifier accepted invalid $Case" }
        $script:TestSignature = $Saved
    }
    Write-Host "Azure failure propagation, token cleanup and signer/timestamp validation passed."
} finally {
    foreach ($Name in $Names) { [Environment]::SetEnvironmentVariable($Name, $Previous[$Name]) }
    Remove-Item -LiteralPath $Directory -Force -Recurse
}
# Reached only when every case passed. The deliberately failing SignTool above
# leaves a failed native exit status that PowerShell 7 would otherwise report
# as the script's own (exit 1 under the runner's pwsh wrapper).
exit 0
