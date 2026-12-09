function Assert-WindowsSignature {
    param([string]$Path)
    $Signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($Signature.Status -ne "Valid" -or $null -eq $Signature.SignerCertificate) {
        throw "Invalid Authenticode signature for ${Path}: $($Signature.StatusMessage)"
    }
    if ([string]::IsNullOrWhiteSpace($env:WINDOWS_SIGNER_SUBJECT)) {
        throw "WINDOWS_SIGNER_SUBJECT must identify the release signer"
    }
    if ($Signature.SignerCertificate.Subject -notlike "*$env:WINDOWS_SIGNER_SUBJECT*") {
        throw "Unexpected signer for ${Path}: $($Signature.SignerCertificate.Subject)"
    }
    if ($null -eq $Signature.TimeStamperCertificate) { throw "Missing timestamp for $Path" }
}
