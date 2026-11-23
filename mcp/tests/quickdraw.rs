//! QuickDraw, checked pixel by pixel: QDTest (testapp/qdtest.c) draws shapes
//! at known places, and `pixels` says what is on the screen there.
//!
//! These need a Quadra 700 and a built QDTest, so they are ignored unless
//! asked for (`cargo test -p snow-mcp --test quickdraw -- --ignored`), with:
//!
//! - `SNOW_MCP_ROM`: the Quadra 700 ROM
//! - `SNOW_MCP_DISK`: a System 7.5 disk image (a copy of it is booted)
//! - `SNOW_MCP_PRAM`: its PRAM, set to black and white (1 bit)
//! - `SNOW_MCP_PRAM_256`: a PRAM set to 256 colors, for the color tests
//! - `SNOW_MCP_QDTEST`: `QDTest.bin`, from building mcp/testapp with Retro68
//! - `SNOW_MCP_HFSUTILS`: the folder with hfsutils, if it isn't on the path
//!
//! QDTest's window content is at the screen's (60, 80), and the shapes are
//! listed in its source; the expected pixels are what QuickDraw is specified
//! to draw: a rectangle's frame and fill are inside it, a pen hangs down and
//! to the right of its point.

use std::path::PathBuf;

use snow_mcp::deploy::{self, Hfsutils, STARTUP_ITEMS, Scratch};
use snow_mcp::driver::{BootConfig, Driver};

const ORIGIN: (i64, i64) = (60, 80);
/// QDTest's startup, and how long it may be quiet between asking for events
const BUDGET: u64 = 3_000_000_000;
const SETTLE: u64 = 20_000_000;

fn env(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set: see the top of tests/quickdraw.rs"))
        .into()
}

/// QDTest, drawn and waiting for events, on a Quadra 700 with `pram`
fn qdtest(pram: &str) -> (Driver, Scratch) {
    let runs = Scratch::new(&std::env::temp_dir(), "snow-mcp-quickdraw").unwrap();
    let hfs =
        std::env::var_os("SNOW_MCP_HFSUTILS").map_or_else(Hfsutils::default, Hfsutils::in_dir);
    let deployed = deploy::deploy(
        &hfs,
        &runs,
        "qdtest",
        &env("SNOW_MCP_DISK"),
        Some(&env(pram)),
        &env("SNOW_MCP_QDTEST"),
        STARTUP_ITEMS,
    )
    .unwrap();
    let mut d = Driver::boot(&BootConfig {
        rom: env("SNOW_MCP_ROM"),
        display_card: None,
        disks: vec![deployed.disk],
        pram: deployed.pram,
        ram_mb: 32,
        ethernet_scsi_id: None,
        ethernet_capture: None,
    })
    .unwrap();
    d.until_idle(SETTLE, BUDGET, Some(&deployed.application))
        .unwrap();
    (d, runs)
}

/// What is on the screen in a rectangle of QDTest's window, given as its
/// local `[left, top, right, bottom]`
fn pixels(d: &Driver, local: [i64; 4]) -> String {
    let [l, t, r, b] = local;
    d.pixels([l + ORIGIN.0, t + ORIGIN.1, r + ORIGIN.0, b + ORIGIN.1])
        .unwrap()
}

/// The rows of a described region, without the line about its colors
fn rows(described: &str) -> Vec<&str> {
    described.lines().skip(1).collect()
}

fn assert_rows(d: &Driver, local: [i64; 4], expected: &[&str]) {
    let described = pixels(d, local);
    assert_eq!(rows(&described), expected, "{local:?}: {described}");
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn frame_rect_is_one_pixel_inside_the_rect() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // x 10..40, y 10..30: the outline is the rect's own edge pixels, and the
    // pixels just outside it are untouched
    let described = pixels(&d, [9, 9, 41, 31]);
    let all = rows(&described);
    assert_eq!(all.len(), 22);
    assert_eq!(all[0], ".".repeat(32), "the row above the frame");
    assert_eq!(all[1], format!(".{}.", "#".repeat(30)), "top edge");
    for row in &all[2..20] {
        assert_eq!(*row, format!(".#{}#.", ".".repeat(28)));
    }
    assert_eq!(all[20], format!(".{}.", "#".repeat(30)), "bottom edge");
    assert_eq!(all[21], ".".repeat(32), "the row below the frame");
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn paint_rect_fills_exactly_the_rect() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // x 50..60, y 10..20, with a pixel of margin that stays white
    let mut expected = vec![".".repeat(12)];
    expected.extend((0..10).map(|_| format!(".{}.", "#".repeat(10))));
    expected.push(".".repeat(12));
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_rows(&d, [49, 9, 61, 21], &expected);
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn fill_rect_with_gray_is_a_checkerboard() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // qd.gray is $AA55 repeated: alternate pixels, offset on alternate rows
    let described = pixels(&d, [70, 10, 80, 20]);
    assert!(described.contains("# #000000 x50;"), "{described}");
    assert!(described.contains(". #FFFFFF x50;"), "{described}");
    let rows = rows(&described);
    for (y, row) in rows.iter().enumerate() {
        for (x, mark) in row.chars().enumerate() {
            let first = rows[0].chars().next().unwrap();
            let other = if first == '#' { '.' } else { '#' };
            let expected = if (x + y) % 2 == 0 { first } else { other };
            assert_eq!(mark, expected, "at {x},{y}: {described}");
        }
    }
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn a_thick_pen_frames_inside_the_rect() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // x 10..40, y 50..70 with a 3x3 pen: three pixels thick, all inside
    let described = pixels(&d, [10, 50, 40, 70]);
    let all = rows(&described);
    assert_eq!(all.len(), 20);
    for row in all[..3].iter().chain(&all[17..]) {
        assert_eq!(*row, "#".repeat(30));
    }
    for row in &all[3..17] {
        assert_eq!(*row, format!("###{}###", ".".repeat(24)));
    }
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn a_line_is_one_pixel_per_step_with_the_pen_below_right() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // (100, 50) to (105, 55): six pixels, the end point included
    assert_rows(
        &d,
        [100, 50, 106, 56],
        &["#.....", ".#....", "..#...", "...#..", "....#.", ".....#"],
    );
}

#[test]
#[ignore = "needs a Quadra 700, QDTest and a 256 colors PRAM: see the top of the file"]
fn rgb_fore_color_paints_the_color_in_256_colors() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM_256");
    // x 120..130, y 10..20, painted with RGBForeColor 65535, 0, 0: the
    // system's 256 colors have no pure red, and the nearest, #E70000, is
    // what System 7.5 picks
    let described = pixels(&d, [120, 10, 130, 20]);
    assert!(
        described.starts_with("[180,90,190,100] 10x10, 1 colors: a #E70000 x100;"),
        "{described}"
    );
}

#[test]
#[ignore = "needs a Quadra 700 and QDTest: see the top of the file"]
fn rgb_fore_color_is_black_in_one_bit() {
    let (d, _runs) = qdtest("SNOW_MCP_PRAM");
    // A 1 bit screen has only black and white, and pure red isn't white
    let described = pixels(&d, [120, 10, 130, 20]);
    assert!(described.contains("# #000000 x100;"), "{described}");
}
