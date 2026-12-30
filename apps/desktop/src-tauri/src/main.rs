//! The `pooch-desktop` binary: the app's window, or `--self-test [DIR]`
//! to check the app's Rust side without one.

// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--self-test") {
        std::process::exit(pooch_desktop::selftest::main(
            args.get(2).map(String::as_str),
        ));
    }
    if let Some(problem) = pooch_desktop::no_desktop() {
        eprintln!("{problem}");
        std::process::exit(1);
    }
    pooch_desktop::run();
}
