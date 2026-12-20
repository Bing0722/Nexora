#requires -Version 7.2
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

function Invoke-GitChecked {
    $result = & git -c core.quotePath=false @args
    if ($LASTEXITCODE) { throw "Git 命令失败：git $args" }
    $result
}

function Assert-Subject([string]$Subject) {
    if ($Subject -cnotmatch '\A(feat|fix|docs|refactor|perf|test|build|ci|style|chore|revert)\([a-z0-9_-]+\)!?: (?=[^\r\n]*\p{IsCJKUnifiedIdeographs})[^\r\n]+\z') {
        throw '提交标题应为 type(scope): 中文说明'
    }
}

function Assert-Version([string]$Value) {
    if ($Value -cnotmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-(alpha|beta|rc)\.[1-9]\d*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$') {
        throw "不支持的版本：$Value"
    }
    [void][semver]$Value
}

function Get-NextVersion([string]$Current, [string]$Bump, [string]$Pre, [string]$Build) {
    Assert-Version $Current
    $old = [semver]$Current
    $base = "$($old.Major).$($old.Minor).$($old.Patch)"
    switch ($Bump) {
        major { $base = "$($old.Major+1).0.0" }
        minor { $base = "$($old.Major).$($old.Minor+1).0" }
        patch { $base = "$($old.Major).$($old.Minor).$($old.Patch+1)" }
        final { if (!$old.PreReleaseLabel -or $Pre) { throw 'final 仅用于预发布转正' } }
        auto {
            if (!$old.PreReleaseLabel) { $base = "$($old.Major).$($old.Minor).$($old.Patch+1)" }
            elseif (!$Pre) { $Pre = $old.PreReleaseLabel.Split('.')[0] }
        }
    }
    if ($Pre) {
        $number = 1
        if ($Bump -eq 'auto' -and $old.PreReleaseLabel -like "$Pre.*") {
            $number += [int]$old.PreReleaseLabel.Split('.')[1]
        }
        $base += "-$Pre.$number"
    }
    if ($Build) { $base += "+$Build" }
    Assert-Version $base
    if ([semver]$base -le $old) { throw '版本必须严格递增' }
    $base
}

function Get-WorkspaceVersion([string]$Manifest) {
    if ($Manifest -notmatch '(?ms)^\[workspace\.package\]\s*.*?^version\s*=\s*"([^"]+)"') {
        throw '找不到工作区版本'
    }
    $Matches[1]
}
