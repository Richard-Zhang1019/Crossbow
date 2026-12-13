# Hosted-runner only: proves sign_windows.ps1 skips without credentials, signs
# via the CurrentUser\My certificate store (never /p), timestamps the result,
# and removes the imported private key afterwards. Operates on temporary copies.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This smoke test may only run on an ephemeral Windows Actions runner'
}

$signScript = (Resolve-Path 'apps/desktop/src-tauri/windows/sign_windows.ps1').Path
$sourceCandidates = @(
    'target/release/crossbow-service.exe',
    'apps/desktop/src-tauri/binaries/crossbow-service-x86_64-pc-windows-msvc.exe'
)
$sourceExe = $sourceCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $sourceExe) {
    throw "signing smoke sample not found; expected one of: $($sourceCandidates -join ', ')"
}
$sourceExe = (Resolve-Path $sourceExe).Path

$tempDir = Join-Path $env:RUNNER_TEMP ("crossbow-sign-smoke-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tempDir | Out-Null
$unsignedCopy = Join-Path $tempDir 'unsigned-crossbow-service.exe'
$signedCopy = Join-Path $tempDir 'signed-crossbow-service.exe'
$pfxPath = Join-Path $tempDir 'crossbow-smoke.pfx'

$thumbprint = $null
$previousPfxPath = $env:WINDOWS_SIGN_PFX_PATH
$previousPfxPassword = $env:WINDOWS_SIGN_PFX_PASSWORD
try {
    # A. No credentials: the script must silently skip and exit 0.
    $env:WINDOWS_SIGN_PFX_PATH = $null
    $env:WINDOWS_SIGN_PFX_PASSWORD = $null
    Copy-Item $sourceExe $unsignedCopy -Force
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $signScript $unsignedCopy
    if ($LASTEXITCODE -ne 0) { throw "unsigned skip path exited $LASTEXITCODE" }
    if ((Get-AuthenticodeSignature $unsignedCopy).Status -ne 'NotSigned') {
        throw 'unsigned skip path unexpectedly modified the sample signature'
    }

    # B. Self-signed code-signing cert exists only inside a temporary PFX;
    # sign_windows.ps1 must import it, sign through the store and clean it up.
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Crossbow CI Smoke' -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy Exportable
    $thumbprint = $cert.Thumbprint
    $passwordBytes = New-Object byte[] 24
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($passwordBytes) } finally { $rng.Dispose() }
    $password = [Convert]::ToBase64String($passwordBytes)
    $securePass = ConvertTo-SecureString -String $password -AsPlainText -Force
    Export-PfxCertificate -Cert "Cert:\CurrentUser\My\$thumbprint" -FilePath $pfxPath -Password $securePass | Out-Null
    Remove-Item -Path "Cert:\CurrentUser\My\$thumbprint" -DeleteKey -Force

    Copy-Item $sourceExe $signedCopy -Force
    $env:WINDOWS_SIGN_PFX_PATH = $pfxPath
    $env:WINDOWS_SIGN_PFX_PASSWORD = $password
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $signScript $signedCopy
    if ($LASTEXITCODE -ne 0) { throw "signing path exited $LASTEXITCODE" }

    $sig = Get-AuthenticodeSignature $signedCopy
    if (-not $sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne $thumbprint) {
        throw 'signed sample does not carry the expected signer certificate'
    }
    if ($null -eq $sig.TimeStamperCertificate) {
        throw 'signed sample has no timestamp certificate'
    }
    if (Test-Path "Cert:\CurrentUser\My\$thumbprint") {
        throw 'sign_windows.ps1 left the imported private key certificate in CurrentUser\My'
    }

    # C. Half-configured credentials (PFX path present, password missing) must fail loudly.
    $env:WINDOWS_SIGN_PFX_PATH = $pfxPath
    $env:WINDOWS_SIGN_PFX_PASSWORD = $null
    $halfOutput = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $signScript $unsignedCopy 2>&1 | Out-String)
    if ($LASTEXITCODE -eq 0 -or $halfOutput -notmatch 'WINDOWS_SIGN_PFX_PASSWORD') {
        throw "half-configured credentials should fail loudly: exit=$LASTEXITCODE output=$halfOutput"
    }
    $global:LASTEXITCODE = 0
    Write-Host 'Windows Authenticode signing smoke test passed'
} finally {
    $env:WINDOWS_SIGN_PFX_PATH = $previousPfxPath
    $env:WINDOWS_SIGN_PFX_PASSWORD = $previousPfxPassword
    if ($thumbprint -and (Test-Path "Cert:\CurrentUser\My\$thumbprint")) {
        Remove-Item -Path "Cert:\CurrentUser\My\$thumbprint" -DeleteKey -Force -ErrorAction SilentlyContinue
    }
    Get-ChildItem Cert:\CurrentUser\My |
        Where-Object { $_.Subject -eq 'CN=Crossbow CI Smoke' } |
        ForEach-Object {
            if ($_.HasPrivateKey) {
                Remove-Item -Path $_.PSPath -DeleteKey -Force -ErrorAction SilentlyContinue
            } else {
                Remove-Item -Path $_.PSPath -Force -ErrorAction SilentlyContinue
            }
        }
    Remove-Item -Recurse -Force $tempDir -ErrorAction SilentlyContinue
}
exit 0
