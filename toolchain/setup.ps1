# Prepares Rust's GNU toolchain to build sysdeck. Run once, and again after a Rust update.
# Changes: adds the llvm-tools component, fills %USERPROFILE%\.cargo\dlltool, writes .cargo\config.toml here.
$ErrorActionPreference = 'Stop'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$tc = 'stable-x86_64-pc-windows-gnu'
# rustup writes progress to stderr, which Windows PowerShell would otherwise treat as a failure.
$ErrorActionPreference = 'Continue'
rustup component add llvm-tools --toolchain $tc
if ($LASTEXITCODE) { throw 'Could not add llvm-tools. Is the GNU toolchain installed?' }
$bin = Join-Path (rustc "+$tc" --print sysroot) 'lib\rustlib\x86_64-pc-windows-gnu\bin'
$out = "$env:USERPROFILE\.cargo\dlltool"
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item "$bin\self-contained\dlltool.exe", "$bin\self-contained\libwinpthread-1.dll" $out -ErrorAction Stop
$env:LLC = "$bin\llc.exe"
rustc "+$tc" -O "$PSScriptRoot\as.rs" -o "$out\as.exe"
if ($LASTEXITCODE) { throw 'Could not build as.exe' }
$cfg = Join-Path (Split-Path $PSScriptRoot) '.cargo'
New-Item -ItemType Directory -Force $cfg | Out-Null
$path = "$out\dlltool.exe".Replace('\', '/')
[IO.File]::WriteAllText("$cfg\config.toml", "# Written by toolchain/setup.ps1`n[target.x86_64-pc-windows-gnu]`nrustflags = [`"-Cdlltool=$path`"]`n")
'Ready. Now run: cargo build --release'
