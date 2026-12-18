[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]]$Files,
    [string]$TimestampUrl = 'http://timestamp.digicert.com'
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($env:AUTHENTICODE_PFX_BASE64) -or
    [string]::IsNullOrWhiteSpace($env:AUTHENTICODE_PFX_PASSWORD)) {
    throw 'Authenticode certificate secrets are not configured; refusing to publish unsigned binaries.'
}

$signTool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" `
    -Filter signtool.exe -File -Recurse -ErrorAction SilentlyContinue |
    Where-Object FullName -Like '*\x64\signtool.exe' |
    Sort-Object FullName -Descending |
    Select-Object -First 1
if (-not $signTool) {
    throw 'signtool.exe was not found in the Windows SDK.'
}

$certificatePath = Join-Path ([IO.Path]::GetTempPath()) ("utool-signing-{0}.pfx" -f [Guid]::NewGuid())
try {
    [IO.File]::WriteAllBytes($certificatePath, [Convert]::FromBase64String($env:AUTHENTICODE_PFX_BASE64))
    foreach ($file in $Files) {
        $resolved = (Resolve-Path -LiteralPath $file).Path
        & $signTool.FullName sign /fd SHA256 /td SHA256 /tr $TimestampUrl `
            /f $certificatePath /p $env:AUTHENTICODE_PFX_PASSWORD /d 'UTool' $resolved
        if ($LASTEXITCODE -ne 0) { throw "Authenticode signing failed: $resolved" }

        & $signTool.FullName verify /pa /all $resolved
        if ($LASTEXITCODE -ne 0) { throw "Authenticode verification failed: $resolved" }
    }
} finally {
    Remove-Item -LiteralPath $certificatePath -Force -ErrorAction SilentlyContinue
}
