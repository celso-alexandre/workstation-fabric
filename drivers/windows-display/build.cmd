@echo off
rem Builds the driver package into target\windows-display and tests edid.h.
rem Installs nothing and loads nothing. Needs Visual Studio Build Tools with
rem C++ and the Windows SDK 10.0.26100. The driver kit (headers, libraries and
rem tools) comes from Microsoft's NuGet package, unpacked under target\.
setlocal
set WDK_VERSION=10.0.26100.6584
set WDK_SHA256=c393d03dfb640b5c92f546b32f6770ef68cd3aaf691956e7d66d8e2c28a1b55e
set KIT=10.0.26100.0
set HERE=%~dp0
set OUT=%HERE%..\..\target\windows-display
set WDK=%HERE%..\..\target\wdk-%WDK_VERSION%
if not exist "%OUT%" mkdir "%OUT%"

if exist "%WDK%\c\Include" goto :have_wdk
echo ==^> downloading the driver kit %WDK_VERSION%
mkdir "%WDK%" 2>nul
curl.exe -fsSLo "%WDK%\wdk.zip" https://api.nuget.org/v3-flatcontainer/microsoft.windows.wdk.x64/%WDK_VERSION%/microsoft.windows.wdk.x64.%WDK_VERSION%.nupkg || exit /b 1
certutil -hashfile "%WDK%\wdk.zip" SHA256 | findstr /i /x "%WDK_SHA256%" >nul || (echo checksum of the driver kit does not match & exit /b 1)
"%SystemRoot%\System32\tar.exe" -xf "%WDK%\wdk.zip" -C "%WDK%" || exit /b 1
del "%WDK%\wdk.zip"
:have_wdk

set VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set VS=%%i
if "%VS%"=="" (echo Visual Studio Build Tools with C++ not found & exit /b 1)
set "PATH=%PATH%;%ProgramFiles(x86)%\Microsoft Visual Studio\Installer"
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" %KIT% >nul || exit /b 1

set INC=%WDK%\c\Include
set LIBS=%WDK%\c\Lib
set TOOLS=%WDK%\c\bin\%KIT%
set FLAGS=/nologo /std:c++17 /W4 /WX /EHsc /O2 /Zi /guard:cf /sdl /DUNICODE /D_UNICODE /Fd"%OUT%\\" /Fo"%OUT%\\"

echo ==^> edid test
cl %FLAGS% /MT "%HERE%edid_test.cpp" /Fe"%OUT%\edid_test.exe" /link /INCREMENTAL:NO || exit /b 1
"%OUT%\edid_test.exe" || exit /b 1

echo ==^> driver
set UMDF=2.25
cl %FLAGS% /MT /c /D_WIN32_WINNT=0x0A00 /DUMDF_VERSION_MAJOR=2 /DUMDF_VERSION_MINOR=25 /DIDDCX_VERSION_MAJOR=1 /DIDDCX_VERSION_MINOR=4 /DIDDCX_MINIMUM_VERSION_REQUIRED=4 ^
  /external:W0 /external:I "%INC%\wdf\umdf\%UMDF%" /external:I "%INC%\%KIT%\um\iddcx\1.4" /external:I "%INC%\%KIT%\um" /external:I "%INC%\%KIT%\shared" /external:anglebrackets ^
  "%HERE%driver.cpp" || exit /b 1
link /nologo /DLL /INCREMENTAL:NO /OPT:REF /OPT:ICF /guard:cf /DEBUG /PDB:"%OUT%\wsf-display.pdb" /OUT:"%OUT%\wsf-display.dll" "%OUT%\driver.obj" ^
  "%LIBS%\wdf\umdf\x64\%UMDF%\WdfDriverStubUm.lib" "%LIBS%\%KIT%\um\x64\iddcx\1.4\iddcxstub.lib" OneCoreUAP.lib avrt.lib ntdll.lib || exit /b 1

echo ==^> package
set PKG=%OUT%\package
if exist "%PKG%" rmdir /s /q "%PKG%"
mkdir "%PKG%"
copy /y "%OUT%\wsf-display.dll" "%PKG%" >nul
copy /y "%HERE%wsf-display.inf" "%PKG%" >nul
copy /y "%HERE%LICENSE-MS-PL.txt" "%PKG%" >nul
"%TOOLS%\x64\stampinf.exe" -f "%PKG%\wsf-display.inf" -d * -v 0.1.0.0 -a amd64 -u %UMDF%.0 || exit /b 1
"%WDK%\c\tools\%KIT%\x64\infverif.exe" /w /v "%PKG%\wsf-display.inf" || exit /b 1
"%TOOLS%\x86\Inf2Cat.exe" /driver:"%PKG%" /os:10_CO_X64,10_NI_X64,10_GE_X64 /uselocaltime || exit /b 1
echo built %PKG% (unsigned, not installed)
