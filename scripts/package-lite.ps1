#requires -Version 7.2
param([switch]$Publish)
. "$PSScriptRoot/common.ps1"
Set-Location "$PSScriptRoot/.."
$version = (Get-Content VERSION -Raw).Trim()
Assert-Version $version
$tag = "v$version"
$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -or !$metadata.packages -or ($metadata.packages | Where-Object version -cne $version)) {
    throw '工作区包版本与 VERSION 不一致'
}
$exe = Join-Path $metadata.target_directory 'release/nexora.exe'
$dir = Join-Path $metadata.target_directory 'lite'
$null = New-Item -ItemType Directory -Force $dir
$zip = Join-Path $dir "Nexora-$tag-windows-x64-lite.zip"
$exeHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash

# 明确指定唯一的条目名，禁止扫描目录带入本机设置、日志或更新缓存。
$stream = [IO.File]::Create($zip)
try {
    $archive = [IO.Compression.ZipArchive]::new($stream, 'Create')
    try {
        $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $exe, 'Nexora.exe')
    } finally { $archive.Dispose() }
} finally { $stream.Dispose() }

$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $entry = $archive.Entries[0]
    if ($archive.Entries.Count -ne 1 -or $entry.FullName -cne 'Nexora.exe' -or
        $entry.Length -lt 64 -or $entry.Length -gt 256MB) { throw '不符合轻量版单文件契约' }
    $content = $entry.Open()
    try {
        if ((Get-FileHash -InputStream $content -Algorithm SHA256).Hash -ne $exeHash) {
            throw '压缩后可执行文件摘要不匹配'
        }
    } finally { $content.Dispose() }
} finally { $archive.Dispose() }
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
Write-Host "$zip SHA-256 $hash"
if (!$Publish) { return }

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:GITHUB_REF -ne 'refs/heads/main' -or
    (Invoke-GitChecked rev-parse "refs/tags/$tag^{}") -ne $env:GITHUB_SHA) { throw '只允许主分支对应标签发布' }
$releases = gh release list --limit 100 --json tagName,isLatest,isDraft | ConvertFrom-Json
if ($LASTEXITCODE) { throw '无法读取已有发布' }
$existing = $releases | Where-Object tagName -ceq $tag
if ($existing) {
    if ($existing.isDraft) { throw "$tag 存在未完成的草稿，请先核查" }
    Write-Host "$tag 已发布，保留原资产"
    return
}
$flags = @()
$latest = ($releases | Where-Object isLatest).tagName
if (([semver]$version).PreReleaseLabel) {
    $flags += '--prerelease'
} elseif ($latest -and [semver]$latest.TrimStart('v') -gt [semver]$version) {
    $flags += '--latest=false'
}
# 推送携带的所有中间提交合并进一份说明，保留更新器识别的摘要字段。
$range = if ($env:BEFORE -match '^[0]+$') { 'HEAD' } else { "$($env:BEFORE)..HEAD" }
$changes = Invoke-GitChecked log --format="- %s" $range
$notes = Join-Path $dir 'notes.md'
@("Windows x64 轻量版。解压到可写文件夹后运行 Nexora.exe。", '', '## 本次更新',
    ($changes -join [Environment]::NewLine), '', "- ZIP SHA-256: $hash", "- Nexora.exe SHA-256: $exeHash") | Set-Content $notes -Encoding utf8
gh release create $tag $zip --verify-tag --title "Nexora $tag" --notes-file $notes @flags
if ($LASTEXITCODE) { throw 'GitHub Release 发布失败' }
