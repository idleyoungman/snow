/*
 * LoopTest: a small classic Mac application for trying the Snow MCP server's
 * development loop on something we built ourselves. It uses the Toolbox the
 * way an ordinary application does, so that everything it shows is in a
 * structure that `state` reads:
 *
 *  - a window whose title is the state: "Count: 3", or "Count: 3 - Name"
 *  - in it, a push button "Increment" (shift-click adds 10) and a check box
 *    "Double step"
 *  - Apple menu (About, desk accessories), File (Reset Counter, Settings...,
 *    Quit), Edit
 *  - Settings...: a modal dialog with an edit field "Name" and a check box
 *    "Shout" (the name is shown in capitals); OK keeps the changes
 *  - About: an alert
 *  - File/Save Report: writes the state as text to the file "LoopTest Report"
 *    at the top of the startup volume (however the program was started), and
 *    flushes the volume, so that it is on the disk when the call returns
 *  - Test/Serial Report: prints the same text, which serial_stdio.c puts on
 *    the modem port; the program's end writes the line "EXIT 0" there, and
 *    Test/Exit 3 ends it with "EXIT 3": output and exit status without a file
 *    (the `serial` tool reads them)
 *  - Test/Steps: a hierarchical menu, Add 10, Add 100 and Add 1000, and
 *    Small, a hierarchical menu of its own: Add 1, Add 2, Add 3
 *  - keys without Command are counted (a key going down, and the auto-repeat
 *    events of one held down), in gKeyDowns and gAutoKeys
 *  - Test menu: Illegal Instruction, Bus Error and Address Error (system
 *    errors), and Hang (a loop that never asks for an event), to see how the
 *    loop shows a failure
 *
 * It handles update events, and asks for events with WaitNextEvent, so it
 * reads as idle when it waits for input. Closing the window quits.
 */

#include <Quickdraw.h>
#include <Fonts.h>
#include <Events.h>
#include <Windows.h>
#include <Menus.h>
#include <TextEdit.h>
#include <Dialogs.h>
#include <Controls.h>
#include <ControlDefinitions.h>
#include <Devices.h>
#include <stdio.h>
#include <stdlib.h>

#include "serial_stdio.h"
#include <Files.h>
#include <Gestalt.h>
#include <NumberFormatting.h>
#include <ToolUtils.h>

enum {
    kAppleMenu = 128,
    kFileMenu = 129,
    kEditMenu = 130,
    kTestMenu = 131,
    /* The hierarchical menu of the Test menu's "Steps" item */
    kStepsMenu = 140,
    /* The hierarchical menu of the Steps menu's "Small" item: a submenu of a submenu */
    kSmallMenu = 141,

    kAboutAlert = 129,
    kSettingsDialog = 130,

    /* Settings items, as in the DITL */
    kOK = 1,
    kCancel = 2,
    kNameField = 4,
    kShoutBox = 5
};

static WindowPtr gWindow;
static ControlHandle gIncrement;
static ControlHandle gDouble;
static long gCount;
/* Key events without Command: the key goes down, and the Event Manager repeats it
   while it is held (autoKey) */
static long gKeyDowns, gAutoKeys;
static Str255 gName;
static Boolean gShout;
static Boolean gDone;

/* Appends `src` to the Pascal string `dst`, as far as it fits */
static void AppendP(Str255 dst, ConstStr255Param src)
{
    short n = src[0];
    if (dst[0] + n > 255)
        n = 255 - dst[0];
    for (short i = 1; i <= n; i++)
        dst[dst[0] + i] = src[i];
    dst[0] += n;
}

/* The window's title is the state: the count, and the name if there is one */
static void ShowState(void)
{
    Str255 title, number;

    title[0] = 0;
    AppendP(title, "\pCount: ");
    NumToString(gCount, number);
    AppendP(title, number);
    if (gName[0] > 0) {
        Str255 name;
        AppendP(title, "\p - ");
        BlockMoveData(gName, name, gName[0] + 1);
        if (gShout)
            for (short i = 1; i <= name[0]; i++)
                if (name[i] >= 'a' && name[i] <= 'z')
                    name[i] -= 'a' - 'A';
        AppendP(title, name);
    }
    SetWTitle(gWindow, title);

    /* The count is also drawn in the window */
    SetPort(gWindow);
    Rect area = gWindow->portRect;
    area.top = 100;
    InvalRect(&area);
}

static void DrawContents(WindowPtr w)
{
    Str255 number;

    SetPort(w);
    BeginUpdate(w);
    EraseRect(&w->portRect);
    DrawControls(w);
    NumToString(gCount, number);
    TextSize(24);
    MoveTo(20, 130);
    DrawString(number);
    TextSize(12);
    EndUpdate(w);
}

/* Appends the C string `s` to the Pascal string `dst` */
static void AppendC(Str255 dst, const char *s)
{
    Str255 p;
    short n = 0;
    while (s[n] && n < 255) {
        p[n + 1] = s[n];
        n++;
    }
    p[0] = n;
    AppendP(dst, p);
}

/* The state as text, one "name=value" to a line */
static void BuildReport(Str255 text)
{
    Str255 number;

    text[0] = 0;
    AppendC(text, "LoopTest\rcount=");
    NumToString(gCount, number);
    AppendP(text, number);
    AppendC(text, "\rname=");
    AppendP(text, gName);
    AppendC(text, "\rshout=");
    AppendC(text, gShout ? "1" : "0");
    AppendC(text, "\r");
}

/* The report in a file at the top of the startup volume: the way a program
   gets results out */
static void SaveReport(void)
{
    static const unsigned char name[] = "\pLoopTest Report";
    Str255 text;
    SysEnvRec environment;
    short volume, file;
    long length;

    BuildReport(text);

    /* The startup volume, not the default one: a program started from a
       floppy has the floppy for its default volume */
    if (SysEnvirons(curSysEnvVers, &environment) != noErr)
        return;
    volume = environment.sysVRefNum;
    /* The file may be there from before */
    HDelete(volume, fsRtDirID, name);
    if (HCreate(volume, fsRtDirID, name, 'ttxt', 'TEXT') != noErr)
        return;
    if (HOpen(volume, fsRtDirID, name, fsWrPerm, &file) != noErr)
        return;
    length = text[0];
    FSWrite(file, &length, &text[1]);
    FSClose(file);
    FlushVol(NULL, volume);
}

/* The report on the modem port, with printf: serial_stdio.c puts stdout there */
static void SerialReport(void)
{
    printf("LoopTest\ncount=%ld\nname=%.*s\nshout=%d\n", gCount, gName[0],
           (char *)&gName[1], gShout ? 1 : 0);
}

static void Reset(void)
{
    gCount = 0;
    ShowState();
}

static void DoSettings(void)
{
    DialogPtr dialog = GetNewDialog(kSettingsDialog, NULL, (WindowPtr)-1);
    DialogItemType type;
    Handle field, box;
    Rect bounds;
    short item;

    GetDialogItem(dialog, kNameField, &type, &field, &bounds);
    SetDialogItemText(field, gName);
    SelectDialogItemText(dialog, kNameField, 0, 32767);
    GetDialogItem(dialog, kShoutBox, &type, &box, &bounds);
    SetControlValue((ControlHandle)box, gShout);

    do {
        ModalDialog(NULL, &item);
        if (item == kShoutBox)
            SetControlValue((ControlHandle)box, !GetControlValue((ControlHandle)box));
    } while (item != kOK && item != kCancel);

    if (item == kOK) {
        GetDialogItemText(field, gName);
        gShout = GetControlValue((ControlHandle)box) != 0;
    }
    DisposeDialog(dialog);
    ShowState();
}

static void DoMenu(long choice)
{
    short menu = HiWord(choice);
    short item = LoWord(choice);

    switch (menu) {
    case kAppleMenu:
        if (item == 1) {
            Alert(kAboutAlert, NULL);
        } else {
            Str255 name;
            GetMenuItemText(GetMenuHandle(kAppleMenu), item, name);
            OpenDeskAcc(name);
        }
        break;
    case kFileMenu:
        if (item == 1)
            Reset();
        else if (item == 2)
            DoSettings();
        else if (item == 3)
            SaveReport();
        else if (item == 5)
            gDone = true;
        break;
    case kEditMenu:
        SystemEdit(item - 1);
        break;
    case kStepsMenu:
        /* Add 10, 100 or 1000 to the count */
        if (item <= 3) {
            gCount += item == 1 ? 10 : item == 2 ? 100 : 1000;
            ShowState();
        }
        break;
    case kSmallMenu:
        /* Add 1, 2 or 3 */
        gCount += item;
        ShowState();
        break;
    case kTestMenu:
        if (item == 1)
            __asm__ volatile("illegal");
        else if (item == 2)
            for (;;)
                ;
        else if (item == 3) {
            /* Nothing answers at this address */
            volatile char c = *(volatile char *)0xF1FFFFFF;
            (void)c;
        } else if (item == 4) {
            /* An odd instruction address: the 68040 allows odd data
               addresses, but not this */
            ((void (*)(void))0x00001001)();
        } else if (item == 5) {
            SerialReport();
        } else if (item == 6) {
            /* Ends with a status the host can read: "EXIT 3" */
            exit(3);
        }
        break;
    }
    HiliteMenu(0);
}

static void DoContent(WindowPtr w, EventRecord *e)
{
    Point where = e->where;
    ControlHandle control;
    short part;

    SetPort(w);
    GlobalToLocal(&where);
    part = FindControl(where, w, &control);
    if (part == 0)
        return;
    if (TrackControl(control, where, NULL) == 0)
        return;
    if (control == gIncrement) {
        /* A shift-click adds 10: a held modifier changes what a click does */
        if (e->modifiers & shiftKey)
            gCount += 10;
        else
            gCount += GetControlValue(gDouble) ? 2 : 1;
        ShowState();
    } else if (control == gDouble) {
        SetControlValue(control, !GetControlValue(control));
    }
}

static void DoMouseDown(EventRecord *e)
{
    WindowPtr w;

    switch (FindWindow(e->where, &w)) {
    case inMenuBar:
        DoMenu(MenuSelect(e->where));
        break;
    case inSysWindow:
        SystemClick(e, w);
        break;
    case inDrag:
        DragWindow(w, e->where, &qd.screenBits.bounds);
        break;
    case inGoAway:
        if (TrackGoAway(w, e->where))
            gDone = true;
        break;
    case inContent:
        if (w != FrontWindow())
            SelectWindow(w);
        else
            DoContent(w, e);
        break;
    }
}

static void MakeMenus(void)
{
    MenuHandle apple = NewMenu(kAppleMenu, "\p\024");
    MenuHandle file = NewMenu(kFileMenu, "\pFile");
    MenuHandle edit = NewMenu(kEditMenu, "\pEdit");
    MenuHandle test = NewMenu(kTestMenu, "\pTest");
    MenuHandle steps, small;

    AppendMenu(apple, "\pAbout LoopTest...;(-");
    AppendResMenu(apple, 'DRVR');
    AppendMenu(file, "\pReset Counter/R;Settings.../,;Save Report/S;(-;Quit/Q");
    AppendMenu(edit, "\pUndo/Z;(-;Cut/X;Copy/C;Paste/V;Clear");
    InsertMenu(apple, 0);
    InsertMenu(file, 0);
    InsertMenu(edit, 0);
    AppendMenu(test, "\pIllegal Instruction;Hang;Bus Error;Address Error;Serial Report;Exit 3;Steps");
    InsertMenu(test, 0);
    /* A hierarchical menu: the item "Steps" opens it, by the menu ID kept in
       its mark, and the Menu Manager is told of it with InsertMenu(.., -1) */
    steps = NewMenu(kStepsMenu, "\pSteps");
    AppendMenu(steps, "\pAdd 10;Add 100;Add 1000;Small");
    InsertMenu(steps, -1);
    /* An icon on "Add 100" makes that item taller than the others */
    SetItemIcon(steps, 2, 1);
    /* Steps' fourth item opens a menu of its own */
    small = NewMenu(kSmallMenu, "\pSmall");
    AppendMenu(small, "\pAdd 1;Add 2;Add 3");
    InsertMenu(small, -1);
    SetItemCmd(steps, 4, hMenuCmd);
    SetItemMark(steps, 4, kSmallMenu);
    SetItemCmd(test, 7, hMenuCmd);
    SetItemMark(test, 7, kStepsMenu);
    DrawMenuBar();
}

static void MakeWindow(void)
{
    Rect bounds, button, check;

    SetRect(&bounds, 40, 60, 360, 220);
    gWindow = NewWindow(NULL, &bounds, "\pCount: 0", true, documentProc,
                        (WindowPtr)-1, true, 0);
    SetPort(gWindow);
    SetRect(&button, 20, 20, 140, 42);
    gIncrement = NewControl(gWindow, &button, "\pIncrement", true, 0, 0, 1,
                            pushButProc, 0);
    SetRect(&check, 20, 56, 200, 74);
    gDouble = NewControl(gWindow, &check, "\pDouble step", true, 0, 0, 1,
                         checkBoxProc, 0);
}

int main(void)
{
    EventRecord e;

    InitGraf(&qd.thePort);
    InitFonts();
    InitWindows();
    InitMenus();
    TEInit();
    InitDialogs(NULL);
    InitCursor();
    FlushEvents(everyEvent, 0);

    SerialStdioInit();
    MakeMenus();
    MakeWindow();

    while (!gDone) {
        if (!WaitNextEvent(everyEvent, &e, 30, NULL))
            continue;
        switch (e.what) {
        case mouseDown:
            DoMouseDown(&e);
            break;
        case keyDown:
        case autoKey:
            if (e.modifiers & cmdKey)
                DoMenu(MenuKey(e.message & charCodeMask));
            else if (e.what == keyDown)
                gKeyDowns++;
            else
                gAutoKeys++;
            break;
        case updateEvt:
            DrawContents((WindowPtr)e.message);
            break;
        }
    }
    /* The status is written to the port when the program ends: serial_stdio.c */
    return 0;
}
