<p align="center"><img src="assets/snip.png" width="96" alt="Snip icon"></p>

<h1 align="center">Snip</h1>

<p align="center">A fast screenshot and screen recording tool for Windows 10 and 11.</p>

Snip sits in the notification area and opens a frozen-screen overlay the moment you press its
hotkey. Select an area, a window or a whole screen, mark it up, and copy, save or pin it. It
also records the screen with sound and webcam, and has a small video editor for trimming and
annotating recordings.

- **Quick.** Nothing starts up when you press the key; the overlay is already prepared.
- **One small exe.** No runtime, no installer needed, under 1 MB.
- **Offline and private.** Nothing is uploaded. The only network use is checking GitHub for
  updates, and only when you ask or turn on the daily check.
- **No admin rights**, and no keyboard hooks.
- **Multiple monitors** with different scaling, and HDR screens, are handled properly.

## Features

**Capturing**
- Area, freeform, window, screen or all screens, with a magnifier and pixel coordinates.
- Window snapping: click a window to capture exactly that window.
- Adjust the selection before capturing (hold `Shift` as you let go).
- Timed capture (3, 5 or 10 s) that captures the live screen, so menus and hover states show.
- Copy text from the screen (Windows' built-in OCR), pick a colour, scrolling capture.
- Hold `Ctrl` to skip the editor and just copy (or the reverse, depending on your setting).

**Editing screenshots**
- Arrows, lines, rectangles, ellipses, pen, highlighter, text, numbered steps.
- Blur, spotlight (darken everything else) and a magnifier lens.
- Crop, resize, four sizes, filled and outlined shapes, arrow and text styles, undo and redo.
- Copy, save (PNG or JPG), pin on top of other windows, or copy the text in an area.

**Recording**
- Area, window or screen to MP4 (H.264 + AAC), using the hardware encoder when available.
- System sound and microphone, a webcam bubble, click highlights.
- Follows a window if you move it while recording.
- 3-2-1 countdown, pause and resume, and a control bar that isn't recorded.

**Editing recordings**
- Timeline with thumbnails, zoom and sound preview.
- Trim, split, delete parts and change their speed (0.5× to 4×).
- Timed text, arrows, boxes, drawings, steps, spotlights, blur and smooth zoom-ins.
- Crop, mute, and export to MP4 or GIF.

## Install

Download `Snip.exe` from the [latest release](https://github.com/tom-wray/my-snipping-tool/releases)
and run it. It offers to install itself to `%LOCALAPPDATA%\Programs\Snip` with a Start menu
shortcut and an entry in **Settings → Apps** for uninstalling. No admin rights are needed. If
you'd rather not install, choose *No* and it runs from wherever it is.

Updates: **Check for updates…** in the tray menu downloads the newest release, verifies its
SHA-256 checksum, swaps the exe and restarts. There's also an optional daily check.

> Until releases are code signed, Windows SmartScreen may warn the first time you run a new
> download: choose *More info → Run anyway*.

## Getting started

| Hotkey | Action |
|---|---|
| `PrtSc` | Capture an area (drag, click a window, or click the desktop for that screen) |
| `Shift+PrtSc` | Capture the screen under the pointer |
| `Alt+PrtSc` | Capture a window |
| `Ctrl+PrtSc` | Copy text from the screen |
| `Ctrl+Shift+PrtSc` | Pick a colour |
| `Ctrl+Alt+PrtSc` | Scrolling capture |
| `Ctrl+Alt+R` | Start or stop a recording |

Clicking the tray icon also captures an area; right-click it for everything else. Shortcuts
can be changed in **Settings…**: click one and press the new keys.

Windows 11 sends `PrtSc` to its own Snipping Tool by default. On first run Snip offers to turn
that off, and **Print Screen opens Snip** in Settings switches it back. If the Snipping Tool
still opens afterwards, sign out and back in once.

## Keyboard reference

<details>
<summary><b>Capture overlay</b></summary>

| Key | Action |
|---|---|
| `R` `F` `W` `S` `A` | Rectangle, freeform, window, screen, all screens |
| `X` `V` `T` `P` `L` | Screenshot, video, text, colour, scrolling capture |
| `Shift` on release | Adjust the area first: drag edges or middle, arrows move (`Shift` 10 px, `Ctrl` resizes), `Enter` captures |
| `Ctrl` on release | Just copy instead of opening the editor (or the reverse) |
| Arrow keys | Move the pointer by one pixel |
| `C` | Copy the colour under the pointer |
| `M` | Magnifier on or off |
| `Esc` / right-click | Cancel |

The capture bar starts with **Screenshot** and **Video**. Its dropdown has freeform selection, copy text, pick a colour, scrolling capture and the timers. With a timer, choose
the area first; a countdown runs in the middle of it and it's captured when it reaches zero.
</details>

<details>
<summary><b>Screenshot editor</b></summary>

| Key | Tool | | Key | Action |
|---|---|---|---|---|
| `V` | Select / move | | `1`–`8` | Colour |
| `A` | Arrow | | `[` / `]` | Smaller / larger |
| `L` | Line | | `Delete` | Remove the selected item |
| `R` | Rectangle | | `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `E` | Ellipse | | `Enter` / `Ctrl+C` | Copy (and close) |
| `P` | Pen | | `Ctrl+S` / `Ctrl+Shift+S` | Save / save as |
| `H` | Highlighter | | `Ctrl+P` | Pin on top |
| `T` | Text | | `Ctrl+T` | Copy text |
| `N` | Numbered step | | `Ctrl+Shift+C` | Save and copy the file path |
| `B` | Blur | | `Ctrl+scroll`, `Ctrl+0`, `Ctrl+1` | Zoom, fit, 100% |
| `S` | Spotlight | | `Space`+drag | Pan |
| `M` | Magnifier | | `Tab` | Move through the toolbar |
| `C` | Crop | | | |

Hold `Shift` while drawing to keep lines at 45° and shapes square. The colour button also sets
the size and style of the current tool, or of the selected item.
</details>

<details>
<summary><b>Recording</b></summary>

- With **Record video** chosen, the capture bar and the countdown card have webcam, system sound
  and microphone switches. Your choices are remembered.
- A frame marks the area and a small bar shows the time with webcam, sound, pause and stop
  buttons. Neither is recorded. The webcam also shows a live preview where its bubble will be.
- Stop with the bar, the tray menu or `Ctrl+Alt+R`. Recordings go to `Videos\Screen Recordings`
  and open in the video editor (both can be changed in Settings).
</details>

<details>
<summary><b>Video editor</b></summary>

| Key | Action |
|---|---|
| `Space` | Play / pause (with sound) |
| `←` / `→`, `Shift+←` / `Shift+→` | Step one frame, one second |
| `S` | Split at the playhead |
| `Delete` | Delete the selected part or item |
| `V` `T` `A` `R` `P` `H` `N` `L` `B` `Z` `C` | Select, text, arrow, box, pen, highlighter, step, spotlight, blur, zoom, crop |
| `M` | Mute |
| `Ctrl+scroll` over the timeline, `Ctrl+=` / `Ctrl+-`, `Ctrl+0` | Zoom the timeline, fit |
| `Ctrl+E` | Export MP4 |

Drag the ends of a part to trim it. Items you add show for 3 seconds from the playhead; drag the
ends of their bars under the timeline to change that. GIFs are exported at up to 960 px wide
and 15 fps.
</details>

<details>
<summary><b>Pinned captures</b></summary>

Drag to move, scroll to zoom, `Ctrl+scroll` for transparency, double-click or `Esc` to close,
right-click for more.
</details>

## Settings and files

**Settings…** in the tray menu covers shortcuts, what happens after a capture, folders, image
format, frame rate, recording options, theme, starting with Windows and update checks. Changes
apply immediately and are stored in `settings.ini` next to `Snip.exe`.

Also next to the settings:
- `history`: recent captures, listed under **Recent captures** in the tray menu.
- `snip.log`: a small log for troubleshooting. When it reaches 512 KB it's renamed to
  `snip.old.log` (replacing the previous one), so it never takes more than about 1 MB.

## Privacy and security

- **Network:** only GitHub, only to check for and download Snip's own updates.
- **Hotkeys** use `RegisterHotKey`; Snip never sees your other keystrokes.
- **No elevation:** the manifest requests `asInvoker`.
- **Startup** is off unless you turn it on (one value under `HKCU\...\Run`).
- **Screen capture** windows of Snip's own (the countdown, recording bar and frame) are excluded
  from capture, so they don't end up in your images.

## Building

Requires Rust (MSVC toolchain) and the Visual Studio C++ build tools.

```
cargo build --release
```

The exe is `target/release/Snip.exe`. Tests run with `cargo test`. Every push is built and
tested on GitHub Actions; releasing is described in [DISTRIBUTING.md](DISTRIBUTING.md).

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org) (once the project is accepted; see
[SIGNING.md](SIGNING.md)).

- Committers, reviewers and approvers: [Tom Wray](https://github.com/tom-wray)
- Privacy: this program will not transfer any information to other networked systems unless
  specifically requested by the user or the person installing or operating it.

## License

[MIT](LICENSE) © 2026 Tom Wray
