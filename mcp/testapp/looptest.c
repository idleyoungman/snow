/*
 * LoopTest: a small classic Mac application for trying the Snow MCP server's
 * development loop on something we built ourselves. It uses the Toolbox the
 * way an ordinary application does, so that everything it shows is in a
 * structure that `state` reads:
 *
 *  - a window whose title is the state: "Count: 3", or "Count: 3 - Name"
 *  - in it, a push button "Increment" and a check box "Double step"
 *  - Apple menu (About, desk accessories), File (Reset Counter, Settings...,
 *    Quit), Edit
 *  - Settings...: a modal dialog with an edit field "Name" and a check box
 *    "Shout" (the name is shown in capitals); OK keeps the changes
 *  - About: an alert
 *  - File/Save Report: writes the state as text to the file "LoopTest Report"
 *    at the top of the startup volume (however the program was started), and
 *    flushes the volume, so that it is on the disk when the call returns
 *  - Test/Serial Report: writes the same text to the modem port, and Quit
 *    writes the line "EXIT 0" there: a program's output and exit status
 *    without a file (the `serial` tool reads them)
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
#include <Serial.h>
#include <Files.h>
#include <Gestalt.h>
#include <NumberFormatting.h>
#include <ToolUtils.h>

enum {
    kAppleMenu = 128,
    kFileMenu = 129,
    kEditMenu = 130,
    kTestMenu = 131,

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

/* The modem port, for output that needs no file: the output driver, whose
   writes the host reads. 0 if it can't be opened. */
static short gSerialOut;

static void SerialOpen(void)
{
    if (OpenDriver("\p.AOut", &gSerialOut) != noErr) {
        gSerialOut = 0;
        return;
    }
    SerReset(gSerialOut, baud9600 + data8 + noParity + stop10);
}

/* A Pascal string, written as it is, to the port */
static void SerialWrite(ConstStr255Param text)
{
    ParamBlockRec pb;

    if (gSerialOut == 0 || text[0] == 0)
        return;
    pb.ioParam.ioCompletion = NULL;
    pb.ioParam.ioRefNum = gSerialOut;
    pb.ioParam.ioBuffer = (Ptr)&text[1];
    pb.ioParam.ioReqCount = text[0];
    pb.ioParam.ioPosMode = 0;
    PBWriteSync(&pb);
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

static void SerialReport(void)
{
    Str255 text;

    BuildReport(text);
    SerialWrite(text);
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

    AppendMenu(apple, "\pAbout LoopTest...;(-");
    AppendResMenu(apple, 'DRVR');
    AppendMenu(file, "\pReset Counter/R;Settings.../,;Save Report/S;(-;Quit/Q");
    AppendMenu(edit, "\pUndo/Z;(-;Cut/X;Copy/C;Paste/V;Clear");
    InsertMenu(apple, 0);
    InsertMenu(file, 0);
    InsertMenu(edit, 0);
    AppendMenu(test, "\pIllegal Instruction;Hang;Bus Error;Address Error;Serial Report");
    InsertMenu(test, 0);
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

    SerialOpen();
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
            break;
        case updateEvt:
            DrawContents((WindowPtr)e.message);
            break;
        }
    }
    /* How a program says it is done: the status, on a line of its own */
    SerialWrite("\pEXIT 0\r");
    return 0;
}
