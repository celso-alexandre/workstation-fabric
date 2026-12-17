@echo off
rem Type-check helper only: writes an empty file for -o and compiles nothing.
:loop
if "%~1"=="" goto end
if "%~1"=="-o" (
  type nul > "%~2"
  goto end
)
shift
goto loop
:end
exit /b 0
