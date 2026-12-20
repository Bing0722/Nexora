#requires -Version 7.2
. "$PSScriptRoot/common.ps1"
Set-Location "$PSScriptRoot/.."
$previous = git config --get core.hooksPath
if ($previous -and $previous -ne '.githooks') { throw "已有钩子路径 $previous，请先核对" }
Invoke-GitChecked config --local core.hooksPath .githooks
Write-Host '已启用本仓库版本检查'
