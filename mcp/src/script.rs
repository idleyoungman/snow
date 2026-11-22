//! Runs a list of tool calls from a file, in one process, and prints what
//! they return: the server's tools without a client, for a script or a test.
//!
//! The file is a JSON array whose elements are `["tool", {arguments}]` or
//! `{"tool": "name", "arguments": {...}}`. The calls run in order against one
//! server, so a `boot` or `deploy` before the rest sets up the Mac they act on.
//! Each prints a header line, `--- tool {arguments}`, then its text; an image
//! is written to a file in `images` and its path printed. A call that fails
//! (an error result) stops the script, unless `keep_going`.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::protocol::{Content, Tools};

/// How a script went
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Calls that ran
    pub ran: usize,
    /// Calls that returned an error
    pub failed: usize,
    /// Calls in the script that didn't run, because one before them failed
    pub skipped: usize,
}

/// The calls of a script: the tool and its arguments
fn parse(script: &str) -> Result<Vec<(String, Value)>> {
    let list: Value = serde_json::from_str(script).context("the script isn't JSON")?;
    let list = list.as_array().context("the script is an array of calls")?;
    list.iter()
        .enumerate()
        .map(|(i, call)| {
            let (name, arguments) = match call {
                Value::Array(pair) if pair.len() == 2 || pair.len() == 1 => {
                    (pair[0].as_str(), pair.get(1).cloned())
                }
                Value::Object(o) => (
                    o.get("tool").and_then(Value::as_str),
                    o.get("arguments").cloned(),
                ),
                _ => (None, None),
            };
            let name = name.with_context(|| {
                format!(
                    "call {} is [\"tool\", {{arguments}}] or {{\"tool\": ..., \"arguments\": ...}}",
                    i + 1
                )
            })?;
            let arguments = arguments.unwrap_or_else(|| json!({}));
            if !arguments.is_object() {
                bail!("call {} ({name}): the arguments are an object", i + 1);
            }
            Ok((name.to_string(), arguments))
        })
        .collect()
}

/// Runs the calls of `script`, writing what they return to `out`. Images go
/// in the folder `images`, as `shot1.png` and so on, which is made if it
/// isn't there.
pub fn run(
    tools: &mut impl Tools,
    script: &str,
    mut out: impl Write,
    images: &Path,
    keep_going: bool,
) -> Result<Outcome> {
    let calls = parse(script)?;
    let mut outcome = Outcome {
        ran: 0,
        failed: 0,
        skipped: 0,
    };
    let mut shots = 0;
    for (i, (name, arguments)) in calls.iter().enumerate() {
        writeln!(out, "--- {name} {arguments}")?;
        let result = tools.call(name, arguments);
        outcome.ran += 1;
        for piece in &result.content {
            match piece {
                Content::Text(text) => writeln!(out, "{text}")?,
                Content::Png(bytes) => {
                    shots += 1;
                    std::fs::create_dir_all(images)
                        .with_context(|| format!("can't make {}", images.display()))?;
                    let path = images.join(format!("shot{shots}.png"));
                    std::fs::write(&path, bytes)
                        .with_context(|| format!("can't write {}", path.display()))?;
                    writeln!(out, "image: {}", path.display())?;
                }
            }
        }
        if result.is_error {
            outcome.failed += 1;
            writeln!(out, "(that failed)")?;
            if !keep_going {
                outcome.skipped = calls.len() - i - 1;
                break;
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ToolResult, ToolSpec};

    /// Tools that echo their arguments, fail on "fail", and take a picture
    struct Fake {
        calls: Vec<String>,
    }

    impl Tools for Fake {
        fn tools(&self) -> Vec<ToolSpec> {
            vec![]
        }

        fn call(&mut self, name: &str, arguments: &Value) -> ToolResult {
            self.calls.push(name.to_string());
            match name {
                "fail" => ToolResult::error("it failed"),
                "shot" => ToolResult {
                    content: vec![
                        Content::Text("a picture".into()),
                        Content::Png(b"PNG".to_vec()),
                    ],
                    is_error: false,
                },
                _ => ToolResult::text(format!("did {name} {arguments}")),
            }
        }
    }

    fn run_script(script: &str, keep_going: bool) -> (Result<Outcome>, String, Fake) {
        let dir = std::env::temp_dir().join(format!("snow-mcp-script-{}", std::process::id()));
        let mut fake = Fake { calls: vec![] };
        let mut out = Vec::new();
        let outcome = run(&mut fake, script, &mut out, &dir, keep_going);
        let _ = std::fs::remove_dir_all(&dir);
        (outcome, String::from_utf8(out).unwrap(), fake)
    }

    #[test]
    fn calls_run_in_order_and_print() {
        let (outcome, out, fake) = run_script(
            r#"[["boot", {"rom": "r"}], {"tool": "state", "arguments": {"a": 1}}, ["registers"]]"#,
            false,
        );
        assert_eq!(
            outcome.unwrap(),
            Outcome {
                ran: 3,
                failed: 0,
                skipped: 0
            }
        );
        assert_eq!(fake.calls, ["boot", "state", "registers"]);
        assert_eq!(
            out,
            "--- boot {\"rom\":\"r\"}\ndid boot {\"rom\":\"r\"}\n\
             --- state {\"a\":1}\ndid state {\"a\":1}\n\
             --- registers {}\ndid registers {}\n"
        );
    }

    #[test]
    fn a_failure_stops_the_script() {
        let (outcome, out, fake) = run_script(r#"[["a"], ["fail"], ["b"], ["c"]]"#, false);
        assert_eq!(
            outcome.unwrap(),
            Outcome {
                ran: 2,
                failed: 1,
                skipped: 2
            }
        );
        assert_eq!(fake.calls, ["a", "fail"]);
        assert!(out.contains("it failed\n(that failed)\n"));
    }

    #[test]
    fn keep_going_runs_the_rest() {
        let (outcome, _, fake) = run_script(r#"[["fail"], ["b"], ["fail"]]"#, true);
        assert_eq!(
            outcome.unwrap(),
            Outcome {
                ran: 3,
                failed: 2,
                skipped: 0
            }
        );
        assert_eq!(fake.calls.len(), 3);
    }

    #[test]
    fn an_image_is_written_to_a_file() {
        let (outcome, out, _) = run_script(r#"[["shot"]]"#, false);
        outcome.unwrap();
        assert!(out.contains("a picture\nimage: "));
        assert!(out.contains("shot1.png"));
    }

    #[test]
    fn bad_scripts_are_errors_before_anything_runs() {
        for bad in [
            "not json",
            "{}",
            r#"[["ok"], 5]"#,
            r#"[["ok"], ["x", 3]]"#,
            r#"[{"arguments": {}}]"#,
        ] {
            let (outcome, out, fake) = run_script(bad, false);
            assert!(outcome.is_err(), "{bad}");
            assert!(out.is_empty() && fake.calls.is_empty(), "{bad}");
        }
    }
}
