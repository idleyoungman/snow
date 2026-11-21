//! `snow-mcp`: an MCP server on stdio that drives a classic Mac in Snow.

use std::fs::File;
use std::io::{BufReader, stdin};
use std::os::fd::FromRawFd;

use anyhow::{Result, bail};
use snow_mcp::protocol::serve;
use snow_mcp::tools::Server;

/// Takes standard output for the protocol, and points file descriptor 1 at
/// standard error, so that whatever else prints to it can't be taken for a
/// message
fn take_stdout() -> Result<File> {
    // SAFETY: dup and dup2 on the standard descriptors, with the new
    // descriptor owned by the File from here on
    unsafe {
        let fd = libc::dup(1);
        if fd < 0 || libc::dup2(2, 1) < 0 {
            bail!("can't take over standard output");
        }
        Ok(File::from_raw_fd(fd))
    }
}

fn main() -> Result<()> {
    let output = take_stdout()?;
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Warn)
        .parse_default_env()
        .target(env_logger::Target::Stderr)
        .init();
    serve(
        &mut Server::default(),
        ("snow-mcp", env!("CARGO_PKG_VERSION")),
        BufReader::new(stdin()),
        output,
    )?;
    Ok(())
}
