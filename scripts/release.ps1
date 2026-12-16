#requires -Version 7.0
<#
.SYNOPSIS
构建索栈 ScholarFS 发布产物、生成校验和并创建 Git 标签。

.DESCRIPTION
发布流程：
1. 校验 `Cargo.toml` 与浏览器扩展 `manifest.json` 的版本一致
2. 运行 Rust 测试和浏览器扩展测试
3. 调用 package-windows.ps1 / package-browser.ps1 生成安装包、便携包和插件包
4. 把发布产物复制到 release/ 目录存档
5. 在 release/SHA256SUMS-<版本>.txt 中写入发布产物的 SHA256
6. 在 release/change.log 中生成各发布版本的主要变动（按 Git 标签汇总）
7. 工作区干净时创建 `v<版本>` 标签，可选推送到远端

版本号以 Cargo.toml 的 workspace version 为准。传入 -Version 时脚本会自动更新
Cargo.toml、Cargo.lock、manifest.json 和 README.md，并在打标签模式下自动提交
版本变更。

.PARAMETER ReleaseVersion
发布版本号，例如 `0.3.0` 或 `v0.3.0`，也可使用别名 `-Version`。
不指定时使用当前版本。版本必须为三段数字，且不能低于当前版本。

.PARAMETER Target
Rust 目标三元组，可重复传入以打包多个架构，例如：
`-Target x86_64-pc-windows-msvc -Target aarch64-pc-windows-msvc`。
不指定时打包当前架构。

.PARAMETER SkipTests
跳过 Rust 与浏览器扩展测试。

.PARAMETER SkipBuild
复用 target/release 下已有产物，只重新打包。

.PARAMETER NoInstaller
不生成 Inno Setup 安装程序。

.PARAMETER IsccPath
显式指定 Inno Setup 的 ISCC.exe 路径。

.PARAMETER NoTag
只生成产物，不检查工作区、不创建标签，允许存在未提交修改。

.PARAMETER Push
创建标签后推送当前分支和标签到远端。

.PARAMETER Remote
Git 远端名称，默认 gitee。

.EXAMPLE
pwsh ./scripts/release.ps1

.EXAMPLE
pwsh ./scripts/release.ps1 -NoTag

.EXAMPLE
pwsh ./scripts/release.ps1 -Push
#>
[CmdletBinding()]
param(
    [Alias('Version')]
    [string]$ReleaseVersion,
    [string[]]$Target,
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [switch]$NoInstaller,
    [string]$IsccPath,
    [switch]$NoTag,
    [switch]$Push,
    [string]$Remote = 'gitee'
)

$ErrorActionPreference = 'Stop'

if ($Push -and $NoTag) {
    throw '-Push 需要创建标签，不能与 -NoTag 同时使用'
}

function Invoke-External {
    param(
        [string]$FilePath,
        [string[]]$Arguments
    )
    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "命令失败（退出码 $LASTEXITCODE）：$FilePath $($Arguments -join ' ')"
    }
}

function Invoke-Git {
    param([string[]]$GitArgs)
    & git @GitArgs
    if ($LASTEXITCODE -ne 0) {
        throw "git $($GitArgs -join ' ') 失败，退出码 $LASTEXITCODE"
    }
}

function Get-GitValue {
    param([string[]]$GitArgs)
    $output = & git @GitArgs 2>$null
    if ($LASTEXITCODE -ne 0) {
        return $null
    }
    return ($output -join "`n").Trim()
}

function Get-Arch {
    param([string]$Target)
    if (-not $Target) {
        if ([Environment]::Is64BitOperatingSystem) {
            return 'x64'
        }
        return 'x86'
    }
    switch -Wildcard ($Target) {
        'aarch64-*' { return 'arm64' }
        'i686-*' { return 'x86' }
        default { return 'x64' }
    }
}

function Get-WorkspaceVersion {
    $metadataJson = & cargo metadata --no-deps --format-version 1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata 失败，退出码 $LASTEXITCODE"
    }
    $metadata = $metadataJson | ConvertFrom-Json
    $appPackage = $metadata.packages | Where-Object { $_.name -eq 'scholarfs-app' }
    if (-not $appPackage) {
        throw '未在 workspace 中找到 scholarfs-app 包'
    }
    return $appPackage.version
}

function Normalize-Version {
    param([string]$Value)
    $normalized = $Value.Trim() -replace '^[vV]', ''
    if ($normalized -notmatch '^\d+\.\d+\.\d+$') {
        throw "版本号格式应为 X.Y.Z，例如 0.3.0，实际为：$Value"
    }
    return $normalized
}

function Write-TextFile {
    param(
        [string]$Path,
        [string]$Content
    )
    Set-Content -LiteralPath $Path -Value $Content -NoNewline -Encoding utf8
}

function Get-ChangeEntries {
    param([string]$Range)

    $subjects = & git log --no-merges --format=%s $Range
    if ($LASTEXITCODE -ne 0) {
        throw "读取提交记录失败：$Range"
    }
    return @(
        $subjects |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -and $_ -notmatch '^chore\(release\): 发布 v' }
    )
}

function Write-ChangeLog {
    param(
        [string]$ReleaseDir,
        [string]$CurrentVersion
    )

    $tags = @(& git tag --list 'v*' --sort=v:refname)
    if ($LASTEXITCODE -ne 0) {
        throw '读取 Git 标签失败'
    }
    $tags = @($tags | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^v\d+\.\d+\.\d+$' })
    $currentTag = "v$CurrentVersion"

    $lines = [System.Collections.Generic.List[string]]::new()
    $lines.Add('# 更新日志')
    $lines.Add('')

    $previous = $null
    foreach ($tag in $tags) {
        $range = if ($previous) { "$previous..$tag" } else { $tag }
        $date = Get-GitValue -GitArgs @('log', '-1', '--format=%as', $tag)
        $entries = @(Get-ChangeEntries -Range $range)
        $lines.Add("## $tag ($date)")
        $lines.Add('')
        if ($entries.Count -eq 0) {
            $lines.Add('- 仅版本号更新')
        }
        else {
            foreach ($entry in $entries) {
                $lines.Add("- $entry")
            }
        }
        $lines.Add('')
        $previous = $tag
    }

    if ($tags -notcontains $currentTag) {
        $range = if ($previous) { "$previous..HEAD" } else { 'HEAD' }
        $date = Get-GitValue -GitArgs @('log', '-1', '--format=%as', 'HEAD')
        $entries = @(Get-ChangeEntries -Range $range)
        $lines.Add("## $currentTag 未发布 ($date)")
        $lines.Add('')
        if ($entries.Count -eq 0) {
            $lines.Add('- 仅版本号更新')
        }
        else {
            foreach ($entry in $entries) {
                $lines.Add("- $entry")
            }
        }
        $lines.Add('')
    }

    $content = ($lines -join "`n").TrimEnd() + "`n"
    Write-TextFile -Path (Join-Path $ReleaseDir 'change.log') -Content $content
}

function Set-VersionFiles {
    param(
        [string]$Root,
        [string]$NewVersion
    )

    $cargoPath = Join-Path $Root 'Cargo.toml'
    $cargo = Get-Content -LiteralPath $cargoPath -Raw -Encoding UTF8
    $cargoPattern = '(?ms)(^\[workspace\.package\][^\[]*?^version\s*=\s*")[^"]+(")'
    if ($cargo -notmatch $cargoPattern) {
        throw '未在 Cargo.toml 中找到 [workspace.package] version'
    }
    $cargo = [regex]::Replace($cargo, $cargoPattern, {
        param($match)
        $match.Groups[1].Value + $NewVersion + $match.Groups[2].Value
    })
    Write-TextFile -Path $cargoPath -Content $cargo

    $manifestPath = Join-Path $Root 'browser\extension\manifest.json'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8
    $manifestPattern = '("version"\s*:\s*")[^"]+(")'
    if ($manifest -notmatch $manifestPattern) {
        throw '未在 manifest.json 中找到 version 字段'
    }
    $manifestRegex = [regex]::new($manifestPattern)
    $manifest = $manifestRegex.Replace($manifest, {
        param($match)
        $match.Groups[1].Value + $NewVersion + $match.Groups[2].Value
    }, 1)
    Write-TextFile -Path $manifestPath -Content $manifest

    $lockPath = Join-Path $Root 'Cargo.lock'
    $lock = Get-Content -LiteralPath $lockPath -Raw -Encoding UTF8
    foreach ($package in @('scholarfs-app', 'scholarfs-core')) {
        $lockPattern = '(?ms)(name = "' + [regex]::Escape($package) + '"\r?\nversion = ")[^"]+(")'
        if ($lock -notmatch $lockPattern) {
            throw "未在 Cargo.lock 中找到 $package 的版本记录"
        }
        $lock = [regex]::Replace($lock, $lockPattern, {
            param($match)
            $match.Groups[1].Value + $NewVersion + $match.Groups[2].Value
        })
    }
    Write-TextFile -Path $lockPath -Content $lock

    $readmePath = Join-Path $Root 'README.md'
    if (Test-Path -LiteralPath $readmePath) {
        $readme = Get-Content -LiteralPath $readmePath -Raw -Encoding UTF8
        $updated = [regex]::Replace($readme, '当前版本：\d+\.\d+\.\d+', "当前版本：$NewVersion")
        $updated = [regex]::Replace($updated, 'ScholarFS-\d+\.\d+\.\d+-windows', "ScholarFS-$NewVersion-windows")
        if ($updated -ne $readme) {
            Write-TextFile -Path $readmePath -Content $updated
        }
    }
}

$workspaceRoot = Split-Path -Parent $PSScriptRoot
$packageWindows = Join-Path $PSScriptRoot 'package-windows.ps1'
$packageBrowser = Join-Path $PSScriptRoot 'package-browser.ps1'
$manifestPath = Join-Path $workspaceRoot 'browser\extension\manifest.json'

foreach ($script in @($packageWindows, $packageBrowser, $manifestPath)) {
    if (-not (Test-Path -LiteralPath $script)) {
        throw "缺少发布所需文件：$script"
    }
}

Push-Location $workspaceRoot
try {
    Write-Host '正在读取版本号…' -ForegroundColor Cyan
    $version = Get-WorkspaceVersion

    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if (-not $ReleaseVersion -and $manifest.version -ne $version) {
        throw "版本不一致：Cargo.toml 为 $version，browser/extension/manifest.json 为 $($manifest.version)"
    }

    $branch = $null
    $headCommit = $null
    $tagCommit = $null
    $versionChanged = $false
    if (-not $NoTag) {
        $gitRoot = Get-GitValue -GitArgs @('rev-parse', '--show-toplevel')
        if (-not $gitRoot) {
            throw '当前目录不是 Git 仓库，无法创建发布标签'
        }
        $branch = Get-GitValue -GitArgs @('branch', '--show-current')
        $statusOutput = & git status --porcelain
        if ($LASTEXITCODE -ne 0) {
            throw "读取 Git 工作区状态失败，退出码 $LASTEXITCODE"
        }
        if (($statusOutput -join "`n").Trim()) {
            throw '工作区有未提交修改。请先提交现有修改，或使用 -NoTag 仅生成产物。'
        }
    }

    if ($ReleaseVersion) {
        $targetVersion = Normalize-Version $ReleaseVersion
        if ([version]$targetVersion -lt [version]$version) {
            throw "新版本 $targetVersion 不能低于当前版本 $version"
        }

        $versionChanged = ($targetVersion -ne $version) -or ($targetVersion -ne [string]$manifest.version)
        if ($versionChanged) {
            $tag = "v$targetVersion"
            if (-not $NoTag) {
                $existingTag = Get-GitValue -GitArgs @('rev-list', '-n', '1', "refs/tags/$tag")
                if ($existingTag) {
                    throw "标签 $tag 已存在；版本变更会生成新的提交，请先删除旧标签或指定其他版本号。"
                }
            }

            Write-Host "正在更新版本文件：$version -> $targetVersion" -ForegroundColor Cyan
            Set-VersionFiles -Root $workspaceRoot -NewVersion $targetVersion
            $version = Get-WorkspaceVersion
            if ($version -ne $targetVersion) {
                throw "版本更新失败：Cargo.toml 读回 $version，期望 $targetVersion"
            }
            $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
            if ($manifest.version -ne $targetVersion) {
                throw "版本更新失败：manifest.json 为 $($manifest.version)，期望 $targetVersion"
            }

            if (-not $NoTag) {
                Invoke-Git -GitArgs @(
                    'add', '--',
                    'Cargo.toml',
                    'Cargo.lock',
                    'browser/extension/manifest.json',
                    'README.md'
                )
                Invoke-Git -GitArgs @('commit', '-m', "chore(release): 发布 v$version")
                Write-Host "已提交版本变更：chore(release): 发布 v$version" -ForegroundColor Green
                $headCommit = Get-GitValue -GitArgs @('rev-parse', 'HEAD')
            }
            else {
                Write-Host '版本文件已更新，但未提交（-NoTag）。' -ForegroundColor Yellow
            }
        }
        else {
            Write-Host "版本未变化：$version" -ForegroundColor Yellow
        }
    }

    $tag = "v$version"
    if (-not $NoTag -and -not $versionChanged) {
        $headCommit = Get-GitValue -GitArgs @('rev-parse', 'HEAD')
        $tagCommit = Get-GitValue -GitArgs @('rev-list', '-n', '1', "refs/tags/$tag")
        if ($tagCommit -and $tagCommit -ne $headCommit) {
            throw "标签 $tag 已存在并指向 $tagCommit，当前 HEAD 为 $headCommit。请先处理旧标签。"
        }
    }

    Write-Host "发布版本：$version" -ForegroundColor Green
    if ($NoTag) {
        Write-Host '已指定 -NoTag：只生成产物，不创建或推送标签。' -ForegroundColor Yellow
    }

    if ($SkipBuild) {
        Write-Warning '已指定 -SkipBuild：将复用 target/release 中的已有产物。'
    }

    if (-not $SkipTests) {
        Write-Host '正在运行 Rust 测试…' -ForegroundColor Cyan
        Invoke-External -FilePath 'cargo' -Arguments @('test', '--workspace')

        $node = Get-Command node -ErrorAction SilentlyContinue
        if ($node) {
            Write-Host '正在运行浏览器扩展测试…' -ForegroundColor Cyan
            Invoke-External -FilePath $node.Source -Arguments @('--test', 'browser/identify.test.mjs')
        }
        else {
            Write-Warning '未找到 Node.js，已跳过浏览器扩展测试。'
        }
    }

    $targets = @($null)
    if ($Target) {
        $targets = @($Target)
    }
    foreach ($target in $targets) {
        $arch = Get-Arch $target
        $label = if ($target) { $target } else { "当前架构（$arch）" }
        Write-Host "正在打包：$label" -ForegroundColor Cyan

        $commonArgs = @{}
        if ($target) {
            $commonArgs.Target = $target
        }
        if ($SkipBuild) {
            $commonArgs.SkipBuild = $true
        }

        $winArgs = $commonArgs.Clone()
        if ($NoInstaller) {
            $winArgs.NoInstaller = $true
        }
        if ($IsccPath) {
            $winArgs.IsccPath = $IsccPath
        }

        & $packageWindows @winArgs
        & $packageBrowser @commonArgs
    }

    $distDir = Join-Path $workspaceRoot 'dist'
    $artifacts = @()
    foreach ($target in $targets) {
        $arch = Get-Arch $target
        $baseName = "ScholarFS-$version-windows-$arch"
        $zipPath = Join-Path $distDir "$baseName.zip"
        $setupPath = Join-Path $distDir "$baseName-setup.exe"
        $connectorPath = Join-Path $distDir "ScholarFS-Connector-$version-windows-$arch.zip"

        if (-not (Test-Path -LiteralPath $zipPath)) {
            throw "缺少便携包：$zipPath"
        }
        if (-not (Test-Path -LiteralPath $connectorPath)) {
            throw "缺少插件包：$connectorPath"
        }
        $artifacts += Get-Item -LiteralPath $zipPath
        $artifacts += Get-Item -LiteralPath $connectorPath

        if (-not $NoInstaller) {
            if (Test-Path -LiteralPath $setupPath) {
                $artifacts += Get-Item -LiteralPath $setupPath
            }
            else {
                Write-Warning "未生成安装程序：$setupPath（可能未安装 Inno Setup 6）"
            }
        }
    }
    $artifacts = $artifacts | Sort-Object FullName -Unique

    Write-Host '正在复制发布产物到 release 目录…' -ForegroundColor Cyan
    $releaseDir = Join-Path $workspaceRoot 'release'
    New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
    $released = foreach ($artifact in $artifacts) {
        $destination = Join-Path $releaseDir $artifact.Name
        Copy-Item -LiteralPath $artifact.FullName -Destination $destination -Force
        Get-Item -LiteralPath $destination
    }
    $artifacts = @($released) | Sort-Object FullName -Unique

    Write-Host '正在生成 SHA256 校验和…' -ForegroundColor Cyan
    $checksumPath = Join-Path $releaseDir "SHA256SUMS-$version.txt"
    $checksumLines = foreach ($artifact in $artifacts) {
        $hash = (Get-FileHash -LiteralPath $artifact.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $($artifact.Name)"
    }
    $checksumLines | Set-Content -LiteralPath $checksumPath -Encoding utf8

    if (-not $NoTag) {
        if ($tagCommit) {
            Write-Host "标签 $tag 已存在并指向当前提交。" -ForegroundColor Yellow
        }
        else {
            Invoke-Git -GitArgs @('tag', '-a', $tag, '-m', "索栈 ScholarFS $tag")
            Write-Host "已创建标签：$tag" -ForegroundColor Green
        }

        if ($Push) {
            if (-not $branch) {
                throw '当前处于 detached HEAD，无法推送分支'
            }
            $remoteUrl = Get-GitValue -GitArgs @('remote', 'get-url', $Remote)
            if (-not $remoteUrl) {
                throw "远端 $Remote 不存在"
            }
            Write-Host "正在推送分支 $branch 和标签 $tag 到 $Remote…" -ForegroundColor Cyan
            Invoke-Git -GitArgs @('push', $Remote, $branch)
            Invoke-Git -GitArgs @('push', $Remote, $tag)
        }
    }

    Write-Host '正在生成 change.log…' -ForegroundColor Cyan
    Write-ChangeLog -ReleaseDir $releaseDir -CurrentVersion $version

    Write-Host ''
    Write-Host "发布产物（$tag）：" -ForegroundColor Green
    foreach ($artifact in $artifacts) {
        $sizeMb = [math]::Round($artifact.Length / 1MB, 1)
        Write-Host ("  {0}  ({1} MB)" -f $artifact.Name, $sizeMb)
    }
    Write-Host ("校验和：{0}" -f $checksumPath)
    Write-Host ("更新日志：{0}" -f (Join-Path $releaseDir 'change.log'))
    Write-Host ("已存档到：{0}" -f $releaseDir)
    if ($NoTag) {
        Write-Host '已跳过 Git 标签（-NoTag）。'
    }
    elseif (-not $Push) {
        Write-Host "如需推送分支和标签，执行："
        Write-Host "  git push $Remote $branch"
        Write-Host "  git push $Remote $tag"
    }
}
finally {
    Pop-Location
}
