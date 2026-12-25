<p align="center">
  <img src="branding/tdt-app-icon.png" alt="The TDT orb" width="120">
</p>

<h1 align="center">TDT (Talk Don't Type)</h1>

<p align="center">
  <b>Offline dictation for Windows, macOS, and Linux.</b> Press a key, speak, and get text on your computer.<br>
  No cloud, no account, no audio leaves your computer.
</p>

<p align="center">
  <a href="https://github.com/Hi9841/tdt/releases/latest"><b>Download TDT-Setup.exe</b></a>
  ·
  <a href="https://github.com/Hi9841/trit">Trit speech engine</a>
  ·
  <a href="https://hi9841.github.io/trit/benchmarks/">Benchmarks</a>
  ·
  <a href="#license">License</a>
</p>

<p align="center">
  <img src="docs/images/architecture.png" alt="TDT architecture: the hotkey starts the recorder, Trit transcribes the audio, cleanup applies the dictionary, and auto-paste types the text into your app. The network is used only for the model download and updates." width="920">
</p>

## Why TDT

- **Private.** TDT records and transcribes on your computer. It uses the
  network only to download a model and to look for updates.
- **Offline models.** [Trit](https://github.com/Hi9841/trit), TDT's Rust
  speech engine, runs Parakeet TDT v3 INT8 and Parakeet Unified English
  on your computer.
- **Small.** TDT-Setup.exe is about 8 MB. It needs no admin rights and no
  Python.

## Install

### Windows

1. Download `TDT-Setup.exe` from the
   [latest release](https://github.com/Hi9841/tdt/releases/latest) and run it.
   Setup installs TDT for the current user and opens it.
2. In **Settings > Speech model**, download **Parakeet TDT v3 INT8** or **Parakeet Unified English**.

To uninstall, use Windows Settings > Apps. Your models and your dictionary
stay.

### macOS

For Apple Silicon Macs running macOS 13 or later:

1. Download `TDT-*-macos-arm64.dmg` (or `.zip`) from the
   [latest release](https://github.com/Hi9841/tdt/releases/latest) and move
   **TDT.app** into **Applications**.
2. Because this build is ad-hoc signed and not notarized, macOS may block the
   first launch. Open **System Settings > Privacy & Security** and click
   **Open Anyway**, or run `xattr -cr /Applications/TDT.app`.
3. Allow **Microphone**, **Input Monitoring**, and **Accessibility** access for
   **TDT.app** when prompted. In **Settings > Speech model**, download a model.

### Linux

Download the package for your x86-64 distro from the GitHub release that includes Linux assets:

| Distro | Install |
|---|---|
| Ubuntu 24.04 LTS or newer, Debian 13 or newer | `sudo apt install ./tdt_*_amd64.deb` |
| Fedora | `sudo dnf install ./tdt-*.x86_64.rpm` |
| Arch and Omarchy | `sudo pacman -U ./tdt-*-x86_64.pkg.tar.zst` |

On other x86-64 distros with glibc 2.39 or newer, extract the `linux-x86_64.tar.gz`
archive and run its `usr/bin/tdt` from a terminal. The archive doesn't install
system dependencies or a launcher.

Open **TDT** from your app launcher. In Settings, download a speech model. Keep
TDT open while you dictate. Linux copies each transcript to your clipboard;
paste it yourself into the destination app. Under **Settings > App > Updates**,
TDT checks for updates automatically (or select **Check for updates**).
**Update now** downloads the verified package for your install (RPM, DEB, Arch,
or portable archive), installs it, and restarts TDT. When no supported package
installer is available, **Get packages** opens the release downloads.

To launch TDT automatically when you sign in, turn on **Settings > App >
Start on sign-in**. This works with packaged and portable installs on desktops
that support XDG autostart, such as Fedora Workstation. If you move a portable
install, turn the setting on again from its new location.

Open **TDT Settings > Dictation > Shortcut** to set your shortcut directly
inside TDT. On GNOME (such as Fedora Workstation and Ubuntu), press your keys
inside TDT to save the custom shortcut immediately. On desktops that use the
global shortcuts portal (such as KDE Plasma and Hyprland), choose your keys in
the desktop dialog; tap to toggle or hold to talk. If your desktop does not
support either, add a custom keyboard shortcut in your system settings that runs
`/usr/bin/tdt --toggle` (or the full path to `tdt` for the portable archive).

For hold-to-talk on Hyprland/Omarchy,
use an unused shortcut in `~/.config/hypr/bindings.conf`, for example:

```ini
bind = SUPER SHIFT, D, exec, /usr/bin/tdt --start
bindr = SUPER SHIFT, D, exec, /usr/bin/tdt --stop
```

Release `D` before releasing the modifiers, or use the toggle shortcut instead.
TDT needs a working ALSA default input and Vulkan driver. If your desktop uses
PipeWire but TDT can't open the default microphone, install the distro's
`pipewire-alsa` package and retry. On Wayland, clipboard access uses the data
control protocol when available and XWayland otherwise. Keep XWayland enabled
if your compositor doesn't provide data control. TDT logs to
`~/.local/share/tdt/tdt.log` by default. To uninstall, remove `tdt` with your
package manager. Your models and dictionary stay in your data directory.

## Use

The shortcuts and automatic insertion in this section apply to Windows.

<p align="center">
  <img src="docs/images/app/usage-example.png" alt="Hold Ctrl+; and speak; Trit transcribes on your computer; the text is typed into your app and the pill shows Pasted" width="920">
</p>

| Action | How |
|---|---|
| Start and stop a recording | Tap `Ctrl + ;` once to start and once to stop. |
| Record while you hold the key | Hold `Ctrl + ;`, speak, and release. |
| Change the shortcut | Settings > **Shortcut** > **Change**, then press the new keys or a side mouse button. |
| Open Stats and Settings | Click the tray icon. |

TDT pastes the text into the window that had focus, in one piece at any
length, and leaves it on the clipboard. A recording can be up to 120 seconds long. If the text does not
appear, press Ctrl+V; the pill tells you why. For example, Windows does not
let TDT type into an app that runs as administrator.

While you talk, the pill shows your last words, with a new read about 12 times a second. A word
can still change as Trit hears more. The text that TDT types always comes from a read of your
whole recording, so it does not depend on the speed of your computer.

When you correct yourself, TDT writes what you meant: "I want pizza for lunch, wait, no,
I want tacos." becomes "I want tacos for lunch." A small model of TDT's own marks the
words that you took back. It cannot write a word, so the text has only words that you said,
and History keeps the original under **Show more**. See
[desktop/corrector](desktop/corrector/README.md).

The time on the pill and in History is the wait you feel: from the moment you
ask to stop (you release a hold, or press the key for a tap) until the text is
in your app. **Stats** shows your typical wait and how long Trit takes to transcribe your
speech, both measured on your last dictations. `%LOCALAPPDATA%\TDT\tdt.log` splits each
wait into three parts: the end of your last word, the model, and the delivery.

| Ready | Listening | Transcribing, when it takes longer | Pasted |
|:---:|:---:|:---:|:---:|
| <img src="docs/images/app/pill-idle.png" alt="The pill, ready" height="11"> | <img src="docs/images/app/pill-listening.png" alt="The pill while you speak, with the sound level and the words so far" height="36"> | <img src="docs/images/app/pill-transcribing.png" alt="The pill while Trit transcribes" height="14"> | <img src="docs/images/app/pill-pasted.png" alt="The pill after the text is typed, with the time from the stop to the text" height="36"> |

<p align="center">
  <img src="docs/images/app/panel-history.png" alt="The Stats tab: your typical wait and the read time of your last dictations, the totals of all, and the recent transcripts" width="400">
  &nbsp;
  <img src="docs/images/app/panel-settings.png" alt="The Settings tab: shortcut, auto-paste, filler words, model, dictionary, startup, and updates" width="400">
</p>

## Settings

| Setting | What it does |
|---|---|
| Speech model | Choose **Parakeet TDT v3 INT8** (2.51 GB, desktop default) or **Parakeet Unified English** (731 MB). A check mark shows the active model. |
| Use GPU | Run the selected model on the GPU. The model files and precision stay the same when you switch devices. |
| Show words while you talk | Shows the words on the pill as you say them. On by default. |
| Fix self-corrections | Leaves out the words that you take back ("Friday, no wait, Thursday"). On by default. |
| Use dictionary | Apply your saved terms. With terms, Trit writes the text of Parakeet v3 on the CPU instead of on an NVIDIA GPU, which takes a little longer. Your dictionary file stays intact when you turn this off. |
| Remove filler words | Removes "um", "uh", "erm", and "hmm". Words that can carry meaning, such as "like", stay. On by default. |
| Saved terms | Edit the names and terms in your [dictionary](#dictionary). |
| Start with Windows | Opens TDT when you sign in. |
| Check for updates automatically | Looks for a new release at start and every hour. **Update now** downloads, verifies, and installs the new package (or opens the release downloads if no supported installer is present). |

## Dictionary

Select **Edit** next to **Saved terms** in Settings. TDT opens
`%LOCALAPPDATA%\TDT\dictionary.txt`. Write one word or name on each line,
spelled the way you want it, and save. The next dictation uses it.

TDT replaces words that are spelled close to a term ("Perakeet", "wire
shark") only when the audio supports the term, so "the mayor" stays "the
mayor" when Maor is in the dictionary. With the names in the dictionary, TDT
writes 31 of 37 names in our test sentences correctly; without them, 11.

## Benchmarks

The same models on Trit and on the other CPU runtimes, with the same 456
clips. AMD Ryzen 9 7950X3D, Windows 11.

<p align="center">
  <img src="https://raw.githubusercontent.com/Hi9841/trit/main/docs/images/errors.svg" alt="Word errors on 456 clips: Trit against the most accurate other runtime, per model" width="760">
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/Hi9841/trit/main/docs/images/speed.svg" alt="Median time per clip: Trit against the fastest other runtime, per model" width="760">
</p>

For each model, Trit makes the fewest errors or ties for the fewest, and it
has the shortest time per clip. The full tables and the method are in
[Trit's engine comparison](https://github.com/Hi9841/trit/blob/main/docs/engine-comparison.md).

## Build from source

You need Rust stable. On Linux, install the build dependencies listed in
`.github/workflows/linux.yml`, and build with
`cargo build --locked --release --manifest-path desktop/Cargo.toml --bin TDT`.

```powershell
cargo run --release --bin download-model --manifest-path .\desktop\Cargo.toml
cargo run --release --bin TDT --manifest-path .\desktop\Cargo.toml
```

The checks, the installer build, the release steps, and the layout of the
repository are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

TDT is under the [PolyForm Noncommercial License 1.0.0](LICENSE).
You can use, change, and share it for any noncommercial purpose. You cannot
sell it or use it to make money. Versions 0.3.2 and older were released
under Apache-2.0 and stay under that license.

Trit uses the [MIT License](https://github.com/Hi9841/trit/blob/v0.30.0/LICENSE).
Model weights and third-party code have their own licenses. Read
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) before you share them.
