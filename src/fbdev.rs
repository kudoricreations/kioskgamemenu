//! Presents an SDL software surface on the active Linux text console.

use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::ptr::NonNull;

use sdl2::event::Event;
use sdl2::keyboard::{Keycode, Mod};
use sdl2::pixels::{PixelFormatEnum, PixelMasks};
use sdl2::surface::{Surface, SurfaceRef};

#[derive(Default)]
#[repr(C)]
struct Format {
    width: u32,
    height: u32,
    bpp: u32,
    red: u32,
    green: u32,
    blue: u32,
}

unsafe extern "C" {
    fn kiosk_fb_open(path: *const c_char, format: *mut Format) -> *mut c_void;
    fn kiosk_fb_close(fb: *mut c_void);
    fn kiosk_fb_active(fb: *const c_void) -> c_int;
    fn kiosk_fb_present(fb: *const c_void, pixels: *const u8, pitch: u32);
    fn kiosk_fb_key(fb: *mut c_void) -> c_int;
    fn kiosk_console_active(tty: c_int) -> c_int;
}

pub fn console_active(tty: &File) -> bool {
    // SAFETY: the file keeps the descriptor open for the ioctl calls.
    unsafe { kiosk_console_active(tty.as_raw_fd()) == 1 }
}

pub struct Framebuffer {
    device: NonNull<c_void>,
    pressed: [bool; 768], // Linux KEY_CNT
}

impl Framebuffer {
    pub fn open() -> Result<(Self, Surface<'static>), String> {
        let path = std::env::var_os("KIOSK_FRAMEBUFFER").unwrap_or_else(|| "/dev/fb0".into());
        let device_path = CString::new(path.as_bytes()).map_err(|e| e.to_string())?;
        let mut format = Format::default();
        // SAFETY: the path is NUL terminated and format is writable for the call.
        let device = unsafe { kiosk_fb_open(device_path.as_ptr(), &mut format) };
        let device = NonNull::new(device).ok_or_else(|| {
            format!(
                "cannot open {} on the foreground Linux VT: {}",
                path.to_string_lossy(),
                io::Error::last_os_error()
            )
        })?;
        let fb = Self {
            device,
            pressed: [false; 768],
        };
        let pixel_format = PixelFormatEnum::from_masks(PixelMasks {
            bpp: format.bpp as u8,
            rmask: format.red,
            gmask: format.green,
            bmask: format.blue,
            amask: 0,
        });
        if pixel_format == PixelFormatEnum::Unknown
            || pixel_format.byte_size_per_pixel() != format.bpp as usize / 8
        {
            return Err("unsupported framebuffer pixel format".into());
        }
        let surface = Surface::new(format.width, format.height, pixel_format)?;
        Ok((fb, surface))
    }

    pub fn active(&self) -> bool {
        // SAFETY: device remains owned by self until Drop.
        unsafe { kiosk_fb_active(self.device.as_ptr()) == 1 }
    }

    pub fn present(&self, surface: &SurfaceRef) {
        surface.with_lock(|pixels| {
            // SAFETY: the surface was created with the device dimensions and format.
            unsafe { kiosk_fb_present(self.device.as_ptr(), pixels.as_ptr(), surface.pitch()) }
        });
    }

    pub fn keyboard_events(&mut self, events: &mut Vec<Event>) {
        // SAFETY: device is live and calls occur on the menu thread.
        loop {
            let raw = unsafe { kiosk_fb_key(self.device.as_ptr()) };
            if raw < 0 {
                break;
            }
            let code = (raw >> 1) as usize;
            if code < self.pressed.len() {
                self.key_event(code, raw & 1 == 0, events);
            }
        }
    }

    pub fn keyboard_held(&self) -> bool {
        self.pressed.contains(&true)
    }

    pub fn release_keys(&mut self, events: &mut Vec<Event>) {
        for code in 0..self.pressed.len() {
            if self.pressed[code] {
                self.key_event(code, false, events);
            }
        }
    }

    fn key_event(&mut self, code: usize, down: bool, events: &mut Vec<Event>) {
        if self.pressed[code] == down {
            return;
        }
        self.pressed[code] = down;
        // Linux input-event codes in the console's medium-raw stream.
        let keycode = match code {
            1 => Some(Keycode::Escape),
            15 => Some(Keycode::Tab),
            28 => Some(Keycode::Return),
            96 => Some(Keycode::KpEnter),
            103 => Some(Keycode::Up),
            104 => Some(Keycode::PageUp),
            105 => Some(Keycode::Left),
            106 => Some(Keycode::Right),
            108 => Some(Keycode::Down),
            109 => Some(Keycode::PageDown),
            _ => None,
        };
        let event = if down {
            Event::KeyDown {
                timestamp: 0,
                window_id: 0,
                keycode,
                scancode: None,
                keymod: Mod::NOMOD,
                repeat: false,
            }
        } else {
            Event::KeyUp {
                timestamp: 0,
                window_id: 0,
                keycode,
                scancode: None,
                keymod: Mod::NOMOD,
                repeat: false,
            }
        };
        events.push(event);
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        // SAFETY: this is the only owner and no references to the mapping escape.
        unsafe { kiosk_fb_close(self.device.as_ptr()) }
    }
}
