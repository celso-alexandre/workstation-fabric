@echo off
rem Type-check helper only: creates the archive named second, empty.
if not "%~2"=="" if not exist "%~2" type nul > "%~2"
exit /b 0
