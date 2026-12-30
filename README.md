# Notch

A small native notch for Windows, written in Rust. Rest the mouse at the top centre of the screen
for 1.5 seconds and it comes down over whatever app is in front.

### [Download for Windows](https://github.com/Sarvesh-S-25/notch-x/releases/latest/download/Notch-Setup.exe)

Free, for Windows 10 and 11. Or take the [version without an installer](https://github.com/Sarvesh-S-25/notch-x/releases/latest/download/Notch-portable.zip), or try it first on
the [website](https://notch-x-flame.vercel.app), where you can click through its pages.

![The Home page of the notch: the song that is playing, volume, brightness and a calendar](site/shots/home.webp)

## See it in use

[![The how-to video: rest your mouse at the top](site/poster.jpg)](https://notch-x-flame.vercel.app/#video)

[Watch the how-to video](https://notch-x-flame.vercel.app/#video) (86 seconds), or
[download it](https://github.com/Sarvesh-S-25/notch-x/releases/download/v1.1.0/How-to-use-Notch.mp4).

| Projects | Shelf |
| --- | --- |
| ![Blocks with a status symbol for each project](site/shots/projects.webp) | ![Three photos waiting on the shelf](site/shots/shelf.webp) |
| **Search** | **Phone** |
| ![Search working out 18% of 2400](site/shots/search.webp) | ![A code to scan with the phone](site/shots/phone.webp) |
| **Files** | |
| ![Looking through a folder](site/shots/files.webp) | |
| **AI agents** | **Tools** |
| ![Claude Code and Codex at work](site/shots/agents.webp) | ![Screenshot, copy text, pick colour, draw, record](site/shots/tools.webp) |

The names, files and messages in the pictures are examples.

## The small notch

![The small notch while a song plays: its cover on the left, moving bars on the right](site/shots/small.webp)

While it is closed, a small black notch floats just below the top edge, like the one on an iPhone. With music it shows the
cover and moving bars; with a timer, a recording or files from the phone, how far they are. Click it, or rest the mouse on it, and it opens.
It hides in full screen and while you take a screenshot. To switch it off, right-click it and untick **Always show the small notch**, or
choose **Off** or **If busy** in Settings.

## Install

1. Download **Notch-Setup.exe** from the [latest release](https://github.com/Sarvesh-S-25/notch-x/releases/latest).
2. Open it and press **Install**. It takes a second or two and needs no administrator.

The installer isn't signed, because a certificate costs money every year. Windows may therefore say "Windows
protected your PC": press **More info**, then **Run anyway**. `SHA256.txt` in the release has the fingerprint, if
you want to compare: `Get-FileHash Notch-Setup.exe`.

Needs Windows 10 version 1809 or newer, 64-bit. It keeps itself up to date (see Updates); settings and notes stay. To
remove it: Windows Settings, Apps, Notch, Uninstall. That also takes its hooks out of your AI agents' settings
and deletes the speech model. Notes and settings stay unless you say otherwise.

`Notch-portable.zip` is the same without an installer: unpack it anywhere and run `Notch.exe`. For scripts there
is `Notch-Setup.exe --quiet`, with `--no-autostart`, `--no-desktop` and `--no-open`.

## Use it

| Page | What it does |
| --- | --- |
| Home | Now playing with cover, seek, shuffle, repeat and synced lyrics. Volume, brightness, calendar, weather |
| Shelf | Drop files in, drag them out, convert them. Stays after a restart |
| Files | A small file explorer. Click a folder to go in and a file to open it, drag things out, or press **+** to put them on the shelf |
| Tools | Screenshot, full screen, copy text from the screen, pick a colour, draw, keep awake, dark mode, microphone, lock, record |
| Clipboard | Text, links, files and pictures you copied. Pin what you need |
| Timer | Timer, pomodoro, stopwatch |
| Notes | A note that saves itself, and tasks |
| Projects | A block for each thing you work on, with a status symbol (idea, working, stuck, paused, done) and its own notes. Click the symbol to change it, the block to write |
| System | Processor, memory, network, disk. Task manager: apps grouped with all their processes, pick some and close or end them. Volume per app. Click the disk to see what fills it |
| Agents | What Claude Code, Codex, Gemini and Antigravity are doing, and which one is waiting for you. Allow or deny what Claude Code and Codex ask for |
| Speak | The microphone in the top bar. What you say is written down and copied |
| Phone | The phone in the top bar. Photos, files, links and text from an iPhone or any other phone |
| Search | Apps, files, folders, words inside documents, sums, units, currency, timers, web, and quick questions to Claude or Codex |
| Settings | Hover time, live wallpaper, accent, what may pop up |

| Shortcut | |
| --- | --- |
| Alt+Space | Search |
| Ctrl+Alt+N | Open the notch |
| Ctrl+Alt+S / T / C / D | Screenshot / copy text / colour / draw |
| Ctrl+Alt+V / F | Clipboard / shelf |
| Ctrl+Alt+M | Start and stop speech to text, from any app |

Right-click any text in the notch to copy it.

Weather: type `weather london` in search once.

## Convert

Pictures, PDF, ICO and ZIP work on their own. Video and sound use `ffmpeg` if it is installed
(`winget install ffmpeg`), otherwise Windows' own encoder with fewer formats. WebP and screen
recording need `ffmpeg`. Documents, sheets and slides use Microsoft Office.

## AI agents

On the Agents page, press **Connect** next to an agent. That adds a hook to its own settings file, next to
any hooks you already have, and keeps a copy of the file as it was. Press again to take it out.
From then on the notch comes down when an agent finishes, asks something, needs permission or stops with
an error. Click it to jump to that window. Nothing pops up for a window you are already looking at.

- **Codex** asks once whether it may run new hooks: type `/hooks` in Codex and allow it.
- **Antigravity** has no hook for permission prompts, so those can't be announced.
- **Gemini CLI**: Google no longer lets personal accounts sign in. The hook follows Google's documentation
  but could not be tried.
- **Anything else** can report by itself: `notch.exe --agent NAME STATE TEXT`, where STATE is
  `working`, `asks`, `finished`, `failed` or `gone`.

**Allow and Deny.** When Claude Code or Codex asks for permission, the whole command is shown with two
buttons. The answer counts once, for that command only. Its own window asks as well; whoever answers first
decides. There are no buttons when a command is too long to be shown in full, contains invisible
characters, or when several files are patched at once: then it is only asked in the agent's window. After
45 seconds, or when the notch isn't running, the agent goes on asking by itself. A connection made with an
older version shows **Update** on the Agents page; one click brings the buttons.

## Quick questions

Search, **Ask AI**: a short answer inside the notch, from the Claude Code or Codex you are signed in to. It
may search the web but can't read files or run anything. Questions count towards that plan's limits.

## Speech to text

Press the microphone or Ctrl+Alt+M, speak, and press again. The text is on the clipboard, and can be
copied, added to the notes or continued. It understands about 100 languages and works without the internet:
nothing you say leaves the PC. The first time it downloads the speech model (264 MB, checked against its
fingerprint). While you dictate, `notch-voice.exe` needs up to about 650 MB of memory; it ends when you stop.
It needs a processor with AVX2, which is any PC since about 2013.

## From your phone

Press the phone in the top bar, then **Turn on**. Windows asks once whether Notch may change something: that is a
firewall rule that lets devices on your own network reach it, and only those. Phone and PC have to be on the same Wi-Fi.
The iPhone's own hotspot works too.

- **Without an app:** scan the code with the phone's camera. A page opens where you pick photos or files, or paste text.
  Add it to the Home Screen or the bookmarks and you needn't scan again, as long as the PC keeps its address.
- **From the Share menu:** install the free [LocalSend](https://localsend.org) app on the phone. In any app press
  Share, LocalSend, and pick your PC. The notch asks: **Accept**, **Decline**, or **Always** for a phone that is yours.

Files land in `Downloads\From phone` and on the shelf. Text and links are on the clipboard at once.

Apple keeps AirDrop and Bluetooth file transfer to its own devices, so neither can be had on a Windows PC without
extra hardware. Wi-Fi is much faster than Bluetooth anyway.

What LocalSend sends is encrypted. The page in the browser isn't, because browsers refuse certificates that no
authority has signed: others on the same Wi-Fi could read along, so use LocalSend on networks that aren't yours. The
code contains a secret key; whoever has it, and is on your network, can send without being asked about.
Uninstalling leaves the firewall rule "Notch phone" behind. It lets nothing in once the program is gone.

## Disk

Click the disk on the System page. The biggest folders and files come first; click a folder to go in. Things in
your own folders can be moved to the Recycle Bin with two clicks. Nothing of Windows, of programs, or in
OneDrive has that button.

If [Atlas](https://atlasnative.com), the Rust file manager, is installed, folders open there instead of in Explorer.
Search for "open folders" to switch that. Atlas is a separate program and no part of this one.

## Files and documents

Search has a row of buttons: **Files** and **Folders** look for names on all drives, **Documents** looks
inside Word, PowerPoint, Excel, PDF and text files. Add a kind to narrow it down: `invoice pdf`. It uses
Windows' own index where there is one and reads your folders directly where there isn't.

The text itself comes from the filters Windows and Office bring along. They miss the cells of spreadsheets
that some export tools write in their own way, and scanned PDFs without text. Their names are found anyway.

## Live wallpaper

Settings, **Moving wallpaper**: a video, a GIF or several pictures. It loops behind the desktop icons, and pauses
while something covers it, while the PC is locked and on battery saver. Windows decodes it on the graphics
chip. Large or sideways videos are converted once. Only formats Windows can't read need `ffmpeg`.

## Updates

Twice a day the notch asks GitHub whether there is a newer release. If so, it downloads the installer, compares it with
the fingerprint GitHub gives for it, and installs it once nobody has touched the PC for 15 minutes and nothing is
going on: no timer, recording, transfer or working agent. It restarts by itself; only copies you haven't pinned are gone from the
clipboard history, as after any restart. Settings, **Automatic updates** switches it off, and the button there checks or
installs at once. A copy from the zip can't replace itself, so it only says that there is something new.

## Memory

The notch draws in software instead of through the GPU, because a graphics device alone costs
30 to 60 MB. Everything heavy (screenshots, text recognition, conversion, thumbnails) runs as a
second, short-lived `notch.exe` that ends when the job is done. So does counting the disk, searching the
drives, listing a folder and listening to the microphone. Listening for phones is a process of about 2 MB, only there while that is
turned on. The live wallpaper is a separate process as
well, and only exists while a wallpaper is on.

## Privacy

Clipboard history stays in memory; only pinned items are written to disk. Copies that password
managers mark as private are skipped. The only network requests are lyrics (lrclib.net, after you
press the lyrics button), currency (frankfurter.dev, when you ask for a conversion), weather
(open-meteo.com, after you set a city), updates (github.com, unless you switch them off), the speech model (huggingface.co, once, when you press Download)
and quick questions, which go to Anthropic or OpenAI through their own programs. Settings and files live in
`%LOCALAPPDATA%\Notch`. What a phone sends comes straight over your own network and never leaves it.

## Build

    powershell -ExecutionPolicy Bypass -File build.ps1    # everything, into dist\
    cargo test                                            # here and in voice\

There are three programs: the notch (here), speech to text (`voice`) and the installer (`setup`), which packs the
other two and is built last. You need Rust and the Visual Studio build tools for C++.

`--features dev` adds test hooks (a simulated mouse, frame timings). Leave it out of real builds.

The website is the `site` folder: plain files, no build step. `vercel deploy --prod` from there puts it online.

## Credits

Written from scratch, with two Apple Music findings taken from MIT-licensed projects:
[PixelPerch](https://github.com/Rover1218/PixelPerch) (artist and album arrive in one field) and
[xiaotang-daozai](https://github.com/Renly1994/xiaotang-daozai) (seeking through the app's own
slider). Ideas also came from Fenn, venu, dynamic-island-windows, DynamicWinNotch, boring.notch
and Atoll. No code was copied from the GPL projects among them.

Files from phones use the open [LocalSend protocol](https://github.com/localsend/protocol), written anew here, with
`rustls`, `ring` and `rcgen` for the encryption (MIT, Apache-2.0 or ISC) and `qrcodegen` (MIT).

Uses the `windows` crate (MIT or Apache-2.0) and `miniz_oxide` (MIT, Zlib or Apache-2.0). Speech to text uses
[candle](https://github.com/huggingface/candle) (MIT or Apache-2.0) and OpenAI's Whisper "small" model in the packing of
[whisper.cpp](https://github.com/ggml-org/whisper.cpp) (both MIT).
Website and video: music "Happy Beats / Business Moves Vol. 11" by Sascha Ende, [ende.app](https://ende.app), CC BY 4.0; photos
from Unsplash; fonts League Gothic and Outfit (SIL Open Font License).

MIT licence, see `LICENSE`.
