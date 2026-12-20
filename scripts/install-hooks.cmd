@echo off
pwsh.exe -NoProfile -File "%~dp0install-hooks.ps1"
exit /b %errorlevel%
