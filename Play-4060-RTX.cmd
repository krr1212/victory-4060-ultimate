@echo off
rem One-click Victory-X RTX 4060 8GB Launcher (Exact 1920x1080 | DLSS 4 Preset K | DLSS 3 Frame Gen 2x | Native RT)
rem   Play-4060-RTX.cmd               interactive menu
rem   Play-4060-RTX.cmd 1..6          launch option directly
rem   Play-4060-RTX.cmd Balanced      launch preset directly (Balanced, MaxFPS, Quality, RayTracing)
setlocal
set "PS1=%~dp0scripts\play-4060-ultimate.ps1"
if not exist "%PS1%" (
  echo Launcher not found: %PS1%
  pause
  exit /b 1
)

set "ARG=%~1"
if /i "%ARG%"=="Balanced" goto :run_balanced
if /i "%ARG%"=="MaxFPS" goto :run_maxfps
if /i "%ARG%"=="Quality" goto :run_quality
if /i "%ARG%"=="RayTracing" goto :run_rt
if "%ARG%"=="1" goto :run_balanced
if "%ARG%"=="2" goto :run_maxfps
if "%ARG%"=="3" goto :run_quality
if "%ARG%"=="4" goto :run_rt
if "%ARG%"=="5" goto :run_nofg
if "%ARG%"=="6" goto :run_warm

echo =====================================================================
echo   VICTORY-X RTX 4060 8GB - GTA VI (Exact 1920x1080, 16GB RAM Safe)
echo =====================================================================
echo   1. Balanced    - 1920x1080 + DLSS 4 (K) Balanced [RECOMMENDED - 16GB Safe, 0 Crashes]
echo   2. MaxFPS      - 1920x1080 + DLSS 4 (K) Performance [Highest Native FPS]
echo   3. Quality     - 1920x1080 + DLSS 4 (K) Quality
echo   4. RayTracing  - 1920x1080 + Native RT + DLSS 4 (K) Balanced
echo   5. FrameGen 2x - 1920x1080 + DLSS 4 (K) Balanced + Frame Gen 2x (uses +2GB RAM/VRAM)
echo   6. Warm Cache  - Pre-build D3D12 pipelines ahead of time (Ctrl+C safe)
echo   Q. Quit
echo.
echo   In-game: F1 = Settings Menu (DLSS/FG/RT/Mouse) ^| F2 = Free/Lock Mouse ^| F3 = Cycle HUD
echo   Mouse:   Click window to look around ^| LMB=RT (Fire) ^| RMB=LT (Aim) ^| MMB=RS
echo   Tip: Click inside the game window so DLSS 3 Frame Gen 2x + Mouse Look activate!
echo.
choice /c 123456Q /n /m "Select 1-6 or Q: "
if errorlevel 7 goto :eof
if errorlevel 6 goto :run_warm
if errorlevel 5 goto :run_nofg
if errorlevel 4 goto :run_rt
if errorlevel 3 goto :run_quality
if errorlevel 2 goto :run_maxfps
goto :run_balanced

:run_balanced
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Preset Balanced
goto :done

:run_maxfps
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Preset MaxFPS
goto :done

:run_quality
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Preset Quality
goto :done

:run_rt
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Preset RayTracing
goto :done

:run_nofg
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Preset Balanced -FrameGen
goto :done

:run_warm
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Warm -OnlyPrecompile -NoPrecompile
goto :done

:done
echo.
pause
