/* Observe only scroll events delivered to the disposable Xorg window. */
#define _GNU_SOURCE
#include <X11/Xlib.h>
#include <X11/extensions/XInput2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *source(const XIDeviceInfo *device) {
    if (strcasestr(device->name, "xtest")) return "synthetic";
    if (strcasestr(device->name, "touchpad") || strcasestr(device->name, "trackpad")) return "finger";
    if (strcasestr(device->name, "mouse") || strcasestr(device->name, "trackball")) return "wheel";
    return "unknown";
}

static void report(const XIDeviceEvent *event, const char *kind, int axis, double delta) {
    unsigned modifiers = event->mods.effective & (ShiftMask | ControlMask | Mod1Mask | Mod4Mask);
    if (!isfinite(delta) || delta == 0) return;
    printf("{\"event\":\"axis\",\"time_ms\":%lu,\"device\":%d,\"source\":\"%s\",\"axis\":%d,\"delta\":%g,\"mods\":%u}\n",
           event->time, event->sourceid, kind, axis, delta, modifiers);
}

static void record(const XIDeviceEvent *event, XIDeviceInfo *device) {
    const char *kind = source(device);
    if (event->send_event || (event->flags & XIPointerEmulated)) kind = "synthetic";
    if (event->evtype == XI_ButtonPress) {
        if (!(event->flags & XIPointerEmulated) && event->detail >= 4 && event->detail <= 7)
            report(event, strcmp(kind, "finger") == 0 ? "unknown" : kind,
                   event->detail >= 6, event->detail % 2 ? 1 : -1);
        return;
    }
    double *value = event->valuators.values;
    for (int n = 0; n < 8 * event->valuators.mask_len; n++) {
        if (!XIMaskIsSet(event->valuators.mask, n)) continue;
        double next = *value++;
        XIScrollClassInfo *scroll = NULL;
        XIValuatorClassInfo *valuator = NULL;
        for (int c = 0; c < device->num_classes; c++) {
            XIAnyClassInfo *info = device->classes[c];
            if (info->type == XIScrollClass && ((XIScrollClassInfo *)info)->number == n)
                scroll = (XIScrollClassInfo *)info;
            if (info->type == XIValuatorClass && ((XIValuatorClassInfo *)info)->number == n)
                valuator = (XIValuatorClassInfo *)info;
        }
        if (scroll && valuator && scroll->increment != 0) {
            report(event, kind, scroll->scroll_type == XIScrollTypeHorizontal,
                   (next - valuator->value) / scroll->increment);
            valuator->value = next;
        }
    }
}

static int pointer_inside(Display *display, Window window) {
    // Walk the actual pointer window, including a possible WM frame.
    XWindowAttributes attrs;
    if (!XGetWindowAttributes(display, window, &attrs)) return 0;
    Window here = attrs.root, root, child;
    unsigned mask;
    int rx, ry, x, y;
    for (int depth = 0; here && depth < 32; depth++, here = child) {
        if (here == window) return 1;
        if (!XQueryPointer(display, here, &root, &child, &rx, &ry, &x, &y, &mask)) break;
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    char *end;
    Window window = strtoul(argv[1], &end, 0);
    if (!window || *end) return 2;
    Display *display = XOpenDisplay(NULL);
    if (!display) return 1;
    int opcode, event, error, major = 2, minor = 1;
    if (!XQueryExtension(display, "XInputExtension", &opcode, &event, &error) ||
        XIQueryVersion(display, &major, &minor) != Success || (major == 2 && minor < 1)) return 1;
    unsigned char bits[XIMaskLen(XI_LASTEVENT)] = {0};
    XISetMask(bits, XI_Motion);
    XISetMask(bits, XI_ButtonPress);
    XISetMask(bits, XI_Enter);
    XISetMask(bits, XI_Leave);
    XISetMask(bits, XI_FocusIn);
    XISetMask(bits, XI_FocusOut);
    XIEventMask mask = {XIAllMasterDevices, sizeof(bits), bits};
    if (XISelectEvents(display, window, &mask, 1) != Success) return 1;
    XSync(display, False);
    int count;
    XIDeviceInfo *devices = XIQueryDevice(display, XIAllDevices, &count);
    if (!devices) return 1;
    Window focus;
    int revert;
    XGetInputFocus(display, &focus, &revert);
    setlinebuf(stdout);
    printf("{\"event\":\"state\",\"focused\":%s,\"inside\":%s}\n",
           focus == window ? "true" : "false", pointer_inside(display, window) ? "true" : "false");
    puts("ready");
    for (;;) {
        XEvent next;
        XNextEvent(display, &next);
        XGenericEventCookie *cookie = &next.xcookie;
        if (next.type != GenericEvent || cookie->extension != opcode || !XGetEventData(display, cookie)) continue;
        if (cookie->evtype == XI_Motion || cookie->evtype == XI_ButtonPress) {
            XIDeviceEvent *input = cookie->data;
            for (int i = 0; i < count; i++) {
                if (devices[i].deviceid == input->sourceid) {
                    record(input, &devices[i]);
                    break;
                }
            }
        } else if (cookie->evtype == XI_Enter || cookie->evtype == XI_Leave ||
                   cookie->evtype == XI_FocusIn || cookie->evtype == XI_FocusOut) {
            XIEnterEvent *crossing = cookie->data;
            const char *kind = cookie->evtype == XI_Enter ? "enter" : cookie->evtype == XI_Leave ? "leave" :
                               cookie->evtype == XI_FocusIn ? "focus-in" : "focus-out";
            if (!crossing->send_event && crossing->detail != XINotifyInferior)
                printf("{\"event\":\"%s\",\"time_ms\":%lu,\"mode\":%d}\n", kind, crossing->time, crossing->mode);
        }
        XFreeEventData(display, cookie);
    }
}
