# Build the Windows x64 client, then verify and publish the local EXE installer.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
$originalTarget = $env:CARGO_TARGET_DIR
$originalFlags = $env:RUSTFLAGS
try {
    $triple = ((rustc -vV | Select-String '^host: ').Line -replace '^host: ', '')
    if ($triple -notin 'x86_64-pc-windows-msvc', 'x86_64-pc-windows-gnu') {
        throw "Expected Windows x64 Rust. Detected $triple"
    }
    $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot '.build\target'
    if ($triple -eq 'x86_64-pc-windows-gnu') {
        $env:RUSTFLAGS = '-C link-self-contained=yes'
    }
    cargo build --release --locked --bin ReefSSH
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

    # Inspect selected runtime dependencies, not every platform and optional crate in Cargo.lock.
    $packages = cargo tree --offline --locked --target $triple --edges normal --prefix none --format '{p}'
    if ($LASTEXITCODE -ne 0) { throw 'Could not verify the Windows dependency tree.' }
    if (($packages -match '^(wry|webview2-com(-sys)?) ') -or
        !($packages -match '^iced ') -or !($packages -match '^alacritty_terminal ')) {
        throw 'Expected the native Iced and Alacritty client without a browser runtime.'
    }

    $output = New-Item -Path (Join-Path $PSScriptRoot 'dist') -ItemType Directory -Force
    Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR 'release\ReefSSH.exe') -Destination $output.FullName -Force
    Copy-Item -LiteralPath 'LICENSE','THIRD-PARTY-NOTICES.txt' -Destination $output.FullName -Force
    Write-Output "Built $($output.FullName)\ReefSSH.exe"
    & "$PSScriptRoot\packaging\windows\package.ps1"
} finally {
    $env:CARGO_TARGET_DIR = $originalTarget
    $env:RUSTFLAGS = $originalFlags
    Pop-Location
}
