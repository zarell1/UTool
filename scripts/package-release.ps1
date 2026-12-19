[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$ReleaseTag = "",
    [int]$Hotfix = 0,
    [string]$DisplayVersion = "",
    [string]$StandaloneExe = "build/standalone/UTool.exe",
    [string]$OfflineInstaller = "build/webview2/MicrosoftEdgeWebView2RuntimeInstallerX64.exe",
    [string]$OutDir = "release",
    [string]$RepoOwner = "zarell1",
    [string]$RepoName = "UTool-Releases"
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $StandaloneExe)) {
    throw "Standalone UTool.exe not found: $StandaloneExe"
}

$selfTest = Start-Process -FilePath (Resolve-Path $StandaloneExe) `
    -ArgumentList '--self-test' -WindowStyle Hidden -Wait -PassThru
if ($selfTest.ExitCode -ne 0) {
    throw "Standalone UTool.exe self-test failed with exit code $($selfTest.ExitCode)"
}

$tag = if ([string]::IsNullOrWhiteSpace($ReleaseTag)) { "v$Version" } else { $ReleaseTag.Trim() }
$disp = if ([string]::IsNullOrWhiteSpace($DisplayVersion)) { $tag } else { $DisplayVersion.Trim() }

$staging = Join-Path "build" "staging-$tag"
if (Test-Path -LiteralPath $staging) {
    Remove-Item -LiteralPath $staging -Recurse -Force
}
New-Item -ItemType Directory -Path $staging -Force | Out-Null
Copy-Item -LiteralPath $StandaloneExe -Destination (Join-Path $staging "UTool.exe") -Force

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$zipName = "UTool-$tag.zip"
$zipPath = Join-Path $OutDir $zipName
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}
Compress-Archive -Path (Join-Path $staging "UTool.exe") -DestinationPath $zipPath -CompressionLevel Optimal

if (Test-Path -LiteralPath $OfflineInstaller) {
    $offlineZipPath = Join-Path $OutDir "UTool-$tag-offline.zip"
    if (Test-Path -LiteralPath $offlineZipPath) {
        Remove-Item -LiteralPath $offlineZipPath -Force
    }
    Compress-Archive -Path @($StandaloneExe, $OfflineInstaller) `
        -DestinationPath $offlineZipPath -CompressionLevel Optimal
    Write-Host "[package] $offlineZipPath ($((Get-Item -LiteralPath $offlineZipPath).Length) bytes)"
}

$stream = [System.IO.File]::OpenRead($zipPath)
$sha = [System.Security.Cryptography.SHA256]::Create()
try {
    $hash = ([BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', '').ToLowerInvariant()
} finally {
    $sha.Dispose()
    $stream.Dispose()
}

$size = (Get-Item -LiteralPath $zipPath).Length
$manifest = [ordered]@{
    version = $Version
    display_version = $disp
    hotfix = $Hotfix
    published_at = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    minimum_required_version = "1.0.0"
    package = [ordered]@{
        url = "https://github.com/$RepoOwner/$RepoName/releases/download/$tag/$zipName"
        size = $size
        sha256 = $hash
    }
}

$manifestPath = Join-Path $OutDir "manifest.json"
$manifest | ConvertTo-Json -Depth 5 |
    Out-File -FilePath $manifestPath -Encoding utf8

Remove-Item -LiteralPath $staging -Recurse -Force
Write-Host "[package] $zipPath ($size bytes)"
