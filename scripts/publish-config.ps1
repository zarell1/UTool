[CmdletBinding()]
param(
    [string]$ConfigPath = (Join-Path $env:LOCALAPPDATA "UTool\table-visual-config.json"),
    [string]$OutPath = "release\table-config.json",
    [string]$Note = "",
    [switch]$Sign,
    [string]$PrivateKeyBase64 = ""
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $ConfigPath)) {
    throw "Локальный конфиг не найден: $ConfigPath"
}

$raw = Get-Content -LiteralPath $ConfigPath -Raw -Encoding UTF8
$parsed = $raw | ConvertFrom-Json -AsHashtable
if ($null -eq $parsed -or $parsed -isnot [System.Collections.IDictionary]) {
    throw "Конфигурация должна быть JSON-объектом."
}

$hasSheets = $parsed.ContainsKey("sheets") -and ($parsed["sheets"] -is [System.Collections.IDictionary])
$hasSections = $parsed.ContainsKey("sections")
$hasBlocks = $parsed.ContainsKey("manualBlocks")
if (-not ($hasSheets -or $hasSections -or $hasBlocks)) {
    throw "Конфигурация не содержит описания sheets, sections или manualBlocks."
}

$null = $parsed.Remove("signature")
$nowUtc = (Get-Date).ToUniversalTime()
$ordered = [ordered]@{
    configVersion = $nowUtc.ToString("yyyy.MM.dd-HHmm")
    updatedAt     = $nowUtc.ToString("yyyy-MM-ddTHH:mm:ssZ")
}
if (-not [string]::IsNullOrWhiteSpace($Note)) {
    $ordered["note"] = $Note.Trim()
}
if ($parsed.ContainsKey("spreadsheetId")) {
    $ordered["spreadsheetId"] = [string]$parsed["spreadsheetId"]
}
if ($parsed.ContainsKey("sheets")) {
    $ordered["sheets"] = $parsed["sheets"]
}
foreach ($key in $parsed.Keys) {
    if ($key -in @("signature", "configVersion", "updatedAt", "publishedAt", "note", "spreadsheetId", "sheets")) {
        continue
    }
    $ordered[$key] = $parsed[$key]
}

$outDir = Split-Path -Parent $OutPath
if (-not [string]::IsNullOrWhiteSpace($outDir)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}

$json = $ordered | ConvertTo-Json -Depth 20
[System.IO.File]::WriteAllText($OutPath, $json + [Environment]::NewLine, (New-Object System.Text.UTF8Encoding $false))
Write-Host "[config] Подготовлен файл публикации: $OutPath (configVersion=$($ordered['configVersion']))"

if ($Sign) {
    $scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
    $signScript = Join-Path $scriptRoot "sign-manifest.py"
    if (-not [string]::IsNullOrWhiteSpace($PrivateKeyBase64)) {
        python $signScript --manifest $OutPath --private-key-base64 $PrivateKeyBase64
    } else {
        python $signScript --manifest $OutPath
    }
    if ($LASTEXITCODE -ne 0) {
        throw "Не удалось подписать table-config.json"
    }
}

Write-Host "[config] Загрузите $OutPath в корень ветки main репозитория zarell1/UTool-Releases (или как asset последнего релиза)."
