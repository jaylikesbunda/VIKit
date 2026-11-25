@echo off
setlocal
set HERE=%~dp0
if not exist "%HERE%build\startup_rehearsal.exe" (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%HERE%build.ps1"
  if errorlevel 1 exit /b 2
)
"%HERE%build\startup_rehearsal.exe" %*
exit /b %ERRORLEVEL%
