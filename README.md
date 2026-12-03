# Snip

A fast, lightweight screenshot tool for Windows 10 and 11, written in Rust.

- **Fast.** Snip waits in the notification area and opens a frozen-screen overlay as soon as you press the hotkey.
- **Small.** A single exe that needs no runtime and no installer, and draws with Direct2D.
- **Offline.** It never uploads anything. The only network use is checking GitHub for updates, and that only happens when you ask or turn on the daily check.
- **No admin rights.** It runs as your normal user.
- **Multiple monitors.** It handles screens with different scaling, and a selection can span them. HDR screens are captured with correct brightness.

## Shortcuts

| Hotkey | Action |
|---|---|
| `PrtSc` | Capture an area. Drag to select an area, click a window, or click empty desktop for that screen |
| `Shift+PrtSc` | Capture the screen under the cursor straight away |
| `Alt+PrtSc` | Capture a window |
| `Ctrl+PrtSc` | Copy text from the screen (OCR) |
| `Ctrl+Shift+PrtSc` | Pick a colour (copies the hex code) |
| `Ctrl+Alt+PrtSc` | Scrolling capture |
| `Ctrl+Alt+R` | Record the screen to MP4 (press again to stop) |

Clicking the tray icon also captures an area. Right-click it for timed capture, recent captures, **Settings…**, the shortcut list and more. All shortcuts can be changed in Settings: click a shortcut and press the new keys.

> Windows 11 sends `PrtSc` to its own Snipping Tool by default. On first run Snip offers to switch that off; you can change it back any time with **Print Screen opens Snip** in the tray menu. If the Snipping Tool still opens afterwards, sign out and back in once.

### In the overlay

- `R` Rectangle, `F` Freeform, `W` Window, `S` Screen, `A` all screens.
- The dropdown next to the mode buttons switches the capture type (screenshot, record video, copy text, pick a colour, scrolling capture) and sets a 3, 5 or 10 second timer. With a timer on, choose the area first, then get the screen ready (open a menu, hover a button); a countdown shows next to the area and it's captured live when it reaches zero. `X` (screenshot), `V` (video), `T` (text), `P` (colour) and `L` (scrolling) switch the type too.
- **Adjusting the area.** Hold `Shift` as you let go of the mouse to adjust the area before capturing: drag its edges or middle, use the arrow keys to move it (`Shift` for 10 px, `Ctrl` to resize), then press `Enter`, double-click it or click **Capture**. `Esc` starts again. Settings → *Adjust the area before capturing* makes this the default, and `Shift` then captures straight away.
- Hold `Ctrl` while finishing a selection (releasing the drag or clicking a window or screen) to just copy it to the clipboard without opening the editor.
- Arrow keys move the cursor by one pixel.
- `C` copies the colour under the cursor and `M` turns the magnifier on or off.
- `Esc` or right-click cancels.

### In the editor

**Tools**

| Key | Tool |
|---|---|
| `V` | Select / move |
| `A` | Arrow |
| `L` | Line |
| `R` | Rectangle |
| `E` | Ellipse |
| `P` | Pen |
| `H` | Highlighter |
| `T` | Text |
| `N` | Numbered step |
| `B` | Blur |
| `S` | Spotlight (darkens everything outside the area) |
| `M` | Magnifier (a round lens showing a detail at 2×) |
| `C` | Crop |

Hold `Shift` to keep lines at 45° steps and rectangles or ellipses square.

The colour button also sets the size and the style of the current tool: outline, tinted or solid shapes; normal, double-headed or open arrows; solid, dashed or dotted lines; and outlined, labelled or plain text. With the select tool, changes apply to the selected annotation.

**Style and editing**

| Key | Action |
|---|---|
| `1`–`8` | Choose a colour |
| `[` / `]` | Smaller / larger (four sizes) |
| `Delete` | Remove the selected annotation |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |

**Output**

| Key | Action |
|---|---|
| `Enter` or `Ctrl+C` | Copy (and close) |
| `Ctrl+S` | Save |
| `Ctrl+Shift+S` | Save as |
| `Ctrl+P` | Pin on top of other windows |
| `Ctrl+T` | Copy text from the whole image. The text button also lets you drag over just part of it |
| `Ctrl+Shift+C` | Save and copy the file's path |

**View**

| Key | Action |
|---|---|
| `Ctrl+scroll` | Zoom |
| `Ctrl+0` | Fit the image to the window |
| `Ctrl+1` | Zoom to 100% |
| `Space`+drag or middle-drag | Pan |

`Tab` and `Shift+Tab` move through the toolbar buttons; `Enter` or `Space` presses the highlighted one.

### Recording

Choose **Record video** in the overlay dropdown or the tray menu, or press `Ctrl+Alt+R`, then select an area, a window or a screen.

- **Before you start.** With *Record video* chosen, the capture toolbar has webcam, system sound and microphone switches, and the countdown card has them too, so you can set them up before anything is recorded. Your choices are remembered.
- **Countdown.** A 3-2-1 card appears in the middle of the area before recording starts (turn it off in Settings). Esc or a click on the number cancels.
- **While recording.** A frame marks the area. A small bar shows the time, with buttons for the webcam, system sound, microphone, pause and stop. The frame and bar aren't recorded.
- **Clicks.** Mouse clicks show as a brief yellow ripple, so viewers can see what you clicked. Turn it off in Settings.
- **Windows that move.** When you record a window you clicked on, the recording follows it if you drag it somewhere else.
- **Webcam.** The camera button adds your webcam as a round bubble in the bottom-right corner of the recording, and shows a live preview in that same spot so you can see it's on. If the camera can't be opened (for example because camera access is off in Windows privacy settings), Snip says so. It can be on by default in Settings.
- **Audio.** The sound buttons can be switched during the recording, and Snip remembers your choice. System sound starts on and the microphone starts off.
- **Stopping.** Use the bar, the tray menu or `Ctrl+Alt+R`.
- **The file.** Recordings are saved as MP4 (H.264 video, AAC audio) to `Videos\Screen Recordings`. Snip uses the PC's hardware encoder when there is one, and DXGI Desktop Duplication when the area is on a single screen. You can change the folder and the frame rate in the settings.
- **Editing.** The video editor opens when you stop. You can turn that off with `edit_after_record`.

### Video editor

Opens after a recording, or with **Open image or video…** in the tray menu.

- **Timeline.**
  - Click or drag the ruler to move the playhead, then press `Space` to play.
  - Drag the ends of a part to trim it.
  - `S` splits at the playhead. Select a part and press `Delete` to cut it out.
  - The speed button sets each part's speed, from 0.5× to 4×.
- **Zooming the timeline.** `Ctrl+scroll` over the timeline zooms in for precise cuts and scrolling moves it. `Ctrl+=` / `Ctrl+-` zoom too, and `Ctrl+0` fits the whole video again.
- **On the video.** Text, arrows, boxes, pen, highlighter, numbered steps, spotlights, blur and zoom-ins start at the playhead and show for 3 seconds. Each one gets a bar under the timeline: drag its ends to change when it shows, or drag the middle to move it. Blur covers the whole video unless you shorten it.
- **Crop.** Draw the area to keep. Zoom-ins ease in and out smoothly.
- **Audio.** Mute the audio with the speaker button or `M`.
- **Export.** Export to MP4 (`Ctrl+E`), or to an animated GIF of up to 960 px wide at 15 fps. Exports run in the background and you can cancel them.

The preview plays with sound, with cuts, speed changes and muting applied.

### Pinned captures

- Drag to move.
- Scroll to zoom, and `Ctrl+scroll` to change the transparency.
- Double-click or press `Esc` to close.
- Right-click for copy, save and opacity.

## Installing and updating

Download `Snip.exe` from the [Releases page](https://github.com/tom-wray/my-snipping-tool/releases) and run it. It offers to install itself:

- **Where it goes.** It copies itself to `%LOCALAPPDATA%\Programs\Snip`, adds a Start menu shortcut and registers an entry in **Settings → Apps**. No admin rights are needed.
- **Uninstalling.** Use **Settings → Apps** like any other app. This removes Snip, its settings and its capture history; screenshots you saved are kept.
- **Not installing.** Choose *No* to run Snip from wherever it is. You can install it later from the tray menu.
- **Updating.** **Check for updates…** in the tray menu downloads the newest release, checks its SHA-256, swaps the exe and restarts Snip. Turn on **Check for updates daily** to get a notice when there's a new version; it's off by default.

The update check is the only part of Snip that uses the network. It only contacts `api.github.com` and GitHub's download servers, only when you ask or have turned on the daily check, and it uses the Windows proxy settings.

## Settings

Open **Settings…** from the tray menu. Changes apply straight away. You can:

- change any shortcut by clicking it and pressing the new keys (`Backspace` turns it off)
- choose whether a capture opens the editor or only copies, and whether to adjust the area first
- set the screenshots and recordings folders, the image format and the frame rate
- turn click ripples, window following and the webcam bubble on or off
- choose the theme, start with Windows, the daily update check, and whether Print Screen opens Snip

Everything is stored in `settings.ini` next to `Snip.exe`, which you can also edit by hand.

**Troubleshooting.** Snip writes a small log (`snip.log`, next to the settings) that records things like startup, how quickly the overlay appeared, recordings and errors. It never grows past 512 KB: the older half is kept as `snip.old.log` and anything before that is deleted. **Open log file** is in the tray menu and in Settings.

Every capture is also kept in a `history` folder; the number of captures kept is set in `settings.ini`. Open them from **Recent captures** in the tray menu.

## Building

```bash
cargo build --release
```

This produces `target/release/Snip.exe`. Every push is also built on GitHub Actions, and the exe can be downloaded from the run's **Artifacts**.

## Security notes

Things to know if you run Snip on a managed work laptop:

- **Network access only for updates.** Snip only contacts GitHub, and only to check for and download its own updates: when you choose *Check for updates*, or once a day if you turn that on. Everything else stays on your PC.
- **Standard hotkeys.** Global shortcuts use `RegisterHotKey`. Snip does not install a keyboard hook, so it never sees your other keystrokes.
- **No elevation.** The manifest asks for `asInvoker`, so Snip never requests admin rights.
- **Startup is opt-in.** "Start with Windows" is off until you turn it on. It writes a single entry to `HKCU\...\Run`.
- **Unsigned exe.** SmartScreen may warn on the first run: choose *More info → Run anyway*.

## Releases

Download the latest `Snip.exe` from the [Releases page](https://github.com/tom-wray/my-snipping-tool/releases/latest).

To publish a new version, bump `version` in `Cargo.toml` and push to the default branch. The
build workflow notices there is no release for that version yet, creates one (tag `v<version>`)
and attaches `Snip.exe` and its SHA-256 checksum.
