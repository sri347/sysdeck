//! Stand-in for GNU `as`, used only while building.
//! Rust's GNU toolchain ships dlltool but not the assembler it calls. `llc` (from
//! `rustup component add llvm-tools`) can assemble, if the source is wrapped as LLVM IR.
use std::{env, fs, process::{exit, Command}};
fn main() {
    let (mut out, mut src, mut a) = (String::new(), String::new(), env::args().skip(1));
    while let Some(x) = a.next() { if x == "-o" { out = a.next().unwrap_or_default() } else if !x.starts_with('-') { src = x } }
    let asm = fs::read_to_string(&src).expect("assembly source");
    let mut ir = String::from("target triple = \"x86_64-w64-windows-gnu\"\n");
    for l in asm.lines() { ir += &format!("module asm \"{}\"\n", l.replace('\\', "\\5C").replace('"', "\\22").replace('\t', " ")); }
    let ll = format!("{out}.ll");
    fs::write(&ll, ir).expect("temporary file");
    let ok = Command::new(env!("LLC")).args(["-filetype=obj", "-o", &out, &ll]).status().map(|s| s.success()).unwrap_or(false);
    let _ = fs::remove_file(&ll);
    exit(!ok as i32)
}
