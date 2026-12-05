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

The deployed config uses `display.backend = "fbdev"`, `display.overscan_percent = 6`, and `launcher.keepLauncherRunning = true`. The menu reads the framebuffer geometry and pixel format from the kernel, draws to an SDL software surface, and copies each updated frame into the mapped framebuffer. The 6% inset on each edge keeps the menu title, footer and scrollbar within the visible CRT area. The menu uses the Linux console for keyboard input and SDL for controllers, artwork, fonts and audio. The menu runs without X11 or Wayland.

When a game starts, the menu restores the VT and releases its framebuffer mapping. The emulator runs as a child process under `arcade` and chooses its own display backend and geometry. When the emulator exits, the menu reopens the framebuffer. The menu inset applies only to the menu.

## Verification and maintenance

- After a reboot, SSH returned and the supervisor and menu were running as `arcade` on active tty1. The log reported `display ready: fbdev, output (640, 480)`.
- A direct capture from the laptop's framebuffer and a photo from the desktop webcam confirmed the full menu was visible on the CRT after applying the inset.
- A virtual keyboard moved the selection. A virtual Xbox 360 controller launched Top Gear, which appeared on the CRT. The framebuffer menu returned when RetroArch exited. Physical controller hardware and audio output remain unverified.
- The deployed configuration check found 14 games with zero problems. All 107 repository tests passed in a serial run.

Keep source changes on the development desktop. See the [README deployment instructions](README.md#updating-the-hp-kiosk-deployment) for building, updating, capturing the display and rolling back. The laptop's previous binary and config are backed up at `/root/kioskgamemenu-before-fbdev.VzQajn`.
