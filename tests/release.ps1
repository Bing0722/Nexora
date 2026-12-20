#requires -Version 7.2
# 使用无第三方依赖的最小工作区，所有远端操作只指向本次创建的本地裸库。
. "$PSScriptRoot/../scripts/common.ps1"

function Assert-Equal($Actual, $Expected) {
    if ($Actual -cne $Expected) { throw "实际值 $Actual，预期 $Expected" }
}
function Invoke-ExpectedFailure([scriptblock]$Command,[string]$Reason) {
    $output = & $Command 2>&1 | Out-String
    if (!$LASTEXITCODE -or $output -notmatch $Reason) { throw "未按预期拒绝 ${Reason}：$output" }
}
function Add-FixtureChange {
    Add-Content note.md ([guid]::NewGuid().ToString())
    Invoke-GitChecked add note.md
}
function Assert-Tag([string]$Expected) {
    Assert-Equal (Get-Content VERSION) $Expected
    Assert-Equal (Invoke-GitChecked cat-file -t "v$Expected") 'tag'
    Assert-Equal (Invoke-GitChecked rev-parse "v$Expected^{}") (Invoke-GitChecked rev-parse HEAD)
    Assert-Equal (Invoke-GitChecked status --porcelain) $null
}

Assert-Equal (Get-NextVersion '0.1.9' major) '1.0.0'
Assert-Equal (Get-NextVersion '0.1.9' minor alpha) '0.2.0-alpha.1'
Assert-Equal (Get-NextVersion '0.2.0-alpha.9' auto) '0.2.0-alpha.10'
Assert-Equal (Get-NextVersion '0.2.0-beta.2' auto rc 'ci.1') '0.2.0-rc.1+ci.1'
Assert-Equal (Get-NextVersion '0.2.0-rc.1' final) '0.2.0'
$parent = (Resolve-Path ([IO.Path]::GetTempPath())).Path
$root = Join-Path $parent ("nexora-test-" + [guid]::NewGuid())
New-Item -ItemType Directory $root | Out-Null
Push-Location $root
try {
    Invoke-GitChecked init -q -b main
    Invoke-GitChecked init -q --bare local.git
    Invoke-GitChecked remote add origin (Join-Path $root 'local.git')
    Invoke-GitChecked config user.email test@example.invalid
    Invoke-GitChecked config user.name NexoraTest
    Copy-Item "$PSScriptRoot/../scripts","$PSScriptRoot/../.githooks" . -Recurse
    New-Item -ItemType Directory app/src | Out-Null
    Set-Content Cargo.toml @('[workspace]','members = ["app"]','resolver = "3"','[workspace.package]','version = "0.1.0"')
    Set-Content app/Cargo.toml @('[package]','name = "fixture"','version.workspace = true','edition = "2024"')
    Set-Content app/src/main.rs 'fn main() {}'
    Set-Content .gitignore @('/local.git','/target')
    cargo generate-lockfile --offline
    if ($LASTEXITCODE) { throw '无法创建测试锁文件' }
    Invoke-GitChecked add -- .gitignore app scripts .githooks Cargo.toml Cargo.lock
    Invoke-GitChecked commit -qm fixture
    & ./scripts/install-hooks.ps1
    $message = 'test(version): 验证发布流程'
    Add-FixtureChange
    $tree = Invoke-GitChecked write-tree
    & ./scripts/release.cmd -Message $message -DryRun
    Assert-Equal (Invoke-GitChecked write-tree) $tree
    Assert-Equal (Test-Path VERSION) $false
    Invoke-ExpectedFailure { ./scripts/release.cmd -Message invalid } '提交标题'
    & ./scripts/release.cmd -Message $message
    Assert-Tag '0.1.1'
    Add-FixtureChange
    Invoke-ExpectedFailure { git commit -m $message } '版本号未递增'
    Invoke-GitChecked tag v0.1.2
    Invoke-ExpectedFailure { ./scripts/release.cmd -Message $message } '已存在'
    # 模拟用户暂存了不继承版本的成员，提交失败必须完整保留索引。
    (Get-Content app/Cargo.toml).Replace('version.workspace = true','version = "0.1.1"') | Set-Content app/Cargo.toml
    Invoke-GitChecked add app/Cargo.toml
    $tree = Invoke-GitChecked write-tree
    Invoke-ExpectedFailure { ./scripts/release.cmd -Message $message -Bump minor } '继承版本'
    Assert-Equal (Invoke-GitChecked write-tree) $tree
    Assert-Equal (Invoke-GitChecked tag -l v0.2.0) $null
    Invoke-GitChecked restore --staged --worktree -- app/Cargo.toml
    & ./scripts/release.cmd -Message $message -Bump minor -Pre beta
    Assert-Tag '0.2.0-beta.1'
    Invoke-ExpectedFailure { git push origin main } '缺少随分支'
    Assert-Equal (Invoke-GitChecked ls-remote origin) $null
    & ./scripts/release.cmd -PushOnly
    Assert-Equal (Invoke-GitChecked --git-dir=local.git rev-parse refs/heads/main) (Invoke-GitChecked rev-parse HEAD)
    Assert-Equal (Invoke-GitChecked --git-dir=local.git tag -l v0.1.2) $null
    Add-FixtureChange
    & ./scripts/release.cmd -Message $message -Bump final -Push
    Assert-Tag '0.2.0'
    Assert-Equal (Invoke-GitChecked --git-dir=local.git rev-parse 'v0.2.0^{}') (Invoke-GitChecked rev-parse HEAD)
    Write-Host '版本流程测试通过'
} finally {
    Pop-Location
    $item = Get-Item -LiteralPath $root -Force
    if ($item.FullName -ne $root -or $item.LinkType -or
        (Get-ChildItem -LiteralPath $root -Recurse -Force -Attributes ReparsePoint)) {
        throw "临时目录检查失败，保留 $root"
    }
    Remove-Item -LiteralPath $root -Recurse -Force
}
