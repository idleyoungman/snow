//! The tools of the server, which map onto the [`Driver`]: boot a Mac, see
//! what it shows, give it input, wait for it to settle.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use snow_core::cpu_m68k::regs::Register;

use crate::condition::Condition;
use crate::debug;
use crate::deploy::{self, Hfsutils, STARTUP_ITEMS};
use crate::driver::{BootConfig, DisplayCard, Driver, Halted, StepTo, Timeout, check_not_base};
use crate::guard::{Condition as BreakCondition, Guard};
use crate::keys;
use crate::protocol::{Content, ToolResult, ToolSpec, Tools};
use crate::summary;
use crate::symbols::{self, SourceLine, SymbolTable, Symbolize};
use snow_core::emulator::comm::Breakpoint;
use snow_core::mac::scc::SccCh;

/// The most cycles a call may run the guest for, so that a call returns in
/// time for the client that waits for it: about 3 minutes of guest time
const MAX_CYCLES: u64 = 5_000_000_000;

/// The cycles a wait for an application's next event request takes by default
const REQUEST_BUDGET: u64 = 200_000_000;

/// The application that starts programs from floppies: `launch` needs it
const LAUNCHER: &str = "SnowLaunch";

/// The fewest cycles between two looks of `wait_for`
const MIN_POLL: u64 = 100_000;

/// How long to wait for a program to ask for an event, to read where its code is:
/// it does many times a second
const SYMBOL_WAIT: u64 = 100_000_000;

/// What the debugger returns by default, and at most
const DEFAULT_MEMORY_BYTES: u64 = 64;
const MAX_MEMORY_BYTES: u64 = 4096;
const MAX_INSTRUCTIONS: u64 = 64;
const MAX_TRAPS: u64 = 500;
const MAX_HISTORY: u64 = 500;

/// The bytes `read_file` returns by default, and at most
const DEFAULT_READ_BYTES: u64 = 64 * 1024;
const MAX_READ_BYTES: u64 = 1024 * 1024;

/// The server: at most one Mac, which `boot` replaces
#[derive(Default)]
pub struct Server {
    driver: Option<Driver>,
    /// The symbols of the program being debugged, if its build has them
    symbols: Option<SymbolTable>,
}

impl Server {
    fn driver(&mut self) -> Result<&mut Driver> {
        self.driver
            .as_mut()
            .context("no Mac is booted: call boot first")
    }

    fn dispatch(&mut self, name: &str, args: &Value) -> Result<ToolResult> {
        match name {
            "boot" => self.boot(args),
            "deploy" => self.deploy(args),
            "state" => self.state(args),
            "read_file" => self.read_file(args),
            "wait_for" => self.wait_for(args),
            "launch" => self.launch(args),
            "symbols" => self.symbols_tool(args),
            "registers" => self.registers(),
            "memory" => self.memory(args),
            "write_memory" => self.write_memory(args),
            "write_register" => self.write_register(args),
            "disassemble" => self.disassemble(args),
            "breakpoint" => self.breakpoint(args),
            "cpu" => self.cpu(args),
            "trap_history" => self.trap_history(args),
            "instruction_history" => self.instruction_history(args),
            "drawn_text" => self.drawn_text(args),
            "serial" => self.serial(args),
            "save_state" => self.save_state(args),
            "load_state" => self.load_state(args),
            "wait_idle" => self.wait_idle(args),
            "choose_menu" => {
                let (menu, item) = (str_arg(args, "menu")?, str_arg(args, "item")?);
                // One item of a hierarchical menu, or a list of them, one for each
                // menu that opens another
                let subitems: Vec<&str> = match args.get("subitem") {
                    None | Some(Value::Null) => vec![],
                    Some(Value::String(one)) => vec![one.as_str()],
                    Some(Value::Array(list)) => list
                        .iter()
                        .map(|v| v.as_str().context("subitem is text, or a list of text"))
                        .collect::<Result<_>>()?,
                    Some(_) => bail!("subitem is text, or a list of text"),
                };
                self.driver()?.choose_menu(menu, item, &subitems)?;
                let path: String = subitems.iter().map(|i| format!("/{i}")).collect();
                Ok(ToolResult::text(format!("chose {menu}/{item}{path}")))
            }
            "mouse" => {
                let d = self.driver()?;
                let action = str_arg(args, "action")?;
                match action {
                    "move" => {
                        let (x, y) = (coordinate(args, "x")?, coordinate(args, "y")?);
                        d.move_mouse(x, y)?;
                        Ok(ToolResult::text(format!("the mouse is at ({x}, {y})")))
                    }
                    "down" | "up" => {
                        if args.get("x").is_some() {
                            d.move_mouse(coordinate(args, "x")?, coordinate(args, "y")?)?;
                        }
                        d.mouse_button(action == "down")?;
                        Ok(ToolResult::text(format!("the button is {action}")))
                    }
                    other => bail!("no action {other:?}: move, down or up"),
                }
            }
            "click_item" => {
                let item = str_arg(args, "item")?;
                let window = opt_str(args, "window");
                let d = self.driver()?;
                d.click_item(window, item)?;
                if bool_arg(args, "double") {
                    d.click_item(window, item)?;
                }
                Ok(ToolResult::text(format!("clicked {item}")))
            }
            "type_text" => {
                let text = str_arg(args, "text")?;
                self.driver()?.type_text(text)?;
                Ok(ToolResult::text(format!(
                    "typed {} characters",
                    text.chars().count()
                )))
            }
            "key" => self.key(args),
            "pixels" => self.pixels(args),
            "screenshot" => Ok(ToolResult {
                content: vec![Content::Png(self.driver()?.screenshot()?)],
                is_error: false,
            }),
            "run" => {
                let cycles = cycles_arg(args, "cycles", None)?;
                self.driver()?.run(cycles)?;
                Ok(ToolResult::text(format!("ran {cycles} cycles")))
            }
            _ => bail!("no tool {name}"),
        }
    }

    /// The video card ROM arguments, if given: `display_rom`, and `display_card` (default toby)
    fn display_card(args: &Value) -> Result<Option<(DisplayCard, PathBuf)>> {
        let Some(rom) = opt_str(args, "display_rom") else {
            return Ok(None);
        };
        let kind = DisplayCard::parse(opt_str(args, "display_card").unwrap_or("toby"))?;
        Ok(Some((kind, PathBuf::from(rom))))
    }

    fn boot(&mut self, args: &Value) -> Result<ToolResult> {
        let disks: Vec<PathBuf> = args
            .get("disks")
            .and_then(Value::as_array)
            .context("disks is a list of hard disk image paths")?
            .iter()
            .map(|d| {
                d.as_str()
                    .map(PathBuf::from)
                    .context("a disk path is a string")
            })
            .collect::<Result<_>>()?;
        let pram = opt_str(args, "pram").map(PathBuf::from);
        for path in disks.iter().chain(&pram) {
            check_not_base(path)?;
        }
        let config = BootConfig {
            rom: PathBuf::from(str_arg(args, "rom")?),
            display_card: Self::display_card(args)?,
            disks,
            pram,
            ram_mb: ram_mb(args),
            ethernet_scsi_id: args
                .get("ethernet_scsi_id")
                .map(|v| {
                    v.as_u64()
                        .filter(|id| *id <= 6)
                        .map(|id| id as usize)
                        .context("ethernet_scsi_id is a SCSI ID, 0 to 6")
                })
                .transpose()?,
            ethernet_capture: opt_str(args, "ethernet_capture").map(PathBuf::from),
        };
        if config.ethernet_capture.is_some() && config.ethernet_scsi_id.is_none() {
            bail!("ethernet_capture needs ethernet_scsi_id: there is no adapter to capture");
        }
        let model = self.start(&config)?;
        // Whatever program the symbols were for isn't known to be there
        self.symbols = None;
        Ok(ToolResult::text(format!(
            "booted a {model}; wait_idle with settle 20000000 to let startup finish"
        )))
    }

    /// Boots a machine, which replaces the one that is running
    fn start(&mut self, config: &BootConfig) -> Result<String> {
        // The old machine goes first: it holds its disks and PRAM
        self.driver = None;
        let driver = Driver::boot(config)?;
        let model = driver.model.clone();
        self.driver = Some(driver);
        Ok(model)
    }

    /// Installs a built program on a fresh copy of a base disk, in a new run
    /// folder, boots it, and waits for the program to be idle: it is started
    /// by the Finder, as a Startup Item
    fn deploy(&mut self, args: &Value) -> Result<ToolResult> {
        let hfs =
            std::env::var_os("SNOW_MCP_HFSUTILS").map_or_else(Hfsutils::default, Hfsutils::in_dir);
        let deployed = deploy::deploy(
            &hfs,
            Path::new(str_arg(args, "runs_dir")?),
            opt_str(args, "label").unwrap_or("deploy"),
            Path::new(str_arg(args, "base_disk")?),
            opt_str(args, "base_pram").map(Path::new),
            Path::new(str_arg(args, "app")?),
            opt_str(args, "folder").unwrap_or(STARTUP_ITEMS),
        )?;
        let config = BootConfig {
            rom: PathBuf::from(str_arg(args, "rom")?),
            display_card: Self::display_card(args)?,
            disks: vec![deployed.disk.clone()],
            pram: deployed.pram.clone(),
            ram_mb: ram_mb(args),
            ethernet_scsi_id: None,
            ethernet_capture: None,
        };
        self.start(&config)?;
        let mut report = Map::new();
        report.insert("application".into(), json!(deployed.application));
        report.insert("run_dir".into(), json!(deployed.run_dir));
        report.insert("disk".into(), json!(deployed.disk));
        let budget = cycles_arg(args, "budget", Some(3_000_000_000))?;
        let context = format!("deployed to {} and booted", deployed.run_dir.display());
        self.load_symbols_of(
            Path::new(str_arg(args, "app")?),
            &deployed.application,
            &mut report,
        );
        let result = self.started(&deployed.application, budget, report, &context);
        // The program is running: where its code is
        self.refresh_symbols(true);
        result
    }

    /// Waits for a program that has just been started to wait for input, and
    /// says how it went: `report` is what to tell, and `context` goes with an
    /// error.
    fn started(
        &mut self,
        application: &str,
        budget: u64,
        mut report: Map<String, Value>,
        context: &str,
    ) -> Result<ToolResult> {
        let d = self.driver()?;
        // Not idle until the application has started and waits for input
        match d.until_idle(20_000_000, budget, Some(application)) {
            Ok(idle) => {
                report.insert("idle_after_cycles".into(), json!(d.cycles()));
                report.insert("requests".into(), json!(idle.requests));
                Ok(ToolResult::text(Value::Object(report).to_string()))
            }
            Err(e) if e.downcast_ref::<Timeout>().is_some() => {
                // The program that is running says whether it started: one that is
                // the current process is running, though it never waits for input,
                // as one that polls the mouse doesn't. The Finder is what is left
                // when it didn't start or has quit.
                let running = d
                    .windows(None, 0)
                    .ok()
                    .and_then(|list| list.application)
                    .is_some_and(|current| current == application);
                let state = state_json(d, None, REQUEST_BUDGET, true, false)
                    .unwrap_or_else(|e| format!("(state unreadable: {e:#})"));
                if running {
                    report.insert("idle".into(), json!(false));
                    report.insert("not_idle_because".into(), json!(e.to_string()));
                    report.insert(
                        "windows".into(),
                        serde_json::from_str(&state).unwrap_or(json!(state)),
                    );
                    return Ok(ToolResult::text(Value::Object(report).to_string()));
                }
                Ok(ToolResult::error(format!(
                    "{e}; {context}; the windows are {state}"
                )))
            }
            Err(e) => Err(e),
        }
    }

    // ---- The debugger

    /// The driver, and the program's symbols, which name nothing if there are
    /// none
    fn debugger(&mut self) -> Result<(&mut Driver, &dyn Symbolize)> {
        let d = self
            .driver
            .as_mut()
            .context("no Mac is booted: call boot first")?;
        let symbols: &dyn Symbolize = match &self.symbols {
            Some(table) => table,
            None => &(),
        };
        Ok((d, symbols))
    }

    /// Reads where the program's CODE segments are loaded, if it has symbols.
    /// From the current process when that is the program, whose resource maps
    /// are then in the globals; if it isn't, and `may_wait`, when the program
    /// next asks for an event, which lets time pass. Returns whether they were
    /// placed; what isn't read stays as it was.
    fn refresh_symbols(&mut self, may_wait: bool) -> bool {
        let (Some(d), Some(table)) = (self.driver.as_mut(), self.symbols.as_mut()) else {
            return false;
        };
        if let Ok(found) = d.code_segments(None, 0) {
            if found.application.as_deref() == Some(table.application.as_str()) {
                table.place(&found.segments);
                table.place_a5(found.a5);
                return true;
            }
        }
        if may_wait && d.halted().is_none() {
            if let Ok(found) = d.code_segments(Some(&table.application), SYMBOL_WAIT) {
                table.place(&found.segments);
                table.place_a5(found.a5);
                return true;
            }
        }
        false
    }

    /// The same, while the CPU is stopped, when nothing runs to read it: so
    /// the debugger's tools can do it whenever they look
    fn refresh_symbols_if_stopped(&mut self) {
        if self.driver.as_ref().is_some_and(|d| d.halted().is_some()) {
            self.refresh_symbols(false);
        }
    }

    /// Loads the symbols a program's build has, if it has any, and says so in
    /// `report`; those of the program before are gone either way
    fn load_symbols_of(&mut self, app: &Path, application: &str, report: &mut Map<String, Value>) {
        self.symbols = None;
        let Some(file) = symbols::symbol_file_of(app) else {
            return;
        };
        match std::fs::read(&file)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| symbols::parse_elf(&bytes))
        {
            Ok(elf) => {
                report.insert(
                    "symbols".into(),
                    json!(format!("{} from {}", elf.symbols.len(), file.display())),
                );
                self.symbols = Some(SymbolTable::new(application, &file, elf));
            }
            Err(e) => {
                report.insert(
                    "symbols_error".into(),
                    json!(format!("{}: {e:#}", file.display())),
                );
            }
        }
    }

    /// The program's symbols: load, look up, list
    fn symbols_tool(&mut self, args: &Value) -> Result<ToolResult> {
        let action = opt_str(args, "action").unwrap_or("status");
        match action {
            "load" => {
                let path = Path::new(str_arg(args, "path")?);
                let file = symbols::symbol_file_of(path).with_context(|| {
                    format!(
                        "no symbol file for {path:?}: give the .gdb file Retro68 writes, \
                         Program.code.bin.gdb, or the Program.bin next to it"
                    )
                })?;
                // The guest calls a program by the name in its MacBinary file
                let application = match opt_str(args, "application") {
                    Some(name) => name.to_owned(),
                    None => deploy::macbinary_name(path).unwrap_or_else(|_| {
                        let name = file.file_name().map(|n| n.to_string_lossy().into_owned());
                        name.unwrap_or_default()
                            .split(".code.bin.gdb")
                            .next()
                            .unwrap_or_default()
                            .trim_end_matches(".gdb")
                            .to_owned()
                    }),
                };
                let elf = symbols::parse_elf(&std::fs::read(&file)?)
                    .with_context(|| format!("reading {file:?}"))?;
                self.symbols = Some(SymbolTable::new(&application, &file, elf));
                self.refresh_symbols(true);
                self.symbols_status()
            }
            "refresh" => {
                if self.symbols.is_none() {
                    bail!("no symbols are loaded: action load");
                }
                self.refresh_symbols(true);
                self.symbols_status()
            }
            "status" => self.symbols_status(),
            "clear" => {
                self.symbols = None;
                Ok(ToolResult::text("no symbols loaded"))
            }
            "lookup" => {
                self.refresh_symbols_if_stopped();
                let (d, symbols) = self.debugger()?;
                if let Some(name) = opt_str(args, "name") {
                    let address = symbols.address_of(name).with_context(|| {
                        format!("no function {name:?} in memory: loaded symbols, and the program loaded?")
                    })?;
                    let line = symbols.line_of(address);
                    return Ok(ToolResult::text(
                        json!({
                            "name": name,
                            "address": format!("${address:08X}"),
                            "line": line.as_ref().map(SourceLine::short),
                            "file": line.map(|l| l.file),
                        })
                        .to_string(),
                    ));
                }
                let address =
                    debug::parse_address(str_arg(args, "address")?, &d.registers(), symbols)?;
                let line = symbols.line_of(address);
                Ok(ToolResult::text(
                    json!({
                        "address": format!("${address:08X}"),
                        "symbol": symbols.name_of(address),
                        "line": line.as_ref().map(SourceLine::short),
                        "file": line.map(|l| l.file),
                    })
                    .to_string(),
                ))
            }
            "list" => {
                let Some(table) = &self.symbols else {
                    bail!("no symbols are loaded: action load");
                };
                let filter = opt_str(args, "filter").map(str::to_lowercase);
                let limit = args
                    .get("limit")
                    .map(|v| v.as_u64().context("limit is a number"))
                    .transpose()?
                    .map_or(40, |n| n.clamp(1, 500)) as usize;
                let matching: Vec<_> = table
                    .placed()
                    .into_iter()
                    .filter(|(_, s)| {
                        filter
                            .as_ref()
                            .is_none_or(|f| s.name.to_lowercase().contains(f))
                    })
                    .collect();
                let mut out = format!(
                    "{} functions in memory, of {} in the file, showing {}:\n",
                    matching.len(),
                    table.symbol_count(),
                    matching.len().min(limit)
                );
                for (address, symbol) in matching.iter().take(limit) {
                    out.push_str(&format!(
                        "${address:08X}  {:>6}  {}\n",
                        symbol.size, symbol.name
                    ));
                }
                Ok(ToolResult::text(out))
            }
            other => bail!("no action {other:?}: load, refresh, status, lookup, list or clear"),
        }
    }

    fn symbols_status(&self) -> Result<ToolResult> {
        Ok(ToolResult::text(self.symbols.as_ref().map_or_else(
            || "no symbols loaded: they load with deploy and launch when the build's .gdb file is next to the program, or with action load".to_string(),
            |t| t.status().to_string(),
        )))
    }

    /// What to say of a CPU that has stopped: why, where, and what is there
    fn stopped_text(&mut self, halted: &Halted) -> String {
        self.refresh_symbols_if_stopped();
        let Ok((d, symbols)) = self.debugger() else {
            return halted.to_string();
        };
        let regs = d.registers();
        let mut text = debug::stop_report(
            halted.cause.as_ref(),
            halted.cycles,
            &regs,
            symbols,
            |a, n| d.read_memory(a, n),
        );
        text.push_str(
            "the guest doesn't run while it is stopped: look with registers, memory, disassemble, \
             then cpu resume (and let it run with run or wait_idle), or step\n",
        );
        text
    }

    fn registers(&mut self) -> Result<ToolResult> {
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        let mut registers = debug::format_registers(&d.registers(), symbols);
        let state = d.halted().map_or_else(
            || "running: paused between calls".to_string(),
            ToString::to_string,
        );
        registers["state"] = json!(state);
        Ok(ToolResult::text(registers.to_string()))
    }

    fn memory(&mut self, args: &Value) -> Result<ToolResult> {
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        let address = debug::parse_address(str_arg(args, "address")?, &d.registers(), symbols)?;
        let length =
            args.get("length")
                .map(|v| v.as_u64().context("length is a number of bytes"))
                .transpose()?
                .map_or(DEFAULT_MEMORY_BYTES, |n| n.min(MAX_MEMORY_BYTES)) as usize;
        let bytes = d.read_memory(address, length);
        Ok(ToolResult::text(debug::hex_dump(address, &bytes)))
    }

    /// A region of the screen, exactly
    fn pixels(&mut self, args: &Value) -> Result<ToolResult> {
        let rect: Vec<i64> = args
            .get("rect")
            .and_then(Value::as_array)
            .context("rect is [left, top, right, bottom], required")?
            .iter()
            .map(|v| v.as_i64().context("rect is four whole numbers"))
            .collect::<Result<_>>()?;
        let region: crate::pixels::Region = rect
            .try_into()
            .map_err(|_| anyhow::anyhow!("rect is four numbers: [left, top, right, bottom]"))?;
        Ok(ToolResult::text(self.driver()?.pixels(region)?))
    }

    fn write_memory(&mut self, args: &Value) -> Result<ToolResult> {
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        let address = debug::parse_address(str_arg(args, "address")?, &d.registers(), symbols)?;
        let bytes = debug::parse_bytes(str_arg(args, "bytes")?)?;
        let written = d.write_memory(address, &bytes);
        if written < bytes.len() {
            bail!(
                "wrote {written} of {} bytes at ${address:08X}: ${:08X} can't be written (nothing is \
                 mapped there)",
                bytes.len(),
                address.wrapping_add(written as u32)
            );
        }
        let after = d.read_memory(address, bytes.len());
        Ok(ToolResult::text(debug::hex_dump(address, &after)))
    }

    fn write_register(&mut self, args: &Value) -> Result<ToolResult> {
        let (d, symbols) = self.debugger()?;
        let register = debug::parse_register(str_arg(args, "register")?)?;
        // The value is an address in the sense of memory: a number, or a
        // register, a function, with an offset
        let value = debug::parse_address(str_arg(args, "value")?, &d.registers(), symbols)?;
        if register == Register::PC && value & 1 != 0 {
            bail!("the PC must be even: ${value:X} isn't");
        }
        d.write_register(register, value)?;
        let registers = debug::format_registers(&d.registers(), symbols);
        Ok(ToolResult::text(registers.to_string()))
    }

    fn disassemble(&mut self, args: &Value) -> Result<ToolResult> {
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        let regs = d.registers();
        let address =
            debug::parse_address(opt_str(args, "address").unwrap_or("pc"), &regs, symbols)?;
        let count = args
            .get("count")
            .map(|v| v.as_u64().context("count is a number of instructions"))
            .transpose()?
            .map_or(10, |n| n.clamp(1, MAX_INSTRUCTIONS)) as usize;
        // An instruction is at most 10 bytes: a longer one is no instruction
        let bytes = d.read_memory(address, count * 10);
        let lines = debug::disassemble(address, &bytes, count, symbols);
        if lines.is_empty() {
            bail!("nothing to disassemble at ${address:08X}: it can't be read");
        }
        Ok(ToolResult::text(lines.join("\n")))
    }

    fn breakpoint(&mut self, args: &Value) -> Result<ToolResult> {
        let action = opt_str(args, "action").unwrap_or("set");
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        let regs = d.registers();
        // A breakpoint as the debugger says it, with what it needs to stop
        fn describe(d: &Driver, symbols: &dyn Symbolize, bp: &Breakpoint) -> String {
            let text = debug::describe_breakpoint_at(bp, symbols);
            d.guard_of(bp)
                .map_or(text.clone(), |guard| format!("{text} ({guard})"))
        }
        let mut changed = vec![];
        match action {
            "set" => {
                let condition = opt_str(args, "condition")
                    .map(|text| BreakCondition::parse(text, &regs, symbols))
                    .transpose()?;
                let skip = args
                    .get("skip")
                    .map(|v| v.as_u64().context("skip is a number of hits"))
                    .transpose()?
                    .map_or(0, |n| n.min(u64::from(u32::MAX)) as u32);
                for bp in debug::parse_breakpoints(args, &regs, symbols)? {
                    if d.set_breakpoint(bp, Guard::new(condition.clone(), skip))? {
                        changed.push(describe(d, symbols, &bp));
                    }
                }
            }
            "clear" => {
                for bp in debug::parse_breakpoints(args, &regs, symbols)? {
                    if d.clear_breakpoint(bp)? {
                        changed.push(describe(d, symbols, &bp));
                    }
                }
            }
            "clear_all" => {
                for bp in d.breakpoints() {
                    if d.clear_breakpoint(bp)? {
                        changed.push(describe(d, symbols, &bp));
                    }
                }
            }
            "list" => (),
            other => bail!("no action {other:?}: set, clear, clear_all or list"),
        }
        let now: Vec<String> = d
            .breakpoints()
            .iter()
            .map(|bp| describe(d, symbols, bp))
            .collect();
        Ok(ToolResult::text(
            json!({"action": action, "changed": changed, "breakpoints": now}).to_string(),
        ))
    }

    fn cpu(&mut self, args: &Value) -> Result<ToolResult> {
        let action = str_arg(args, "action")?;
        let budget = cycles_arg(args, "budget", Some(50_000_000))?;
        let d = self.driver()?;
        match action {
            "halt" => {
                d.halt()?;
                let cycles = d.cycles();
                return Ok(ToolResult::text(self.stopped_text(&Halted {
                    cycles,
                    cause: None,
                })));
            }
            "resume" => {
                let was = d.resume()?;
                return Ok(ToolResult::text(if was {
                    "resumed: the guest runs while a call waits for it (run, wait_idle, ...)"
                } else {
                    "the CPU wasn't stopped"
                }));
            }
            "step" => d.step()?,
            "step_over" | "step_out" => {
                let to = if action == "step_over" {
                    StepTo::Over
                } else {
                    StepTo::Out
                };
                if !d.step_to(to, budget)? {
                    return Ok(ToolResult::text(format!(
                        "still running after {budget} cycles: no stop yet. cpu halt stops it."
                    )));
                }
            }
            other => bail!("no action {other:?}: halt, resume, step, step_over or step_out"),
        }
        // Stopped again, by the step or at a breakpoint on the way
        let halted = d.halted().cloned().unwrap_or(Halted {
            cycles: d.cycles(),
            cause: None,
        });
        Ok(ToolResult::text(self.stopped_text(&halted)))
    }

    fn trap_history(&mut self, args: &Value) -> Result<ToolResult> {
        let action = opt_str(args, "action").unwrap_or("read");
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        match action {
            "start" => {
                d.set_trap_history(true)?;
                Ok(ToolResult::text(
                    "recording the system calls (A-line traps) the guest makes; read them with \
                     action read",
                ))
            }
            "stop" => {
                d.set_trap_history(false)?;
                Ok(ToolResult::text("stopped recording"))
            }
            "read" => {
                let now = d.cycles();
                let history = d
                    .trap_history()
                    .context("not recording: start it first, with action start")?;
                let count = args
                    .get("count")
                    .map(|v| v.as_u64().context("count is a number of calls"))
                    .transpose()?
                    .map_or(30, |n| n.clamp(1, MAX_TRAPS)) as usize;
                let filter = opt_str(args, "name").map(str::to_lowercase);
                let name = |word| snow_core::util::mac::traps::trap_name(word);
                let matching: Vec<_> = history
                    .iter()
                    .filter(|e| {
                        filter.as_ref().is_none_or(|f| {
                            name(e.trap).is_some_and(|n| n.to_lowercase().contains(f))
                        })
                    })
                    .collect();
                let shown = &matching[matching.len().saturating_sub(count)..];
                let mut out = format!(
                    "{} calls recorded{}, the last {} shown, oldest first; now is cycle {now}\n",
                    history.len(),
                    filter.as_ref().map_or(String::new(), |f| format!(
                        " ({} with {f:?} in the name)",
                        matching.len()
                    )),
                    shown.len()
                );
                for e in shown {
                    out.push_str(&format!(
                        "cycle {:>12}  PC=${:08X}{}  _{} (${:04X})\n",
                        e.cycles,
                        e.pc,
                        debug::where_is(symbols, e.pc),
                        name(e.trap).unwrap_or("unknown"),
                        e.trap
                    ));
                }
                Ok(ToolResult::text(out))
            }
            other => bail!("no action {other:?}: start, stop or read"),
        }
    }

    /// The instructions the CPU ran, last first recorded
    fn instruction_history(&mut self, args: &Value) -> Result<ToolResult> {
        let action = opt_str(args, "action").unwrap_or("read");
        self.refresh_symbols_if_stopped();
        let (d, symbols) = self.debugger()?;
        match action {
            "start" => {
                d.set_instruction_history(true)?;
                Ok(ToolResult::text(
                    "recording the instructions the CPU runs (the last 10000), which slows the \
                     guest down; read them with action read, and stop when done",
                ))
            }
            "stop" => {
                d.set_instruction_history(false)?;
                Ok(ToolResult::text("stopped recording"))
            }
            "read" => {
                let count = args
                    .get("count")
                    .map(|v| v.as_u64().context("count is a number of instructions"))
                    .transpose()?
                    .map_or(30, |n| n.clamp(1, MAX_HISTORY)) as usize;
                let history = d
                    .instruction_history(count)
                    .context("not recording: start it first, with action start")?;
                let mut out = format!(
                    "the last {} instructions run, oldest first; now is cycle {}\n",
                    history.len(),
                    d.cycles()
                );
                for line in debug::format_history(&history, symbols) {
                    out.push_str(&line);
                    out.push('\n');
                }
                Ok(ToolResult::text(out))
            }
            other => bail!("no action {other:?}: start, stop or read"),
        }
    }

    /// The text the guest draws with QuickDraw
    fn drawn_text(&mut self, args: &Value) -> Result<ToolResult> {
        let action = opt_str(args, "action").unwrap_or("read");
        let d = self.driver()?;
        match action {
            "start" => {
                d.set_drawn_text_capture(true)?;
                Ok(ToolResult::text(
                    "keeping the text the guest draws (DrawString, DrawText, DrawChar), the last 5000 \
                     pieces; read them with action read",
                ))
            }
            "stop" => {
                d.set_drawn_text_capture(false)?;
                Ok(ToolResult::text("stopped keeping drawn text"))
            }
            "read" => {
                let count = args
                    .get("count")
                    .map(|v| v.as_u64().context("count is a number of pieces of text"))
                    .transpose()?
                    .map_or(40, |n| n.clamp(1, MAX_HISTORY)) as usize;
                // All of it is read, to filter before the last `count` are kept
                let all = d
                    .drawn_text(usize::MAX)
                    .context("not keeping drawn text: start it first, with action start")?;
                // The windows, to name the ports by: the current process's
                let titles: std::collections::HashMap<u32, String> = d
                    .windows(None, REQUEST_BUDGET)
                    .map(|list| list.windows.into_iter().map(|w| (w.ptr, w.title)).collect())
                    .unwrap_or_default();
                let in_window = opt_str(args, "window").map(str::to_lowercase);
                let containing = opt_str(args, "text").map(str::to_lowercase);
                let lines: Vec<String> = all
                    .iter()
                    .map(|t| {
                        let window = titles.get(&t.port).map_or_else(
                            || format!("port ${:08X}", t.port),
                            |w| w.trim().to_string(),
                        );
                        let text = snow_core::util::mac::macroman_to_utf8(&t.text);
                        (t, window, text)
                    })
                    .filter(|(_, window, text)| {
                        in_window
                            .as_ref()
                            .is_none_or(|w| window.to_lowercase().contains(w))
                            && containing
                                .as_ref()
                                .is_none_or(|c| text.to_lowercase().contains(c))
                    })
                    .map(|(t, window, text)| {
                        format!(
                            "cycle {}  [{window}] ({}, {})  {text:?}",
                            t.cycles, t.pen.0, t.pen.1
                        )
                    })
                    .collect();
                let shown = &lines[lines.len().saturating_sub(count)..];
                let mut out = format!(
                    "{} pieces of text drawn, {} match, the last {} shown, oldest first; now is cycle {}\n",
                    all.len(),
                    lines.len(),
                    shown.len(),
                    d.cycles()
                );
                for line in shown {
                    out.push_str(line);
                    out.push('\n');
                }
                Ok(ToolResult::text(out))
            }
            other => bail!("no action {other:?}: start, stop or read"),
        }
    }

    /// What the guest writes to a serial port, and what it is sent
    fn serial(&mut self, args: &Value) -> Result<ToolResult> {
        let port = match opt_str(args, "port").unwrap_or("modem") {
            "modem" => SccCh::A,
            "printer" => SccCh::B,
            other => bail!("no port {other:?}: modem or printer"),
        };
        let d = self.driver()?;
        match opt_str(args, "action").unwrap_or("read") {
            "read" => {
                let since = args
                    .get("since")
                    .map(|v| {
                        v.as_u64()
                            .context("since is a cursor: the `next` of a read")
                    })
                    .transpose()?
                    .unwrap_or(0);
                let log = d.serial(port);
                let read = log.read(since);
                let mut out = json!({
                    "text": read.text,
                    "next": read.next,
                    "exit": log.exit_status(),
                });
                if read.lost > 0 {
                    out["lost"] = json!(read.lost);
                }
                Ok(ToolResult::text(out.to_string()))
            }
            "send" => {
                let text = str_arg(args, "text")?;
                if !text.is_ascii() {
                    bail!("text is ASCII: the guest's port takes bytes");
                }
                // A line ends with a carriage return on a Mac
                let bytes = text.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
                let count = bytes.len();
                d.serial_send(port, bytes)?;
                Ok(ToolResult::text(format!(
                    "sent {count} bytes to the {} port, if the guest has it open and reads",
                    opt_str(args, "port").unwrap_or("modem")
                )))
            }
            "clear" => {
                d.serial_mut(port).clear();
                Ok(ToolResult::text(
                    "cleared: a cursor from before reads nothing more",
                ))
            }
            other => bail!("no action {other:?}: read, send or clear"),
        }
    }

    /// Saves the Mac as it is, memory and disk, to a new file
    fn save_state(&mut self, args: &Value) -> Result<ToolResult> {
        let path = Path::new(str_arg(args, "path")?);
        let d = self.driver()?;
        let started = std::time::Instant::now();
        let bytes = d.save_state(path)?;
        Ok(ToolResult::text(
            json!({
                "path": path,
                "bytes": bytes,
                "seconds": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
            })
            .to_string(),
        ))
    }

    /// Replaces the Mac with the one in a saved state
    fn load_state(&mut self, args: &Value) -> Result<ToolResult> {
        let path = Path::new(str_arg(args, "path")?);
        if !path.is_file() {
            bail!("{path:?} isn't a file: save_state makes one");
        }
        // The old machine goes first, as for boot
        self.driver = None;
        let started = std::time::Instant::now();
        let driver = Driver::restore(path)?;
        let model = driver.model.clone();
        let saved = Driver::state_saved(path).unwrap_or_default();
        self.driver = Some(driver);
        // Memory is as it was then: so is where the program's code was
        self.refresh_symbols(true);
        Ok(ToolResult::text(format!(
            "restored a {model} saved {saved} in {:.1} s; it is as it was then, so wait_idle \
             with settle 20000000 to be sure it is waiting",
            started.elapsed().as_secs_f64()
        )))
    }

    /// Starts a program on the Mac that is running, without a reboot: the
    /// application that is running quits, a floppy with the program is put in
    /// the drive, and SnowLaunch, which has been running since a deploy of it,
    /// starts it
    fn launch(&mut self, args: &Value) -> Result<ToolResult> {
        let app = Path::new(str_arg(args, "app")?);
        let launcher = opt_str(args, "launcher").unwrap_or(LAUNCHER);
        let budget = cycles_arg(args, "budget", Some(3_000_000_000))?;
        let hfs =
            std::env::var_os("SNOW_MCP_HFSUTILS").map_or_else(Hfsutils::default, Hfsutils::in_dir);
        let d = self.driver()?;
        let disk = d.disk().context("the Mac has no boot disk")?.to_owned();

        // The launcher has to be running: deploy it first. One that doesn't
        // answer may be starved by a hung program in front of it, which
        // has to be quit: that is, if it isn't the Finder that is running.
        if !d.launcher_answers(launcher)? {
            match d.current_application()? {
                Some(current) if current != "Finder" && current != launcher => (),
                _ => bail!(
                    "{launcher} isn't running: deploy it (mcp/launcher builds it) and launch after that"
                ),
            }
        }
        // What its window says when no program it started is running, and
        // its disk is out
        let waiting =
            Condition::from_args(&json!({"window": "waiting for a disk", "contains": true}))?;
        let quit = d.quit_launched(launcher, &waiting)?;

        // The folder is removed when this ends: the emulator has read the image by then
        let work = deploy::Scratch::new(
            disk.parent().context("the disk image has no folder")?,
            "launch",
        )?;
        let image = work.join("program.img");
        let name = hfs.make_floppy(app, &image, &work)?;
        d.insert_floppy(&image)?;

        let mut report = Map::new();
        report.insert("application".into(), json!(name));
        report.insert("previous".into(), json!(format!("{quit:?}")));
        self.load_symbols_of(app, &name, &mut report);
        let result = self.started(&name, budget, report, "launched from a floppy");
        self.refresh_symbols(true);
        result
    }

    /// Runs until a window, or an item in one, is as asked for
    fn wait_for(&mut self, args: &Value) -> Result<ToolResult> {
        let condition = Condition::from_args(args)?;
        let application = opt_str(args, "application");
        let budget = cycles_arg(args, "budget", Some(500_000_000))?;
        let poll = cycles_arg(args, "poll", Some(2_000_000))?.max(MIN_POLL);
        let d = self.driver()?;
        match d.until_holds(&condition, application, poll, budget) {
            Ok(waited) => Ok(ToolResult::text(format!(
                "{condition}: after {waited} cycles"
            ))),
            Err(e) if e.downcast_ref::<Timeout>().is_some() => {
                // What there is instead is the most useful thing to say
                let state = state_json(d, None, REQUEST_BUDGET, true, false)
                    .unwrap_or_else(|e| format!("(state unreadable: {e:#})"));
                Ok(ToolResult::error(format!("{e}; the windows are {state}")))
            }
            Err(e) => Err(e),
        }
    }

    /// A text file of the boot disk, which the program has flushed to it
    fn read_file(&mut self, args: &Value) -> Result<ToolResult> {
        let path = str_arg(args, "path")?;
        let max = args
            .get("max_bytes")
            .map(|v| v.as_u64().context("max_bytes is a number of bytes"))
            .transpose()?
            .map_or(DEFAULT_READ_BYTES, |n| n.min(MAX_READ_BYTES)) as usize;
        let disk = self
            .driver()?
            .disk()
            .context("the Mac has no boot disk")?
            .to_owned();
        let hfs =
            std::env::var_os("SNOW_MCP_HFSUTILS").map_or_else(Hfsutils::default, Hfsutils::in_dir);
        let read = deploy::read_file(&hfs, &disk, path, max)?;
        let mut text = read.text;
        if read.truncated {
            text.push_str(&format!("\n[cut at {max} bytes]"));
        }
        Ok(ToolResult::text(text))
    }

    fn state(&mut self, args: &Value) -> Result<ToolResult> {
        let application = opt_str(args, "application");
        let budget = cycles_arg(args, "budget", Some(REQUEST_BUDGET))?;
        let d = self.driver()?;
        Ok(ToolResult::text(state_json(
            d,
            application,
            budget,
            args.get("windows").and_then(Value::as_bool).unwrap_or(true),
            args.get("menus").and_then(Value::as_bool).unwrap_or(true),
        )?))
    }

    fn wait_idle(&mut self, args: &Value) -> Result<ToolResult> {
        let settle = cycles_arg(args, "settle", Some(2_000_000))?;
        let budget = cycles_arg(args, "budget", Some(500_000_000))?;
        let application = opt_str(args, "application");
        let d = self.driver()?;
        match d.until_idle(settle, budget, application) {
            Ok(idle) => Ok(ToolResult::text(format!(
                "{} idle: {} cycles since the last input, {} requests for events; between them it \
                 worked {} cycles (the longest stretch since it last had something to handle: {}) \
                 and waited {}",
                idle.application,
                idle.after_input,
                idle.requests,
                idle.waits.working,
                idle.waits.longest_work,
                idle.waits.waiting
            ))),
            Err(e) if e.downcast_ref::<Timeout>().is_some() => {
                // What it is doing instead is the most useful thing to say
                let state = state_json(d, None, REQUEST_BUDGET, true, false)
                    .unwrap_or_else(|e| format!("(state unreadable: {e:#})"));
                Ok(ToolResult::error(format!("{e}; the windows are {state}")))
            }
            Err(e) => Err(e),
        }
    }

    fn key(&mut self, args: &Value) -> Result<ToolResult> {
        let name = str_arg(args, "key")?;
        let scancode = key_code(name)?;
        // Down or up alone leaves the key held, or lets it go
        match opt_str(args, "action").unwrap_or("press") {
            "press" => (),
            action @ ("down" | "up") => {
                self.driver()?.key_state(scancode, action == "down")?;
                return Ok(ToolResult::text(format!("{name} is {action}")));
            }
            other => bail!("no action {other:?}: press, down or up"),
        }
        let held: Vec<u8> = args
            .get("modifiers")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|m| key_code(m.as_str().context("a modifier is a key name")?))
                    .collect::<Result<_>>()
            })
            .transpose()?
            .unwrap_or_default();
        self.driver()?.key(scancode, &held)?;
        Ok(ToolResult::text(format!("pressed {name}")))
    }
}

/// The windows and menus as one JSON text
fn state_json(
    d: &mut Driver,
    application: Option<&str>,
    budget: u64,
    windows: bool,
    menus: bool,
) -> Result<String> {
    let mut out = Map::new();
    if windows {
        let Value::Object(w) = summary::windows(&d.windows(application, budget)?) else {
            unreachable!()
        };
        out.extend(w);
    }
    if menus {
        let Value::Object(m) = summary::menus(&d.menu_bar(application, budget)?) else {
            unreachable!()
        };
        out.extend(m);
    }
    Ok(Value::Object(out).to_string())
}

impl Tools for Server {
    fn tools(&self) -> Vec<ToolSpec> {
        specs()
    }

    fn call(&mut self, name: &str, arguments: &Value) -> ToolResult {
        match catch_unwind(AssertUnwindSafe(|| self.dispatch(name, arguments))) {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => match e.downcast_ref::<Halted>() {
                // A CPU that stopped is told with where, not just that
                Some(halted) => ToolResult::error(self.stopped_text(halted)),
                None => ToolResult::error(format!("{e:#}")),
            },
            Err(_) => {
                // Not to be trusted after a panic
                self.driver = None;
                ToolResult::error("the emulator panicked and was dropped: boot again")
            }
        }
    }
}

// ---- Arguments

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    opt_str(args, key).with_context(|| format!("{key} is a string, and required"))
}

fn ram_mb(args: &Value) -> usize {
    args.get("ram_mb").and_then(Value::as_u64).unwrap_or(32) as usize
}

fn bool_arg(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn coordinate(args: &Value, key: &str) -> Result<u16> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .with_context(|| format!("{key} is a screen coordinate, 0 or more"))
}

/// A number of cycles, at most [`MAX_CYCLES`]
fn cycles_arg(args: &Value, key: &str, default: Option<u64>) -> Result<u64> {
    let cycles = match (args.get(key), default) {
        (Some(v), _) => v
            .as_u64()
            .with_context(|| format!("{key} is a number of cycles"))?,
        (None, Some(default)) => default,
        (None, None) => bail!("{key} is required"),
    };
    if cycles > MAX_CYCLES {
        bail!("{key} is at most {MAX_CYCLES} cycles: wait again if it isn't enough");
    }
    Ok(cycles)
}

/// A key by name, or by scancode as `0x24`
fn key_code(name: &str) -> Result<u8> {
    if let Some(hex) = name.strip_prefix("0x") {
        return u8::from_str_radix(hex, 16).with_context(|| format!("{name} isn't a scancode"));
    }
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if let Some((code, false)) = keys::for_char(c) {
            return Ok(code);
        }
    }
    keys::named(name).with_context(|| {
        format!("no key {name}: a character, 0x<scancode>, or return, tab, space, delete, escape, command, shift, option, control, left, right, up, down")
    })
}

// ---- Descriptions

fn object(properties: &Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required})
}

fn specs() -> Vec<ToolSpec> {
    const CYCLES: &str = "Cycles are the emulated CPU's clock ticks: 2000000 is about 80 ms of guest time on a Quadra 700.";
    vec![
        ToolSpec {
            name: "boot",
            description: "Boots a Mac (replacing any that is running) from a ROM and hard disk images. \
                The disk and PRAM images are written to: give copies, never the pristine ones, and \
                make a fresh copy for each run. Call wait_idle (settle 20000000) afterwards.".into(),
            schema: object(
                &json!({
                    "rom": {"type": "string", "description": "Path of the ROM image"},
                    "disks": {"type": "array", "items": {"type": "string"},
                        "description": "Hard disk images, at SCSI IDs 0 and up; the first boots"},
                    "pram": {"type": "string", "description": "Path of the PRAM image to keep, if any"},
                    "display_rom": {"type": "string", "description": "Path of the video card's ROM, for a Mac that needs one: a Mac II (the Toby card's 342-0008, or an 8-24 card's 341-0868) or an SE/30 (its video ROM)"},
                    "display_card": {"type": "string", "description": "Which card display_rom is: toby (default), mdc12 or se30"},
                    "ram_mb": {"type": "integer", "description": "RAM size in MB (default 32)"},
                    "ethernet_scsi_id": {"type": "integer", "description": "Attach a DaynaPORT SCSI/Link Ethernet \
                        adapter at this SCSI ID (not one a disk is at; the Dayna drivers are found at 3), linked to \
                        Snow's userland NAT: a gateway at 10.0.0.1 that does TCP and UDP, not ping"},
                    "ethernet_capture": {"type": "string", "description": "Write every frame the adapter sends and \
                        receives to this new pcap file (needs ethernet_scsi_id; an existing file is an error)"},
                }),
                &["rom", "disks"],
            ),
        },
        ToolSpec {
            name: "deploy",
            description: "Gets a built program onto a Mac and runs it: makes a new run folder in `runs_dir` \
                with a copy of `base_disk` (and `base_pram`), installs the MacBinary `app` (what Retro68 \
                builds, `.bin`) in the Startup Items folder of the copy with hfsutils, boots it, and waits \
                for the program to start and wait for input. If it runs but never waits for input (it polls the \
                mouse, say), that is a result, not an error: it says `idle: false`, why, and the windows. If \
                it didn't start or crashed, that is an error. Nothing existing is overwritten or deleted. \
                Each deploy is a fresh boot, so a program that crashed or hung is redeployed, not repaired. \
                Returns the program's name, to pass as `application` to state and wait_idle, and the run \
                folder, where its disk is kept. Needs hfsutils on the path, or in the folder named by the \
                SNOW_MCP_HFSUTILS environment variable.".into(),
            schema: object(
                &json!({
                    "app": {"type": "string", "description": "Path of the program as MacBinary (.bin)"},
                    "rom": {"type": "string"},
                    "base_disk": {"type": "string", "description": "A bootable System 7 disk image to copy"},
                    "base_pram": {"type": "string", "description": "A PRAM image to copy"},
                    "runs_dir": {"type": "string", "description": "Folder for the run folders, made if missing"},
                    "label": {"type": "string", "description": "Part of the run folder's name (default deploy)"},
                    "folder": {"type": "string", "description": "Folder on the disk to install into (default :System Folder:Startup Items)"},
                    "display_rom": {"type": "string", "description": "Path of the video card's ROM, for a Mac that needs one: a Mac II (the Toby card's 342-0008, or an 8-24 card's 341-0868) or an SE/30 (its video ROM)"},
                    "display_card": {"type": "string", "description": "Which card display_rom is: toby (default), mdc12 or se30"},
                    "ram_mb": {"type": "integer"},
                    "budget": {"type": "integer", "description": "Cycles to give up after (default 3000000000)"},
                }),
                &["app", "rom", "base_disk", "runs_dir"],
            ),
        },
        ToolSpec {
            name: "state",
            description: "What the guest shows, read from its memory: the windows front to back \
                (title, bounds, controls, dialog items with their text) and the menu bar with its \
                items. Rectangles are [left, top, right, bottom] in screen coordinates. Without an \
                application it is of whichever process is running; with one, it is read when that \
                application next asks for an event, which is when its structures are consistent. \
                A menu that is pulled down is only seen without an application.".into(),
            schema: object(
                &json!({
                    "application": {"type": "string", "description": "Name of an application, as in the state"},
                    "windows": {"type": "boolean", "description": "Include the windows (default true)"},
                    "menus": {"type": "boolean", "description": "Include the menus (default true)"},
                    "budget": {"type": "integer", "description": "Cycles to wait for the application's event request (default 200000000)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "read_file",
            description: "A text file on the Mac's boot disk: how a program gets results out. Give the \
                path from the top of the volume, with colons, as `:Folder:File`. The program has to \
                have written the file and flushed the volume (`FlushVol`) before: what the guest still \
                caches isn't on the disk. It is read from a copy of the disk image, so the running Mac \
                isn't touched, and is returned as text (MacRoman, a carriage return as a newline). \
                Needs hfsutils, as deploy does.".into(),
            schema: object(
                &json!({
                    "path": {"type": "string", "description": "The file's path on the volume, as :Folder:File"},
                    "max_bytes": {"type": "integer", "description": "Bytes to return at most (default 65536, at most 1048576)"},
                }),
                &["path"],
            ),
        },
        ToolSpec {
            name: "symbols",
            description: "The names of a program's functions and its lines of source, for the debugger: \
                registers, disassemble, stop reports and trap_history then say `<DoMenu+0x1E> \
                looptest.c:233` for an address, and an address can be a function's name (`memory \
                DoMenu`, `DoMenu+$20`) or a line (`breakpoint exec looptest.c:233`: the code of that \
                line, or of the next that has some). Lines need the program built with `-g`; \
                without it there are names only, and `status` says so. They come from the ELF file Retro68 writes next to a build, \
                `Program.code.bin.gdb`, and deploy and launch load it by themselves when it is next to \
                the `.bin`. Where the program's code is in memory comes from the guest's own \
                resource maps (each CODE segment is loaded where the Segment Loader likes), and is read \
                again after a launch, a deploy and load_state, and whenever the CPU is stopped. \
                Actions: `load` (`path` of the .gdb file or the .bin, and `application` if the guest \
                calls the program something else), `status`, `refresh`, `lookup` (an `address` to its \
                function, or a `name` to its address), `list` (the functions in memory, by `filter` \
                and `limit`) and `clear`. Only the program's own code has names: the ROM and the \
                System don't.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "load, refresh, status (default), lookup, list or clear"},
                    "path": {"type": "string", "description": "For load: the .gdb file, or the .bin built with it"},
                    "application": {"type": "string", "description": "For load: the program's name in the guest, if not its MacBinary file's"},
                    "address": {"type": "string", "description": "For lookup: as for memory"},
                    "name": {"type": "string", "description": "For lookup: a function's name"},
                    "filter": {"type": "string", "description": "For list: only names containing this"},
                    "limit": {"type": "integer", "description": "For list: how many (default 40, at most 500)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "registers",
            description: "The 68k's registers: PC, SR (and its flags, mode and interrupt mask), D0-D7, \
                A0-A7 (A7 is the stack pointer in use), and the other stack pointers and VBR, as hex. \
                The guest is paused between calls, so these are as of the last step. `state` says \
                whether the CPU is stopped at a breakpoint.".into(),
            schema: object(&json!({}), &[]),
        },
        ToolSpec {
            name: "memory",
            description: "A hex dump of the guest's memory, as the CPU sees it (logical addresses), with \
                `??` for what can't be read. Reading changes nothing. `address` is $hex, 0xhex or \
                decimal, or a register (pc, sp, a0-a7, d0-d7, usp, isp, vbr), with + or - an offset: \
                `sp`, `a0+4`, `$B5C`. With the program's symbols (the symbols tool) it can also be a \
                function (`DoMenu+$20`) or a line of source (`looptest.c:233`).".into(),
            schema: object(
                &json!({
                    "address": {"type": "string", "description": "$hex, 0xhex, decimal, a register, a function, or file.c:line; with an optional +/- offset"},
                    "length": {"type": "integer", "description": "Bytes (default 64, at most 4096)"},
                }),
                &["address"],
            ),
        },
        ToolSpec {
            name: "write_memory",
            description: "Writes bytes into the guest's memory, as the CPU sees it (logical addresses), \
                and shows what is there after. For patching code (`4E71` is a NOP), and data. ROM can be \
                patched too, in the running Mac only (its image file is not changed); what isn't \
                mapped can't be written. `address` is as for memory.".into(),
            schema: object(
                &json!({
                    "address": {"type": "string", "description": "As for memory: $hex, a register, a function, file.c:line, with an optional offset"},
                    "bytes": {"type": "string", "description": "Hex digits, two to a byte: `4E71`, `4E 71`"},
                }),
                &["address", "bytes"],
            ),
        },
        ToolSpec {
            name: "write_register",
            description: "Sets a CPU register: pc, sr, d0-d7, a0-a7 (sp is a7), usp, isp or vbr, and \
                returns the registers. Setting pc moves where the CPU goes on: with the CPU stopped \
                (cpu halt), a step or resume continues from there. `value` is as an address for \
                memory: $hex, decimal, another register, or a function, with an offset.".into(),
            schema: object(
                &json!({
                    "register": {"type": "string", "description": "pc, sr, d0-d7, a0-a7, sp, usp, isp or vbr"},
                    "value": {"type": "string", "description": "$hex, decimal, a register, or a function, with an optional +/- offset"},
                }),
                &["register", "value"],
            ),
        },
        ToolSpec {
            name: "disassemble",
            description: "Instructions from an address, 68k, one to a line, with the system call an A-line \
                trap makes (`; _NewWindow`). Default address is the PC.".into(),
            schema: object(
                &json!({
                    "address": {"type": "string", "description": "As for memory (default pc)"},
                    "count": {"type": "integer", "description": "Instructions (default 10, at most 64)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "breakpoint",
            description: "Sets, clears or lists breakpoints. When one is hit the CPU stops, and every call \
                that runs the guest (run, wait_idle, wait_for...) fails with where and why, the \
                instruction, and the stack, until `cpu resume`. Kinds: `exec` (the PC reaches \
                `address`, before it runs), `read`, `write`, `access` (a memory access at `address`), \
                `exception` (a vector, by `exception` name: bus_error, address_error, \
                illegal_instruction, zero_divide, chk, trapv, privilege_violation, trace, line_a, \
                line_f, format_error, or its offset), `crash` (the program-going-wrong exceptions \
                together: bus and address error, illegal instruction, divide by zero, CHK, TRAPV, \
                privilege violation; set it after the Mac has booted: the ROM probes with bus errors \
                while it starts), `trap` (a system call by `trap` name, such as NewWindow, or word, \
                $A913) and `interrupt` (a `level`, 1-7). Action `set` (the default), `clear`, \
                `clear_all` or `list`. A `condition` (`left op right`: a register, a number, a \
                function or global of the program, or memory `[a0+4]` `[gCount].w`, with == != < <= \
                > >= or & for all bits set: `d0 == 5`, `[gCount] >= 3`) makes it stop only when that \
                holds, and `skip` lets that many hits by first (those the condition holds for). \
                Setting a breakpoint again replaces its condition. The guest goes on at the others, \
                so a call that runs it only stops for a hit that counts.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "set (default), clear, clear_all or list"},
                    "kind": {"type": "string", "description": "exec, read, write, access, exception, crash, trap or interrupt"},
                    "address": {"type": "string", "description": "For exec, read, write and access: as for memory"},
                    "exception": {"type": "string", "description": "For exception: a name, or the vector's offset (a number)"},
                    "trap": {"type": "string", "description": "For trap: a name or the word, $A913"},
                    "level": {"type": "integer", "description": "For interrupt: 1 to 7"},
                    "condition": {"type": "string", "description": "Stop only if this holds: `d0 == 5`, `[gCount] >= 3`, `a0 & $80000000`"},
                    "skip": {"type": "integer", "description": "Hits to let by before stopping (of those the condition holds for)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "cpu",
            description: format!(
                "Controls the CPU: `halt` stops it, `resume` lets it go on (the guest runs while a call \
                waits for it: run, wait_idle, ...), `step` runs one instruction, `step_over` runs \
                to the instruction after a call, `step_out` to the return from the routine it is in. \
                Each of the three that stop it says where and what is there, as a breakpoint does. \
                The guest doesn't run between calls, so stopped or not, nothing happens until a call \
                waits for it. {CYCLES}"
            ),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "halt, resume, step, step_over or step_out"},
                    "budget": {"type": "integer", "description": "For step_over and step_out: cycles to give up after (default 50000000)"},
                }),
                &["action"],
            ),
        },
        ToolSpec {
            name: "instruction_history",
            description: "The instructions the CPU ran, as disassembly with the function and line of \
                source, branches marked taken or not, and the exceptions it took: how the program got \
                where a breakpoint or a crash found it. Start recording first (action `start`, which \
                begins a new history of up to 10000 instructions; the guest runs slower while it is \
                on), let it run to the stop, then `read` the last `count` instructions; `stop` ends \
                it. Stopped at a breakpoint, the instructions before the stop are the end of it.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "start, stop or read (default)"},
                    "count": {"type": "integer", "description": "Instructions to show (default 30, at most 500)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "serial",
            description: "What the guest writes to a serial port, with no file and no flush: a program's \
                output and result as it runs, even one that then crashes or hangs. The program writes \
                to the modem port (add mcp/testapp/serial_stdio.c and `printf` goes there, and \
                `exit(n)` writes `EXIT n`) and the host keeps the bytes. Action `read` (the default) returns \
                `text` (MacRoman decoded, a carriage return as a newline) since the cursor `since` \
                (0 for all), the `next` cursor to read the rest with, and `exit`: the status of the \
                last line `EXIT <n>` the program wrote, or null if it hasn't (it may be running, \
                have crashed, or not write one). `lost` says how many bytes were dropped from the \
                front, the log being 1 MiB. `send` puts `text` (ASCII, a newline sent as a carriage \
                return) on the port for the guest to read; `clear` empties the log. `port` is `modem` \
                (the default) or `printer`. The guest runs while a call waits for it, so wait_idle \
                or run first, then read.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "read (default), send or clear"},
                    "port": {"type": "string", "description": "modem (default) or printer"},
                    "since": {"type": "integer", "description": "For read: the cursor, the `next` of an earlier read (default 0)"},
                    "text": {"type": "string", "description": "For send: what to send"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "drawn_text",
            description: "The text the guest draws with QuickDraw (DrawString, DrawText, DrawChar): what \
                shows on the screen as text and in no structure `state` reads, such as the text a \
                program draws in its window, the Retro68 console's, or a counter. Start keeping it \
                (action `start`, which begins a new list of up to 5000), let the guest run, then `read` \
                the last `count` pieces, oldest first, each with the cycle, the window it was drawn in \
                (by title, for the current process's windows), the pen's place in the window when the \
                call was made (where the text starts: horizontal, vertical) and the text. `window` and \
                `text` keep only those with that in the window's title or the text. `stop` ends it. A \
                program that draws its text another way (CopyBits of pictures, its own fonts) isn't \
                seen.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "start, stop or read (default)"},
                    "count": {"type": "integer", "description": "Pieces of text to show (default 40, at most 500)"},
                    "window": {"type": "string", "description": "Only text drawn in a window whose title contains this"},
                    "text": {"type": "string", "description": "Only text containing this"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "trap_history",
            description: "The system calls (A-line traps) the guest makes, with the routine's name, the PC it \
                was called from, and the cycle: what a program did, in order. Start recording first \
                (action `start`, which begins a new history), let the guest run, then `read` the last \
                `count` calls, only those with `name` in theirs if given; `stop` ends it.".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "start, stop or read (default)"},
                    "count": {"type": "integer", "description": "Calls to show (default 30, at most 500)"},
                    "name": {"type": "string", "description": "Only calls whose name contains this, such as Window"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "save_state",
            description: "Saves the Mac as it is, memory, registers and the boot disk's contents, to a \
                new file at `path` (it never writes over one): a checkpoint to come back to with \
                load_state. The guest is paused between calls, so it is exactly as it was. The file \
                is the size of what is in the disk image, compressed (a few MB to tens of MB for a \
                System 7.5 disk). Save it after the Mac is up, or after SnowLaunch is running, to \
                get a clean Mac without a reboot.".into(),
            schema: object(
                &json!({"path": {"type": "string", "description": "A new file, in a folder that exists"}}),
                &["path"],
            ),
        },
        ToolSpec {
            name: "load_state",
            description: "Replaces the Mac that is running, or none, with the one in a state that \
                save_state made: memory and disk as they were, so what the programs since then did, \
                such as the files they wrote, is undone. Its disk is restored to a copy next to the \
                state file and is removed when the Mac is replaced or the server ends, so the \
                changes to it aren't kept. Much faster than a boot.".into(),
            schema: object(
                &json!({"path": {"type": "string", "description": "A state file made by save_state"}}),
                &["path"],
            ),
        },
        ToolSpec {
            name: "launch",
            description: "Starts a built program on the Mac that is running, without a reboot (deploy \
                is a fresh boot, about 10 seconds). The program that is running is quit, with Command-Q, \
                and Force Quit if it won't; a floppy with the MacBinary `app` (an 800K disk, so a \
                small program) is put in the drive, and SnowLaunch starts it. SnowLaunch has to be \
                running: deploy it once (mcp/launcher builds it), then launch as often as you like. \
                Reports as deploy does: the name to pass as `application`, and whether it is idle. \
                What the program changed in the guest, such as the files it wrote, stays: it is not a \
                fresh disk. Needs hfsutils, as deploy does.".into(),
            schema: object(
                &json!({
                    "app": {"type": "string", "description": "Path of the program as MacBinary (.bin)"},
                    "launcher": {"type": "string", "description": "Name of the launcher application (default SnowLaunch)"},
                    "budget": {"type": "integer", "description": "Cycles to give up after (default 3000000000)"},
                }),
                &["app"],
            ),
        },
        ToolSpec {
            name: "wait_for",
            description: format!(
                "Runs the guest until a window, or an item in one, is as asked for: use it for what \
                happens without input, or later, instead of reading `state` again and again. Give a \
                `window` (its title, exact unless `contains`), an `item` (a control's title, a dialog \
                item's text, or `#3` for a dialog item by number, as for click_item), or both. With \
                an item, `value` waits for a control's value (1 for a ticked check box) and `text` for \
                the item's text: an edit field's, or a control's title. With `absent`, it waits for the \
                window or item to be gone. Only visible windows count. Without an `application` it \
                reads the current process's windows; with one, as it is when it next asks for an \
                event. Fails, with the windows, if it isn't so in `budget` cycles. {CYCLES}"
            ),
            schema: object(
                &json!({
                    "window": {"type": "string", "description": "Title of a window"},
                    "contains": {"type": "boolean", "description": "The title only has to contain `window`"},
                    "item": {"type": "string", "description": "A control's title, a dialog item's text, or #number"},
                    "value": {"type": "integer", "description": "The item's control has this value"},
                    "text": {"type": "string", "description": "The item's text or title is this"},
                    "absent": {"type": "boolean", "description": "Wait for the window or item to be gone"},
                    "application": {"type": "string", "description": "Read the windows when this application asks for an event"},
                    "budget": {"type": "integer", "description": "Cycles to give up after (default 500000000)"},
                    "poll": {"type": "integer", "description": "Cycles between looks (default 2000000)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "wait_idle",
            description: format!(
                "Runs the guest until the application is waiting for input: its requests for events \
                have found nothing to handle for `settle` cycles since the last input. Call it after \
                every input and before reading the state. `settle` must exceed the longest time the \
                application works between two requests: 2000000 after a click or key; 20000000 after \
                boot, and for an application that works in the background. Fails, with the windows, \
                if the application isn't idle in `budget` cycles. {CYCLES}"
            ),
            schema: object(
                &json!({
                    "settle": {"type": "integer", "description": "Cycles of waiting that count as idle (default 2000000)"},
                    "budget": {"type": "integer", "description": "Cycles to give up after (default 500000000)"},
                    "application": {"type": "string", "description": "The application to wait for (default: the one that asked for an event last)"},
                }),
                &[],
            ),
        },
        ToolSpec {
            name: "choose_menu",
            description: "Chooses a menu item with the mouse, by name: menu \"apple\" for the Apple menu, \
                or a title such as \"File\"; the item is its text, such as \"Shut Down\". \
                For an item that opens a hierarchical menu (`state` shows it with `submenu`, and the \
                menu itself under `submenus`), `subitem` is the item to choose in that, or, if that \
                opens another, a list of items: [\"Steps\", \"Add 1\"] chooses Steps in the menu and then Add 1 in \
                the menu it opens. \
                The menus are those of the process that is running, which is the frontmost one unless a \
                background process happens to be running: check state if a menu isn't found. \
                Follow it with wait_idle.".into(),
            schema: object(
                &json!({
                    "menu": {"type": "string"},
                    "item": {"type": "string"},
                    "subitem": {
                        "description": "An item of the hierarchical menu that `item` opens, or a list of items to go down through menus that open menus",
                        "oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}],
                    },
                }),
                &["menu", "item"],
            ),
        },
        ToolSpec {
            name: "mouse",
            description: "The mouse a step at a time, for what click can't do: `move` it to a point, \
                press (`down`) or release (`up`) the button, with `x` and `y` to move first. A drag is \
                down at one point, move, up. A button left down stays down across calls, so release \
                it. The guest only sees it when it runs (run, wait_idle).".into(),
            schema: object(
                &json!({
                    "action": {"type": "string", "description": "move, down or up"},
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                }),
                &["action"],
            ),
        },
        ToolSpec {
            name: "click_item",
            description: "Clicks in the middle of a control or dialog item, found by name in the windows: \
                the title of a control, the text of a dialog item, or \"#3\" for a dialog item by number. \
                Without a window it is in the frontmost visible one that has it. Follow it with wait_idle.".into(),
            schema: object(
                &json!({
                    "item": {"type": "string"},
                    "window": {"type": "string", "description": "Title of the window"},
                    "double": {"type": "boolean"},
                }),
                &["item"],
            ),
        },
        ToolSpec {
            name: "type_text",
            description: "Types text on a US keyboard, as key presses, to whatever has the keyboard focus. \
                A newline is the Return key. Follow it with wait_idle.".into(),
            schema: object(&json!({"text": {"type": "string"}}), &["text"]),
        },
        ToolSpec {
            name: "key",
            description: "Presses a key, with modifiers held: a character, \"0x24\" for a scancode, or return, \
                tab, space, delete, escape, left, right, up, down. For a shortcut, key \"q\" with \
                modifiers [\"command\"]. With `action` down, the key (a modifier such as shift, option, \
                command or control, or any other) stays held until `action` up, across other calls: a \
                shift-click is shift down, click_item, shift up. Follow it with wait_idle.".into(),
            schema: object(
                &json!({
                    "key": {"type": "string"},
                    "action": {"type": "string", "description": "press (default): press and release; down: hold it; up: let go of a held key"},
                    "modifiers": {"type": "array", "items": {"type": "string"},
                        "description": "command, shift, option, control"},
                }),
                &["key"],
            ),
        },
        ToolSpec {
            name: "pixels",
            description: "What a region of the screen shows, exactly, with no image: its colors and how \
                many pixels have each, and for a region of up to 4096 pixels its rows, one mark per \
                pixel (# black, . white, letters for the other colors, named in the list). Use it to \
                assert on a drawing, such as that a frame is one pixel wide or a fill is all black. \
                Rectangles are screen coordinates, right and bottom not included.".into(),
            schema: object(
                &json!({"rect": {"type": "array", "items": {"type": "integer"},
                    "description": "[left, top, right, bottom] in screen coordinates"}}),
                &["rect"],
            ),
        },
        ToolSpec {
            name: "screenshot",
            description: "The screen as an image. State is cheaper and exact: use this to check what \
                state can't say, such as the contents of a drawing.".into(),
            schema: object(&json!({}), &[]),
        },
        ToolSpec {
            name: "run",
            description: format!("Runs the guest for a number of cycles, with no input. {CYCLES}"),
            schema: object(&json!({"cycles": {"type": "integer"}}), &["cycles"]),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_valid_and_unique() {
        let specs = specs();
        let mut names = std::collections::HashSet::new();
        for spec in &specs {
            assert!(
                spec.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            );
            assert!(names.insert(spec.name));
            assert_eq!(spec.schema["type"], "object");
        }
    }

    #[test]
    fn read_file_needs_a_booted_mac_and_a_path() {
        let mut server = Server::default();
        let text = |r: &ToolResult| match &r.content[0] {
            Content::Text(t) => t.clone(),
            Content::Png(_) => String::new(),
        };
        let no_path = server.call("read_file", &json!({}));
        assert!(
            text(&no_path).contains("path is a string"),
            "{}",
            text(&no_path)
        );
        let no_mac = server.call("read_file", &json!({"path": ":Report"}));
        assert!(
            text(&no_mac).contains("no Mac is booted"),
            "{}",
            text(&no_mac)
        );
        let bad_max = server.call(
            "read_file",
            &json!({"path": ":Report", "max_bytes": "a lot"}),
        );
        assert!(text(&bad_max).contains("max_bytes"), "{}", text(&bad_max));
    }

    #[test]
    fn states_need_a_mac_to_save_and_a_file_to_load() {
        let mut server = Server::default();
        let text = |r: &ToolResult| match &r.content[0] {
            Content::Text(t) => t.clone(),
            Content::Png(_) => String::new(),
        };
        let save = server.call("save_state", &json!({"path": "/nonexistent/a.state"}));
        assert!(text(&save).contains("no Mac is booted"), "{}", text(&save));
        let load = server.call("load_state", &json!({"path": "/nonexistent/a.state"}));
        assert!(text(&load).contains("isn't a file"), "{}", text(&load));
        let none = server.call("load_state", &json!({}));
        assert!(text(&none).contains("path is a string"), "{}", text(&none));
    }

    #[test]
    fn symbols_without_a_program_or_a_mac() {
        let mut server = Server::default();
        let text = |r: &ToolResult| match &r.content[0] {
            Content::Text(t) => t.clone(),
            Content::Png(_) => String::new(),
        };
        let status = server.call("symbols", &json!({}));
        assert!(
            text(&status).contains("no symbols loaded"),
            "{}",
            text(&status)
        );
        let list = server.call("symbols", &json!({"action": "list"}));
        assert!(
            text(&list).contains("no symbols are loaded"),
            "{}",
            text(&list)
        );
        let missing = server.call(
            "symbols",
            &json!({"action": "load", "path": "/nonexistent/P.bin"}),
        );
        assert!(
            text(&missing).contains("no symbol file"),
            "{}",
            text(&missing)
        );
        let lookup = server.call("symbols", &json!({"action": "lookup", "address": "pc"}));
        assert!(
            text(&lookup).contains("no Mac is booted"),
            "{}",
            text(&lookup)
        );
        let bad = server.call("symbols", &json!({"action": "nope"}));
        assert!(text(&bad).contains("no action"), "{}", text(&bad));
        let refresh = server.call("symbols", &json!({"action": "refresh"}));
        assert!(
            text(&refresh).contains("no symbols are loaded"),
            "{}",
            text(&refresh)
        );
    }

    #[test]
    fn every_tool_is_dispatched() {
        let mut server = Server::default();
        for spec in specs() {
            // Without a machine, a tool says so; with no such tool, it'd say that
            let result = server.call(spec.name, &json!({}));
            let text = match &result.content[0] {
                Content::Text(t) => t.clone(),
                Content::Png(_) => String::new(),
            };
            assert!(!text.starts_with("no tool"), "{}: {text}", spec.name);
        }
    }

    #[test]
    fn without_a_machine() {
        let mut server = Server::default();
        let r = server.call("state", &json!({}));
        assert!(r.is_error);
        assert_eq!(
            r.content,
            vec![Content::Text("no Mac is booted: call boot first".into())]
        );
    }

    #[test]
    fn boot_refuses_pristine_images() {
        let mut server = Server::default();
        let r = server.call(
            "boot",
            &json!({"rom": "r.bin", "disks": ["/x/base/disk.img"]}),
        );
        assert!(r.is_error);
        let Content::Text(t) = &r.content[0] else {
            panic!()
        };
        assert!(t.contains("pristine"), "{t}");
    }

    #[test]
    fn boot_checks_the_ethernet_scsi_id() {
        let mut server = Server::default();
        let r = server.call(
            "boot",
            &json!({"rom": "r.bin", "disks": ["/x/runs/disk.img"], "ethernet_scsi_id": 7}),
        );
        assert!(r.is_error);
        let Content::Text(t) = &r.content[0] else {
            panic!()
        };
        assert!(t.contains("ethernet_scsi_id"), "{t}");
    }

    #[test]
    fn boot_captures_only_with_an_adapter() {
        let mut server = Server::default();
        let r = server.call(
            "boot",
            &json!({"rom": "r.bin", "disks": ["/x/runs/disk.img"], "ethernet_capture": "/x/runs/net.pcap"}),
        );
        assert!(r.is_error);
        let Content::Text(t) = &r.content[0] else {
            panic!()
        };
        assert!(t.contains("needs ethernet_scsi_id"), "{t}");
    }

    #[test]
    fn keys() {
        assert_eq!(key_code("q").unwrap(), 0x0C);
        assert_eq!(key_code("0x24").unwrap(), 0x24);
        assert_eq!(key_code("Return").unwrap(), 0x24);
        assert_eq!(key_code("command").unwrap(), 0x37);
        // A shifted character isn't a key of its own
        assert!(key_code("Q").is_err());
        assert!(key_code("nonsense").is_err());
    }

    #[test]
    fn argument_limits() {
        assert!(cycles_arg(&json!({"c": 10}), "c", None).is_ok());
        assert!(cycles_arg(&json!({"c": MAX_CYCLES + 1}), "c", None).is_err());
        assert!(cycles_arg(&json!({}), "c", None).is_err());
        assert_eq!(cycles_arg(&json!({}), "c", Some(7)).unwrap(), 7);
        assert!(coordinate(&json!({"x": -1}), "x").is_err());
        assert!(coordinate(&json!({"x": 70000}), "x").is_err());
        assert_eq!(coordinate(&json!({"x": 5}), "x").unwrap(), 5);
    }
}
