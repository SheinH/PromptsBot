@echo off
setlocal
cd /d "%~dp0"

echo ========================================
echo   PromptsBot Updater (manual / opt-in)
echo ========================================
echo.

if exist ".git\HEAD" (
    where git >nul 2>nul && where cargo >nul 2>nul
    if %errorlevel%==0 (
        echo Source checkout detected. Pulling latest code and rebuilding...
        git pull --ff-only
        if %errorlevel% neq 0 (
            echo Git pull failed.
            pause
            exit /b 1
        )
        cargo build --release
        if %errorlevel% neq 0 (
            echo Cargo build failed.
            pause
            exit /b 1
        )
        copy /y "target\release\PromptsBot.exe" "PromptsBot.exe" >nul
        echo.
        echo Updated PromptsBot.exe from source!
        echo Launch PromptsBot.exe to restart (it automatically replaces any running copy).
        pause
        exit /b 0
    )
)

echo Downloading latest prebuilt PromptsBot.exe from GitHub Releases...
powershell -NoProfile -Command "$ErrorActionPreference='Stop'; Invoke-WebRequest -Uri 'https://github.com/SheinH/PromptsBot/releases/latest/download/PromptsBot.exe' -OutFile 'PromptsBot.exe.new'"
if %errorlevel% neq 0 (
    echo Download failed. Check your internet connection or release URL.
    pause
    exit /b 1
)

taskkill /im PromptsBot.exe /f >nul 2>nul
timeout /t 1 /nobreak >nul
move /y "PromptsBot.exe.new" "PromptsBot.exe" >nul

echo.
echo Updated PromptsBot.exe! Run PromptsBot.exe to launch.
pause
