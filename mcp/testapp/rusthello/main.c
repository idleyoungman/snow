/*
 * RustHello: Hello World for the classic Mac, written in Rust. The text, and the Fibonacci number
 * under it, are computed by hello.rs, which Eurydice compiled to C (hello.c, built into this
 * application by CMake); this file is only the Toolbox around it: a window, and a loop that
 * quits when the window is closed or on Command-Q.
 */

#include <Quickdraw.h>
#include <Fonts.h>
#include <Events.h>
#include <Windows.h>
#include <Menus.h>
#include <string.h>
#include <stdio.h>

#ifdef RUSTHELLO_NATIVE
/* hello.rs compiled to 68k by rustc itself (native/), not through C */
#include <stdint.h>
size_t rust_greeting(uint8_t *buf, size_t cap);
uint32_t rust_fib(uint32_t n);
#else
#include "hello.h"
#endif

static void Draw(WindowPtr w)
{
#ifdef RUSTHELLO_NATIVE
    uint8_t buf[32];
    size_t len = rust_greeting(buf, sizeof buf);
#define GREETING buf
#define FIB(n) rust_fib(n)
#else
    Eurydice_arr_ec buf;
    size_t len = hello_greeting(&buf);
#define GREETING buf.data
#define FIB(n) hello_fib(n)
#endif
    unsigned char text[34];
    char fib[32];

    SetPort(w);
    EraseRect(&w->portRect);
    TextSize(18);

    text[0] = (unsigned char)len;
    memcpy(text + 1, GREETING, len);
    MoveTo(20, 40);
    DrawString(text);

    TextSize(12);
    snprintf(fib + 1, sizeof fib - 1, "fib(20) = %lu, from Rust", (unsigned long)FIB(20));
    fib[0] = (char)strlen(fib + 1);
    MoveTo(20, 70);
    DrawString((unsigned char *)fib);
}

int main(void)
{
    Rect r = {60, 40, 160, 340};
    WindowPtr w;
    EventRecord e;
    Boolean done = false;

    InitGraf(&qd.thePort);
    InitFonts();
    InitWindows();
    InitMenus();
    InitCursor();

    w = NewWindow(NULL, &r, "\pRust Hello", true, documentProc, (WindowPtr)-1, true, 0);

    while (!done) {
        if (!WaitNextEvent(everyEvent, &e, 30, NULL))
            continue;
        switch (e.what) {
        case updateEvt:
            BeginUpdate((WindowPtr)e.message);
            Draw((WindowPtr)e.message);
            EndUpdate((WindowPtr)e.message);
            break;
        case mouseDown: {
            WindowPtr hit;
            short part = FindWindow(e.where, &hit);
            if (part == inGoAway && TrackGoAway(hit, e.where))
                done = true;
            else if (part == inDrag)
                DragWindow(hit, e.where, &qd.screenBits.bounds);
            break;
        }
        case keyDown:
            if ((e.modifiers & cmdKey) && (e.message & charCodeMask) == 'q')
                done = true;
            break;
        }
    }
    return 0;
}
