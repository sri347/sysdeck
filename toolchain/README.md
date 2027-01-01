# Building sysdeck

Needs only Rust (no Visual Studio, no MinGW):

    rustup toolchain install stable-x86_64-pc-windows-gnu
    powershell -ExecutionPolicy Bypass -File toolchain\setup.ps1
    cargo +stable-x86_64-pc-windows-gnu build --release

Why there is a setup step:

- **`as.exe`** Rust ships `dlltool` without the assembler it calls. `as.rs` stands in for it using `llc` from
  llvm-tools. Run `setup.ps1` again after a Rust update.
- **Short build folder.** From a deeply nested folder, set `CARGO_TARGET_DIR` to a short path, or paths pass 260 characters.

`llvm-dlltool` looks like a simpler fix but is not: mixing its import files with the older GNU ones leaves some
Windows functions unlinked, and the program crashes at start.