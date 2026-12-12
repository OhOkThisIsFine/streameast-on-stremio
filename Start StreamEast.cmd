@echo off
cd /d "%~dp0"
python addon.py %*
if errorlevel 1 pause
