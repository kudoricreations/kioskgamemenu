# Kiosk asset sources

| Files | Origin |
| --- | --- |
| `assets/background.jpg` | Original ImageGen artwork at 960×720. Prompt called for a dark 4:3 graphite console surround, broad shapes, and muted teal and plum reflections for a CRT menu. |
| `assets/banner.png` | Original ImageGen artwork, trimmed and scaled to 560×130 with alpha. Prompt requested the lowercase word “kudori” in chunky ivory pixel-style lettering with a restrained amber accent. |
| `platforms/{nes,snes,ps1,arcade}.png` | Original 128×64 platform badges drawn with Pillow. Platform names identify the systems. |
| `assets/kiosk-covers/*.png` and `games/tekken-2/cover.png` | Original 480×270 illustrated game cards drawn with Pillow. The motifs identify game genres and editions. |
| `assets/{launch,music,select}.opus` | Supplied in the workspace. Embedded tags credit Ric Viers on the two effects. Source and reuse terms for the three audio files weren't supplied. |

The original visual additions accompany the project under its repository
license. The game cards use original artwork. We consulted the [Libretro
thumbnail collection](https://github.com/libretro-thumbnails/libretro-thumbnails)
and [progetto-SNAPS](https://www.progettosnaps.net/snaps.html) for game imagery.
The reviewed sources did not establish redistribution permission for the
artwork, so the deployment uses original cards.

Kiosk-only covers are stored by game folder name under `assets/kiosk-covers`.
The deployment script installs them as `games/<folder>/cover.png`. Tekken 2
already has a sample game entry in the checkout, so its cover stays beside that
entry. The laptop's existing `game.toml` files supply each title, platform, ID,
and launch arguments. With no `cover` override they resolve `cover.png` in the
game folder. Platform PNGs are resolved by the metadata's `platform` value.
