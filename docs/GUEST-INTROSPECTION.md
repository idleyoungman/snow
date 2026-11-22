# Driving the guest without the screen

Working notes on letting a program, such as an AI agent or a test script, drive a classic Mac
in Snow. The aim is to develop and test 68k Mac applications built with
[Retro68](https://github.com/autc04/Retro68) without reading pixels.

## The goal

An agent writes a classic Mac application, builds it with Retro68, runs it in Snow, and checks
that it works. That takes two loops:

1. **Deploy:** build on the host, get the binary into the guest, and launch it.
2. **Observe and act:** see what the application shows, click and type, wait for it to react,
   and investigate when it crashes.

Screenshots and OCR make the second loop slow, imprecise and expensive. Snow can see all of the
guest's memory and every trap it calls. So it can read the Toolbox's own data structures (windows,
controls, dialog items, menus, the event queue) and give the host the guest's UI as structured
data. It needs no code in the guest. This is the job Apple's Virtual User did from inside the
Mac, done here from outside it.

The target is System 7 on a 68040 (a Quadra 700 with System 7.5 has been the test machine). Most of
it applies to System 6 too.

## Done so far

Everything reads guest memory through `snow_core::util::mac`. Each reader takes a byte-read closure,
so it can be tested on hand-built memory. A reader returns `None` when what it reads doesn't hold
together, for example a cycle, an odd pointer, or more entries than an application could have.
That also happens when it catches the Toolbox mid-change, so callers should retry.

| Commit | What |
|---|---|
| `4dd74289` | **Window list.** `EmulatorCommand::ReadWindowList` returns `EmulatorEvent::WindowList`: the current application's windows front to back, with title, kind, visibility, global structure and content bounds, and `refCon`. Each window lists its **controls** (title, global bounds, value, min, max, highlight state). Each dialog lists its **items** (kind, enabled, global bounds, current text of text items, the control of control items, default item, edit field). Colour ports and 24/32-bit addressing are handled. `mac-tests-runner` logs the list with `RUNNER_WINDOWS=1`. |
| `e68069ad` | **Menu bar.** `ReadMenuBar` returns `EmulatorEvent::MenuBar`: the current application's menus left to right, with ID, title, title bounds in the menu bar, and items (text, enabled, key equivalent, mark, submenu, icon, style). System 7's Help and Application menus are recognised: their titles are icons, and they sit at the right edge. `RUNNER_MENUS=1` logs it. |
| `c5bf803c` | **Idle signal.** `SetEventWaitTracking(true)` makes the CPU stop its step batch when `_WaitNextEvent` or `_GetNextEvent` executes (a generic A-line trap watch, `CpuM68k::set_trap_watch`). The emulator then reads whether the guest has anything to handle: queued events, or visible windows with an update region. `ReadEventWaits` returns the count of these requests, the cycle since which they have found nothing to do, and the cycle of the last one. `EventWaits::is_idle(now, since, settle)` says whether the guest has waited for input long enough after the last input. This replaces fixed waits after a click or key. |
| `f18e103a` | **Per-application idle.** Event requests are kept by the application that makes them, named from `CurApName` at the trap, when the requester is the current process. `EventWaits::applications` holds each one's `ApplicationWaits`, and `EventWaits::is_idle(app, now, since, settle)` asks about one. `last_application` is the one that asked last. Desk accessory names lose the leading NULs the Apple menu marks them with. `snow-drive`: `until-idle:<settle>[,<cycles>[,<application>]]`. |
| `740693cf` | **Targeted reads.** `ReadAtNextRequest { application, what }` (`what` is `GuestRead::WindowList` or `MenuBar`) answers with the usual `WindowList`/`MenuBar` event when that application next asks for an event, so the globals are its own and it is between operations. It starts tracking if that is off, answers in the order asked, and answers nothing if the application never asks. A menu is never pulled down at a request (the application is inside `_MenuSelect`), so menu-open detection still uses the immediate `ReadMenuBar`. `snow-drive`: `windows:<app>`, `menus:<app>`. |
| `d849c28b` | **MCP server** (`mcp/`, `snow-mcp`): the control surface below. Also `ReadAtNextRequest` can be dropped with `CancelPendingReads`. |

All of this has been checked on a live System 7.5 boot, against screenshots:
- the "shut down improperly" alert's items, text and bounds;
- the Finder's full menu bar;
- About This Macintosh appearing after it was chosen from the Apple menu;
- a clean shutdown driven entirely by scripted input;
- Calculator launched from the Apple menu, and `until-idle:…,Calculator` returning once Calculator itself was idle, though the Finder kept asking in the background;
- with Calculator in front, `windows:Finder` / `menus:Finder` returning the Finder's windows and menus and `windows:Calculator` / `menus:Calculator` Calculator's;
- `menu:View/by Name`, `menu:apple/About This Macintosh…` and `menu:Special/Shut Down` chosen by name in one run, with no coordinates (this checks the `MB_TOP_SCROLL` offset: computed item rows land on the right item).

### Menu-open signal and menu item positions

In `core/src/util/mac.rs` and `core/src/util/mac/menu.rs`, the menu bar now also reports:

- **`Menu::open`:** the bounds of a pulled-down menu's items, from the menu bar definition's save
  area (`MBSaveLoc`, `$B5C`). `MenuBar::is_open()` is the "a menu is pulled down" signal. On
  System 7.5, `TheMenu` (`$A26`) stays 0 while a menu is pulled down, so it can't be used for this.
- **`MenuItem::highlighted`:** the item under the mouse, from `MenuDisable` (`$B54`).
- **`MenuItem::bounds`:**
  - For the highlighted item, the menu bar definition's `mbItemRect`.
  - For every item of a menu whose items are all the same height (no icons, and `menuHeight`
    divides evenly), computed rows starting at the menu's top item (`mbTopScroll`).

  System 7.5's Apple menu has rows of different heights. Its icon items start with two NUL bytes
  and are 18 px tall, against 16 px for the rest. So only its highlighted item has bounds, and a
  driver finds an item by walking down the menu.

The `MBSaveLoc` layout was worked out from memory dumps with Special held open. Here it is, offsets
in bytes:
- **Header, 28 bytes:**
  - `lastMBSave` at 0, the offset of the last entry (0 when no menu is pulled down);
  - `mbCustomStorage` at 2;
  - `mbItemRect` at 6;
  - menu delay and drag at 14;
  - `mbUglyScroll` at 16;
  - `mbIconState` at 18.
- **One 28-byte entry per pulled-down menu**, from offset 28:
  - `mbRectSave` at 0;
  - `mbBitsSave` at 8;
  - `mbMenuDir` at 12;
  - `mbMLOffset` at 14, the menu's offset in the menu list;
  - `mbMLHandle` at 16;
  - `mbTopScroll` at 20;
  - `mbBotScroll` at 22;
  - a reserved long at 24.

## The MCP server

`mcp/` is a workspace crate, `snow-mcp`: an MCP server on stdio that boots a Mac and drives it with
the readers above. The emulator is single-threaded and only runs while a tool call steps it, so the
guest is paused between calls. Register it with Claude Code:

```
cargo build --release -p snow-mcp
claude mcp add snow -e SNOW_MCP_HFSUTILS=$HOME/snow/quadra700/tools/hfsutils/bin \
  -- /path/to/snow/target/release/snow-mcp
```

`SNOW_MCP_HFSUTILS` is only for `deploy`: see [The deploy loop](#the-deploy-loop).

| Tool | What |
|---|---|
| `deploy` | Installs a built program on a fresh copy of a base disk and runs it: see [The deploy loop](#the-deploy-loop). A program that runs but never waits for input is a result (`idle: false`, why, the windows), not an error. |
| `launch` | Starts a program on the Mac that is running, without a reboot, from a floppy: see [Starting a program without a reboot](#starting-a-program-without-a-reboot). |
| `symbols` | The names of a program's functions and its lines of source, for the debugger: see [Symbols](#symbols). |
| `registers`, `memory`, `write_memory`, `write_register`, `disassemble`, `breakpoint`, `cpu`, `trap_history`, `instruction_history` | The debugger: the CPU's registers and memory, which it can also write, instructions, breakpoints (with conditions and hit counts, and one that stops the guest when a program crashes), stepping, the system calls a program makes, and the instructions it ran: see [The debugger](#the-debugger). |
| `save_state`, `load_state` | A checkpoint of the whole Mac, memory and disk, to a new file, and back to it: see [Saving and restoring the Mac](#saving-and-restoring-the-mac). |
| `boot` | ROM, hard disk images (SCSI ID 0 and up), PRAM, RAM size. Replaces any running Mac. Refuses paths under a `base/` folder: boot a copy (`new-run.sh`). |
| `state` | Windows (title, bounds, controls with their `kind`, dialog items with text) and menus, as compact JSON; rectangles are `[left, top, right, bottom]`. With `application`, read at that application's next event request. |
| `drawn_text` | The text the guest draws with QuickDraw, with the window and where: see [Drawn text](#drawn-text). |
| `serial` | What the guest writes to its modem port, and its `EXIT <n>` status: see [Output and exit status](#output-and-exit-status-over-the-serial-port). |
| `read_file` | A text file on the boot disk, which a program has written and flushed: see [Getting results out](#getting-results-out). |
| `wait_for` | Runs until a window, or an item in one, is as asked for: see [Waiting for a condition](#waiting-for-a-condition). |
| `wait_idle` | Runs until the application (default: the one that asked last) has waited for input for `settle` cycles since the last input. On a timeout it fails, says why (see [Why a wait times out](#why-a-wait-times-out)) and what the windows are. |
| `choose_menu` | A menu item by name, `apple` for the Apple menu; with `subitem` (text, or a list to go down through menus that open menus), an item of the hierarchical menu it opens: see [Hierarchical menus](#hierarchical-menus). |
| `click`, `click_item` | A point; or a control or dialog item by title, text or `#number`, optionally in a named window. |
| `mouse` | The mouse a step at a time: `move`, `down`, `up`, for a drag or for watching what a held button does. |
| `type_text`, `key` | Text on a US keyboard; a key with modifiers, or with `action` `down` or `up`, one held while other input happens (a shift-click). |
| `screenshot`, `run` | The screen as a PNG; run for some cycles. |

Calls are bounded: every wait takes a cycle limit (at most 5G), and a timeout is an error result,
not a hang. Input tools return at once; the agent calls `wait_idle` after them.

**Without a client:** `snow-mcp --script FILE` (or `-` for standard input) runs a list of tool calls
in one process and prints what they return, so a script, a test or a person at a shell can use the
same tools, with the Mac staying booted between calls. The file is a JSON array whose elements are
`["tool", {arguments}]` (or `{"tool": ..., "arguments": ...}`):

```json
[["deploy", {"app": "LoopTest.bin", "rom": "quadra700.bin", "base_disk": "base.img", "runs_dir": "runs"}],
 ["click_item", {"item": "Increment"}],
 ["wait_idle", {"application": "LoopTest"}],
 ["memory", {"address": "gCount", "length": 4}],
 ["screenshot", {}]]
```

Each call prints `--- tool {arguments}` and then its text; a screenshot is written to
`shot1.png`, `shot2.png`, ... in the folder `--images` names (the current one by default), and its
path printed. A call that returns an error prints `(that failed)` and stops the script, which exits
with status 1, unless `--keep-going`; a bad option exits with 2. A script that isn't well formed is
refused before anything runs. A summary (`10 calls ran, 1 failed, 0 skipped`) goes to standard
error. It is the same `Server` as the protocol's, called directly (`mcp/src/script.rs`, with the
arguments in `main.rs`), so there is nothing to keep in step. Checked by running the scripts of this
document's live checks through it: the drawn-text one gave the same lines as through the protocol and
exited 1 for its last call, which fails on purpose; a script with a `screenshot` through standard
input wrote the picture to the folder.

Design points:
- **Protocol:** newline-delimited JSON-RPC, written by hand (`initialize`, `ping`, `tools/list`,
  `tools/call`), as no MCP crate is in the dependency tree and the subset is small. Tool failures
  are results with `isError`, which the model can read.
- **Standard output is the protocol.** At startup the server keeps a private copy of descriptor 1
  for it and points descriptor 1 at standard error, so a stray `println!` in the emulator
  can't corrupt a message.
- **No stale answers.** Reads start from an empty slot and a timed-out targeted read is cancelled
  with `CancelPendingReads`, so a late answer can't be taken for the next read's. Events are
  taken off the channel at every step.
- **Disks:** `boot` uses the images it is given, and refuses the pristine ones under `base/`. Only `deploy` makes copies, into a new run folder each time; the server never deletes or overwrites anything.
- Output is shaped for a model, not a debugger: only what says something, plain menu items as
  strings.

Checked live on System 7.5, with a scripted client speaking real MCP framing (not Claude Code
itself):
- `initialize`, `tools/list`, `boot`, `wait_idle`;
- the Apple menu's About This Macintosh and Calculator, and Special/Shut Down, chosen by name;
- `state` of the Finder while Calculator was in front;
- `type_text`: `2+3*4=` shows 20, as the classic Calculator evaluates as it goes;
- `click` with `double` on the Trash icon opens its window;
- `screenshot` returns a PNG;
- **stale reads:** with Calculator in front, a read for the Finder with a 1M-cycle budget times out
  (the Finder asks rarely), and a later read for an application that never asks must time out too.
  With the `CancelPendingReads` send removed, that later read returned the Finder's late answer;
  with it, it times out;
- **clean shutdown:** after Special/Shut Down and 1.5G cycles, `boot` of the same disk in the same
  session (which also replaces the running Mac) comes up with the Finder idle, no "shut down
  improperly" alert, and the Trash window still open from before.

`key` has since been checked live (Return ended `HelloWorld`: see [The deploy loop](#the-deploy-loop)),
and `click_item` on the `Dialog` sample.

Not checked: any machine but the Quadra 700. The emulator runs about 50M cycles a second here, so a call at
the 5G limit takes about a minute and a half of wall time.

## Waiting for a condition

`wait_idle` says the application waits for input, not that it did what was asked. `wait_for` runs
the guest until what the windows show is as asked for, so that an agent doesn't read `state` again
and again. A condition is a window, an item, or both:

| Argument | Meaning |
|---|---|
| `window` | The title of a visible window, ignoring case and trailing space; exact unless `contains` |
| `item` | A control's title, a dialog item's text, or `#3` for a dialog item by number: as for `click_item` |
| `value` | With `item`: the control, or the control of a dialog item, has this value (1 for a ticked check box) |
| `text` | With `item`: its text, an edit field's or a control's title, is this |
| `absent` | Wait for the window or item to be gone. It has no `value` or `text` |

A condition that says nothing, or that can't mean anything (a `value` with no `item`, a `contains`
with no `window`), is refused at once. Only visible windows count. Without an `application` it reads
the current process's windows, as `state` does; with one, as that application is when it next asks
for an event, and an application that doesn't ask is waited for again, not given up on. It looks
every `poll` cycles (2M by default, at least 100K) and gives up after `budget` (500M by default):
the error says what it waited for, and gives the windows. On success it says what held and how
many cycles it took.

The condition is a question about one reading of the windows (`Condition::holds` in
`mcp/src/condition.rs`) and has no idea of time, which the driver adds (`Driver::until_holds`). The
lookup of an item by name is the one `click_item` uses, now returning what the item says as well as
where it is (`hits_in`), so that the two can't disagree about what an item is.

Checked live, with LoopTest, over the MCP protocol, with no `wait_idle`: "Count: 0" was there at
once; after a click, "Count: 1" took 22K cycles; after File/Settings..., the dialog's edit field
`#4` took 7.4M cycles; typed "snow" matched `#4` with that text 55K cycles later; "Shout" with value
1 after a click; "SNOW" in the title with `contains` after OK; and `#4` `absent` once the dialog
was gone. A window "Count: 99" with a budget of 20M failed after 20M cycles, with the windows.

Not done: a condition on the menus, on a window's bounds, or on what a program draws; more than one
condition at once (call it twice); and waiting for something not to change.

## The deploy loop

`deploy` takes what Retro68 builds, a MacBinary `.bin`, and runs it:

1. makes a new run folder in `runs_dir`, `<label>-<time>-<pid>-<n>`, which never exists already;
2. clones the base disk (and PRAM) into it, with `cp -c`, so that it costs no space on APFS;
3. writes the program into `:System Folder:Startup Items` of the copy with hfsutils (`hmount`,
   `hcopy -m`, `humount`);
4. boots the copy, and waits until the program, which the Finder starts at boot, waits for input.

It returns the program's name, which is the `application` for `state` and `wait_idle`, and the
run folder. This is how LaunchAPPL's Mini vMac backend works too: each launch is a fresh boot.
Why this first:
- it needs no code in the guest, and no Retro68 beyond its output;
- a program that bombs, hangs or corrupts memory is redeployed, which is the usual case when
  developing for a Mac, with no state to repair;
- a boot is about 8 seconds, and the base image is never written to.

hfsutils keeps the current volume in `~/.hcwd`; every call here gets `HOME` set to the run
folder, so that it has its own, and nothing is shared with other scripts or runs. hfsutils is
looked up on the path, or in the folder named by `SNOW_MCP_HFSUTILS`. It isn't in Homebrew; Retro68
carries its source: copy `Retro68/hfsutils` to a new folder, `./configure --prefix=…`, `make`, and
use the programs `hformat`, `hmount`, `hcopy`, `hls`, `humount` from it. Here it is in
`~/snow/quadra700/tools/hfsutils/bin`.

A program that runs but never waits for input: `deploy` waits for it to read as idle, and gives up
after its `budget`. It then asks which process is current. If that is the program, it is running,
and `deploy` returns it as a result, with `idle: false`, `not_idle_because` (the diagnosis, see
[Why a wait times out](#why-a-wait-times-out)) and the windows; `Raytracer` is one. If the Finder
is current, the program didn't start, or has quit or crashed, and that is an error, as before (the
`SystemExtension` INIT, which never is a process, is one). Checked live with both.

Details that matter:
- **The name is the one in the MacBinary header**, decoded as MacRoman, which is what the guest
  calls the application (`CurApName`), so `wait_idle` and `state` can name it. hfsutils prints
  names as MacRoman bytes, and they are decoded alike to check the copy: a name with `™` or `ƒ` in
  it would not match otherwise, and the deploy would time out.
- It fails, before copying, if the folder has an item of that name already.
- The disk copy is writable by its owner only, as `chmod u+w` does.

Checked live:
- SimpleText, extracted from the test disk with `hcopy -m` as a MacBinary, was deployed to a new
  run folder, started by the Finder, and read as an application with a window "untitled 1";
- `StuffIt Expander™`, whose name isn't ASCII, deployed and went idle. With the name decoded as
  UTF-8 lossily, as before, the same deploy timed out;
- a second deploy made a second folder, and the base images were as they were;
- `Dialog.bin`, the Retro68 sample (built as in [Building Retro68](#building-retro68), against
  Apple's Universal Interfaces), deployed and went idle in the Startup Items launch. `state` read
  its dialog items; `click_item` on "Check Box" and "Radio 2" changed their values (Radio 1
  cleared), and `type_text` changed the edit item's text from "Edit Text Item" to "hello";
- `HelloWorld.bin`, the Retro68 console sample, deployed and went idle after about 495M cycles
  (16 event requests). `state` read one window, "Retro68 Console" at `[5,45,635,475]`, and no
  menus. The text it printed ("Hello, world." and "(Press Return)") is QuickDraw drawing, not a
  dialog item or TextEdit field, so only `screenshot` shows it. `key` with `return` ended the
  program: after `wait_idle` the Finder was the application asking, and the window was gone. There
  is no exit status; the window disappearing and the Finder asking again are the only signs.
  `wait_idle` without an `application` then named the Finder;
- `Raytracer.bin` (the C version) launched from Startup Items, but `deploy` failed with "not idle
  after 3000000000 cycles". The program was deployed and booted, and the error carried its windows:
  one, "Raytracer (C Version)" at `[5,45,635,475]`, no menus. The render took about 6G cycles in
  all (about 55% done at 3G) and ended with a "pps = 969" box drawn by the program, readable only
  in a `screenshot`. It never goes idle because `raytracer.c` never asks for an event: after
  drawing it loops on `while(!Button())`, which reads the mouse directly, so `wait_idle` has no
  request to count. For a program like that, use `run` for a fixed number of cycles and then
  `screenshot`. Not tried: clicking to end it. `deploy` has since been changed so that a program
  like this is a result, not an error: see "A program that runs but never waits" under
  [The deploy loop](#the-deploy-loop);
- `Launcher.bin` launched from Startup Items, and `deploy` failed with "not idle after 3000000000
  cycles". The error carried one window, "Retro68 Console" at `[5,45,635,475]`; its explanatory
  text ("Insert a disk or hit any key to abort.") is in the `screenshot` only. A further
  `wait_idle` for `Launcher` also failed after 500M cycles. Unlike `Raytracer`, its loop calls
  `GetNextEvent(everyEvent, &e)` on every pass and so is seen asking, but it never read as idle.
  The debug log of its requests showed why: every one, about 8000 cycles apart, found `queued: 0`
  and one window with an update region. The loop ignores `updateEvt`, so the console window's
  update region is never cleared. That is now handled, see "An update the application ignores"
  under "What we've learned": `until-idle` for `Launcher` returns, and `windows:Launcher` reads
  the window. `key` with `space` ended it (it quits on `keyDown`): the Finder was then idle and
  in front;
- `WDEFShell.bin` (the host application of the `WDEF` sample) deployed and went idle after about
  480M cycles (463 event requests). `state` read its whole menu bar: Apple ("About WDEF
  Shell..."), File ("New Document Window", "New Rounded Window", "New Custom Window (10-byte
  stub)", "New Custom Window (code resource)", "Close", "Quit", with their Cmd keys), Edit (all
  disabled), and System 7's Help and Application menus. It had no windows of its own; the Finder's
  windows behind it are not listed. `choose_menu` File/"New Custom Window (code resource)" was
  followed by `wait_idle` (1966 requests in all), and `state` then read one window, "Custom Window
  (code resource)" at `[20,60,400,260]`, in front. That window is drawn by the sample's own
  window definition; the `screenshot` shows its custom frame and title bar and the shapes drawn
  inside, and only pixels say whether the drawing is right. The other File items were not tried;
- `SystemExtension.bin` (an INIT) deployed with `folder` set to `:System Folder:Extensions`.
  `hls` on the run's disk showed it there, type `INIT`/`RSED`, 53395 bytes, and the Mac booted to
  the Finder with no crash or alert. `deploy` reported "not idle after 1500000000 cycles", as an
  INIT never asks for events; the error carried the Finder's windows. Whether the INIT ran could
  not be told: it draws an icon at startup (`ShowInitIcon`), which is gone by the time `deploy`
  returns, is not a window, and leaves no process for `state` or `wait_idle` to name. Not tried:
  `boot` of the run's disk and `screenshot`s in short `run` steps to catch the icon.

**Not checked:** "Quit" in the `Dialog` sample; and the Startup Items launch of an application that
wants a document. A program built from our own source, [LoopTest](#looptest-a-program-of-our-own),
has been deployed since. `cargo test` works in folders under `snow-mcp-tests` in the temporary directory, and
each test removes its own folder when it ends.

Not done, in rough order of what a development loop would want next:
- **Output and exit status** as LaunchAPPL gives them, over its serial protocol, which wants
  `LaunchAPPLServer` in the guest and a host end for Snow's serial bridge. (A program that writes to
  the modem port itself has them already: [serial](#output-and-exit-status-over-the-serial-port).)
- A launch of other kinds: a document opened with the program, a System 6 disk (no Startup Items:
  put the program at the root and start it by name).

## Starting a program without a reboot

`deploy` boots a fresh copy of the disk for every program, about 10 seconds. `launch` starts one in
the Mac that is running, in 2.6 s the first time and 4 to 5 s when it has to quit the last one. It
works as Retro68's Launcher does for Mini vMac: a program on a floppy that is inserted is started
by an application that waits for it.

How it is used: `deploy` SnowLaunch once (`mcp/launcher`, built as LoopTest is, with the CMake
toolchain file: `cmake -S mcp/launcher -B <build folder> -DCMAKE_TOOLCHAIN_FILE=…` and `make`; it
makes `SnowLaunch.bin`). Then `launch` as often as you like with the program's MacBinary: the tool

1. checks that SnowLaunch answers (asks for an event), and quits the last program if SnowLaunch
   isn't waiting for a disk: Command-Q, and if that isn't enough, Command-Option-Escape and a
   click on the Force Quit button;
2. makes an 800K floppy image in a folder of its own, formatted with `hformat` and the program
   copied to it with `hcopy -m` (`Hfsutils::make_floppy`; a program of more than about 768K is
   refused: deploy it), and puts it in the internal drive, write-protected, with `InsertFloppy`;
3. waits for the program to be idle by name, and reports as `deploy` does (the name, `idle`, and
   for one that runs but never waits, `idle: false` with why and the windows). The folder with the
   image is removed again.

SnowLaunch is `mcp/launcher/snowlaunch.c`. It waits for a disk event; with one application on the
disk it launches it with `launchContinue`, so that it keeps running in the background, and when
that process is gone, quit or ended by the system, it ejects the disk and waits for the next. Its
window title says which: "SnowLaunch: waiting for a disk", "SnowLaunch: LoopTest is running", or
what went wrong. The host reads the title, with `wait_for`'s condition.

Things found on the way, which the code now allows for:
- **A disk event goes to the frontmost process.** So a disk can only be started while SnowLaunch is
  in front, which is when the last program has gone: hence the quit.
- **`CurApName` is of the process that is executing, not of the one in front.** SnowLaunch
  executes too, when it takes its turns in the background, so "the current application" said
  SnowLaunch while LoopTest was in front, and the first version didn't quit LoopTest. SnowLaunch's
  own title says whether a program it started is still running.
- **`LaunchApplication`'s result can't be trusted, and the process serial number needs the whole
  block.** Retro68's Launcher passes the name in `reserved1` and a `launchEPBLength` of 6, and
  never looks at the result. The Process Manager only fills in what the length covers, so the
  process was never learned, and SnowLaunch took a launched program for a failed launch, ejected
  its disk and left LoopTest stuck on "Please insert the disk: Snow". It now passes an `FSSpec`,
  `extendedBlockLen` and `launchContinue | launchNoFileFlags`, and the test of success is that the
  process exists (`GetProcessInformation`).
- **A floppy is ejected by its volume reference number, not its drive number.** With the drive
  number, the volume stayed on the desktop, offline, and the system asked for it when the next disk
  had the same name. It is looked up with `GetVInfo` when the disk mounts.
- **A hung program starves the launcher.** Background applications only run when the one in front
  asks for an event, so with LoopTest in a loop SnowLaunch doesn't answer. `launch` takes that for
  a launcher that is starved, not one that isn't there, if the current application is not the
  Finder (which it must not Force Quit); a launcher that was never deployed gives "isn't running".
- **Force Quit's dialog isn't a window of the application, and it ignores the keyboard.**
  Command-Option-Escape brings up 'Force "LoopTest" to quit?' from the Process Manager. `state`
  can't see it, and Return, though Force Quit is its default button, did nothing. A click on the
  button works. The dialog is centred on the screen, so the button is at the centre plus (104, −52):
  a 640×480 screen with System 7.5. That is the one fragile number here.

Checked live, with LoopTest and the real protocol: launch gave "Count: 0" 2.6 s after SnowLaunch was
up; "Increment" gave "Count: 1"; a second launch quit it with Command-Q (`previous: Quit`) and
gave a fresh "Count: 0" in 4 to 5 s; a launch while LoopTest was hung (Test/Hang) gave
`previous: ForceQuit` and a fresh instance (11 s, most of it waiting out the quit); a launch after a
crash (Test/Illegal Instruction) found SnowLaunch already waiting (`AlreadyThere`) and gave a fresh
instance. The tests (`make_floppy`: size, call order, a program too big, an existing image) don't
need a Mac.

What a launch isn't: a fresh disk. What the last program wrote stays, as does PRAM, so a program
that leaves a file behind can change the next run, which `deploy` can't. [Saving and
restoring](#saving-and-restoring-the-mac) the Mac with SnowLaunch up gives one: `load_state`, then
`launch`.

Also: **a program that `launch` starts has the floppy for its default volume**, where one that
`deploy` starts has the startup disk (it runs from Startup Items). A program that writes to the
default volume wrote to the write-protected floppy and failed. LoopTest's Save Report did, and
reported nothing; it now names the startup volume, from `SysEnvirons`, which is right either way.
Not checked: a program
that asks to save changes when it gets Command-Q (it would wait out the quit, then be forced), a
program of more than 800K, another screen size or system version (for Force Quit), System 6,
`launch` with a program whose name isn't ASCII, and two launches of different programs in a row.

## The debugger

Nine tools look into the CPU, change it, and stop it. The guest is paused between calls, so what they read is
exact, and nothing runs until a call that waits for the guest (`run`, `wait_idle`, `wait_for`, an
input) lets time pass.

| Tool | What |
|---|---|
| `registers` | PC, SR with its flags, mode and interrupt mask, D0-D7, A0-A7 (A7 is the stack pointer in use), USP, ISP, MSP and VBR, as hex; and whether the CPU is stopped |
| `memory` | A hex dump of memory as the CPU sees it (logical addresses), `??` for what can't be read; at most 4 KB |
| `write_memory`, `write_register` | Patch memory (hex bytes at an address), and set a register (`pc`, `sr`, `d0`-`d7`, `a0`-`a7`, `usp`, `isp`, `vbr`) |
| `disassemble` | Instructions from an address (the PC by default), with the system call an A-line trap makes (`; _NewWindow`) |
| `breakpoint` | Set, clear, clear all, or list. Kinds: `exec`, `read`, `write`, `access`, `exception`, `crash`, `trap`, `interrupt`; with a `condition` and a `skip` |
| `cpu` | `halt`, `resume`, `step`, `step_over`, `step_out` |
| `trap_history` | `start`, `stop`, `read`: the system calls the program made, by name, with the PC they were called from and the cycle |
| `instruction_history` | `start`, `stop`, `read`: the last instructions the CPU ran, disassembled, with branches marked taken or not |

An address is `$hex`, `0xhex` or decimal, or a register (`pc`, `sp`, `a0`-`a7`, `d0`-`d7`, `usp`,
`isp`, `vbr`), or the name of a function or global of the program, or a line of its source
(`looptest.c:94`), with `+` or `-` an offset: `sp`, `a0+4`, `pc-$10`, `gCount`. See [Symbols](#symbols).

**When the CPU stops.** A breakpoint stops it. Every call that waits for the guest then fails, at
once, with a report (`Halted` in `mcp/src/driver.rs`, `stop_report` in `mcp/src/debug.rs`): why and
at which cycle, the PC, where the instruction was, the next instructions, 32 bytes of stack and the
registers. `registers`, `memory` and `disassemble` still work, and so does `state` (the windows as
they were); `save_state` too. `cpu resume` lets it go; it doesn't run by itself, so a `run` or a
`wait_idle` after it. Nothing stops the CPU unless asked: with no breakpoint, the debugger changes
nothing.

**Stopping on a crash.** `breakpoint` `crash` sets the exception-vector breakpoints of the
program-going-wrong exceptions: bus error, address error, illegal instruction, divide by zero, CHK,
TRAPV and privilege violation, but not the A-line and F-line traps, which are how a program calls
the system. When the CPU takes one it stops, and the report says where the exception was taken,
from the frame it pushed (SR, the PC of the faulting instruction, the vector's offset), with the
instruction. For LoopTest's Test/Illegal Instruction: "exception Illegal Instruction (vector $10)",
"the exception was taken at $00746C3E (SR=$2004)", `$00746C3E  4AFC  ILLEGAL`: its own `illegal`
instruction in its own code. **Set it after the Mac has booted:** the ROM probes the NuBus slots
with bus errors, and a `crash` breakpoint at power on stopped again and again at
`$40805E84  MOVE.b (A1),D0`, with A1 `$FEFFFFFF`, `$FDFFFFFF`, `$F8FFFFFF`…, the first at cycle 48.6M.
Breakpoints by `exception` name or vector offset (`trace`, `line_a`, `line_f`, `format_error` too)
are there for the rest.

**A trap breakpoint** (`trap` `NewWindow`, or `$A913`) stops at the A-line dispatcher, with the
frame on the stack: the report says the trap was called at, say, `$00746730` and shows the trap's
word there, `A91A  LINEA ; _SetWTitle`, and the instructions after it: the caller, which is what
matters. **A memory breakpoint** (`read`, `write`, `access`) stops after the instruction that
touched the address: `write $16A` (the tick count) stopped in the ROM's timer code. **`exec`**
stops with the PC at the address, before it runs.

**`step_out`** runs until the stack pointer is above where it was, so in a trap's dispatcher it
stops at the routine's entry, not at the end of the routine; `step_over` runs to after a call. If
they find nothing within `budget` cycles the CPU is still running, and `cpu halt` stops it.

**Trap history** keeps the A-line traps in a ring of 10,000 calls. Names come from the trap table
(`snow_core::util::mac::traps`), with flags handled: the word as the table has it first (it lists
`NewPtrClear` and `NewPtrSys` as routines of their own), then without bit 10 for a Toolbox trap, or
bits 8 to 10 for an OS trap.

What had to change in the core, and what was found:
- **The core says which breakpoint it hit.** It had a latch and no reason. `CpuM68k` keeps
  `last_breakpoint`, set where the latch is (nine places), and `Emulator::take_last_breakpoint`
  hands it over once, so a stop is never reported with an older stop's cause. `Emulator` also got
  `registers`, `is_running`, `breakpoints`, `read_memory` and `systrap_history`, read directly, as
  the driver owns the emulator.
- **The trap and vector tables moved to the core** (`core/src/util/mac/traps.rs`), and the
  frontend re-exports them, so there is one. The frontend's own lookup of a name masks the other
  way round (it clears bits 8 to 10 of a trap with bit 11 set, which is a Toolbox trap, whose
  number is in them); I left it alone and wrote the lookup correctly, with tests, in the core.
- **The driver's loops had to know the CPU can stop.** They wait for cycles to pass, and a stopped
  CPU never passes them. `tick` is an error once the CPU has stopped; `pump` takes commands and
  doesn't let time pass, which immediate reads and `save_state` use, so they work while it is
  stopped.

Checked live, with LoopTest, over the MCP protocol:
- `crash` set, then Test/Illegal Instruction: the next call that waited for the guest failed with the
  report above, `registers` and `disassemble` and `memory sp` worked (the stack's first bytes
  were the frame, `20 04 | 00 74 6C 3E | 00 10`), and after `clear_all` and `cpu resume` the system
  ended the program as before;
- `trap_history`: started, one click, read back by name (`FrontWindow`, `InvalRect`, with the PC
  and cycle of each), and filtered with `name`;
- `trap` `SetWTitle`: a click stopped at the call, the report named the caller in LoopTest;
  `step` moved the PC by one instruction; `step_out` stopped on its own breakpoint; a bad trap name
  is refused;
- `write $16A`: stopped in the ROM's timer code; `memory $16A` showed the counter; `step` ran on;
  `clear_all` and `resume` left the program working;
- at power on, `crash` stopped over and over in the ROM's slot probe, as above;
- 86 tests in the MCP crate, 16 of them for `debug.rs`, and 6 for the trap names in the core. The
  core's 126 `singlestep` failures are the missing CPU test data, as before.

A stall of 187 s on one click, right after switching trap recording on, happened once and didn't
come back in three tries; recording costs nothing measurable (20M cycles in 0.46 s with it on and
off). The cause is not known.

`write_memory` patches the guest's memory (hex bytes at an address, as `memory` takes one) and shows
what is there after; it stops at the first byte that can't be written (nothing mapped there) and says so. ROM can be
patched, in the running Mac only.
`write_register` sets pc, sr, d0-d7, a0-a7, usp, isp or vbr, and returns the registers; a PC write
refills the prefetch, so a step or resume goes on from there. Checked live with LoopTest: `write_memory gCount 0000002A` then an Increment click gave 43; `d0`
set and read back; an odd PC refused.

`instruction_history` (`start`, `read`, `stop`) keeps the last 10000 instructions the CPU ran, which
the core already could (`SetInstructionHistory`), and reads the last `count` of them as disassembly
from the bytes that were fetched, with the function and source line, `[taken]` or `[not taken]` on
branches, and the exceptions the CPU took. It slows the guest while it is on (each entry keeps the
registers before and after), so start it just before what you want to see. The driver turns off the
core's habit of putting the whole history in every status update (`set_history_events`), which only
a frontend that shows it wants. Checked live: stopped at `ShowState` after an Increment click, the
trace showed `DoContent` loading `gCount` (`$007628A0`), adding 1, storing it and calling `ShowState`.

A breakpoint can have a `condition` and a `skip` (`mcp/src/guard.rs`). The core stops at every hit;
the driver asks the breakpoint's guard, and if the condition doesn't hold, or the hit is one to let
by, sends `Run` and the guest goes on without the call that runs it noticing. A condition is `left
op right`: operands are a register, a number, a function or global of the program (resolved when
the breakpoint is set), or memory, `[a0+4]`, `[gCount].w` (`.b`, `.w`, `.l`, the default); operators
`==  !=  <  <=  >  >=` and `&` (all the right's bits set). `skip` counts only the hits the condition
holds for. Setting the same breakpoint again replaces its guard; `list` and `set` show it. Memory
that can't be read stops, as does anything else that can't be decided. Checked live: `exec
ShowState if [gCount] == 3` let two Increment clicks through and stopped on the third; `skip 1`
let one by. The guard lives in the driver, not the core, so it isn't in a saved state.

Not done: breakpoints
that survive `load_state` (a restored Mac has the ones in its state, but not their conditions, which
the driver keeps; not checked), other CPUs'
exception frames than the 68040's (the frame is read as SR, PC, and a word: the 68000's group 0
frames have more before them), and a system error that shows a bomb.

## Symbols

A crash report that says "the exception was taken at `$00746C3E`" is a long way from the line that
caused it. With the program's symbols it says `<DoMenu+0xE0>`. Retro68 writes them next to every
build, in an ELF file: `LoopTest.bin` has `LoopTest.code.bin.gdb`. **`deploy` and `launch` load that
file by themselves** when it is beside the `.bin`, and say `"symbols": "1127 from …"` in their
result; `symbols` `load` does it by hand (the `.gdb` or the `.bin`, and `application` if the guest
calls the program something else), and `clear`, `status`, `refresh`, `lookup` and `list` do the
rest. Only one program's symbols are loaded: a new `deploy` or `launch` replaces them, `boot` drops
them, `load_state` keeps them and places them again.

Where they show:
- an address can be a function's name, in any tool that takes one: `memory ShowState`, `disassemble
  DoMenu+$20`, `breakpoint exec DoMenu`;
- `disassemble` puts `<DoMenu+0xE0>` after each address, `registers` has `pc_in`, and a stop report
  says where the PC and the instruction that faulted are, and which function an `exec` breakpoint
  is in;
- `trap_history` names the caller of each system call: `PC=$00746730 <ShowState+0x12C>  _SetWTitle`.

Only the program's own code has names. The ROM and the System, whose addresses are above and below
it, don't. The functions that Retro68 links into the program do (`_start`, `Retro68Relocate`, the
C library's): 618 of the 1127 in LoopTest's file were in memory, the rest being in segments that
weren't loaded.

**How an address in the guest becomes a name.** A program is linked at addresses from 0 and loaded
as CODE segments, each a resource that the Segment Loader puts where it likes, so the same function
is at different places under `deploy` and under `launch` (LoopTest's `illegal` instruction is at
`$00746C3E` from a deploy and `$007299BE` from a launch, and is `DoMenu+0xE0` in both). The ELF
file has one section per segment (`.code00002` is CODE 2; a single-segment program's is `.text`,
CODE 1) with its link address, and the symbols in it. The guest's resource maps say where each
loaded CODE resource's block is, and the code starts after its header. So a function's address is
the segment's start, plus its link address less the section's (`SymbolTable` in
`mcp/src/symbols.rs`, which reads the ELF by hand: 32-bit big-endian, the section headers and the
symbol table, with no new dependency; `resources_of_type` and `read_code_segments` in
`core/src/util/mac/resource.rs`, with their own `GuestRead::CodeSegments` read).

Found by checking a name against the ELF: **the CODE header isn't always 4 bytes.** The first
version assumed 4 (the near-model header) and put every name `0x24` bytes off, so the `illegal`
instruction read as `DoMenu+0x104` and not the `DoMenu+0xE0` that `objdump` gave. A far-model
segment, which Retro68 makes for the segments after the first, has a header of `0x28` bytes and
starts with `$FFFF`; the first word says which. A block whose first word can't be read has no
address, not a guessed one. The test that caught it, and now guards it, is
`a_real_retro68_build` in `mcp/src/symbols.rs`, which runs against a real `.gdb` (it is ignored
unless `SNOW_MCP_GDB` names one) and expects `$746C3E` to be `DoMenu+0xE0`.

**When it is placed.** The segments' places are read after a `deploy`, a `launch`, a `load_state`
and a `symbols` `load` or `refresh`, and while the CPU is stopped, when it takes no time. In
between they are as they were last read: the Memory Manager can move a segment that isn't locked,
so a name can be stale for a program that unloads and reloads segments. The read is of the
program's own resource maps, which are the current process's, so it is done when the program is the
current process (as a crash leaves it) and otherwise when the program next asks for an event.

Checked live, with LoopTest:
- under `deploy`, with `crash` set, Test/Illegal Instruction gave "the exception was taken at
  `$00746C3E <DoMenu+0xE0>` … `ILLEGAL`", `symbols lookup` of that address gave `DoMenu+0xE0`, and of
  `DoMenu` gave `$00746B5E`; `disassemble DoMenu` showed `LINK.w A6,#-264`;
- `trap_history` of a click: `<ShowState+0x12C>  _SetWTitle` and `<ShowState+0x15E>  _InvalRect`,
  the offsets `objdump` gave;
- `breakpoint exec DoMenu` stopped the program on entering it, `exec ShowState` likewise, both by name,
  and `cpu resume` went on;
- under `launch`, after deploying SnowLaunch (whose symbols loaded, and were replaced), LoopTest was
  somewhere else and the report still said `<DoMenu+0xE0>`;
- 101 tests in the MCP crate, 10 for the ELF reader and the table, 4 for symbols in the debugger's
  vocabulary, and 11 in the core for the resource maps.

### Global variables

A multi-segment Retro68 program (the linker's `_MULTISEG_APP` symbol is 1) keeps its globals in its
A5 world: the data and bss end where A5 points, so a global is at `A5 - (end - link address)`, `end`
being the link address of the end of the bss (`relocate.c`: `data_displacement = a5 - _ebss`).
`CurrentA5` (`$904`) is read with the CODE segments, so the globals are placed when the code is,
and a global's name is an address in any tool that takes one: `memory gCount`, `write_memory gShout
01`, `breakpoint write gCount`. `symbols` status says how many globals there are and where A5 is.
Checked live with LoopTest (26 globals, A5 `$00762D90`, `memory gCount` at `$007628A0`). A single-segment program allocates its bss
elsewhere and has no globals here. A static local (`savedSecs.1`) is named as the linker has it.

Not done: C++ names (they stay mangled), symbols for a second program at once,
and the System's or the ROM's. Source lines are below.

### Source lines

A function is not yet a line. With the program built with `-g`, an address is also `looptest.c:233`:

```
the exception was taken at $00746C3E <DoMenu+0xE0> looptest.c:233 (SR=$2004)
  $00746C3E <DoMenu+0xE0>  4AFC             ILLEGAL   ; looptest.c:233
  $00746C40 <DoMenu+0xE2>  6036             BT.b 00746C78   ; looptest.c:246
```

- **Where:** stop reports, `registers` (`pc_line`), `trap_history` (the caller:
  `PC=$00746730 <ShowState+0x12C> looptest.c:94  _SetWTitle`), breakpoint descriptions, and
  `symbols` `lookup` (with the full path as `file`). `disassemble` puts the line in a comment where it
  changes from one instruction to the next, and the system call after it.
- **The text of the line** is under a stop report's `PC=` line and in `registers` as `pc_source`,
  trimmed, read from the file on the host at the path the build recorded. If the file isn't there
  (built elsewhere, moved), it is left out and nothing else changes.
- **A line is an address,** in any tool that takes one: `breakpoint exec looptest.c:233`, `memory
  looptest.c:94`, `disassemble looptest.c:94-4`. It is where the code of that line is, the lowest
  address of a statement, and a line that has no code is the next that has some, as in a debugger.
  The file can be the end of its path (`looptest.c`, `testapp/looptest.c`, not `k/looptest.c`).

**It needs `-g`.** Retro68's `.gdb` has line numbers only for what was compiled with it, and CMake's
default build adds none: LoopTest's had line numbers for the C library (built with `-g`) and none
for `looptest.c`, which `addr2line` hid by answering `looptest.c:?` from the ELF's file symbol.
`mcp/testapp/CMakeLists.txt` now has `target_compile_options(LoopTest PRIVATE -g)`; a program
without it still has names, and `symbols` `status` says (`lines_note`: "no .debug_line: build the
program with -g").

**The toolchain's own `addr2line` can't be used for these files,** which is why the line table is
read here (`mcp/src/lines.rs`, with `mcp/src/elf.rs` for the sections that it and the symbols
share). The linker that makes the `.gdb` file drops `.debug_rnglists`, and `addr2line` prints
`DWARF error: can't find .debug_rnglists section` and `file.c:?`. The line table itself, `.debug_line`,
is whole. `objdump --dwarf=decodedline` reads it, and so does this: the line number program of each
unit, DWARF 2 to 5 (the program's unit in LoopTest is DWARF 3, the C library's DWARF 5), run to its
rows, big-endian as the 68k is. An address is the last row at or before it, unless that row ends a
sequence; the way back is the lowest statement row of the line.

What was found in a real file, and handled:
- **The linker also drops `.debug_line_str`**, where a DWARF 5 unit keeps its file names. Those
  units (four in LoopTest's file, the C library's) can't be named, so they are left out and counted
  (`lines_note`: "4 units left out…"), and the program's own, which has its names inline, is read.
  Leaving a unit out is safe: each sequence ends with an end-of-sequence row, so an address in it
  has no line, and isn't taken for a neighbour's.
- **A relative directory is relative to the compilation directory,** the table's first. The test
  that said so failed on the first version, which joined nothing.
- **An address below a segment** overflowed an addition that was evaluated before its condition
  (`then_some` where `then` was wanted): a panic in debug builds, caught by a test.
- **Optimised code isn't in line order,** as the report above shows (`246` before `234`): a
  line is where the code was put, not where the source reads.

Checked against the toolchain: the opt-in tests `a_real_retro68_build` in `lines.rs` and `symbols.rs`
(`SNOW_MCP_GDB`, and `SNOW_MCP_DECODED_LINES` for the first) expect `$D772` to be `looptest.c:233`
(`__asm__ volatile("illegal")`), `$D264` and `$D296` to be 94 and 100 (the `_SetWTitle` and
`_InvalRect` calls), line 233 to be at `$D772`, **and every one of the hundreds of rows `objdump`
decodes for `looptest.c` to be what this reads at that address.**

Checked live, with LoopTest built with `-g`: `symbols lookup looptest.c:233` gave `$00746C3E`
(`DoMenu+0xE0`) and `looptest.c:94` gave `$0074671E`; `breakpoint exec looptest.c:94` stopped the
program on the first instruction of that line, and said so; the crash report is the one above;
`disassemble looptest.c:94-4` showed the comments at lines 92 and 94; and `trap_history` named the
caller of `_SetWTitle` with its line. 117 tests in the MCP crate (10 for the line program, 3 for lines in
the symbol table, 3 for lines in the debugger's vocabulary, and the ELF reader's), 2 more that are
opt-in.

Not done: the file's column and the inlined-function information of the
DWARF, lines for the C library's units whose names were dropped, and a source line for a program
without `-g`.

## Saving and restoring the Mac

`save_state` writes the whole Mac, its memory, CPU and devices, and the contents of its boot disk,
to a new file; `load_state` replaces the Mac that is running with the one in a file. It uses Snow's
`savestates` feature (the `savestates` feature of `snow_core`, which the server now builds with).
The guest is paused between calls, so a state is exactly what the Mac was.

What matters about it:
- **The disk is in the state.** The file holds the SCSI disk's bytes (zstd-compressed) as well as
  the machine, so memory and disk can't disagree after a restore, which they would if the file
  only said where the disk is. A restore writes the disk to a copy.
- **That copy is next to the state file**, in a folder `restored-<time>-<pid>-<n>` that the server
  removes when the Mac is replaced or the server ends (`Scratch`, as for the clones that
  `read_file` makes). So what the restored Mac does to its disk isn't kept, and `read_file`,
  `launch` and the others use the copy. Killing the server with a signal it can't handle leaves the
  folder, about 250 MB.
- **Nothing is written over.** `save_state` refuses a path that exists, and one with no folder.
  `load_state` of something that isn't a file says so.
- The state's header has a screenshot, the model and the time (`load_state` says when it was saved).

Cost, on the Quadra 700 with a 250 MB System 7.5 disk: a save takes about 7 s (it compresses the
whole disk image) and the file is about 14.7 MB; a load takes 1.1 s, against about 10 s for a boot.

The use it is for is a **clean slate without a reboot**: `deploy` SnowLaunch once, `save_state`,
and for each run of a program `load_state` of that, then `launch`. Each run then starts with the
disk and memory the baseline had, which `launch` alone can't do (what the last program wrote stays).

Checked live over the MCP protocol:
- with LoopTest: two increments gave "Count: 2" and Save Report wrote `count=2`; after a save, three
  more increments gave "Count: 5" and the report said `count=5`; `load_state` gave "Count: 2" again,
  the report read `count=2` again (the disk was restored, not only memory), and the program went on
  working ("Count: 3" after another increment); a second save made a second file; saving over the
  first was refused and loading a missing file said so; and the restored-disk folder was gone when
  the server ended;
- the baseline use: a baseline saved with SnowLaunch up, then twice `launch` LoopTest, increment,
  Save Report (the report is there), `load_state` baseline (the report is gone): 2.6 s for a launch
  and 1.1 s for the load.

Not checked, or not done: a state with a floppy in the drive (SnowLaunch has ejected it, as it does
after each program), a Mac with a second SCSI disk (only the first image's copy is tracked for
`read_file`), another model, a state written by another build of Snow (the header has the Snow
version, and the load rejects a different file version, but a changed device model isn't
detected), keeping a restored disk's changes, and a faster save (one that only writes what has
changed since a base).

## Building Retro68

`deploy` needs a MacBinary that Retro68 built. This is how the toolchain was built here, on macOS
(Apple Silicon), in `~/src/github.com/autc04/Retro68-build`, next to the source.

**Dependencies.** Homebrew's `boost cmake gmp mpfr libmpc`, and `bison` and `texinfo`. The
bison that macOS ships is 2.3 and Retro68 wants 3.0.2 or later; Homebrew's is keg-only, so it has
to be put first on the `PATH` for the build, as below. Retro68's `multiversal` submodule must be
checked out: `git submodule update --init`.

**Build:**

```sh
brew install bison texinfo
mkdir ../Retro68-build && cd ../Retro68-build
PATH="$(brew --prefix bison)/bin:$(brew --prefix texinfo)/bin:$PATH" \
    ../Retro68/build-toolchain.bash
```

That builds the 68K, PowerPC and Carbon toolchains with the open-source Multiversal Interfaces,
which is enough to build and deploy a program. It takes a while, and puts the samples (for
example `build-target/Samples/Dialog/Dialog.bin`) in the build folder.

The 68K compiler is GCC 16.1.0 (`m68k-apple-macos-gcc` and `-g++`), and C++ defaults to C++20
(`__cplusplus` is `202002L`). Programs are written in C, C++ or assembly, plus Rez for resources.

**Apple's Universal Interfaces (optional).** They are more complete than the Multiversal ones, and
come with Apple's MPW 3.5 Golden Master disk image, `MPW-GM.img.bin`, which isn't redistributable.
The toolchain's own `ConvertDiskImage` and `hcopy` unpack it, so this comes after the first
build. hfsutils keeps its current volume in `~/.hcwd`, so give it a `HOME` of its own:

```sh
T=…/Retro68-build/toolchain/bin
D=…/Retro68/InterfacesAndLibraries
export HOME=$(mktemp -d)                 # for hfsutils only; use a new shell
$T/ConvertDiskImage ~/Downloads/mpw-gm.img__0.bin decoded.dsk >/dev/null
$T/hmount decoded.dsk
B='MPW-GM:MPW-GM:Interfaces&Libraries'
mkdir -p $D/CIncludes $D/RIncludes $D/Libraries/{Libraries,PPCLibraries,SharedLibraries}
$T/hcopy -t "$B:Interfaces:CIncludes:*.h" $D/CIncludes/
$T/hcopy -t "$B:Interfaces:RIncludes:*.r" $D/RIncludes/
$T/hcopy -r "$B:Libraries:Libraries:*.o"   $D/Libraries/Libraries/
$T/hcopy -r "$B:Libraries:PPCLibraries:*"  $D/Libraries/PPCLibraries/
$T/hcopy -m "$B:Libraries:SharedLibraries:*" $D/Libraries/SharedLibraries/
```

Then run the build again from the build folder, with the same `PATH`, and
`build-toolchain.bash --skip-thirdparty`, which doesn't rebuild gcc. It reports "Using Apple's
Universal Interfaces" and rebuilds the samples against them. (The `*.o` pattern for
`PPCLibraries` fails in `hcopy` with "globbing error"; `*` works.)

**A rerun needs a fix to Retro68.** `removeConflictingHeaders` in `interfaces-and-libraries.sh`
copies `strings.h` to `bsdstrings.h` and then deletes `Strings.h`, which on a case-insensitive
file system also deletes newlib's `strings.h`. It runs more than once in a build, and the second
call fails with `cp: …/include/strings.h: No such file or directory`. The change is to copy only
if `bsdstrings.h` isn't there yet:

```sh
[ -e "$1/bsdstrings.h" ] || cp "$1/strings.h" "$1/bsdstrings.h"
```

It is committed on a local branch of the Retro68 clone here, not upstream. Without it the second
build fails, and restoring `strings.h` from `bsdstrings.h` by hand doesn't help, as the same run
deletes it again.

## LoopTest, a program of our own

`mcp/testapp/` is a small application written to try the loop on something we built, not a Retro68
sample. It uses the Toolbox as an ordinary application does, so what it shows is in structures
that `state` reads:

- a window whose title is the state, "Count: 3" or "Count: 3 - Name", with a push button
  "Increment" and a check box "Double step" (which makes an increment worth 2);
- the Apple menu (About, desk accessories), File (Reset Counter Cmd-R, Settings... Cmd-comma,
  Quit Cmd-Q) and Edit;
- Settings...: a modal dialog with an edit field "Name" and a check box "Shout" (the name is shown
  in capitals); OK keeps the changes, Cancel doesn't;
- File/Save Report, which writes the state as text to the file "LoopTest Report" at the top of the
  volume and flushes the volume (`FlushVol`): see [Getting results out](#getting-results-out);
- About: an alert;
- A shift-click on Increment adds 10, to show a held modifier. It counts the keys it is sent without
  Command (`gKeyDowns`, and `gAutoKeys` for the repeats of one held down), for the same reason.
- Test/Steps/Small is a hierarchical menu of Steps (Add 1, Add 2, Add 3), a submenu of a submenu.
- Test/Steps opens a hierarchical menu (Add 10, Add 100, Add 1000, the second with an icon so that
  the items differ in height): see
  [Hierarchical menus](#hierarchical-menus).
- Test/Serial Report `printf`s the same text, which `serial_stdio.c` puts on the modem port; Test/Exit 3
  calls `exit(3)`, and the program's end writes `EXIT <n>` there: see [Output and exit status over the serial port](#output-and-exit-status-over-the-serial-port);
- a Test menu to make it fail: "Illegal Instruction" (an `illegal` instruction), "Hang" (a loop
  that never asks for an event), "Bus Error" (a read at an unmapped address, `0xF1FFFFFF`) and
  "Address Error" (a call to the odd address `0x1001`; the 68040 allows odd data addresses, so an
  odd instruction fetch is what faults).

It asks for events with `WaitNextEvent` and handles update events, so it reads as idle when it
waits for input. Closing the window quits too.

Build it with Retro68's CMake toolchain file, in a folder of your choice:

```sh
cmake -S mcp/testapp -B <build folder> \
  -DCMAKE_TOOLCHAIN_FILE=…/Retro68-build/toolchain/m68k-apple-macos/cmake/retro68.toolchain.cmake
make -C <build folder>
```

That makes `LoopTest.bin` (58 KB), which `deploy` takes. It built with no warnings, the first time
except for one include: the push button and check box constants are in `ControlDefinitions.h`,
which `Controls.h` doesn't include.

Checked live, driving it with the MCP tools only:
- `deploy` went idle after about 480M cycles (18 requests), and `state` read the whole menu bar and
  the window with both controls;
- `click_item` on "Increment" gave "Count: 1"; on "Double step" set its `value` to 1 and the next
  increment gave "Count: 3";
- File/"Settings..." with `choose_menu`, then `wait_idle` and `state`, read the modal dialog's items:
  OK as the default item, "Name:" disabled, the edit field `editing`, the check box. `wait_idle`
  works inside `ModalDialog`;
- `type_text` "snow" showed in the edit item's text, `click_item` "Shout" set its value, and OK
  changed the window's title to "Count: 3 - SNOW";
- Apple/"About LoopTest..." read the alert's items, and OK closed it;
- Cmd-Q with `key` ended it: `wait_idle` then named the Finder.

What it showed about the loop:
- A control in an ordinary window had no kind: `state` said "Increment" and "Double step" but not
  that one is a push button and the other a check box. It now does: see "A control's type is not
  in its record" under "What we've learned". LoopTest reads `button` and `checkbox`.
- A `value` of 0 is left out, so a missing `value` means 0.
- What the program draws, here the large count, is only in a `screenshot`. LoopTest keeps its
  state in the title for that reason.

Its Test menu showed what failures look like, and led to [Why a wait times out](#why-a-wait-times-out):
- "Illegal Instruction": System 7.5 catches it, quits LoopTest and the Finder shows the alert "The
  application “LoopTest” has unexpectedly quit, because an error of type 3 occurred." It is not a
  bomb with a Restart button, and the Mac stays usable;
- "Bus Error" and "Address Error" end the same way, with "an error of type 1" and "type 2" in the
  alert (the illegal instruction is type 3). Each is a crash of the application only; the Mac stays
  usable;
- "Hang": the window stays as it was, which looks the same as a healthy program doing work.

Not tried: dragging the window, Cmd-R and Cmd-comma, the Edit menu, the close box, desk
accessories, and a system error that does show a bomb.

## Drawn text

What a program draws as text, and no structure `state` reads, such as the large counter LoopTest
draws in its window, the Retro68 console's text, or `Raytracer`'s "pps" box, can be captured:
`drawn_text` `start`, let the guest run, `read`. It keeps the last 5000 pieces, each with the cycle,
the port, the pen's place when the call was made (where the text starts), and the characters;
`read` names the port by the window it is, from the current process's windows as they are when it
is read, and filters by `window` and `text`.

How: the CPU's trap watch (the one that follows `WaitNextEvent`) also stops on `_DrawChar` (`$A883`),
`_DrawString` (`$A884`) and `_DrawText` (`$A885`), and the call's arguments are read from the stack
above the trap's exception frame (6 bytes on a 68000 and 8 on the others): `DrawString` has a
pointer to a Pascal string, `DrawText` the buffer, the first byte and the count (the last of them on
top, as Pascal passes them), and `DrawChar` the character in the high byte of a word. The port is
`thePort`, which is not where A5 points, but one step further: 0(A5) points to QuickDraw's globals,
whose first field is `thePort` (the first try read the pointer to the globals, so every piece of
text was in the same "port", at (0, 0)). The A5 is `CurrentA5`, as a call made from the System has
its own in A5. The pen is `pnLoc` of the port (offset `$30`: vertical, then horizontal).
The core's `util::mac::read_draw_call` has the reading, with unit tests.

Checked live with LoopTest: after two Increment clicks, the capture had the counter, `"1"` and then
`"2"`, at (20, 130), which is the `MoveTo(20, 130)` before its `DrawString`; the buttons' titles
(`"Increment"` at (45, 35), `"Double step"`), which the Control Manager draws; and the window's
title, `"Count: 1"`, which the Window Manager draws in its own port (named by the port's address,
`port $000193B0`, as that isn't a window). A window is named by its title now, so text drawn
before a title changed has the new one. A piece of text is one call, not a line: a program that
draws a word at a time has a piece for each. Not done: `DrawChar`'s argument is as the Pascal
rules say (the high byte) but no program tried it, text drawn by `TextEdit` and other managers is
seen as the routines they call (so it is, when they call these), and graphics.

## Hierarchical menus

`state` lists a menu's hierarchical menus under `submenus` (`id`, `title`, `items`), and an item that
opens one has `submenu: true` (its ID is in the item, the mark byte of a menu item whose key
equivalent is `$1B`). `choose_menu` takes an optional `subitem`: it pulls down the menu, moves to
`item`, waits for the submenu to open beside it, moves the mouse to `subitem` in one step (so that it
doesn't cross the parent's other items and close the submenu), waits for it to be highlighted, and
releases. If anything fails, the mouse goes to a corner of the screen before it is released, so that
nothing is chosen by accident (releasing on `Hang` after "doesn't open a submenu" chose `Hang` before
this).

Where they are: the Menu Manager keeps them in the menu list after the menu bar's own entries. The
list's `lastMenu` says where the menu bar's end, and the block's size where the list does. System 7
leaves one entry that is not a menu (a word and zeros) before the first, so an entry that can't be
read as a menu is passed over rather than ending the list. A submenu that is pulled down is found
among the menus pulled down by its place in the list, and has its bounds and the item under the mouse
as a menu of the bar does.

Checked live with LoopTest's Test/Steps (Add 10, Add 100, Add 1000, a submenu with ID 140 that
`InsertMenu(.., -1)` registers, and `SetItemCmd(.., hMenuCmd)` and `SetItemMark(.., 140)` on its
parent item): `choose_menu` Test/Steps/Add 100 made `gCount` 100, and Add 1000 then 1100. The
Finder's own menus have none in the list until one is pulled down: its Apple menu's submenus
(Recent Applications, Control Panels, Automated Tasks) are made when the menu is, so `state` says
`submenu: true` for them and `submenus` is empty. `choose_menu` doesn't need them there: it reads
them once they open. Checked live in the Finder: apple/Recent Applications/SimpleText started
SimpleText, apple/Control Panels/Mouse opened the Mouse control panel's window (the Finder's), and a
wrong `subitem` is an error that lists the real ones (25 control panels, 8 automated tasks).

The first try at SimpleText failed, and the failure says why now ("the mouse went to …, the submenu
had been open at …"): the item's place was computed from the "top of the first item" the menu bar
definition saves for a menu pulled down, which is 0 for this submenu while the submenu was open at
y 214 to 294, so the mouse went to y 64 and closed it. A top that can't be the first item's (the menu
from there doesn't reach the bottom of what is shown) is replaced by the top of the menu, which is
where an unscrolled menu's first item is. A scrolled menu, whose top is above the menu's, keeps its
own.

A submenu whose items differ in height has no known place for them, as a menu with icons doesn't:
`choose_menu` walks down it, one pixel row at a time from the top of the menu, until the item
wanted is the one the Menu Manager says is under the mouse (the same walk as for the Apple menu,
`walk_to_item`, which now works on either a menu of the bar or a hierarchical menu by ID, `MenuRef`).
Checked live by giving LoopTest's "Add 100" an icon (`ICON` 257, 32 by 32, `SetItemIcon`), which
makes it taller than the others: every item of Steps was then walked to (the debug log, with
`RUST_LOG=snow_mcp=debug`, says "walking down Test/Steps to item 3"), and Add 1000, Add 100 and Add
10 gave `gCount` 1000, 1100 and 1110.

A submenu of a submenu is `subitem` as a list, one item for each menu that opens another:
`choose_menu` Test, Steps, `["Small", "Add 3"]` chooses Steps, then Small in the menu it opens,
then Add 3 in the menu Small opens (`pick_subitems`: each step waits for the menu the last item
opens, and goes to the next item in one move). `subitem` as text is a list of one. Checked live
with LoopTest's Steps/Small (menu 141, registered like 140 and named by the mark of Steps' fourth
item): Add 3 and Add 2 made the count 3 and 5, Add 100 of Steps 105, and a wrong path, whether an
item that opens no menu (`["Add 10", "Add 1"]`: "Test/Steps/Add 10 doesn't open a submenu") or a
missing item (the error lists the real ones), changed nothing.

Not done: pop-up menus, which were tried and found out of reach for now:
- A pop-up control (CDEF 63) is read as `kind: popup`, with its value (the chosen item's number) and
  `range` `[0, menu ID]`, as the control record has it, but nothing more: its `contrlData` is 0, so
  the menu handle isn't there, and the menu isn't in the menu list (the hierarchical-menu entries
  are only the application's own `InsertMenu(.., -1)`) until it is up.
- `PopUpMenuSelect` tracks the menu itself, not through `MenuSelect`: a pop-up that is held down
  isn't in the menu bar definition's saved state, so its place and the item under the mouse can't be
  read the way a submenu's are.
- LoopTest was given a Style pop-up in Settings (`CNTL` 131 of procID 1008 or 1009, `MENU` 131, in
  the dialog as a `Control` item) to try. Both resources were in the built program and the control
  was read, but it was not drawn in the dialog, and so no choice could be tried. Why isn't known (the
  popup's `contrlData` being 0 says its definition function didn't initialise it), and the pop-up
  was taken out again.
A way in that might work: press on the control, move by (option - value) items of 16 pixels, release,
and read the value back; it needs a pop-up that draws.

## Why a wait times out

A `wait_idle` that runs out of cycles used to say only that. It now says which case it is, from the
application's requests for events (`EventWaits`) and which process is current, in
`mcp/src/diagnosis.rs`:

| The application | The message says |
|---|---|
| never asked for an event, and is the current process | it is running but never asks (a program that polls the mouse doesn't) |
| never asked for an event, and isn't current | it didn't start, or failed before its event loop |
| asked, then stopped for more than 50M cycles (2 s of guest time), and another process is current | it is no longer running: it quit or crashed |
| stopped asking, is still current, and its last request has not returned to it | asleep inside the request, with a sleep longer than `settle`: settle for longer |
| stopped asking and is still current | hung, or busy without asking (a program that polls the mouse is) |
| is still asking, and has not stayed idle | each request finds an event or an update to handle, and how much work it did between requests, and how long it waited inside them |

`state` then follows, with the windows. After a crash that is the Finder's alert, whose text now
reads in full. The Dialog Manager draws `^0` to `^3` in static text from the strings `ParamText`
set, kept in the low-memory globals `DAStrings` (`$AA0`); the reader does the same substitution, as
the alert's text item held only "^0" before. A string it can't read stays as the placeholder.

Checked live with LoopTest, over the MCP protocol: "Illegal Instruction" gave "LoopTest is no
longer running: it last asked for an event 302318897 cycles ago and Finder is the current process,
so it quit or crashed", and "Bus Error" and "Address Error" gave the same, with the error type
(1 and 2) in the alert's text. "Hang" gave "LoopTest has not asked for an event for 302184554 cycles:
it is hung, or busy without asking". The "still asking" case is from the `Launcher` sample before
its update events were fixed; it isn't covered live, only by the unit tests.

This is said only when a wait times out. To stop at the moment a program crashes, with the faulting
instruction, set `breakpoint` `crash` ([The debugger](#the-debugger)): without it, `run` goes on,
and a crash between two calls is found at the next `wait_idle` or `state`.

### Work between requests

The core now measures what an application does between its requests for events
(`ApplicationWaits`): `waiting`, the cycles inside requests, which is time it was asleep and other
processes ran; `working`, the cycles from a request's return to the next request, which is its own
code and its Toolbox calls; `last_work` and `longest_work` (the longest stretch since it last
found something to handle); and `in_request`, whether the last request has not returned. `wait_idle`
reports `working`, `longest_work` and `waiting` when it succeeds, and a timeout says them for an
application that keeps asking.

How it is seen: the CPU has a return watch (`CpuM68k::add_return_watch`) that ends a step batch when
the PC reaches an address, once. At a request, the address the A-line exception stacked, after the
trap word or at it (the word before or at it is the trap), is where the request returns to, and the
cycle of the return is taken when the PC gets there.

What it showed, and what went wrong the first time:
- **`WaitNextEvent` calls `GetNextEvent`.** Each request is two traps, `$A860` from the application
  and `$A970` 200 cycles later from the System, and the inner one returns 20k cycles after, to
  System code, while the outer returns to the application about 2M cycles later. Counting both made
  the application look busy for 2M cycles between every pair of requests. Only a request made from
  the application's own code, whose return address is between `ApplZone` (`$2AA`) and
  `CurStackBase` (`$908`), is timed; the others still count as requests.
- **LoopTest:** about 380k cycles of work to start, then each Increment click about 2.5M cycles (the
  control tracking and the window title), and otherwise it spends its time in `WaitNextEvent`: a
  request returns about every 2M cycles, and the next one comes about 100 cycles after.
- **A modal dialog has no requests of its own.** Inside `ModalDialog` the application makes no
  request from its code, only the Dialog Manager's, so the time looks like work until the dialog
  ends.

What it is not used for: `is_idle` still says an application is idle by its recent requests finding
nothing, for `settle` cycles. Reading `in_request` as asleep would make an application that sleeps
longer than `settle` idle, and would have a program that crashes inside a request read as idle for as
long as its return is never seen. A bounded version of that, with the process list, is the next
step; for now a timeout says that it is asleep.

## Getting results out

A program tells the host what it did by writing a text file and flushing the volume, and the
`read_file` tool returns it, with no shutdown and no code in the guest beyond the program's own.

`read_file` takes a path from the top of the volume, `:Folder:File`, and an optional `max_bytes`
(64 KiB by default, 1 MiB at most). It returns the file's data fork as text: MacRoman decoded, and
the carriage return that ends a Mac line as a newline. A file that is longer is cut, and says so.

How it is safe: the guest has the disk image open and caches the volume, and hfsutils writes the
volume when it unmounts (`humount`). So the tool never opens the live image. It clones it (`cp -c`,
which costs no space on APFS), reads the file from the clone with `hcopy -r`, and removes the clone
(the only thing the server removes, and only the folder it just made: `Scratch` in
`mcp/src/deploy.rs`). The guest is paused between calls, so the image isn't changing while it is
cloned.

What the program has to do: write the file and call `FlushVol` on the volume. Only then is the file
in the image. LoopTest's Save Report does `HCreate`, `HOpen`, `FSWrite`, `FSClose` and `FlushVol`.
Without the flush the file may be missing or stale; the tool can't tell which.

Checked live with LoopTest: on a probe, the file was on a clone of the run's disk as soon as Save
Report returned, with the Mac still running. Through the tool, after two increments and "snow" in
Settings, `read_file` of `:LoopTest Report` returned `LoopTest`, `count=2`, `name=snow` and
`shout=0`, one to a line. Before Save Report the tool said there was no such file; `max_bytes` 12
gave `LoopTest\ncou` and "[cut at 12 bytes]"; a path that starts with `-` is refused (it would be
taken for an option); and the run folder held only `hdd0.img` and `pram` afterwards.

Not done: a file the guest hasn't flushed, binary files or the resource fork (it is the data fork,
as text), and writing a file to the guest.

### Output and exit status over the serial port

A program can also write to the modem port, with no file and no flush, and the `serial` tool reads
it as the program runs: output that is there even if the program then crashes or hangs, and an exit
status.

- **In the guest:** add `mcp/testapp/serial_stdio.c` (and `.h`) to the program and call
  `SerialStdioInit()` first in `main`. `printf` and `fprintf(stderr, ...)` then write to the modem
  port, unbuffered (so it is out even if the program then crashes), a newline as the carriage return
  a Mac line ends with, and the program's end, `return n` from `main` or `exit(n)`, writes the line
  `EXIT <n>`. The file replaces two functions Retro68's libretro lets a program replace:
  `_consolewrite`, which got what is written to stdout and stderr and dropped it, and `_exit`, whose
  weak definition only calls `ExitToShell`. Underneath it is `OpenDriver("\p.AOut")`, `SerReset(ref,
  baud9600 + data8 + noParity + stop10)` and `PBWriteSync`, if a program would rather write to the
  port itself. A program that crashes or hangs writes no `EXIT` line.
- **A program with stdio is bigger:** LoopTest went from 58 KB to 103 KB with `printf` linked, over its
  100 KB partition, and it failed at once with "an error of type 15" (the Segment Loader out of
  memory) and the name "unknown". Its `SIZE` resource is 512 KB now: a program that takes `printf`
  needs a partition for its code and its heap.
- **On the host:** the core already sends what the SCC transmits as `SccTransmitData`; the driver
  keeps the bytes of each port (`mcp/src/serial.rs`, the last 1 MiB, with a running count). `serial`
  `read` returns `text` (MacRoman, carriage returns as newlines) since the cursor `since`, the `next`
  cursor, and `exit`: the status of the last `EXIT <n>` line, or null, which means the program hasn't
  said (running, crashed, hung, or not one that writes it). `lost` says how many bytes were dropped
  from the front. `send` puts ASCII text on the port for the guest to read, and `clear` empties the
  log (a cursor from before then reads `lost`).
- **The printer port is not for this:** it carries AppleTalk's traffic (2 KB within a boot), so
  `port` is `modem` by default.

Checked live with LoopTest: Test/Serial Report (a `printf`) gave `LoopTest\ncount=1\nname=\nshout=0\n`, a
read `since` 10 gave the rest, Test/Exit 3 (`exit(3)`) ended the log with `EXIT 3\n` and `exit` was 3, and
Cmd-Q (`return 0`) gave `EXIT 0\n` and 0. `send` is
only known to be taken by the driver; LoopTest doesn't read the port.

Not done: input to a program (LoopTest doesn't read; `scanf` isn't wired: `_consoleread` returns
-1), flow control and baud rates (the SCC model takes whatever is written), and a program that
doesn't include `serial_stdio.c`.

## Test setup

The test machine lives outside the repo, in `~/snow/quadra700` (Quadra 700, 32 MB, System 7.5). Its
`README.md` covers the layout. The main pieces:

- **`base/`:** read-only images, never booted. The boot disk was shut down cleanly, so it starts
  without the "not shut down properly" alert.
- **`new-run.sh <label>`:** makes a new, uniquely named run folder with fresh copies of the
  base disk and PRAM. It never deletes or overwrites anything.
- **`boot-headless.sh`:** boots a fresh copy with `mac-tests-runner` and logs the window list.
- **`tools/snow-drive`:** a scripted-input driver on `snow_core`. Its steps:
  - `until-idle:<settle>`
  - `until-dialog` / `until-no-dialog`
  - `key:<scancode>`
  - `move:<x>,<y>`, `down`, `up`
  - `menu:<title>/<item>`, which chooses a menu item by name
  - `windows`, `menus`
  - `shot:<png>`, `dump:<file>,<addr>,<len>`

## What we've learned

- **A control's type is not in its record.** A `ControlRecord` has a handle to its definition
  function (`contrlDefProc`, at offset `$18`) and nothing like a `procID`. Its top byte holds the
  variation code, and the rest is the handle of the 'CDEF' resource that was loaded: `$00018C40`
  for the push button "Increment" and `$01018C40` for the check box "Double step" in LoopTest, so
  the variation is 0 and 1 and the definition function is shared. The variation alone doesn't say
  what it is, as a scroll bar (CDEF 1) and a push button (CDEF 0) both have variation 0. The
  resource ID comes from the Resource Manager's maps: `TopMapHndl` (`$A50`) is the map of the most
  recently opened file, each map links to the next, and a type list's reference entries have the
  handle of the resource if it is loaded (`core/src/util/mac/resource.rs`). CDEF 0 with variation
  0, 1 and 2 is a push button, check box and radio button (bit 3, `useWFont`, is ignored), CDEF 1
  a scroll bar and CDEF 63 a pop-up menu; any other is `custom`, with its `cdef` if known. If the
  maps can't be read the control is `custom` and is still read. Checked live: LoopTest's `button`
  and `checkbox`; the `Dialog` sample's `radio`, `checkbox` and `button`; the Finder's windows'
  `scrollbar`s. Not checked: a pop-up menu or a custom control on a real program.
- **The low-memory globals belong to one process at a time.** Under System 7 they hold whichever
  process is running when they're read. During boot, `CurApName` holds garbage until the first
  application sets it, so the readers report no application until then.
- **Applications do work between event requests.** The Finder starts its first request before
  it has any windows. It then does its startup work in chunks between requests, up to 10M cycles
  apart. So "requests find nothing to do" is only trustworthy with a recent request and a settle
  time longer than the application's longest gap. 2M cycles is enough after a click or key, and
  20M after boot.
- **Launches break the cooperative-multitasking assumption.** While Calculator was launching, the
  Finder kept making idle requests in the background, so a global `until-idle` returned before
  Calculator was up. Idle is now kept per application, and reads can be made at an
  application's own event request. Plain reads still see whichever process is current.
- **An update the application ignores no longer holds up idle.** A visible window with an update
  region counts as something to handle, but an application handles an update event before its
  next request, which clears the region. A region that is the same at the application's next
  request is one it ignores (`Launcher` never calls `BeginUpdate`), so it isn't counted again; a
  new or changed region, or anything in the event queue, still is. `EventState::is_idle_after`
  compares with the state at the same application's previous request. Not covered: an
  application that invalidates the same rectangle before every request, as an animation might,
  looks idle to this.
- **The boot-time alert was held up by a queued event, not an update.** With the "not shut down
  properly" alert up, the debug log of the Finder's requests (`RUST_LOG=snow_core::emulator=debug`)
  showed `queued: 1` and no update regions at every request, 24000 cycles apart: an event that it
  never takes. Reading the queue entry (`qHead` at `$14C`, then `evtQWhat` at offset 6, `evtQMessage`
  at 8, `evtQWhen` at `$C`) showed what it is: `what` 7, a disk-inserted event, message `$00000008`,
  posted at boot. The alert is modal, and its requests don't take disk events; the Finder's own
  loop would. So a queued event is treated as an update region is: `EventState` keeps each event
  (`QueuedEvent`: what, message, when), and one that is still there, the same, at the same
  application's next request is one it doesn't ask for, and isn't waited for. A new event is, and so
  is the same event posted again (`when` differs). Checked live: booting a disk that was not shut
  down cleanly, `wait_idle` returned for the Finder with the alert up (460M cycles from boot, 915
  requests), where it had timed out; `click_item` OK and `wait_idle` then returned too.
- **While a menu is pulled down, the Menu Manager changes menus, especially the Apple menu.** An
  occasional read returns `None` then, so drivers retry.

## Gaps in the build and test loop

What is missing for building our own Toolbox programs and testing them here, from the list above
and from the Retro68 samples. The first three groups decide whether the loop can be trusted; the
rest is coverage that can grow as programs need it.

**Idle detection**
- An application that invalidates the same rectangle before every request looks idle, as an
  update region that stays as it was is ignored.
- A program that polls `Button()` or the keyboard, as `Raytracer` does, never asks for an event,
  so `wait_idle` can't work. `deploy` reports it as running (`idle: false`), and the agent then uses
  `run` and `screenshot` or `state`.
- Work between requests is measured ([Work between requests](#work-between-requests)) but not yet
  used to decide idleness, so settle times are still tuned by hand (2M cycles after input, 20M after
  boot), and an application whose sleep in `WaitNextEvent` is longer than `settle` is not seen as idle.

**Failures and results**
- A crash is recognised when a wait times out ([Why a wait times out](#why-a-wait-times-out)), and,
  with `breakpoint` `crash` set, at once, with the faulting instruction ([The debugger](#the-debugger)).
  Only the illegal instruction, the bus error and the address error have been tried. A hang still
  can't be told from work done without asking (the debugger can say where the CPU is), and a system
  error that shows a bomb isn't recognised.
- Exit status and program output come only from a program that writes them: to the modem port
  ([serial](#output-and-exit-status-over-the-serial-port)), or to a file it flushes
  ([Getting results out](#getting-results-out)). A file it doesn't flush may not be on the disk.
- The debugger reads, writes, traces and stops on conditions ([The debugger](#the-debugger)), and
  knows a program's functions, globals and source lines ([Symbols](#symbols)). A condition reads
  bytes, words and longs, not a variable by its type; a global needs a multi-segment program; and
  the System's and the ROM's routines have no names.

**Deploy and launch**
- Only one program of our own has been deployed, [LoopTest](#looptest-a-program-of-our-own). One
  that needs a document or a larger partition may behave differently.
- Each deploy is a full boot (about 10 seconds). `launch` starts a program in the running Mac in
  2.6 to 5 seconds, from an 800K floppy, so for a program small enough; the guest keeps what the
  last program did ([Starting a program without a reboot](#starting-a-program-without-a-reboot)).
- Only the Quadra 700 with System 7.5 has been used. System 6 has no Startup Items folder and
  needs another launch path.
- INITs and other non-applications can be installed with `folder`, but not observed:
  `SystemExtension` booted, and whether it ran couldn't be told.

**Reading the UI**
- Not read yet: TextEdit fields outside dialogs, List Manager lists, and pop-up menus (hierarchical
  menus are: [Hierarchical menus](#hierarchical-menus)).
- QuickDraw's text is captured ([Drawn text](#drawn-text)), but not its graphics: the shapes in
  `WDEFShell`'s window, and text that is drawn as pictures or with a program's own fonts, show only
  in a `screenshot`.
- `state` lists the running application's windows only, so windows of applications behind it
  aren't seen.
- Menu item positions are computed only for menus whose items are all the same height; the Apple
  menu with icon items needs a walk down the menu.

**Input**
- `type_text` and `key` assume a US keyboard.
- Mouse events in a drawing area that isn't a control haven't been tried. A key held down works:
  `key` `shift` with `action` `down`, then `click_item` on LoopTest's Increment, then `action` `up`
  made the count 11 (a shift-click adds 10) where a plain click made it 1, and the next plain click
  12, so it was let go. A key held long enough auto-repeats, as it does on a Mac: LoopTest counts the key events
  without Command, and a plain `key` press made 1 `keyDown` and no `autoKey`, while `key` `a` down,
  `run` 75M cycles (3 s of guest time) and up made one more `keyDown` and 27 `autoKey` events, which
  is the Event Manager's repeat (a delay, then about ten a second here). So a program that acts on a
  held key, a game's or a repeated arrow, sees what it would on real hardware.
  Dragging works with `mouse`: down on LoopTest's title bar at (200, 50), a few moves, up, and its
  window went from (40, 60) to (140, 160), as far as the mouse went.

**Workflow**
- `wait_for` waits for a window title or an item's value or text ([Waiting for a condition](#waiting-for-a-condition)),
  but there is no assertion that fails at once: a check of the state now, without waiting, is still
  `state` and a comparison by hand. Nothing says a condition is not true, with no wait.
- `save_state` and `load_state` checkpoint the whole Mac ([Saving and restoring the Mac](#saving-and-restoring-the-mac)).
  A save takes about 7 s, which is too slow to do for every step; a state is the boot disk's
  contents and memory only, and nothing else of the machine has been tried.
- Run folders accumulate: the server never deletes them, by design.

## What's next

In rough order:

1. **Use the work between requests to decide idleness,** so that an application asleep inside a
   long `WaitNextEvent` reads as idle, safely: that needs to know the application is still a process
   (the process list), so that a crash inside a request doesn't read as idle.
2. **More tools for the control surface.** `snow-drive`, the scripted-input driver in
   `mac-tests/runner`, could be replaced by `snow-mcp --script`, which already runs the tools; what it
   has that the tools don't is the exact input a recorded run replays.
3. **More programs of our own.** [LoopTest](#looptest-a-program-of-our-own) is deployed and driven.
   Next are ones that need what it doesn't: a document, a list, a TextEdit field, other errors. Then
   the items under [The deploy loop](#the-deploy-loop): a document, a System 6 disk.
4. **More of the UI:** pop-up menus, List Manager lists such as the Standard File
   dialog's file list, and TextEdit fields outside dialogs. Also a capture of QuickDraw's
   graphics (shapes and pictures), for content no Toolbox structure describes.
