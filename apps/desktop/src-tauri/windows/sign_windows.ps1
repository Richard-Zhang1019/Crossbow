# Windows Authenticode 签名（B 方案：自签证书，#82）。
# tauri signCommand 在打包期对每个产物调用（%1 = 待签文件路径）；
# 环境变量未配置时静默跳过（PR 构建/本地构建不签，零配置差异）。
# 签名发生在更新器 minisign 签名之前，Authenticode 后的字节即分发字节。
#
# 兼容 Windows PowerShell 5.1（tauri.windows.conf.json 用 powershell.exe 调用）。
# 密码只经 Import-PfxCertificate 的 SecureString 传入，绝不出现在 signtool
# 命令行；导入的证书无论签名成功与否都在 finally 中清理。
$ErrorActionPreference = "Stop"

$target = $args[0]
if (-not $target) { throw "usage: sign_windows.ps1 <file-to-sign>" }

$pfxPath = $env:WINDOWS_SIGN_PFX_PATH
$pfxPass = $env:WINDOWS_SIGN_PFX_PASSWORD
if (-not $pfxPath) {
    Write-Host "sign_windows: WINDOWS_SIGN_PFX_PATH not set, skipping signing for $target"
    exit 0
}
if (-not (Test-Path $pfxPath)) {
    throw "WINDOWS_SIGN_PFX_PATH does not exist: $pfxPath"
}
if (-not $pfxPass) {
    throw "WINDOWS_SIGN_PFX_PASSWORD not set while WINDOWS_SIGN_PFX_PATH is configured"
}

# windows-latest 自带 Windows SDK；signtool 不在 PATH 时按版本目录兜底查找
$tool = Get-Command signtool.exe -ErrorAction SilentlyContinue
if (-not $tool) {
    $candidate = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter signtool.exe |
        Where-Object { $_.FullName -match "x64" } |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $candidate) { throw "signtool.exe not found" }
    $toolPath = $candidate.FullName
} else {
    $toolPath = $tool.Source
}

# Microsoft signtool /tr expects http:// for RFC 3161 endpoints (https://
# triggers "Invalid Timestamp URL" on Windows SDK signtool). The RFC 3161
# response itself is cryptographically signed by the TSA; keep a second
# independent TSA so a single-provider hiccup does not break signing/CI.
$timestampUrls = @(
    "http://timestamp.digicert.com",
    "http://timestamp.sectigo.com"
)

# 只清理本次导入、且此前不在 CurrentUser\My 的证书，避免误删 runner 上的
# 其他证书（例如同一步骤里测试框架自己创建的证书）。
$existingThumbprints = @()
$imported = @()
try {
    try {
        $existingThumbprints = @(Get-ChildItem Cert:\CurrentUser\My | ForEach-Object { $_.Thumbprint })
        $securePass = ConvertTo-SecureString -String $pfxPass -AsPlainText -Force
        $imported = @(Import-PfxCertificate -FilePath $pfxPath -CertStoreLocation Cert:\CurrentUser\My -Password $securePass)
        $cert = @($imported) | Where-Object { $_.HasPrivateKey } | Select-Object -First 1
        if (-not $cert) {
            throw "imported PFX has no certificate with a private key: $pfxPath"
        }
        $thumbprint = $cert.Thumbprint

        $signed = $false
        foreach ($timestampUrl in $timestampUrls) {
            & $toolPath sign /fd SHA256 /td SHA256 /tr $timestampUrl /s My /sha1 $thumbprint $target
            if ($LASTEXITCODE -eq 0) {
                $signed = $true
                break
            }
            Write-Host "sign_windows: timestamp server $timestampUrl failed (exit $LASTEXITCODE); retrying"
        }
        if (-not $signed) { throw "signtool failed for $target" }
        Write-Host "sign_windows: signed $target"
    } catch {
        Write-Host "sign_windows: certificate-store signing failed: $($_.Exception.Message)"
        $signed = $false
        foreach ($timestampUrl in $timestampUrls) {
            & $toolPath sign /fd SHA256 /td SHA256 /tr $timestampUrl /f $pfxPath /p $pfxPass $target
            if ($LASTEXITCODE -eq 0) {
                $signed = $true
                break
            }
            Write-Host "sign_windows: fallback timestamp server $timestampUrl failed (exit $LASTEXITCODE); retrying"
        }
        if (-not $signed) { throw "signtool failed for $target" }
        Write-Host "sign_windows: signed $target (PFX fallback)"
    }
} finally {
    foreach ($cert in @($imported)) {
        if ($cert -and $cert.Thumbprint -and $existingThumbprints -notcontains $cert.Thumbprint) {
            $certPath = "Cert:\CurrentUser\My\$($cert.Thumbprint)"
            try {
                if ($cert.HasPrivateKey) {
                    Remove-Item -Path $certPath -DeleteKey -Force -ErrorAction Stop
                } else {
                    Remove-Item -Path $certPath -Force -ErrorAction Stop
                }
            } catch {
                Write-Host "sign_windows: certificate cleanup warning ($certPath): $($_.Exception.Message)"
                try {
                    Remove-Item -Path $certPath -Force -ErrorAction SilentlyContinue
                } catch {
                    Write-Host "sign_windows: certificate fallback cleanup warning ($certPath): $($_.Exception.Message)"
                }
            }
        }
    }
}
exit 0
