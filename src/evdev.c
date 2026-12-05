/* Linux evdev structures and ioctl numbers come from the native headers. */
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/input.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define WORD_BITS (sizeof(unsigned long) * CHAR_BIT)
#define WORDS(count) (((count) + WORD_BITS - 1) / WORD_BITS)

static int has_bit(const unsigned long *bits, unsigned int code)
{
    return (bits[code / WORD_BITS] >> (code % WORD_BITS)) & 1;
}

static int pad_button(unsigned int code)
{
    return (code >= BTN_JOYSTICK && code < BTN_DIGI) ||
           (code >= BTN_DPAD_UP && code <= BTN_DPAD_RIGHT) ||
           (code >= BTN_TRIGGER_HAPPY1 && code <= BTN_TRIGGER_HAPPY40);
}

struct axis {
    int configured, active;
    int64_t idle, threshold;
};

struct input_device {
    int fd, keyboard, gamepad;
    struct axis axes[ABS_CNT];
};

void kiosk_input_close(struct input_device *device)
{
    close(device->fd);
    free(device);
}

static int axis_active(const struct axis *axis, int value)
{
    int64_t distance = llabs((int64_t)value - axis->idle);
    /* Use a smaller release threshold to avoid chatter, like menu navigation. */
    int64_t threshold = axis->active ? axis->threshold * 7 / 10 : axis->threshold;
    return distance > threshold;
}

/* 1 for an opened keyboard or gamepad, 0 for an unrelated node, -1 on error. */
int kiosk_input_open(const char *path, struct input_device **out)
{
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0)
        return -1;

    unsigned long keys[WORDS(KEY_CNT)] = {0};
    if (ioctl(fd, EVIOCGBIT(EV_KEY, sizeof(keys)), keys) < 0)
        goto fail_fd;

    int keyboard = (has_bit(keys, KEY_A) && has_bit(keys, KEY_Z)) ||
                   (has_bit(keys, KEY_ESC) && has_bit(keys, KEY_ENTER) &&
                    has_bit(keys, KEY_UP));
    int gamepad = 0;
    for (unsigned int code = BTN_JOYSTICK; code < KEY_CNT && !gamepad; code++)
        gamepad = pad_button(code) && has_bit(keys, code);
    if (!keyboard && !gamepad) {
        close(fd);
        return 0;
    }

    struct input_device *device = calloc(1, sizeof(*device));
    if (!device)
        goto fail_fd;
    device->fd = fd;
    device->keyboard = keyboard;
    device->gamepad = gamepad;

    if (gamepad) {
        unsigned long axes[WORDS(ABS_CNT)] = {0};
        if (ioctl(fd, EVIOCGBIT(EV_ABS, sizeof(axes)), axes) < 0)
            goto fail_device;

        const unsigned int controls[] = {
            ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ,
            ABS_THROTTLE, ABS_RUDDER, ABS_WHEEL, ABS_GAS, ABS_BRAKE,
            ABS_HAT0X, ABS_HAT0Y, ABS_HAT1X, ABS_HAT1Y,
            ABS_HAT2X, ABS_HAT2Y, ABS_HAT3X, ABS_HAT3Y,
        };
        for (unsigned int i = 0; i < sizeof(controls) / sizeof(*controls); i++) {
            unsigned int code = controls[i];
            if (!has_bit(axes, code))
                continue;
            struct input_absinfo info;
            if (ioctl(fd, EVIOCGABS(code), &info) < 0)
                goto fail_device;
            int64_t range = (int64_t)info.maximum - info.minimum;
            if (range <= 0)
                continue;
            int trigger = code == ABS_GAS || code == ABS_BRAKE || code == ABS_THROTTLE ||
                          ((code == ABS_Z || code == ABS_RZ) && info.minimum >= 0);
            struct axis *axis = &device->axes[code];
            axis->configured = 1;
            axis->idle = trigger ? info.minimum : (int64_t)info.minimum + (range + 1) / 2;
            axis->threshold = range / (trigger ? 3 : 5);
            if (info.flat > axis->threshold)
                axis->threshold = info.flat;
            axis->active = axis_active(axis, info.value);
        }
    }
    *out = device;
    return 1;

fail_device:
    free(device);
fail_fd:;
    int error = errno;
    close(fd);
    errno = error;
    return -1;
}

static int input_key(const struct input_device *device, unsigned int code)
{
    /* Exclude mouse, tablet and other BTN codes even on a composite node. */
    return (device->keyboard && code != KEY_RESERVED &&
            (code < BTN_MISC || (code >= KEY_OK && code < BTN_DPAD_UP))) ||
           (device->gamepad && pad_button(code));
}

/* Activity includes short taps between samples as well as controls still held.
 * Return -1 on an incomplete sample so callers defer the idle decision. */
int kiosk_input_activity(struct input_device *device)
{
    int activity = 0;
    struct input_event events[64];
    for (unsigned int batch = 0; ; batch++) {
        if (batch == 32)
            return -1;
        ssize_t bytes = read(device->fd, events, sizeof(events));
        if (bytes < 0 && errno == EAGAIN)
            break;
        if (bytes <= 0 || bytes % sizeof(*events))
            return -1;
        for (size_t i = 0; i < (size_t)bytes / sizeof(*events); i++) {
            const struct input_event *event = &events[i];
            if (event->type == EV_SYN && event->code == SYN_DROPPED)
                return -1;
            if (event->type == EV_KEY && input_key(device, event->code))
                activity = 1;
            if (event->type == EV_ABS && event->code < ABS_CNT) {
                struct axis *axis = &device->axes[event->code];
                if (axis->configured) {
                    int active = axis_active(axis, event->value);
                    activity |= active || axis->active;
                    axis->active = active;
                }
            }
        }
    }

    unsigned long held[WORDS(KEY_CNT)] = {0};
    if (ioctl(device->fd, EVIOCGKEY(sizeof(held)), held) < 0)
        return -1;
    for (unsigned int code = 0; code < KEY_CNT && !activity; code++)
        activity = has_bit(held, code) && input_key(device, code);
    for (unsigned int code = 0; code < ABS_CNT && !activity; code++)
        activity = device->axes[code].active;
    return activity;
}

