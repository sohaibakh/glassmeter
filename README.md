# Glassmeter 1.0

Glassmeter puts live skins on your Windows desktop (clocks, system meters, network graphs, music) the way Rainmeter does, and makes your taskbar see-through the way TranslucentTB does. It's one small Rust program (about 2.4 MB, no installer, nothing else to install) that uses very little memory and almost no processor time.

When you quit it, everything goes back to normal: the skins disappear and the taskbar looks exactly as Windows draws it.

This is a separate app. It doesn't change Glass Widgets, Glass Taskbar or Glass Island. Don't run Glass Taskbar's look and Glassmeter's taskbar at the same time, since both set the taskbar's background; turn one of them off.

## Starting it

1. Put `Glassmeter.exe` anywhere, for example in `Documents\Apps`.
2. Double-click it. The file isn't signed, so Windows SmartScreen may warn the first time: click **More info**, then **Run anyway**.
3. Four Glass skins appear on the right of your main screen (clock, system, network, music), the taskbar turns clear, and a gauge icon appears in the tray near the clock.
4. The sample skins are copied to `Documents\Glassmeter\Skins`. Edit them or add your own there.

Running the exe again while it's running opens its menu.

## Using it

Everything is in the tray icon's menu (left- or right-click it). Right-click a skin for its own menu.

- **Skins:** every skin folder, with its .ini files. Click one to load it; click a ticked one to unload it.
- **Loaded skins:** options for each loaded skin.
- **Move a skin:** drag it. It snaps to screen edges and other skins; hold **Alt** to place it freely.
- **Skin options:** Variants, Refresh, Edit (opens Notepad), Position (on the desktop behind windows, normal, or always on top), Draggable (untick to lock it), Snap, Click through, Opacity, Unload.
- **Taskbar:** see-through on or off, and its look: Clear, Tinted, Blur, Acrylic or Normal. Also its colour and strength, a different look while a window is maximised (Blur by default) or while Start is open.
- **Refresh all skins**, **Pause skins while a full-screen app is open**, **Start with Windows** (off until you tick it).
- **Quit and put everything back.**

## Getting everything back to normal

- **Quit and put everything back** in the tray menu removes the skins and puts the taskbar back as Windows draws it.
- Signing out or shutting down does the same first.
- If Glassmeter is ever ended by force (a crash, or Task Manager), a tiny helper process that waits in the background (about 1 MB, no processor time) puts the taskbar back. You can turn it off in the menu.
- The skins always disappear with the app, because they're its own windows.
- Running `Glassmeter.exe --restore` puts the taskbar back and quits a running copy.
- Restarting Windows Explorer (Task Manager, Windows Explorer, Restart) or signing out also gives you the normal taskbar.

## The taskbar on Windows 10 and 11

On **Windows 10** the taskbar's look is set directly, the same way TranslucentTB does it.

On **Windows 11** the taskbar paints its own background over that look. Glassmeter then loads a small helper into Explorer through Windows' XAML diagnostics (the route Visual Studio's Live Visual Tree and TranslucentTB use) that hides only the taskbar's two background rectangles while Glassmeter wants them hidden, and shows them again when it stops. The helper watches Glassmeter: if Glassmeter quits, crashes or is ended, the helper puts the background back by itself. After that it stays loaded inside Explorer doing nothing until you sign out or Explorer restarts. You can turn the helper off in the Taskbar menu; the effect will then mostly not show on Windows 11. Some security software may warn about a program loading into Explorer.

## Light on your PC

- No polling loops. Each skin updates on its own timer (once a second for most), and a skin is only redrawn on screen when something in it actually changed.
- The system is read once per update for all skins, and only what loaded skins need: no network reading unless a skin shows network, no music listening unless a skin shows music.
- Skins pause while the PC is locked or a full-screen game or video is in front.
- The taskbar's look is checked twice a second (one cheap system call per taskbar) and set again only if Explorer reset it.
- Memory is trimmed every minute.

## Writing skins

Skins are plain .ini text files in the Rainmeter format, so many simple Rainmeter skins work with few changes (plugins, Lua scripts and web measures aren't supported). The full guide is `How to write skins.txt` in the skins folder (also under Skins in the tray menu, and `SKINS.md` in the source). A small example:

```ini
[Rainmeter]
Update=1000
SolidColor=0,0,0,120
CornerRadius=16
Blur=1

[MeasureCPU]
Measure=CPU

[MeterCPU]
Meter=String
MeasureName=MeasureCPU
Text=CPU %1%
FontFace=Segoe UI
FontSize=14
FontColor=255,255,255
X=16
Y=12

[MeterBar]
Meter=Bar
MeasureName=MeasureCPU
BarOrientation=Horizontal
BarColor=96,170,255
CornerRadius=3
X=16
Y=4R
W=200
H=6
```

Measures: CPU, PhysicalMemory, Memory, SwapMemory, FreeDiskSpace, NetIn, NetOut, NetTotal, Battery, Time, Uptime, Calc (formulas), String, NowPlaying (anything in Windows' media controls, with album art).
Meters: String, Bar, Line, Histogram, Roundline, Image (PNG), Shape (rectangles, ellipses, lines, paths, gradients).
Also: variables, @Include, MeterStyle, relative positions (`5R`), mouse actions (open programs or web pages, show or hide meters, set options, control music) and hover actions.

Glassmeter extras: `Blur=1` (your wallpaper frosted behind the skin), `CornerRadius`, `BorderColor`/`BorderWidth`, `Shadow=1`, `Fill=1` on Line graphs, `TrackColor` and `LineCap=Round` on rings.

## Files

- Skins: `Documents\Glassmeter\Skins`
- Settings: `%APPDATA%\Glassmeter\settings.json` (which skins are loaded, where, and the taskbar look)
- Windows 11 helper file: `%LOCALAPPDATA%\Glassmeter\GlassmeterTap-*.dll`
- Start with Windows, only if you tick it: a "Glassmeter" entry in your user's Run key.

To remove it completely: untick Start with Windows, quit, delete the exe and those three folders (sign out first if the helper DLL is in use).

## Honest notes

- It was built and checked on a Linux build machine and cross-compiled for Windows. It hasn't been run on a real Windows PC yet, so small bugs are possible. The skin engine has 27 automated tests and draws every sample skin correctly.
- The Windows 11 helper couldn't be tried at all here; it follows the method TranslucentTB uses. If the taskbar stays solid on Windows 11, the helper didn't take; the menu shows "couldn't start" in that case.
- The pictures in `screenshots/` are mock-ups drawn by the app's own skin code with made-up readings on a made-up desktop, not screenshots from Windows. Real fonts are Segoe UI (the pictures use Inter).

## Building from source

Needs Rust and, from Linux, mingw-w64.

```
rustup target add x86_64-pc-windows-gnu
cd tap && cargo build --release --target x86_64-pc-windows-gnu && cd ..
cp tap/target/x86_64-pc-windows-gnu/release/glassmeter_tap.dll res/GlassmeterTap.dll
cargo build --release --target x86_64-pc-windows-gnu --bin glassmeter
```

`build.sh` does the same. On Windows use the `x86_64-pc-windows-msvc` or `-gnu` target the same way. Without `res/GlassmeterTap.dll` the app builds without the Windows 11 helper.

`cargo test --lib` runs the tests on any system. `cargo run --release --bin preview -- skins screenshots` draws the preview pictures.

Source layout: `src/ini.rs` reads skin files, `src/engine.rs` holds variables and measures, `src/render.rs` lays out and draws meters, `src/calc.rs` evaluates formulas, `src/win/` is the Windows app (tray, skin windows, system readings, music, taskbar, helper), and `tap/` is the Windows 11 helper.

## Download

[**Glassmeter.exe**](downloads/Glassmeter.exe) (2.3M). Download it on Windows and run it. If SmartScreen warns you, choose More info, then Run anyway.
