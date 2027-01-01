param(
    [Parameter(Mandatory = $true)][string]$InstallDir,
    [Parameter(Mandatory = $true)][ValidateSet('BeforeFiles', 'BeforeService')][string]$Phase
)
$ErrorActionPreference = 'Stop'

$system = 'S-1-5-18'
$admins = 'S-1-5-32-544'
$trustedInstaller = 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$criticalFiles = @('crossbow-desktop.exe', 'crossbow-service.exe', 'mihomo.exe', 'wintun.dll')
$installAcl = 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)'
$serviceAcl = 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
$fileAcl = 'O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;BU)'
$replaceRights = 0x100D0040 # GENERIC_ALL, WRITE_DAC/OWNER, DELETE, DELETE_CHILD
$writeRights = 0x500D0156 # replace rights plus GENERIC_WRITE, write data/EA/attributes

function Get-PlainAttributes([string]$Path) {
    try { $attributes = [IO.File]::GetAttributes($Path) } catch {
        if ($_.Exception.InnerException -is [IO.FileNotFoundException] -or
            $_.Exception.InnerException -is [IO.DirectoryNotFoundException]) { return $null }
        throw
    }
    if ($attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Reparse point rejected: $Path"
    }
    return $attributes
}

function Assert-TrustedAcl($Acl, [string]$Path, [string[]]$Trusted, [int]$Disallowed) {
    $sidType = [Security.Principal.SecurityIdentifier]
    if ($Acl.GetOwner($sidType).Value -notin $Trusted) {
        throw "Untrusted owner: $Path"
    }
    if ($null -eq ([Security.AccessControl.RawSecurityDescriptor]::new(
        $Acl.GetSecurityDescriptorBinaryForm(), 0)).DiscretionaryAcl) {
        throw "Missing DACL: $Path"
    }
    foreach ($rule in $Acl.GetAccessRules($true, $true, $sidType)) {
        if ($rule.AccessControlType -eq 'Allow' -and
            $rule.IdentityReference.Value -notin $Trusted -and
            -not ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -and
            ($rule.FileSystemRights -band $Disallowed)) {
            throw "Unexpected write permissions: $Path"
        }
    }
}

function Assert-ParentChain([string]$Path) {
    $ancestors = @()
    for ($parent = [IO.Directory]::GetParent($Path); $parent; $parent = $parent.Parent) {
        $ancestors = @($parent.FullName) + $ancestors
    }
    # Allow creating other children (for example on a volume root), but not
    # permissions that can remove or change the security of an existing parent.
    foreach ($path in $ancestors) {
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes) { continue }
        if (-not ($attributes -band [IO.FileAttributes]::Directory)) { throw "Not a directory: $path" }
        Assert-TrustedAcl ([IO.Directory]::GetAccessControl($path)) $path @($system, $admins, $trustedInstaller) $replaceRights
    }
}

function Set-SecureDirectory([string]$Path, [string]$Sddl) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm($Sddl)
    if ($null -eq (Get-PlainAttributes $Path)) {
        # Set the ACL at creation; never create a writable directory and
        # repair it afterwards. CreateDirectory may also return an existing
        # directory, so always verify it before setting anything by path.
        [void][IO.Directory]::CreateDirectory($Path, $acl)
    }
    if (-not ((Get-PlainAttributes $Path) -band [IO.FileAttributes]::Directory)) {
        throw "Not a directory: $Path"
    }
    # Permit migration of trusted legacy directories without taking ownership
    # of a directory whose previous contents/handles are controlled by others.
    Assert-TrustedAcl ([IO.Directory]::GetAccessControl($Path)) $Path @($system, $admins, $trustedInstaller) $writeRights
    [IO.Directory]::SetAccessControl($Path, $acl)
}

try {
    $InstallDir = [IO.Path]::GetFullPath($InstallDir)
    if (-not [IO.Directory]::GetParent($InstallDir)) { throw 'Installation at a drive root is not supported' }
    Assert-ParentChain $InstallDir
    Set-SecureDirectory $InstallDir $installAcl
    Set-SecureDirectory (Join-Path $InstallDir 'service-runtime') $serviceAcl
    foreach ($name in $criticalFiles) {
        $path = Join-Path $InstallDir $name
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes -and $Phase -eq 'BeforeFiles') { continue }
        if ($null -eq $attributes -or ($attributes -band [IO.FileAttributes]::Directory)) {
            throw "Required regular file is missing: $path"
        }
        Assert-TrustedAcl ([IO.File]::GetAccessControl($path)) $path @($system, $admins, $trustedInstaller) $writeRights
        if ($Phase -eq 'BeforeService') {
            $acl = [Security.AccessControl.FileSecurity]::new()
            $acl.SetSecurityDescriptorSddlForm($fileAcl)
            [IO.File]::SetAccessControl($path, $acl)
        }
    }
    # ProgramData is for optional diagnostics and launch-loop prevention; do
    # not block an upgrade or adopt an untrusted pre-existing directory.
    # Both runtime callers independently validate it before using it.
    if ($Phase -eq 'BeforeFiles') {
        try {
            $dataDir = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'Crossbow'
            Assert-ParentChain $dataDir
            Set-SecureDirectory $dataDir $serviceAcl
        } catch { Write-Output "Optional ProgramData directory was not secured: $($_.Exception.Message)" }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
exit 0
