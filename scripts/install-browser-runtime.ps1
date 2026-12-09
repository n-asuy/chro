$ErrorActionPreference = "Stop"
$Destination = Join-Path ([IO.Path]::GetTempPath()) ("chro-browser-" + [Guid]::NewGuid().ToString("N") + ".exe")
try {
    Invoke-WebRequest -UseBasicParsing -Uri "https://go.microsoft.com/fwlink/p/?LinkId=2124703" -OutFile $Destination
    $Signature = Get-AuthenticodeSignature -LiteralPath $Destination
    if ($Signature.Status -ne "Valid" -or $Signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw "Browser runtime bootstrapper signature is invalid"
    }
    $Process = Start-Process -FilePath $Destination -ArgumentList "/silent", "/install" -Wait -PassThru
    if ($Process.ExitCode -notin @(0, 3010)) { throw "Browser runtime installation failed: $($Process.ExitCode)" }
} finally {
    Remove-Item -LiteralPath $Destination -Force -ErrorAction SilentlyContinue
}
