/*
 * QDTest: draws a few things with QuickDraw at places the tests know, for the
 * MCP server's `pixels` tool to check against what QuickDraw is specified to
 * draw (see mcp/tests/quickdraw.rs). Everything is in one window whose
 * content is at global (60, 80), so that a local point (x, y) is the screen's
 * (60 + x, 80 + y):
 *
 *   frame      FrameRect, a 1 pixel pen:      x 10..40, y 10..30
 *   paint      PaintRect:                     x 50..60, y 10..20
 *   gray       FillRect with qd.gray:         x 70..80, y 10..20
 *   thick      FrameRect with a 3x3 pen:      x 10..40, y 50..70
 *   line       LineTo, a 1 pixel pen:         from (100, 50) to (105, 55)
 *   red        RGBForeColor, PaintRect:       x 120..130, y 10..20
 *
 * (right and bottom are not drawn into by a rectangle). It redraws on update
 * events and quits when its window is closed.
 */

#include <Quickdraw.h>
#include <Fonts.h>
#include <Events.h>
#include <Windows.h>
#include <Menus.h>
#include <TextEdit.h>
#include <Dialogs.h>

#define WINDOW_LEFT 60
#define WINDOW_TOP 80

static void Draw(void)
{
    Rect r;
    RGBColor red = { 0xFFFF, 0, 0 };
    RGBColor black = { 0, 0, 0 };

    PenNormal();
    EraseRect(&qd.thePort->portRect);

    SetRect(&r, 10, 10, 40, 30);
    FrameRect(&r);

    SetRect(&r, 50, 10, 60, 20);
    PaintRect(&r);

    SetRect(&r, 70, 10, 80, 20);
    FillRect(&r, &qd.gray);

    PenSize(3, 3);
    SetRect(&r, 10, 50, 40, 70);
    FrameRect(&r);
    PenNormal();

    MoveTo(100, 50);
    LineTo(105, 55);

    RGBForeColor(&red);
    SetRect(&r, 120, 10, 130, 20);
    PaintRect(&r);
    RGBForeColor(&black);
}

int main(void)
{
    Rect bounds;
    WindowPtr w;
    EventRecord e;
    WindowPtr hit;
    short part;

    InitGraf(&qd.thePort);
    InitFonts();
    InitWindows();
    InitMenus();
    TEInit();
    InitDialogs(NULL);
    InitCursor();

    SetRect(&bounds, WINDOW_LEFT, WINDOW_TOP, WINDOW_LEFT + 200, WINDOW_TOP + 100);
    w = NewWindow(NULL, &bounds, "\pQDTest", true, documentProc, (WindowPtr)-1, true, 0);
    SetPort(w);
    Draw();

    for (;;) {
        if (!WaitNextEvent(everyEvent, &e, 30, NULL))
            continue;
        switch (e.what) {
        case updateEvt:
            BeginUpdate((WindowPtr)e.message);
            Draw();
            EndUpdate((WindowPtr)e.message);
            break;
        case mouseDown:
            part = FindWindow(e.where, &hit);
            if (part == inGoAway && TrackGoAway(hit, e.where))
                return 0;
            break;
        }
    }
}
