# Local build: tools and caches stay inside this project.
$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$env:CARGO_HOME = Join-Path $project '.tools\cargo'
$env:RUSTUP_HOME = Join-Path $project '.tools\rustup'
$env:Path = (Join-Path $env:CARGO_HOME 'bin') + ';' + $env:Path
Push-Location $project
try {
    & cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed' }
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
} finally {
    Pop-Location
}
