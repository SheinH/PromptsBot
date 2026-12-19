@echo off
setlocal
cd /d "%~dp0"

set "EXE_PATH="
if exist "%~dp0PromptsBot.exe" (
    set "EXE_PATH=%~dp0PromptsBot.exe"
) else if exist "%~dp0target\release\PromptsBot.exe" (
    set "EXE_PATH=%~dp0target\release\PromptsBot.exe"
)

if "%EXE_PATH%"=="" (
    echo Could not find PromptsBot.exe in this folder.
    echo Place enable-startup.bat next to PromptsBot.exe and run it again.
    pause
    exit /b 1
)

set "STARTUP_LNK=%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\PromptsBot.lnk"

powershell -NoProfile -Command "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:STARTUP_LNK); $s.TargetPath = $env:EXE_PATH; $s.WorkingDirectory = Split-Path -Parent $env:EXE_PATH; $s.Description = 'PromptsBot Discord prompt relay'; $s.Save()"
if %errorlevel% neq 0 (
    echo Failed to create startup shortcut.
    pause
    exit /b 1
)

echo.
echo PromptsBot will now start automatically when you sign in to Windows!
echo Shortcut: %STARTUP_LNK%
echo Target:   %EXE_PATH%
echo.
pause
