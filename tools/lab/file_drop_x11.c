/* X11 drag source that holds the file list until the lab opens a gate. */
#include <X11/Xlib.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void send_message(Display *display, Window to, Atom type, long a, long b, long c, long d, long e) {
    XEvent event = {0};
    event.xclient.type = ClientMessage;
    event.xclient.window = to;
    event.xclient.message_type = type;
    event.xclient.format = 32;
    event.xclient.data.l[0] = a;
    event.xclient.data.l[1] = b;
    event.xclient.data.l[2] = c;
    event.xclient.data.l[3] = d;
    event.xclient.data.l[4] = e;
    XSendEvent(display, to, False, NoEventMask, &event);
    XFlush(display);
}

int main(int argc, char **argv) {
    if (argc != 6) return 2;
    alarm(10);
    Display *display = XOpenDisplay(NULL);
    if (!display) return 3;
    Window source = XCreateSimpleWindow(display, DefaultRootWindow(display), 1, 1, 1, 1, 0, 0, 0);
    Window target = strtoul(argv[1], NULL, 0);
    unsigned position = ((unsigned)atoi(argv[2]) << 16) | (unsigned)atoi(argv[3]);
    const char *gate = argv[4], *data = argv[5];
    Atom selection = XInternAtom(display, "XdndSelection", False);
    Atom uri = XInternAtom(display, "text/uri-list", False);
    Atom copy = XInternAtom(display, "XdndActionCopy", False);
    Atom finished = XInternAtom(display, "XdndFinished", False);
    XSetSelectionOwner(display, selection, source, CurrentTime);
    send_message(display, target, XInternAtom(display, "XdndEnter", False), source, 5L << 24, uri, 0, 0);
    send_message(display, target, XInternAtom(display, "XdndPosition", False), source, 0, position, CurrentTime, copy);
    send_message(display, target, XInternAtom(display, "XdndDrop", False), source, 0, CurrentTime, 0, 0);
    for (;;) {
        XEvent event;
        XNextEvent(display, &event);
        if (event.type == SelectionRequest) {
            XSelectionRequestEvent *request = &event.xselectionrequest;
            puts("holding file list after release");
            fflush(stdout);
            while (access(gate, F_OK) != 0) usleep(2000);
            XChangeProperty(display, request->requestor, request->property, request->target, 8,
                            PropModeReplace, (const unsigned char *)data, strlen(data));
            XEvent reply = {0};
            reply.xselection.type = SelectionNotify;
            reply.xselection.requestor = request->requestor;
            reply.xselection.selection = request->selection;
            reply.xselection.target = request->target;
            reply.xselection.property = request->property;
            reply.xselection.time = request->time;
            XSendEvent(display, request->requestor, False, NoEventMask, &reply);
            XFlush(display);
        } else if (event.type == ClientMessage && event.xclient.message_type == finished) {
            XCloseDisplay(display);
            return event.xclient.data.l[1] & 1 ? 0 : 1;
        }
    }
}
