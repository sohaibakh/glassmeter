#!/bin/sh
# Builds Glassmeter.exe (with the Windows 11 helper inside) from Linux or Git Bash.
set -e
cd "$(dirname "$0")"
rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true
(cd tap && cargo build --release --target x86_64-pc-windows-gnu)
cp tap/target/x86_64-pc-windows-gnu/release/glassmeter_tap.dll res/GlassmeterTap.dll
cargo build --release --target x86_64-pc-windows-gnu --bin glassmeter
cp target/x86_64-pc-windows-gnu/release/glassmeter.exe Glassmeter.exe
echo "Built Glassmeter.exe"
