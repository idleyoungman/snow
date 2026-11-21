/*
 * SnowLaunch: starts the application on a disk that is inserted, without a
 * reboot, for the Snow MCP server's `launch`. It is Retro68's Launcher sample,
 * made to run for as long as it is wanted:
 *
 *  - a disk is inserted: if it has one application, launch it, and carry on
 *    in the background (launchContinue);
 *  - when that application has quit, or the system has quit it after an
 *    error, eject the disk, and wait for the next.
 *
 * A disk event goes to the frontmost application, so a disk is only started
 * while this is in front, which it is when the last application is gone.
 *
 * The window's title says what it is doing, for the host to read:
 * "SnowLaunch: waiting for a disk", "SnowLaunch: <name> is running", or what
 * went wrong ("SnowLaunch: no application on the disk").
 */

#include <Quickdraw.h>
#include <Fonts.h>
#include <Events.h>
#include <Windows.h>
#include <Menus.h>
#include <TextEdit.h>
#include <Dialogs.h>
#include <Processes.h>
#include <Files.h>
#include <Memory.h>
#include <Devices.h>
#include <ToolUtils.h>
#include <NumberFormatting.h>

#include <string.h>

static WindowPtr gWindow;
static Boolean gDone;
/* The application launched from a disk, and the drive the disk is in and its
   volume */
static Boolean gLaunched;
static ProcessSerialNumber gProcess;
static short gDrive;
static short gVolume;

static void Say(ConstStr255Param what)
{
    Str255 title;

    title[0] = 0;
    BlockMoveData("\pSnowLaunch: ", title, 13);
    if (title[0] + what[0] <= 255) {
        BlockMoveData(&what[1], &title[title[0] + 1], what[0]);
        title[0] += what[0];
    }
    SetWTitle(gWindow, title);
}

static void SayWithName(ConstStr255Param name, ConstStr255Param what)
{
    Str255 text;

    text[0] = 0;
    if (name[0] + what[0] <= 255) {
        BlockMoveData(&name[1], &text[1], name[0]);
        BlockMoveData(&what[1], &text[name[0] + 1], what[0]);
        text[0] = name[0] + what[0];
    }
    Say(text);
}

/* Eject the disk, and take the volume off the desktop: the drive number
   doesn't name an ejected volume, the volume reference number does. Left
   mounted, the volume asks for its disk back when anything uses it. */
static void EjectDisk(void)
{
    Eject(NULL, gVolume);
    UnmountVol(NULL, gVolume);
    gDrive = 0;
    gVolume = 0;
}

/* The one application on the disk, whose name goes in `name`: how many there
   are */
static int FindApplication(short drive, Str255 name)
{
    CInfoPBRec cpb;
    Str255 item;
    int i, found = 0;

    for (i = 1;; i++) {
        memset(&cpb, 0, sizeof(cpb));
        cpb.dirInfo.ioVRefNum = drive;
        cpb.dirInfo.ioNamePtr = item;
        cpb.dirInfo.ioFDirIndex = i;
        if (PBGetCatInfoSync(&cpb) != noErr)
            break;
        if (cpb.hFileInfo.ioFlFndrInfo.fdType == 'APPL') {
            BlockMoveData(item, name, item[0] + 1);
            found++;
        }
    }
    return found;
}

static void DiskInserted(EventRecord *e)
{
    short drive = LoWord(e->message);
    Str255 name;
    LaunchParamBlockRec lpb;
    FSSpec spec;
    OSErr err;
    int apps;

    if (HiWord(e->message) != noErr) {
        /* The disk didn't mount: not one for us to eject */
        Say("\pcan't read the disk");
        return;
    }
    gDrive = drive;
    {
        long freeBytes;

        if (GetVInfo(drive, NULL, &gVolume, &freeBytes) != noErr)
            gVolume = drive;
    }
    SetVol(NULL, drive);
    apps = FindApplication(drive, name);
    if (apps != 1) {
        Say(apps == 0 ? "\pno application on the disk" : "\pmore than one application on the disk");
        EjectDisk();
        return;
    }

    /* The application by file spec, on the volume of the disk */
    err = FSMakeFSSpec(drive, 0, name, &spec);
    if (err != noErr) {
        Say("\pcan't find the application");
        EjectDisk();
        return;
    }
    /* The whole extended block: the Process Manager only fills in what its
       length covers, and the process serial number is near the end. (Retro68's
       Launcher passes the name in `reserved1` and a length of 6, and so never
       learns the process.) */
    memset(&lpb, 0, sizeof(lpb));
    lpb.launchBlockID = extendedBlock;
    lpb.launchEPBLength = extendedBlockLen;
    lpb.launchFileFlags = 0;
    lpb.launchControlFlags = launchContinue | launchNoFileFlags;
    lpb.launchAppSpec = &spec;
    err = LaunchApplication(&lpb);
    /* What says whether it started is that its process is there */
    {
        ProcessInfoRec info;

        info.processInfoLength = sizeof(info);
        info.processName = NULL;
        info.processAppSpec = NULL;
        if (GetProcessInformation(&lpb.launchProcessSN, &info) != noErr) {
            Str255 number, text;

            /* What went wrong, with the system's error number */
            NumToString(err, number);
            text[0] = 0;
            BlockMoveData("\pcan't launch, error ", text, 21);
            BlockMoveData(&number[1], &text[21], number[0]);
            text[0] = 20 + number[0];
            Say(text);
            EjectDisk();
            return;
        }
    }
    gProcess = lpb.launchProcessSN;
    gLaunched = true;
    SayWithName(name, "\p is running");
}

/* The launched application is gone: it quit, or the system ended it */
static void CheckLaunched(void)
{
    ProcessInfoRec info;

    if (!gLaunched)
        return;
    info.processInfoLength = sizeof(info);
    info.processName = NULL;
    info.processAppSpec = NULL;
    if (GetProcessInformation(&gProcess, &info) == procNotFound) {
        gLaunched = false;
        EjectDisk();
        Say("\pwaiting for a disk");
    }
}

static void DoMenu(long choice)
{
    if (HiWord(choice) == 128 && LoWord(choice) == 1)
        gDone = true;
    HiliteMenu(0);
}

int main(void)
{
    EventRecord e;
    Rect bounds;
    MenuHandle file;

    InitGraf(&qd.thePort);
    InitFonts();
    InitWindows();
    InitMenus();
    TEInit();
    InitDialogs(NULL);
    InitCursor();
    FlushEvents(everyEvent, 0);

    file = NewMenu(128, "\pFile");
    AppendMenu(file, "\pQuit/Q");
    InsertMenu(file, 0);
    DrawMenuBar();
    SetRect(&bounds, 40, 60, 360, 120);
    gWindow = NewWindow(NULL, &bounds, "\pSnowLaunch", true, documentProc,
                        (WindowPtr)-1, false, 0);
    Say("\pwaiting for a disk");

    while (!gDone) {
        if (WaitNextEvent(everyEvent, &e, 30, NULL)) {
            switch (e.what) {
            case diskEvt:
                DiskInserted(&e);
                break;
            case mouseDown: {
                WindowPtr w;
                if (FindWindow(e.where, &w) == inMenuBar)
                    DoMenu(MenuSelect(e.where));
                break;
            }
            case keyDown:
                if (e.modifiers & cmdKey)
                    DoMenu(MenuKey(e.message & charCodeMask));
                break;
            case updateEvt:
                SetPort((WindowPtr)e.message);
                BeginUpdate((WindowPtr)e.message);
                EraseRect(&((WindowPtr)e.message)->portRect);
                EndUpdate((WindowPtr)e.message);
                break;
            }
        }
        CheckLaunched();
    }
    return 0;
}
