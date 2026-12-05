# HP kiosk laptop setup

Verified on December 5, 2026. The HP laptop (`oldhplaptop`) runs the game menu as `arcade` on Linux virtual terminal `tty1`. The menu writes directly to the Linux framebuffer. The Toshiba CRT is connected to the laptop through an HDMI converter.

## Hardware and access

| Item | Current setup |
| --- | --- |
| Operating system | Arch Linux x86-64, kernel `6.18.60-1-lts` at verification |
| GPU | AMD Radeon R5/R6/R7 (Wani), using `amdgpu` |
| Display | HDMI-A-1, 640×480 at 60 Hz |
| Framebuffer | `/dev/fb0` (`amdgpudrmfb`), 32 bits per pixel, 2,560-byte stride |
| DRM/KMS devices | `/dev/dri/card1` and `/dev/dri/renderD128` at verification |
| Kiosk account | `arcade`, with `video`, `input` and `audio` group membership |
| Remote administration | `ssh root@192.168.1.7` over the laptop's Wi-Fi |
| Diagnostic webcam | `/dev/video0` on the development desktop, pointed at the CRT |

## How it starts

1. The kernel command line requests 640×480 at 60 Hz for both HDMI-A-1 and eDP-1. Before the tty1 login, `kiosk-display-select.service` runs `/usr/local/bin/kiosk-display-select`. With HDMI connected, the script disables the internal panel and selects HDMI audio. Otherwise it selects the internal panel and its audio route.
2. The existing `getty@tty1.service` override autologs in as `arcade`. The user's `~/.bash_profile` runs `/home/arcade/kioskgamemenu/scripts/kiosk-loop.sh` when the login is on tty1.
3. The supervisor starts `/home/arcade/kioskgamemenu/kioskgamemenu` with the adjacent `config.toml` and appends output to `data/kiosk.log`. With the current `kioskMode = false`, Escape exits the menu and stops the supervisor, leaving the login shell available.

## How the menu displays and launches games

The deployed config uses `display.backend = "fbdev"`, `display.overscan_percent = 6`, and `launcher.keepLauncherRunning = true`. The active layout is `mode = "grid"` with two columns and two rows in a 564×424 safe area. The menu reads the framebuffer geometry and pixel format from the kernel, draws to an SDL software surface, and copies each updated frame into the mapped framebuffer. The 6% inset on each edge keeps the menu title, footer and scrollbar within the visible CRT area. The menu uses the Linux console for keyboard input and SDL for controllers, artwork, fonts and audio. The menu runs without X11 or Wayland.

When a game starts, the menu restores the VT and releases its framebuffer mapping. The emulator runs as a child process under `arcade` and chooses its own display backend and geometry. When the emulator exits, the menu reopens the framebuffer. The emulator retains its own display geometry.

## Attract mode

The HP deployment enables `random_all` with a 180-second menu timeout and a
300-second gameplay idle timeout. The existing child-process mode allows the
launcher to supervise demo games. During a demo, `arcade` reads evdev input
through its existing `input` group membership. Keyboard and controller activity
postpone shutdown, and RetroArch's configured exit shortcut continues to work.
See the [configuration reference](README.md#attract-mode).

Run `./scripts/deploy-hp-kiosk.sh root@192.168.1.7 --attract-only` from the
desktop to apply the production settings. The update stages and checks the
binary and config, saves a backup under `/root/kioskgamemenu-before-attract.*`,
and restarts the existing tty1 login. It also updates the existing supervisor
to let the launcher finish shutting down a supervised demo on a kiosk stop.
It updates the known HP MAME wrapper
so supervised demos receive the launcher's shutdown grace period. Manual MAME
launches use the wrapper's existing stop behavior. To roll back, restore the
saved binary, configuration and any scripts present in the backup, and
restart `getty@tty1.service`. The complete pre-attract snapshot is at
`/root/kioskgamemenu-before-attract.fzOsAQ`.

Supervised games receive SIGTERM and have up to five seconds to exit before the
launcher uses SIGKILL. Some emulator builds or cores may fail to save progress
during signal-based shutdown.

## Verification and maintenance

- After a reboot, SSH returned and the supervisor and menu were running as `arcade` on active tty1. The log reported `display ready: fbdev, output (640, 480)`.
- A direct capture from the laptop's framebuffer and a photo from the desktop webcam confirmed the full menu was visible on the CRT after applying the inset.
- A virtual keyboard moved the selection. A virtual Xbox 360 controller launched Top Gear, which appeared on the CRT. The framebuffer menu returned when RetroArch exited. A Logitech Gamepad F310 is also detected by SDL. During the grid update, a virtual keyboard verified all four directions and page scrolling, and a virtual Xbox 360 controller verified bumper paging and game launch. Mixer tracing confirmed successful music looping and playback calls for both effects. Nonzero PCM reached the mixer output and the menu held the HDMI ALSA device. Speaker output was not checked acoustically.
- The deployed configuration check found 14 games with zero problems. All 109 repository tests passed in a serial run after the grid update.
- Attract-mode checks found 16 valid game definitions. With 10-second menu and
  20-second game idle timers, CRT photos and direct captures verified repeated
  game launches and menu restoration. The keyboard, controller, and exit
  shortcut checks used Linux virtual input devices. Menu mixer and HDMI PCM
  status confirmed audio reopened after the games.

Keep source changes on the development desktop. See the [README deployment instructions](README.md#updating-the-hp-kiosk-deployment) for building, updating, capturing the display and rolling back. The laptop's previous binary and config are backed up at `/root/kioskgamemenu-before-fbdev.VzQajn`.

## Grid and asset deployment

From the development desktop, run `./scripts/deploy-hp-kiosk.sh`. It builds
the locked release, stages the binary and assets over SSH, backs up replaced
files, validates the laptop's existing game definitions, stops the running
menu as `arcade`, installs the update and restarts `getty@tty1.service`.
The script keeps the game definitions, emulator settings, display backend,
sound routing, and boot configuration in place. The deployed background dim
level is 15% for the dark wallpaper.

The pre-grid backup lives at
`/root/kioskgamemenu-before-grid.plv9Hl` on the laptop. It contains the original
binary, config and any overwritten artwork, with `new-files` listing paths
added by the update. To roll back, stop the loop, restore the saved files,
remove the paths listed in `new-files` and restart `getty@tty1.service`.
See the [asset sources](assets/SOURCES.md) for the artwork and directory mapping.
