@echo off
pwsh.exe -NoProfile -File "%~dp0release.ps1" %*
exit /b %errorlevel%
