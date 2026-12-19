[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^[vV]?\d+\.\d+\.\d+\.\d+$')][string]$Version)

$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'version.py'
$pythonCmd = if (Get-Command python -ErrorAction SilentlyContinue) { 'python' } else { 'py' }
& $pythonCmd $script sync --version $Version
if ($LASTEXITCODE -ne 0) {
    throw "Failed to synchronize version $Version"
}
