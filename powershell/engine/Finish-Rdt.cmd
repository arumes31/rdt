@echo off
rem Repeat failed steps of the deployment of this PC, or run the rest of it. Asks for administrator rights.
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0Finish-Rdt.ps1"
if errorlevel 1 pause
