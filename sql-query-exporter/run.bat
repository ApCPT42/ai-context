@echo off
setlocal DisableDelayedExpansion
pushd "%~dp0" || exit /b 1

set "VENV_PYTHON=.venv\Scripts\python.exe"
if not exist "%VENV_PYTHON%" (
    echo Menyiapkan virtual environment Python...
    py -3 -c "import sys; sys.exit(sys.version_info < (3, 11))" >nul 2>&1
    if errorlevel 1 (
        python -c "import sys; sys.exit(sys.version_info < (3, 11))" >nul 2>&1
        if errorlevel 1 goto python_error
        python -m venv .venv
    ) else (
        py -3 -m venv .venv
    )
    if errorlevel 1 goto setup_error
)

if not exist ".venv\ready" (
    echo Memasang dependensi dari requirements.txt...
    "%VENV_PYTHON%" -m pip install -r requirements.txt
    if errorlevel 1 goto setup_error
    type nul > ".venv\ready"
)

if not exist ".env" (
    copy /y ".env.example" ".env" >nul
    if errorlevel 1 goto setup_error
    echo File .env dibuat dengan konfigurasi demo SQLite.
)

"%VENV_PYTHON%" "export_query.py"
set "RESULT=%ERRORLEVEL%"
goto finish

:setup_error
echo Setup gagal. Periksa instalasi Python, akses folder, dan koneksi ke PyPI.
set "RESULT=1"
goto finish

:python_error
echo Python 3.11 atau lebih baru diperlukan. Periksa perintah py atau python.
set "RESULT=1"

:finish
popd
pause
exit /b %RESULT%
