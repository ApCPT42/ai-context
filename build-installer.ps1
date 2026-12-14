# Build the SQL worker EXE, then the Windows NSIS installer.
# Run: powershell.exe -NoProfile -ExecutionPolicy Bypass -File build-installer.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$python = Join-Path $root 'sql-query-exporter\.venv\Scripts\python.exe'
$worker = Join-Path $root 'workers\sql-worker\sql_worker.py'
$binaries = Join-Path $root 'apps\desktop\src-tauri\binaries'
$build = Join-Path $root 'workers\sql-worker\build'
$target = 'x86_64-pc-windows-msvc'

if (-not (Test-Path $python)) {
    throw 'Python venv tidak ditemukan. Jalankan sql-query-exporter\run.bat sekali.'
}
if (-not (Test-Path $worker)) {
    throw 'Script worker tidak ditemukan.'
}

& $python -c "import PyInstaller" 2>$null
if ($LASTEXITCODE -ne 0) {
    Write-Host 'Memasang PyInstaller...'
    & $python -m pip install "pyinstaller>=6,<7"
    if ($LASTEXITCODE -ne 0) {
        throw "Instalasi PyInstaller gagal (exit $LASTEXITCODE)."
    }
}

& $python -m PyInstaller --noconfirm --clean --onefile `
    --name "sql-worker-$target" `
    --distpath $binaries `
    --workpath $build `
    --specpath $build `
    --paths (Join-Path $root 'sql-query-exporter') `
    --hidden-import sqlalchemy.dialects.sqlite `
    --hidden-import sqlalchemy.dialects.oracle.oracledb `
    --collect-all oracledb `
    $worker
if ($LASTEXITCODE -ne 0) {
    throw "Build worker gagal (exit $LASTEXITCODE)."
}

Push-Location (Join-Path $root 'apps\desktop')
try {
    npm run tauri build
    if ($LASTEXITCODE -ne 0) {
        throw "Build installer gagal (exit $LASTEXITCODE)."
    }
}
finally {
    Pop-Location
}

$installer = Get-ChildItem (Join-Path $root 'apps\desktop\src-tauri\target\release\bundle\nsis') `
    -Filter '*.exe' | Select-Object -First 1
if (-not $installer) {
    throw 'Installer tidak ditemukan di folder bundle.'
}
Write-Host "Installer: $($installer.FullName)"
