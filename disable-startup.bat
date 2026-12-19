@echo off
setlocal

set "STARTUP_LNK=%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\PromptsBot.lnk"

if exist "%STARTUP_LNK%" (
    del /f /q "%STARTUP_LNK%"
    echo Removed PromptsBot from Windows Startup.
) else (
    echo PromptsBot was not enabled on Windows Startup.
)

echo.
pause
