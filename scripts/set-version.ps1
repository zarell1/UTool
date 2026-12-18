[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version)

$ErrorActionPreference = 'Stop'
$project = Join-Path $PSScriptRoot '..\GeneralApp.Wpf\GeneralApp.Wpf.csproj'
$xml = [IO.File]::ReadAllText($project)
$assemblyVersion = "$Version.0"
$xml = [regex]::Replace($xml, '<Version>.*?</Version>', "<Version>$Version</Version>")
$xml = [regex]::Replace($xml, '<AssemblyVersion>.*?</AssemblyVersion>', "<AssemblyVersion>$assemblyVersion</AssemblyVersion>")
$xml = [regex]::Replace($xml, '<FileVersion>.*?</FileVersion>', "<FileVersion>$assemblyVersion</FileVersion>")
$xml = [regex]::Replace($xml, '<InformationalVersion>.*?</InformationalVersion>', "<InformationalVersion>$Version</InformationalVersion>")
[IO.File]::WriteAllText($project, $xml)
Write-Output "UTool version set to $Version"
