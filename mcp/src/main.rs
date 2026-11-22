//! `snow-mcp`: an MCP server on stdio that drives a classic Mac in Snow, or,
//! with `--script`, a list of its tool calls run from a file.

use std::fs::File;
use std::io::{BufReader, Read, stdin};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use snow_mcp::protocol::serve;
use snow_mcp::script;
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

const USAGE: &str = "snow-mcp: an MCP server that drives a classic Mac in Snow.

Usage:
  snow-mcp                  serve the MCP protocol on standard input and output
  snow-mcp --script FILE    run the tool calls in FILE (`-` for standard input),
                            a JSON array of [\"tool\", {arguments}], in one
                            process, and print what they return
    --images DIR            where a screenshot is written (default: .)
    --keep-going            go on after a call that fails (default: stop, and
                            exit with status 1)
";

/// What the command line asks for
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Serve,
    Help,
    Script {
        file: String,
        images: PathBuf,
        keep_going: bool,
    },
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Mode> {
    let mut args = args.into_iter();
    let (mut script, mut images, mut keep_going) = (None, PathBuf::from("."), false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Mode::Help),
            "--script" => script = Some(args.next().context("--script takes a file")?),
            "--images" => images = args.next().context("--images takes a folder")?.into(),
            "--keep-going" => keep_going = true,
            other => bail!("no option {other}; see --help"),
        }
    }
    Ok(match script {
        Some(file) => Mode::Script {
            file,
            images,
            keep_going,
        },
        None if keep_going => bail!("--keep-going is for --script"),
        None => Mode::Serve,
    })
}

fn main() -> Result<ExitCode> {
    let mode = match parse_args(std::env::args().skip(1)) {
        Ok(Mode::Help) => {
            print!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e:#}");
            return Ok(ExitCode::from(2));
        }
    };
    let output = take_stdout()?;
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Warn)
        .parse_default_env()
        .target(env_logger::Target::Stderr)
        .init();
    match mode {
        Mode::Script {
            file,
            images,
            keep_going,
        } => {
            let mut text = String::new();
            if file == "-" {
                stdin().read_to_string(&mut text)?;
            } else {
                text =
                    std::fs::read_to_string(&file).with_context(|| format!("can't read {file}"))?;
            }
            let outcome = script::run(&mut Server::default(), &text, output, &images, keep_going)?;
            eprintln!(
                "{} calls ran, {} failed, {} skipped",
                outcome.ran, outcome.failed, outcome.skipped
            );
            Ok(if outcome.failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        _ => {
            serve(
                &mut Server::default(),
                ("snow-mcp", env!("CARGO_PKG_VERSION")),
                BufReader::new(stdin()),
                output,
            )?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Mode> {
        parse_args(args.iter().map(ToString::to_string))
    }

    #[test]
    fn no_arguments_serves() {
        assert_eq!(parse(&[]).unwrap(), Mode::Serve);
        assert_eq!(parse(&["--help"]).unwrap(), Mode::Help);
    }

    #[test]
    fn a_script_and_its_options() {
        assert_eq!(
            parse(&["--script", "a.json", "--images", "shots", "--keep-going"]).unwrap(),
            Mode::Script {
                file: "a.json".into(),
                images: "shots".into(),
                keep_going: true
            }
        );
        assert_eq!(
            parse(&["--script", "-"]).unwrap(),
            Mode::Script {
                file: "-".into(),
                images: ".".into(),
                keep_going: false
            }
        );
    }

    #[test]
    fn bad_arguments() {
        for bad in [
            &["--script"][..],
            &["--images"],
            &["--keep-going"],
            &["--nope"],
            &["file.json"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
