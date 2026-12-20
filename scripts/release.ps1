#requires -Version 7.2
[CmdletBinding(DefaultParameterSetName='Commit')]
param(
    [Parameter(Mandatory,ParameterSetName='Commit')][string]$Message,
    [Parameter(ParameterSetName='Commit')][ValidateSet('auto','major','minor','patch','final')][string]$Bump='auto',
    [Parameter(ParameterSetName='Commit')][ValidateSet('alpha','beta','rc')][string]$Pre,
    [Parameter(ParameterSetName='Commit')][string]$Build,
    [Parameter(ParameterSetName='Commit')][switch]$Push,
    [Parameter(Mandatory,ParameterSetName='Send')][switch]$PushOnly,
    [switch]$DryRun
)
. "$PSScriptRoot/common.ps1"
Set-Location "$PSScriptRoot/.."
$branch = Invoke-GitChecked symbolic-ref --short HEAD

function Send-Versions {
    # 收集当前分支尚未发布的版本，避免推送其他分支的标签。
    $remote = @(Invoke-GitChecked ls-remote origin "refs/heads/$branch" 'refs/tags/v*')
    $tip = $remote | Where-Object { $_.EndsWith("refs/heads/$branch") }
    $range = if ($tip) { "$($tip.Split()[0])..HEAD" } else { 'HEAD' }
    $refs = @("HEAD:refs/heads/$branch")
    foreach ($id in (Invoke-GitChecked rev-list $range)) {
        if (!(Invoke-GitChecked ls-tree --name-only $id VERSION)) { continue }
        $tag = 'v' + (Invoke-GitChecked show "$($id):VERSION")
        if ((Invoke-GitChecked rev-parse "refs/tags/$tag^{}") -ne $id) { throw "$tag 指向错误" }
        $refs += "refs/tags/$tag"
    }
    if ($DryRun) { $refs; return }
    Invoke-GitChecked push --atomic origin @refs
}
if ($PushOnly) { Send-Versions; return }

Assert-Subject $Message
$head = Invoke-GitChecked rev-parse HEAD
$files = @(Invoke-GitChecked diff --cached --name-only)
if (!$files.Count) { throw '请先用 git add 暂存本次改动' }
if ($files -contains 'VERSION' -or $files -contains 'CHANGELOG.md') { throw '版本和日志由脚本维护' }
Invoke-GitChecked diff --quiet
Invoke-GitChecked diff --cached --check
$managed = @('VERSION','CHANGELOG.md','Cargo.toml','Cargo.lock')
foreach ($path in $managed) {
    if ((Test-Path $path) -and !(Invoke-GitChecked ls-files -- $path)) { throw "存在未跟踪的 $path" }
}
$manifest = Get-Content Cargo.toml -Raw
$current = Get-WorkspaceVersion $manifest
if (Test-Path VERSION) {
    $current = (Get-Content VERSION -Raw).Trim()
    if ($current -ne (Get-WorkspaceVersion $manifest)) { throw 'VERSION 与 Cargo.toml 不一致' }
}
$next = Get-NextVersion $current $Bump $Pre $Build
$tag = "v$next"
if (Invoke-GitChecked tag --list $tag) { throw "$tag 已存在" }
Write-Host "$current -> $tag  $Message"
if ($DryRun) { $files; return }

# 索引与工作树已一致。保留用户暂存的清单和锁文件，失败时按原字节恢复。
$before = @{}
foreach ($path in $managed) {
    if (Test-Path $path) { $before[$path] = [IO.File]::ReadAllBytes((Resolve-Path $path).Path) }
}
try {
    Set-Content VERSION $next
    $pattern = '(?ms)(^\[workspace\.package\]\s*.*?^version\s*=\s*")[^"]+"'
    $manifest = $manifest -replace $pattern, ('${1}' + $next + '"')
    Set-Content Cargo.toml $manifest -NoNewline
    # 仅重算本地包版本，禁止在发布时联网升级依赖。
    $null = cargo metadata --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw '无法离线更新锁文件' }
    cargo fmt --all --check
    if ($LASTEXITCODE) { throw '格式检查失败' }
    $old = if (Test-Path CHANGELOG.md) { (Get-Content CHANGELOG.md -Raw) -replace '^# 更新日志\s*','' }
    $entry = "## $tag · $(Get-Date -Format yyyy-MM-dd)" + [Environment]::NewLine + "- $Message"
    Set-Content CHANGELOG.md (("# 更新日志", '', $entry, '', $old) -join [Environment]::NewLine).TrimEnd()
    Invoke-GitChecked add -- @managed
    Invoke-GitChecked diff --cached --check
    Invoke-GitChecked commit -m $Message
} catch {
    # HEAD 若已前进，保留提交现场，绝不自动改写历史。
    if ((Invoke-GitChecked rev-parse HEAD) -eq $head) {
        foreach ($path in $managed) {
            if ($before.ContainsKey($path)) {
                [IO.File]::WriteAllBytes((Join-Path $PWD $path), $before[$path])
                Invoke-GitChecked add -- $path
            } else {
                Invoke-GitChecked rm --cached --ignore-unmatch -- $path
                if (Test-Path $path) { Remove-Item -LiteralPath $path }
            }
        }
    }
    throw
}
$id = Invoke-GitChecked rev-parse HEAD
try { Invoke-GitChecked tag -a $tag -m "$tag $Message" $id }
catch { throw "提交 $id 已保留，请核对后补建附注标签 $tag。$_" }
if ($Push) { Send-Versions }
