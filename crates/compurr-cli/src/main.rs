//! `purr.exe`: the console program.

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    std::process::exit(i32::from(compurr_cli::run_process(&args)));
}
