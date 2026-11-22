// The Rust half of RustHello: everything the program says is computed here, and Eurydice turns
// it into C for Retro68. No std: nothing here needs an allocator, a panic handler, or an OS.
#![no_std]

/// Writes "Hello, World!" into `buf` and returns its length.
pub fn greeting(buf: &mut [u8; 32]) -> usize {
    let msg = b"Hello, World!";
    let mut i = 0;
    while i < msg.len() {
        buf[i] = msg[i];
        i += 1;
    }
    msg.len()
}

/// The n-th Fibonacci number, so the Rust side has some arithmetic to get right.
pub fn fib(n: u32) -> u32 {
    let (mut a, mut b) = (0u32, 1u32);
    let mut i = 0;
    while i < n {
        let next = a + b;
        a = b;
        b = next;
        i += 1;
    }
    a
}
