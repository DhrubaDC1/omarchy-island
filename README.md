<div align="center">

# Tombolo

**Your bar clock, alive.** A dynamic island for [Omarchy](https://omarchy.org), written in Rust.

[![CI](https://github.com/DhrubaDC1/omarchy-island/actions/workflows/ci.yml/badge.svg)](https://github.com/DhrubaDC1/omarchy-island/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/DhrubaDC1/omarchy-island)](https://github.com/DhrubaDC1/omarchy-island/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![The island resting as a clock, then showing music, volume, a recording and a build from a script, in three themes](preview.gif)

</div>

At rest it is just your clock, exactly where the bar has it. When something
happens it grows out of both sides, springs open when you click it, and splits
in two when there are two things to show.

> **tombolo** *(noun)*: a bar of sand that ties an island to the shore.
> This one ties an island to your bar.

## Install

You need Omarchy 4 with the bar at the top. Built and tested on 4.6.

```bash
omarchy plugin add https://github.com/DhrubaDC1/omarchy-island --yes
~/.config/omarchy/plugins/io.github.dhrubadc1.omarchy-island/install.sh
```

The second command builds it on your machine, which takes a minute or so. After
that there is nothing to configure, and it starts with your desktop. Change the
volume to say hello. The command it adds is `omarchy-island`.

## It belongs on the bar

![Widgets beside the clock sliding aside as the island grows](docs/bar.png)

- **It never covers your widgets.** The ones beside the clock slide aside as the
  island grows, and slide back after.
- **It wears your theme.** Colors, font, text size, clock format and "animations
  off" all follow Omarchy, live. Light themes too.
- **It uses what Omarchy has.** Your reminders, your recorder, your calendar, and
  your volume and brightness keys, not copies of them.
- **It stays out of the way.** It is a small process of its own, so if it ever
  crashes your bar doesn't. On the author's desktop it used no measurable CPU at
  rest and about 2% of one core with music playing.

## What it shows

| | On the pill | Click it for |
|---|---|---|
| 🎵 **Now playing** | Cover, and a waveform of the actual sound | Seek, previous, pause, next |
| 🔊 **Volume, brightness, mic** | A level bar or message, over fullscreen windows too | |
| 🔴 **Screen recording** | Time elapsed | Stop |
| ⏰ **Reminders** | Counting down | Cancel |
| 🎙️ **Dictation** | While Voxtype listens | Stop |
| 🎧 **Bluetooth** | Name and battery as a device connects | |
| 🟠 **Microphone in use** | An orange dot, whichever app it is | |
| 🧩 **Your own scripts** | Icon and progress | Text and a button |

Two at once? The second becomes a bubble. Click it to swap them. With nothing
going on, clicking the island opens Omarchy's calendar.

## Put anything in it

One command, from any script, app or hook:

```bash
omarchy-island push build --icon 󰣪 --title "Building" --progress 40
omarchy-island push build --icon 󰅙 --title "Build failed" --urgent --action "Log" xdg-open build.log
omarchy-island clear build
```

Pushing to the same name updates it. `omarchy-island --help` has every option.

<details>
<summary><b>Know when Claude Code needs you</b></summary>

Add this to `~/.claude/settings.json`:

```json
{
  "hooks": {
    "Notification": [{ "hooks": [{ "type": "command", "command": "omarchy-island push claude --icon 󰚩 --title 'Claude needs you'" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "omarchy-island push claude --icon 󰄬 --title 'Claude is done'" }] }],
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "omarchy-island clear claude" }] }]
  }
}
```

</details>

<details>
<summary><b>Open it from the keyboard</b></summary>

Add this to `~/.config/hypr/bindings.lua`:

```lua
o.bind("SUPER + ALT + I", "Island", "omarchy-island toggle")
```

</details>

## Update or remove

```bash
cd ~/.config/omarchy/plugins/io.github.dhrubadc1.omarchy-island

omarchy plugin update io.github.dhrubadc1.omarchy-island && ./install.sh
./uninstall.sh
```

Uninstalling takes the island out of your bar layout and gives Omarchy its own
on-screen display back, unless you had switched that off yourself.

<details>
<summary><b>What the installer does</b></summary>

- Builds the source in this folder and puts the program in `~/.local/bin`. No
  prebuilt binary is downloaded, only the Rust libraries pinned in `Cargo.lock`.
- Adds a user service, `omarchy-island.service`. If you changed that file, the
  installer stops instead of replacing it. `systemctl --user edit omarchy-island`
  keeps your settings apart from it.
- Backs up `~/.config/omarchy/shell.json`, then asks the Omarchy shell to add the
  plugin on both sides of the clock and let it stand in for `omarchy.osd`. The
  installer never writes that file itself. Widgets you have moved stay put.
- Restarts the Omarchy shell after an update, so that it loads the new version.
- Installs `gtk4-layer-shell`, and `rust` if you have no `cargo`, which asks for
  your password. Rust is about 100 MB to download, and you can remove it afterwards.

Everything it does stays on your machine. The one thing it fetches is cover art,
and only from Spotify, YouTube, YouTube Music and Tidal's own image servers.

</details>

## Good to know

- The bar has to be at the top, with the clock in its center.
- Notifications stay in Omarchy's own popups, so you don't see each one twice.
- Volume and brightness only show while the island is running. If they stop:
  `systemctl --user status omarchy-island`

## How it works

About 2,000 lines of Rust and two small QML files. The Rust side draws one island
per monitor with GTK 4, layer-shell and cairo, and waits on events: MPRIS, BlueZ,
systemd, PipeWire and Hyprland. The QML side runs in the Omarchy shell, where it
makes room on the bar and passes on the on-screen display.

```bash
cargo test
./install.sh    # try your change on your own bar
```

`src/sources.rs` is where a new source goes, and `src/view.rs` is how things look
and move. Issues and pull requests are welcome. For a visual bug, a screenshot
and your theme's name help the most.

If the island makes your bar nicer to look at, a ⭐ helps other people find it.

## License

[MIT](LICENSE). Not affiliated with Omarchy or Apple.
