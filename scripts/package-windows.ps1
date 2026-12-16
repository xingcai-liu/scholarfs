#requires -Version 7.0
<#
.SYNOPSIS
构建并打包索栈 ScholarFS 的 Windows 版本。

.DESCRIPTION
编译桌面应用和 Native Messaging 主机，连同浏览器扩展整理到
`dist/ScholarFS-<版本>-windows-<架构>/`，生成同名 zip 压缩包，
并在检测到 Inno Setup 时额外生成 `ScholarFS-<版本>-windows-<架构>-setup.exe` 安装程序。

.PARAMETER Version
覆盖打包使用的版本号（格式 X.Y.Z，可带前缀 v，或 `latest`），仅影响产物目录、压缩包与安装程序版本，
不修改 Cargo.toml 等版本文件。不指定时从 cargo metadata 读取。

.PARAMETER Target
可选的 Rust 目标三元组，例如 `x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc`。
不指定时使用当前工具链的默认目标。

.PARAMETER SkipBuild
跳过编译，直接打包 `target/release` 下已有的产物。

.PARAMETER NoZip
只生成解压目录，不创建 zip 压缩包。

.PARAMETER NoInstaller
跳过 Inno Setup 安装程序生成。

.PARAMETER IsccPath
显式指定 Inno Setup 的 `ISCC.exe` 路径；不指定时自动查找。

.EXAMPLE
pwsh ./scripts/package-windows.ps1

.EXAMPLE
pwsh ./scripts/package-windows.ps1 -Version 0.4.0

.EXAMPLE
pwsh ./scripts/package-windows.ps1 -Target aarch64-pc-windows-msvc

.EXAMPLE
pwsh ./scripts/package-windows.ps1 -IsccPath "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$Target,
    [switch]$SkipBuild,
    [switch]$NoZip,
    [switch]$NoInstaller,
    [string]$IsccPath
)

$ErrorActionPreference = 'Stop'

function Find-Iscc {
    param([string]$ExplicitPath)

    if ($ExplicitPath) {
        if (-not (Test-Path -LiteralPath $ExplicitPath)) {
            throw "指定的 ISCC.exe 不存在：$ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    $command = Get-Command iscc -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    if (${env:ProgramFiles(x86)}) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) {
            return $candidate
        }
    }
    return $null
}

$workspaceRoot = Split-Path -Parent $PSScriptRoot
Push-Location $workspaceRoot
try {
    if ($Version) {
        $normalized = $Version.Trim() -replace '^[vV]', ''
        if ($normalized -notmatch '^\d+\.\d+\.\d+$' -and $normalized -ne 'latest') {
            throw "版本号格式应为 X.Y.Z，例如 0.4.0 或 latest，实际为：$Version"
        }
        $version = $normalized
        Write-Host "使用指定打包版本号：$version" -ForegroundColor Yellow
    }
    else {
        # 未指定时统一从 cargo metadata 读取，避免与 Cargo.toml 手写同步
        $metadataJson = cargo metadata --no-deps --format-version 1
        if ($LASTEXITCODE -ne 0) {
            throw "cargo metadata 失败，退出码 $LASTEXITCODE"
        }
        $metadata = $metadataJson | ConvertFrom-Json
        $appPackage = $metadata.packages | Where-Object { $_.name -eq 'scholarfs-app' }
        if (-not $appPackage) {
            throw '未在 workspace 中找到 scholarfs-app 包'
        }
        $version = $appPackage.version
    }

    if (-not $SkipBuild) {
        $buildArgs = @('build', '--release', '-p', 'scholarfs-app', '-p', 'scholarfs-core')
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

    $exePath = Join-Path $targetRoot 'release\scholarfs-app.exe'
    $hostPath = Join-Path $targetRoot 'release\scholarfs-connector.exe'
    if (-not (Test-Path -LiteralPath $hostPath)) {
        throw "未找到浏览器通信程序：$hostPath（请去掉 -SkipBuild 重新编译）"
    }
    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "未找到构建产物：$exePath（请去掉 -SkipBuild 重新编译）"
    }

    $distDir = Join-Path $workspaceRoot 'dist'
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null

    $packageName = "ScholarFS-$version-windows-$arch"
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

    # 程序内的文献库为相对工作目录的 ./MyScholarLibrary；
    # 双击运行时工作目录即 exe 所在目录，首次启动会自动生成 config.json 与各数据目录。
    Copy-Item -LiteralPath $exePath -Destination (Join-Path $packageDir 'ScholarFS.exe')
    Copy-Item -LiteralPath $hostPath,'browser/native-host.json','browser/Register-Connector.ps1' -Destination $packageDir
    Copy-Item -LiteralPath 'browser/extension' -Destination $packageDir -Recurse

    if (-not $NoZip) {
        $zipPath = Join-Path $distDir "$packageName.zip"
        if (Test-Path -LiteralPath $zipPath) {
            Remove-Item -LiteralPath $zipPath -Force
        }
        Compress-Archive -Path (Join-Path $packageDir '*') -DestinationPath $zipPath -CompressionLevel Optimal
    }

    $setupPath = $null
    if (-not $NoInstaller) {
        $iscc = Find-Iscc $IsccPath
        if (-not $iscc) {
            Write-Warning '未找到 ISCC.exe，已跳过安装程序。安装 Inno Setup 6 后重新运行，或用 -IsccPath 指定路径。'
        }
        else {
            $issPath = Join-Path $workspaceRoot 'scripts\installer\ScholarFS.iss'
            if (-not (Test-Path -LiteralPath $issPath)) {
                throw "缺少安装脚本：$issPath"
            }
            $setupBaseName = "$packageName-setup"
            $setupPath = Join-Path $distDir "$setupBaseName.exe"
            if (Test-Path -LiteralPath $setupPath) {
                Remove-Item -LiteralPath $setupPath -Force
            }
            $allowedArch = if ($arch -eq 'arm64') { 'arm64' } else { 'x64compatible' }
            Write-Host "正在生成安装程序：$setupBaseName.exe" -ForegroundColor Cyan
            & $iscc "/DAppVersion=$version" "/DSourceDir=$packageDir" "/DOutputDir=$distDir" `
                "/DOutputBaseFilename=$setupBaseName" "/DAllowedArch=$allowedArch" $issPath
            if ($LASTEXITCODE -ne 0) {
                throw "Inno Setup 编译失败，退出码 $LASTEXITCODE"
            }
        }
    }

    $sizeMb = [math]::Round((Get-Item -LiteralPath $exePath).Length / 1MB, 1)
    Write-Host ''
    Write-Host "打包完成：$packageDir" -ForegroundColor Green
    Write-Host "可执行文件：ScholarFS.exe（$sizeMb MB）"
    if (-not $NoZip) {
        Write-Host "压缩包：$zipPath" -ForegroundColor Green
    }
    if ($setupPath) {
        Write-Host "安装程序：$setupPath" -ForegroundColor Green
    }
}
finally {
    Pop-Location
}
