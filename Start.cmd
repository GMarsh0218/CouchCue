@echo off
setlocal
cd /d "%~dp0"
where node >nul 2>&1
if errorlevel 1 goto missing_node
where npm.cmd >nul 2>&1
if errorlevel 1 goto missing_node
where cargo >nul 2>&1
if errorlevel 1 goto missing_cargo
if not exist node_modules (
  echo Installing dependencies...
  call npm ci
  if errorlevel 1 goto failed
)
echo Building Couch Cue...
call npm run build
if errorlevel 1 goto failed
echo Starting Couch Cue. Keep this window open. Press Ctrl+C to stop.
call npm start -- %*
if errorlevel 1 goto failed
goto end
:missing_node
echo Node.js and npm are required. Install Node.js 22+ and reopen this launcher.
goto failed
:missing_cargo
echo Rust (cargo) is required. Install it from https://rustup.rs and reopen this launcher.
goto failed
:failed
echo Couch Cue could not start. Check the message above.
pause
endlocal
exit /b 1
:end
endlocal
exit /b 0
