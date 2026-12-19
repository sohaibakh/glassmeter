#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::run();
    #[cfg(not(windows))]
    eprintln!("Glassmeter runs on Windows. Try `cargo run --bin preview -- out` to draw the sample skins.");
}
