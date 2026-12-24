$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'local-env.ps1')
$project = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $project
try {
    Push-Location -LiteralPath (Join-Path $project 'web')
    try {
        Invoke-QuantNpm ci
        if ($LASTEXITCODE) { throw "npm ci failed" }
        Invoke-QuantNpm run build
        if ($LASTEXITCODE) { throw "web build failed" }
    } finally { Pop-Location }
    cargo build --release --locked
    if ($LASTEXITCODE) { throw "Rust build failed" }
    python tools/notices.py
    if ($LASTEXITCODE) { throw "Notices failed" }
    python tools/package.py windows
    if ($LASTEXITCODE) { throw "Packaging failed" }
} finally { Pop-Location }
