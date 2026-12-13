@echo off
cd /d "%~dp0"
if exist "streameast.exe" (
    "streameast.exe" %*
) else (
    "target\release\streameast.exe" %*
)
if errorlevel 1 pause
