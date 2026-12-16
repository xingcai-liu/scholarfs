#requires -Version 7.0
<#
.SYNOPSIS
构建并打包索栈 ScholarFS 浏览器连接器（Chrome / Edge 扩展与 Native Messaging 主机）。

.DESCRIPTION
编译 scholarfs-connector，连同 browser/ 下的扩展、Native Messaging 清单与注册脚本
整理到 `dist/ScholarFS-Connector-<版本>-windows-<架构>/`，并生成同名 zip 压缩包。
插件版本取自 `browser/extension/manifest.json`。

.PARAMETER Version
覆盖打包使用的版本号（格式 X.Y.Z，可带前缀 v，或 `latest`），仅影响产物目录与压缩包版本，
不修改 browser/extension/manifest.json。不指定时使用扩展清单中的版本。

.PARAMETER Target
可选的 Rust 目标三元组，例如 `x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc`。
不指定时使用当前工具链的默认目标。

.PARAMETER SkipBuild
跳过编译，直接打包 `target/release` 下已有的 `scholarfs-connector.exe`。

.PARAMETER NoZip
只生成解压目录，不创建 zip 压缩包。

.EXAMPLE
pwsh ./scripts/package-browser.ps1

.EXAMPLE
pwsh ./scripts/package-browser.ps1 -Version 0.4.0

.EXAMPLE
pwsh ./scripts/package-browser.ps1 -SkipBuild -NoZip
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$Target,
    [switch]$SkipBuild,
    [switch]$NoZip
)

$ErrorActionPreference = 'Stop'

$workspaceRoot = Split-Path -Parent $PSScriptRoot
Push-Location $workspaceRoot
try {
    $manifestPath = Join-Path $workspaceRoot 'browser\extension\manifest.json'
    if (-not (Test-Path -LiteralPath $manifestPath)) {
        throw "缺少扩展清单：$manifestPath"
    }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if (-not $manifest.version) {
        throw "扩展清单缺少 version 字段：$manifestPath"
    }
    if ($Version) {
        $normalized = $Version.Trim() -replace '^[vV]', ''
        if ($normalized -notmatch '^\d+\.\d+\.\d+$' -and $normalized -ne 'latest') {
            throw "版本号格式应为 X.Y.Z，例如 0.4.0，实际为：$Version"
        }
        $version = $normalized
        Write-Host "使用指定打包版本号：$version" -ForegroundColor Yellow
    }
    else {
        $version = $manifest.version
    }

    $hostManifestPath = Join-Path $workspaceRoot 'browser\native-host.json'
    $hostManifest = Get-Content -LiteralPath $hostManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($hostManifest.path -ne 'scholarfs-connector.exe') {
        throw "native-host.json 的 path 必须是 scholarfs-connector.exe：$hostManifestPath"
    }

    if (-not $SkipBuild) {
        $buildArgs = @('build', '--release', '-p', 'scholarfs-core', '--bin', 'scholarfs-connector')
        if ($Target) {
            $buildArgs += @('--target', $Target)
        }
        Write-Host "正在编译：cargo $($buildArgs -join ' ')" -ForegroundColor Cyan
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build 失败，退出码 $LASTEXITCODE"
        }
    }

    if ($Target) {
        $targetRoot = Join-Path $workspaceRoot (Join-Path 'target' $Target)
        $arch = switch -Wildcard ($Target) {
            'aarch64-*' { 'arm64' }
            'i686-*' { 'x86' }
            default { 'x64' }
        }
    }
    else {
        $targetRoot = Join-Path $workspaceRoot 'target'
        $arch = if ([Environment]::Is64BitOperatingSystem) { 'x64' } else { 'x86' }
    }

    $hostPath = Join-Path $targetRoot 'release\scholarfs-connector.exe'
    if (-not (Test-Path -LiteralPath $hostPath)) {
        throw "未找到浏览器通信程序：$hostPath（请去掉 -SkipBuild 重新编译）"
    }

    $distDir = Join-Path $workspaceRoot 'dist'
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null

    $packageName = "ScholarFS-Connector-$version-windows-$arch"
    $packageDir = Join-Path $distDir $packageName

    # 只清理 dist 下的同名旧目录，避免误删其他路径
    if (Test-Path -LiteralPath $packageDir) {
        if (Test-Path -LiteralPath (Join-Path $packageDir 'MyScholarLibrary')) {
            throw "发布目录中已有文献库，不能覆盖：$packageDir"
        }
        $resolvedDist = [System.IO.Path]::GetFullPath($distDir)
        $resolvedPackage = [System.IO.Path]::GetFullPath($packageDir)
        $distPrefix = $resolvedDist + [System.IO.Path]::DirectorySeparatorChar
        if (-not $resolvedPackage.StartsWith($distPrefix, [StringComparison]::OrdinalIgnoreCase)) {
            throw "拒绝清理 dist 之外的路径：$resolvedPackage"
        }
        Remove-Item -LiteralPath $resolvedPackage -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $packageDir | Out-Null

    Copy-Item -LiteralPath $hostPath,'browser/native-host.json','browser/Register-Connector.ps1' -Destination $packageDir
    Copy-Item -LiteralPath 'browser/extension' -Destination $packageDir -Recurse

    if (-not $NoZip) {
        $zipPath = Join-Path $distDir "$packageName.zip"
        if (Test-Path -LiteralPath $zipPath) {
            Remove-Item -LiteralPath $zipPath -Force
        }
        Compress-Archive -Path (Join-Path $packageDir '*') -DestinationPath $zipPath -CompressionLevel Optimal
    }

    Write-Host ''
    Write-Host "打包完成：$packageDir" -ForegroundColor Green
    Write-Host '1. 解压或移动目录后运行一次 ./Register-Connector.ps1 注册 Native Messaging 主机'
    Write-Host '2. 在 chrome://extensions 或 edge://extensions 开启开发者模式，加载已解压的扩展程序并选择 extension 目录'
    Write-Host '3. 启动索栈 ScholarFS 后打开论文详情页，点击扩展图标保存文献'
    if (-not $NoZip) {
        Write-Host "压缩包：$zipPath" -ForegroundColor Green
    }
}
finally {
    Pop-Location
}
