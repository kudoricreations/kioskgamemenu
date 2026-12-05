/* Keep Linux framebuffer and VT ABI structures in their native headers. */
#include <errno.h>
#include <fcntl.h>
#include <linux/fb.h>
#include <linux/kd.h>
#include <linux/vt.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/sysmacros.h>
#include <termios.h>
#include <unistd.h>

struct fb_format {
    uint32_t width, height, bpp, red, green, blue;
};

struct fbdev {
    int tty, fd, kd_mode, keyboard_mode, vt;
    int restore_termios, restore_keyboard, restore_display;
    unsigned int extended_bytes, extended_code, extended_up;
    struct termios termios;
    struct fb_var_screeninfo var;
    struct fb_fix_screeninfo fix;
    void *pixels;
};

void kiosk_fb_close(struct fbdev *fb)
{
    if (fb->restore_keyboard)
        ioctl(fb->tty, KDSKBMODE, fb->keyboard_mode);
    if (fb->restore_termios)
        tcsetattr(fb->tty, TCSAFLUSH, &fb->termios);
    if (fb->restore_display)
        ioctl(fb->tty, KDSETMODE, fb->kd_mode);
    if (fb->pixels != MAP_FAILED)
        munmap(fb->pixels, fb->fix.smem_len);
    if (fb->fd >= 0)
        close(fb->fd);
    if (fb->tty >= 0)
        close(fb->tty);
    free(fb);
}

int kiosk_fb_active(const struct fbdev *fb)
{
    struct vt_stat state;
    if (ioctl(fb->tty, VT_GETSTATE, &state) < 0)
        return -1;
    return state.v_active == fb->vt;
}

int kiosk_console_active(int tty)
{
    unsigned int device;
    struct vt_stat state;
    return ioctl(tty, TIOCGDEV, &device) == 0 && major(device) == 4 &&
           ioctl(tty, VT_GETSTATE, &state) == 0 && state.v_active == minor(device);
}

static uint32_t color_mask(struct fb_bitfield field, uint32_t bpp)
{
    if (field.msb_right || !field.length || field.length >= 32 ||
        field.offset >= bpp || field.length > bpp - field.offset)
        return 0;
    return ((1u << field.length) - 1) << field.offset;
}

struct fbdev *kiosk_fb_open(const char *path, struct fb_format *format)
{
    struct fbdev *fb = calloc(1, sizeof(*fb));
    if (!fb)
        return NULL;
    fb->fd = -1;
    fb->pixels = MAP_FAILED;
    fb->tty = open("/dev/tty", O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fb->tty < 0)
        goto fail;
    unsigned int tty_device;
    if (ioctl(fb->tty, TIOCGDEV, &tty_device) < 0)
        goto fail;
    fb->vt = minor(tty_device);
    if (major(tty_device) != 4 || fb->vt < 1 || fb->vt > 63 ||
        tcgetpgrp(fb->tty) != getpgrp() || kiosk_fb_active(fb) != 1) {
        errno = ENOTTY;
        goto fail;
    }
    if (ioctl(fb->tty, KDGETMODE, &fb->kd_mode) < 0 ||
        ioctl(fb->tty, KDGKBMODE, &fb->keyboard_mode) < 0 ||
        tcgetattr(fb->tty, &fb->termios) < 0)
        goto fail;

    fb->fd = open(path, O_RDWR | O_CLOEXEC);
    if (fb->fd < 0 ||
        ioctl(fb->fd, FBIOGET_VSCREENINFO, &fb->var) < 0 ||
        ioctl(fb->fd, FBIOGET_FSCREENINFO, &fb->fix) < 0)
        goto fail;
    struct fb_var_screeninfo *v = &fb->var;
    uint32_t bpp = v->bits_per_pixel;
    uint32_t red = color_mask(v->red, bpp);
    uint32_t green = color_mask(v->green, bpp);
    uint32_t blue = color_mask(v->blue, bpp);
    uint64_t row_end = ((uint64_t)v->xoffset + v->xres) * (bpp / 8);
    uint64_t end = ((uint64_t)v->yoffset + v->yres - 1) * fb->fix.line_length + row_end;
    if (fb->fix.type != FB_TYPE_PACKED_PIXELS || fb->fix.visual != FB_VISUAL_TRUECOLOR ||
        v->nonstd || v->grayscale || (bpp != 16 && bpp != 24 && bpp != 32) ||
        !red || !green || !blue || (red & green) || (red & blue) || (green & blue) ||
        !v->xres || !v->yres || row_end > fb->fix.line_length || end > fb->fix.smem_len) {
        errno = EOPNOTSUPP;
        goto fail;
    }
    fb->pixels = mmap(NULL, fb->fix.smem_len, PROT_WRITE, MAP_SHARED, fb->fd, 0);
    if (fb->pixels == MAP_FAILED)
        goto fail;

    struct termios raw = fb->termios;
    cfmakeraw(&raw);
    if (tcsetattr(fb->tty, TCSAFLUSH, &raw) < 0)
        goto fail;
    fb->restore_termios = 1;
    if (ioctl(fb->tty, KDSKBMODE, K_MEDIUMRAW) < 0)
        goto fail;
    fb->restore_keyboard = 1;
    if (ioctl(fb->tty, KDSETMODE, KD_GRAPHICS) < 0)
        goto fail;
    fb->restore_display = 1;
    *format = (struct fb_format){v->xres, v->yres, bpp, red, green, blue};
    return fb;

fail:
    {
        int error = errno;
        kiosk_fb_close(fb);
        errno = error;
        return NULL;
    }
}

/* Only the visible bytes are copied. Padding and panning offsets come from fbdev. */
void kiosk_fb_present(const struct fbdev *fb, const uint8_t *pixels, uint32_t pitch)
{
    const struct fb_var_screeninfo *v = &fb->var;
    size_t bytes = v->bits_per_pixel / 8;
    uint8_t *row = (uint8_t *)fb->pixels + (size_t)v->yoffset * fb->fix.line_length
                   + (size_t)v->xoffset * bytes;
    for (uint32_t y = 0; y < v->yres; y++) {
        memcpy(row + (size_t)y * fb->fix.line_length, pixels + (size_t)y * pitch,
               (size_t)v->xres * bytes);
    }
}

/* Return the medium-raw key code and its release flag in bit zero. */
int kiosk_fb_key(struct fbdev *fb)
{
    uint8_t byte;
    while (read(fb->tty, &byte, 1) == 1) {
        if (fb->extended_bytes) {
            fb->extended_code = (fb->extended_code << 7) | (byte & 127);
            if (--fb->extended_bytes == 0)
                return (fb->extended_code << 1) | fb->extended_up;
        } else if ((byte & 127) == 0) {
            fb->extended_bytes = 2;
            fb->extended_code = 0;
            fb->extended_up = byte >> 7;
        } else {
            return ((byte & 127) << 1) | (byte >> 7);
        }
    }
    return -1;
}
