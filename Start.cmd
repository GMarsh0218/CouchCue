@echo off
setlocal
cd /d "%~dp0"
where node >nul 2>&1
if errorlevel 1 goto missing_node
where npm.cmd >nul 2>&1
if errorlevel 1 goto missing_node
call node scripts/setup-python.cjs
if errorlevel 1 goto failed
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
echo Node.js and npm are required. Install Node.js 20+ and reopen this launcher.
goto failed
:failed
echo Couch Cue could not start. Check the message above.
pause
endlocal
exit /b 1
:end
endlocal
exit /b 0
