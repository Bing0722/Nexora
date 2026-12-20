#requires -Version 7.2
param([string]$Hook,[string]$Argument,[string]$RemoteUrl)
. "$PSScriptRoot/common.ps1"

function Read-Blob([string]$Revision,[string]$Path) {
    (Invoke-GitChecked show "$($Revision):$Path") -join [Environment]::NewLine
}

function Test-ReleaseTree([string]$Revision,[string]$Parent) {
    # 空修订号表示暂存区，不能让工作树中尚未暂存的修复蒙混过关。
    $version = Read-Blob $Revision VERSION
    Assert-Version $version
    $old = if (Invoke-GitChecked ls-tree --name-only $Parent VERSION) {
        Read-Blob $Parent VERSION
    } else { Get-WorkspaceVersion (Read-Blob $Parent Cargo.toml) }
    if ([semver]$version -le [semver]$old) { throw '版本号未递增' }
    $root = Read-Blob $Revision Cargo.toml
    if ((Get-WorkspaceVersion $root) -cne $version) { throw '清单版本不一致' }
    $log = Read-Blob $Revision CHANGELOG.md
    if ($log -cnotmatch ('\A# 更新日志\s+## v' + [regex]::Escape($version) + ' · \d{4}-\d{2}-\d{2}\s+- \S')) {
        throw '缺少当前版本的更新记录'
    }
    # 约定根清单列出显式成员路径。若改为通配符需先升级检查器。
    if ($root -notmatch '(?ms)^members\s*=\s*\[([^\]]+)\]') { throw '缺少成员列表' }
    $members = [regex]::Matches($Matches[1], '"([^"]+)"')
    if (!$members.Count) { throw '成员列表为空' }
    $lock = Read-Blob $Revision Cargo.lock
    foreach ($member in $members) {
        $manifest = Read-Blob $Revision ($member.Groups[1].Value + '/Cargo.toml')
        if ($manifest -notmatch '(?m)^version\.workspace\s*=\s*true\s*$' -or
            $manifest -notmatch '(?m)^name\s*=\s*"([^"]+)"') { throw "$member 必须继承版本" }
        $name = $Matches[1]
        if ($lock -cnotmatch ('(?m)^\[\[package\]\]\s+name = "' + [regex]::Escape($name) +
            '"\s+version = "' + [regex]::Escape($version) + '"\s*$')) { throw "$name 锁文件不一致" }
    }
    $version
}

function Test-Outgoing {
    # Git 在 stdin 逐行给出本次更新。远端已存在的标签也可满足分支检查。
    $updates = @(([Console]::In.ReadToEnd() -split '\r?\n') | Where-Object { $_ })
    $tags = @{}
    $ranges = @()
    foreach ($line in $updates) {
        $source,$sha,$dest,$previous = $line.Split(' ')
        if ($sha -match '^0+$') { throw "禁止删除远程引用 $dest" }
        if ($dest.StartsWith('refs/tags/')) {
            if ($previous -notmatch '^0+$' -or (Invoke-GitChecked cat-file -t $sha) -ne 'tag') {
                throw "必须新增附注标签 $dest"
            }
            $commit = Invoke-GitChecked rev-parse "$sha^{}"
            if ($dest -cne "refs/tags/v$(Read-Blob $commit VERSION)") { throw '标签与版本不匹配' }
            $tags[$dest] = $commit
        } elseif ($dest.StartsWith('refs/heads/')) {
            if ($previous -notmatch '^0+$') {
                Invoke-GitChecked merge-base --is-ancestor $previous $sha
                $ranges += "$previous..$sha"
            } else { $ranges += $sha }
        } else { throw "未支持的目标 $dest" }
    }
    $published = $null
    foreach ($range in $ranges) {
        foreach ($id in (Invoke-GitChecked rev-list $range)) {
            # 初始四次提交没有 VERSION，也不补发标签。
            if (!(Invoke-GitChecked ls-tree --name-only $id VERSION)) {
                if (Invoke-GitChecked log -1 --format=%H $id -- VERSION) { throw "版本文件被删除 $id" }
                continue
            }
            $ref = "refs/tags/v$(Read-Blob $id VERSION)"
            if (!$tags.ContainsKey($ref)) {
                if ($null -eq $published) { $published = @(Invoke-GitChecked ls-remote --tags $Argument) }
                if ($published -notcontains "$id$([char]9)$ref^{}") { throw "缺少随分支推送的附注标签 $ref" }
            } elseif ($tags[$ref] -ne $id) { throw "$ref 未指向 $id" }
        }
    }
}

switch ($Hook) {
    'pre-commit' {
        $version = Test-ReleaseTree '' HEAD
        if (Invoke-GitChecked tag --list "v$version") { throw '本地标签已存在' }
    }
    'commit-msg' { Assert-Subject (Get-Content -LiteralPath $Argument -TotalCount 1) }
    'pre-push' { Test-Outgoing }
    default { throw '未知钩子' }
}
