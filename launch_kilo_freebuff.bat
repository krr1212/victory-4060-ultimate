@echo off
cd /d "%~dp0"

:: Launch Kilo in PowerShell directly into the last chat
start "Kilo" powershell -NoExit -Command "kilo --continue"

:: Launch Freebuff in PowerShell directly into the last chat
start "Freebuff" powershell -NoExit -Command "freebuff --continue"