# 便携版在解压或移动后运行一次。安装版由 Inno Setup 注册。
$ErrorActionPreference = 'Stop'
$manifestPath = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot 'native-host.json')).Path
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
if ($manifest.name -ne 'org.scholarfs.connector' -or $manifest.path -ne 'scholarfs-connector.exe') {
    throw "Invalid ScholarFS host manifest: $manifestPath"
}
if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot $manifest.path) -PathType Leaf)) {
    throw "Missing scholarfs-connector.exe in $PSScriptRoot"
}
foreach ($vendor in 'Google\Chrome','Microsoft\Edge') {
    $key = "HKCU:\Software\$vendor\NativeMessagingHosts\$($manifest.name)"
    New-Item -Path $key -Force | Out-Null
    Set-Item -LiteralPath $key -Value $manifestPath
    Write-Output "$vendor registered: $manifestPath"
}
Write-Output "Load unpacked extension: $PSScriptRoot\extension"
