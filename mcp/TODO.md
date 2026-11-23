# MCP TODO

Ideas for the Snow MCP server and its tests, from looking at how to check
what a guest draws without an image.

## Seeing what is drawn

`pixels` (a region's colors and rows of pixels) is done. Around it:

- **Capture QuickDraw calls like `drawn_text` does.** `FrameRect`, `PaintRect`,
  `FillRect`, `FrameOval`, `LineTo`, `CopyBits` and the rest, with the rectangle,
  pattern and port of each call. It proves what the guest asked for, not what was
  rendered, but it says which call drew a wrong pixel when a `pixels` assertion
  fails. Same hook as `drawn_text`, more traps.
- **Read an offscreen bitmap from guest memory.** A test app that draws into a
  GWorld, `BitMap` or `PixMap` it owns publishes `baseAddr` and `rowBytes`; the
  `memory` tool then checks the bytes, with no screen involved. A tool that reads
  a `PixMap` by address and describes it as `pixels` does would save decoding
  rows by hand.
- **Self-checking test apps.** The app draws, verifies with `GetPixel` or
  `CopyBits` into its own bitmap, and reports pass or fail on the serial port or
  in its window title. Tests QuickDraw against the toolbox, not the screen.
- **`pixels` for indexed color.** It reports the RGB the emulator rendered; the
  color table index (and the palette) would say which entry was drawn.
- **Compare two regions, or a region with a stored one.** "These two rects are
  identical" without printing either; a hash of a region for regression tests.

## Test coverage across Snow's Macs

One machine per CPU class says little about the memory controller, video, SCSI
and floppy differences inside it. Recommended set, with what each covers:

| Machine | CPU | System | Covers |
|---|---|---|---|
| Plus | 68000 | 6.0.8 | original compact Mac, 1 bit |
| SE FDHD | 68000 | 7.5.3 | have it (and 6.0.8) |
| Mac II | 68020 | 7.0 or 7.1 | NuBus video (Toby), first color Macs |
| SE/30 | 68030 | 7.5.3 | built-in video |
| IIcx or IIx | 68030 | 7.1 or 7.5.3 | NuBus 68030 |
| LC III | 68030 | 7.5.3 | LC-family ASIC and video |
| Quadra 700 | 68040 | 7.5.3 | have it |
| Quadra 800 | 68040 | 8.1 | newer 68040 ASIC and System |

To do:

- Build disk images for the machines that have none: Mac II (needs a System
  7.0/7.1 image and `display_rom` `roms/video/macii-video-card-342-0008.bin`),
  SE/30 (`display_card: se30` with `roms/video/se30vrom.uk6`), IIcx, LC III,
  Quadra 800, Plus.
- Run `tests/quickdraw.rs` on each of them (it only knows the Quadra 700 now):
  take the machine from the environment, and the screen size and depth from the
  frame, not constants.
- Test `display_rom` and `display_card` live; they are untried.

## Server

- `wait_idle` returns at once right after a guest restart (Special/Restart),
  with the old Finder's numbers, before the new boot has run: a `run` of a few
  billion cycles was needed. It should notice the restart.
- The server in a session is the binary built at launch: after a rebuild it needs
  `/mcp` to reconnect. A tool to say which build it is would make a stale one
  obvious.

## Housekeeping

- `~/snow/roms/archive` is a redundant subset of `~/snow/roms/system`; delete it
  (`rm -r`, which was not allowed from the session).
- `tests/quickdraw.rs` wants six environment variables; a `mcp/tests/README` or a
  script that sets them from `~/snow/quadra700` would help.
