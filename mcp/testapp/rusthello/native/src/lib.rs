//! The Rust half of RustHello, compiled to 68k by rustc itself (target m68k-unknown-none-elf) and
//! linked into the Retro68 application as a static library; main.c calls it through C.
#![no_std]

use core::panic::PanicInfo;

/// Writes "Hello, World!" to `buf`, which has room for `cap` bytes; returns its length, or 0
/// if it doesn't fit.
///
/// # Safety
/// `buf` must be valid for writes of `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn rust_greeting(buf: *mut u8, cap: usize) -> usize {
    let msg = b"Hello, World!";
    if cap < msg.len() {
        return 0;
    }
    // Not copy_from_slice: its length check is a panic, which brings in core::fmt, whose
    // tables of function pointers Retro68's linker can't place
    core::ptr::copy_nonoverlapping(msg.as_ptr(), buf, msg.len());
    msg.len()
}

/// The n-th Fibonacci number.
#[no_mangle]
pub extern "C" fn rust_fib(n: u32) -> u32 {
    (0..n).fold((0u32, 1u32), |(a, b), _| (b, a + b)).0
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // Nowhere to report to yet: stop, loudly enough for a debugger
    loop {}
}
