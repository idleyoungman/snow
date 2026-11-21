//! Getting a program onto a Mac's disk: a run folder with a copy of a base
//! disk, and the program installed in it, for the Finder to start at boot (as
//! Retro68's LaunchAPPL does for Mini vMac: each launch is a fresh boot).
//!
//! The HFS volume is written with hfsutils, which has to be on the path or in
//! the folder named by [`Hfsutils::in_dir`]. It writes to an image that no
//! emulator has: the guest caches an HFS volume, so one in use isn't to be
//! written.
//!
//! Nothing here overwrites: a run folder is new, and its disk is a copy of the
//! base. The only thing removed is a [`Scratch`] folder, which is the one it
//! made itself, when it is dropped.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, bail};
use snow_core::util::mac::macroman_to_utf8;

/// Where the Finder looks for what to start at boot, since System 7
pub const STARTUP_ITEMS: &str = ":System Folder:Startup Items";

/// The hfsutils programs
#[derive(Debug, Clone, Default)]
pub struct Hfsutils {
    dir: Option<PathBuf>,
}

impl Hfsutils {
    /// hfsutils in a folder; without one, on the path
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
        }
    }

    /// A command, for a program that keeps its state, the current volume, in
    /// `home`: hfsutils keeps it per user, so that two uses at once would
    /// step on each other if they shared a home.
    fn command(&self, program: &str, home: &Path) -> Command {
        let mut command = match &self.dir {
            Some(dir) => Command::new(dir.join(program)),
            None => Command::new(program),
        };
        command.env("HOME", home);
        command
    }

    /// Runs a program and returns what it printed, as the bytes it is
    fn run(&self, program: &str, home: &Path, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>> {
        let output = self
            .command(program, home)
            .args(args)
            .output()
            .with_context(|| format!("can't run {program}: is hfsutils installed?"))?;
        if !output.status.success() {
            bail!(
                "{program} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }

    /// The names in a folder of the mounted volume, one to a line. hfsutils
    /// prints them as the bytes they are on the volume, MacRoman.
    fn list(&self, home: &Path, folder: &str) -> Result<Vec<String>> {
        let out = self.run("hls", home, &["-1".as_ref(), folder.as_ref()])?;
        Ok(out
            .split(|&b| b == b'\n')
            .filter(|name| !name.is_empty())
            .map(macroman_to_utf8)
            .collect())
    }

    /// Copies a MacBinary file into `folder` of the disk image, where it has
    /// the name that the file says it has, and returns that name. Fails if the
    /// folder has an item of that name already, or hasn't after the copy.
    ///
    /// `home` is a folder to keep hfsutils' state in.
    pub fn install(
        &self,
        disk: &Path,
        macbinary: &Path,
        folder: &str,
        home: &Path,
    ) -> Result<String> {
        let name = macbinary_name(macbinary)?;
        self.run("hmount", home, &[disk.as_os_str()])?;
        let result: Result<()> = (|| {
            let before = self.list(home, folder).with_context(|| {
                format!("no folder {folder} on the disk: System 6 has no Startup Items")
            })?;
            if before.contains(&name) {
                bail!("{folder} has an item named {name:?} already");
            }
            self.run(
                "hcopy",
                home,
                &["-m".as_ref(), macbinary.as_os_str(), folder.as_ref()],
            )?;
            if !self.list(home, folder)?.contains(&name) {
                bail!("{name:?} isn't in {folder} after copying it there");
            }
            Ok(())
        })();
        // Whatever happened, the volume isn't to stay mounted
        let unmounted = self.run("humount", home, &[]);
        result?;
        unmounted?;
        Ok(name)
    }

    /// Copies the data fork of the file at `path` of the disk image to
    /// `home/file`, as it is. Unmounting writes the volume, so `disk` is to be
    /// a copy, not an image that a guest has open.
    ///
    /// `home` is a folder to keep hfsutils' state in.
    fn copy_out(&self, disk: &Path, path: &str, home: &Path) -> Result<PathBuf> {
        let out = home.join("file");
        self.run("hmount", home, &[disk.as_os_str()])?;
        let copied = self.run(
            "hcopy",
            home,
            &["-r".as_ref(), path.as_ref(), out.as_os_str()],
        );
        let unmounted = self.run("humount", home, &[]);
        copied.with_context(|| format!("no file {path:?} on the disk"))?;
        unmounted?;
        Ok(out)
    }
}

/// The size of the floppy a program is put on: a Mac's 800K disk, which Snow
/// takes as a raw image
pub const FLOPPY_BYTES: u64 = 800 * 1024;

/// Room the file system needs on a floppy, at most
const FLOPPY_OVERHEAD: u64 = 32 * 1024;

impl Hfsutils {
    /// Makes `image`, which is new, an 800K floppy with the MacBinary file
    /// `macbinary` on it, and returns the program's name. Fails if the program
    /// doesn't fit.
    ///
    /// `home` is a folder to keep hfsutils' state in.
    pub fn make_floppy(&self, macbinary: &Path, image: &Path, home: &Path) -> Result<String> {
        let name = macbinary_name(macbinary)?;
        let size = std::fs::metadata(macbinary)
            .with_context(|| format!("reading {macbinary:?}"))?
            .len();
        if size + FLOPPY_OVERHEAD > FLOPPY_BYTES {
            bail!(
                "{name:?} is {size} bytes, more than an 800K floppy takes: deploy it instead, \
                 which boots a disk it is installed on"
            );
        }
        std::fs::File::create_new(image)
            .and_then(|f| f.set_len(FLOPPY_BYTES))
            .with_context(|| format!("making {image:?}"))?;
        self.run(
            "hformat",
            home,
            &[
                "-f".as_ref(),
                "-l".as_ref(),
                "Snow".as_ref(),
                image.as_os_str(),
            ],
        )?;
        self.run("hmount", home, &[image.as_os_str()])?;
        let copied = self.run(
            "hcopy",
            home,
            &["-m".as_ref(), macbinary.as_os_str(), ":".as_ref()],
        );
        let unmounted = self.run("humount", home, &[]);
        copied?;
        unmounted?;
        Ok(name)
    }
}

/// A folder made new, which is removed with what is in it when this is
/// dropped. It is the folder [`new_run_dir`] just made, so nothing else is in
/// it, and it is the only thing in this module that is ever removed.
pub struct Scratch(PathBuf);

impl Scratch {
    /// A new folder in `parent`, named as for [`new_run_dir`]
    pub fn new(parent: &Path, label: &str) -> Result<Self> {
        new_run_dir(parent, label).map(Self)
    }
}

impl std::ops::Deref for Scratch {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file read from a disk image
#[derive(Debug, PartialEq, Eq)]
pub struct FileRead {
    /// The data fork, as text: MacRoman, with the carriage returns that end a
    /// line on a Mac as newlines
    pub text: String,
    /// Whether the file was longer than the limit, and this is its start
    pub truncated: bool,
}

/// The data fork of the file at `path`, a path on the volume that starts with
/// a colon (`:Folder:File`), read as text up to `max_bytes`.
///
/// It is read from a copy of `disk`, which is made and removed again here:
/// unmounting a volume writes it, and the guest that has the image open
/// mustn't see that. The guest's changes are in the image only once it has
/// written them: a program has to flush the volume (`FlushVol`) for a file it
/// wrote to be there, and the guest has to be paused, as it is between calls.
pub fn read_file(hfs: &Hfsutils, disk: &Path, path: &str, max_bytes: usize) -> Result<FileRead> {
    use std::io::Read;
    // An option to hcopy, not a path
    if path.is_empty() || path.starts_with('-') {
        bail!("a path on the volume starts with a colon, as :Folder:File");
    }
    let parent = disk.parent().context("the disk image has no folder")?;
    let work = Scratch::new(parent, "read")?;
    let copy = work.join("disk.img");
    copy_new(disk, &copy)?;
    let out = hfs.copy_out(&copy, path, &work)?;
    let mut bytes = Vec::new();
    std::fs::File::open(&out)
        .with_context(|| format!("opening the copy of {path:?}"))?
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > max_bytes;
    bytes.truncate(max_bytes);
    Ok(FileRead {
        text: macroman_to_utf8(&bytes).replace('\r', "\n"),
        truncated,
    })
}

/// The name of the file in a MacBinary file: a length byte at offset 1, and
/// the name, in MacRoman, after it. It is the name of the application once it
/// runs.
pub fn macbinary_name(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut header = [0u8; 128];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .with_context(|| format!("reading the MacBinary header of {path:?}"))?;
    let len = usize::from(header[1]);
    if header[0] != 0 || len == 0 || len > 63 {
        bail!("{path:?} isn't MacBinary: build the application as .bin");
    }
    Ok(macroman_to_utf8(&header[2..2 + len]))
}

/// A new folder `<label>-<time>-<process>-<n>` in `runs`, which is made if it
/// isn't there. Fails if it exists, as it never does.
pub fn new_run_dir(runs: &Path, label: &str) -> Result<PathBuf> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    if label.is_empty()
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        bail!("a label is letters, digits, - and _");
    }
    std::fs::create_dir_all(runs).with_context(|| format!("making {runs:?}"))?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = runs.join(format!("{label}-{time}-{}-{n}", std::process::id()));
    std::fs::create_dir(&dir).with_context(|| format!("making {dir:?}"))?;
    Ok(dir)
}

/// A copy of a file at a path that doesn't exist, cloned where the file
/// system can, as a disk image is large
pub fn copy_new(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        bail!("{to:?} exists");
    }
    // macOS: -c clones. Elsewhere, --reflink=auto does, and plain cp is the same as it.
    let cloned = Command::new("cp")
        .arg(if cfg!(target_os = "macos") {
            "-c"
        } else {
            "--reflink=auto"
        })
        .arg(from)
        .arg(to)
        .status()
        .is_ok_and(|s| s.success());
    if !cloned {
        std::fs::copy(from, to).with_context(|| format!("copying {from:?} to {to:?}"))?;
    }
    // The copy of a read-only base is to be written to, by its owner (as
    // `chmod u+w`: set_readonly(false) would let everyone write)
    let mut permissions = std::fs::metadata(to)?.permissions();
    permissions.set_mode(permissions.mode() | 0o200);
    std::fs::set_permissions(to, permissions)?;
    Ok(())
}

/// What a deploy made
#[derive(Debug)]
pub struct Deployed {
    pub run_dir: PathBuf,
    pub disk: PathBuf,
    pub pram: Option<PathBuf>,
    /// The name of the program, which is its application's name once it runs
    pub application: String,
}

/// Makes a run folder in `runs` with a copy of `base_disk` (and `base_pram`)
/// that has `macbinary` in `folder`
pub fn deploy(
    hfs: &Hfsutils,
    runs: &Path,
    label: &str,
    base_disk: &Path,
    base_pram: Option<&Path>,
    macbinary: &Path,
    folder: &str,
) -> Result<Deployed> {
    if !macbinary.is_file() {
        bail!("{macbinary:?} isn't a file: build the MacBinary (.bin) first");
    }
    let run_dir = new_run_dir(runs, label)?;
    let disk = run_dir.join("hdd0.img");
    copy_new(base_disk, &disk)?;
    let pram = match base_pram {
        Some(base) => {
            let pram = run_dir.join("pram");
            copy_new(base, &pram)?;
            Some(pram)
        }
        None => None,
    };
    let application = hfs.install(&disk, macbinary, folder, &run_dir)?;
    Ok(Deployed {
        run_dir,
        disk,
        pram,
        application,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new folder to work in, removed when dropped
    fn scratch(name: &str) -> Scratch {
        Scratch::new(&std::env::temp_dir().join("snow-mcp-tests"), name).unwrap()
    }

    /// A MacBinary file of a file with this name, in MacRoman
    fn macbinary(dir: &Path, file: &str, name: &[u8]) -> PathBuf {
        let mut header = vec![0u8; 128];
        header[1] = name.len() as u8;
        header[2..2 + name.len()].copy_from_slice(name);
        let path = dir.join(file);
        std::fs::write(&path, header).unwrap();
        path
    }

    /// An hfsutils that keeps the volume's folder in a file, one name to a
    /// line, and logs its calls. Its hcopy adds the name in the file's header,
    /// as the real one does.
    fn fake_hfsutils(dir: &Path, fail: Option<&str>) -> Hfsutils {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let volume = dir.join("volume");
        std::fs::write(&volume, "Existing\n").unwrap();
        let log = dir.join("log");
        let script = |name: &str, body: String| {
            let path = bin.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\necho \"{name} $HOME $@\" >> {log:?}\n{body}\n"),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let failing = |name: &str, body: &str| {
            if fail == Some(name) {
                "echo broken >&2; exit 1".to_string()
            } else {
                body.to_string()
            }
        };
        script("hformat", failing("hformat", "exit 0"));
        script("hmount", failing("hmount", "exit 0"));
        script("hls", failing("hls", &format!("cat {volume:?}")));
        script(
            "hcopy",
            failing(
                "hcopy",
                &format!(
                    "n=$(od -An -tu1 -j1 -N1 \"$2\" | tr -d ' ')\n\
                     dd if=\"$2\" bs=1 skip=2 count=$n 2>/dev/null >> {volume:?}\n\
                     echo >> {volume:?}"
                ),
            ),
        );
        script("humount", failing("humount", "exit 0"));
        Hfsutils::in_dir(bin)
    }

    #[test]
    fn run_dirs_are_new_each_time() {
        let runs = scratch("runs");
        let a = new_run_dir(&runs, "x").unwrap();
        let b = new_run_dir(&runs, "x").unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        assert!(a.starts_with(&runs));
    }

    #[test]
    fn labels_are_plain() {
        let runs = scratch("labels");
        assert!(new_run_dir(&runs, "").is_err());
        assert!(new_run_dir(&runs, "../x").is_err());
        assert!(new_run_dir(&runs, "a b").is_err());
        assert!(new_run_dir(&runs, "ok_1-2").is_ok());
    }

    #[test]
    fn copies_never_overwrite_and_only_the_owner_can_write() {
        let dir = scratch("copy");
        let base = dir.join("base.img");
        std::fs::write(&base, "disk").unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o444)).unwrap();
        let copy = dir.join("copy.img");
        copy_new(&base, &copy).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "disk");
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_ne!(mode & 0o200, 0, "the owner can write: {mode:o}");
        assert_eq!(mode & 0o022, 0, "nobody else can: {mode:o}");
        assert!(copy_new(&base, &copy).is_err());
        // The base is as it was
        assert_eq!(
            std::fs::metadata(&base).unwrap().permissions().mode() & 0o222,
            0
        );
    }

    #[test]
    fn the_name_is_in_the_header_in_macroman() {
        let dir = scratch("header");
        let app = macbinary(&dir, "x.bin", b"StuffIt Expander\xAA");
        assert_eq!(macbinary_name(&app).unwrap(), "StuffIt Expander™");
        let junk = dir.join("junk.bin");
        std::fs::write(&junk, vec![0xFFu8; 200]).unwrap();
        assert!(
            macbinary_name(&junk)
                .unwrap_err()
                .to_string()
                .contains("isn't MacBinary")
        );
        std::fs::write(&junk, "short").unwrap();
        assert!(macbinary_name(&junk).is_err());
    }

    #[test]
    fn installs_and_returns_the_name() {
        let dir = scratch("install");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "file-name-doesnt-matter.bin", b"Cool App");
        let name = hfs
            .install(Path::new("disk.img"), &app, STARTUP_ITEMS, &dir)
            .unwrap();
        assert_eq!(name, "Cool App");
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        let calls: Vec<&str> = log.lines().map(|l| l.split(' ').next().unwrap()).collect();
        assert_eq!(calls, ["hmount", "hls", "hcopy", "hls", "humount"]);
        // The state of hfsutils is kept in the folder given, not the user's
        assert!(
            log.lines()
                .all(|l| l.split(' ').nth(1) == Some(dir.to_str().unwrap()))
        );
        assert!(log.contains("hcopy") && log.contains("-m"));
    }

    #[test]
    fn a_macroman_name_matches_what_hls_prints() {
        let dir = scratch("macroman");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "e.bin", b"StuffIt Expander\xAA");
        // hls prints the byte \xAA, not the character: the names have to be decoded alike
        assert_eq!(
            hfs.install(Path::new("d"), &app, STARTUP_ITEMS, &dir)
                .unwrap(),
            "StuffIt Expander™"
        );
    }

    #[test]
    fn unmounts_after_a_failure() {
        let dir = scratch("failure");
        let hfs = fake_hfsutils(&dir, Some("hcopy"));
        let app = macbinary(&dir, "A.bin", b"A");
        let err = hfs
            .install(Path::new("disk.img"), &app, STARTUP_ITEMS, &dir)
            .unwrap_err();
        assert!(err.to_string().contains("hcopy failed: broken"), "{err}");
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        assert!(
            log.trim_end()
                .ends_with(&format!("humount {}", dir.display())),
            "{log}"
        );
    }

    #[test]
    fn a_missing_hfsutils_says_so() {
        let dir = scratch("missing");
        let app = macbinary(&dir, "A.bin", b"A");
        let err = Hfsutils::in_dir(dir.join("nowhere"))
            .install(Path::new("d"), &app, STARTUP_ITEMS, &dir)
            .unwrap_err();
        assert!(err.to_string().contains("hfsutils"), "{err}");
    }

    #[test]
    fn an_item_of_that_name_is_there_already() {
        let dir = scratch("same");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "Existing.bin", b"Existing");
        let err = hfs
            .install(Path::new("d"), &app, STARTUP_ITEMS, &dir)
            .unwrap_err();
        assert!(err.to_string().contains("already"), "{err}");
        // Nothing was copied, and the volume is unmounted
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        assert!(!log.contains("hcopy"));
        assert!(
            log.trim_end()
                .ends_with(&format!("humount {}", dir.display()))
        );
    }

    #[test]
    fn deploys_into_a_run_folder_with_copies() {
        let dir = scratch("deploy");
        let hfs = fake_hfsutils(&dir, None);
        let base = dir.join("base.img");
        std::fs::write(&base, "disk").unwrap();
        let pram = dir.join("base.pram");
        std::fs::write(&pram, "pram").unwrap();
        let app = macbinary(&dir, "Hello.bin", b"Hello");
        let d = deploy(
            &hfs,
            &dir.join("runs"),
            "t",
            &base,
            Some(&pram),
            &app,
            STARTUP_ITEMS,
        )
        .unwrap();
        assert_eq!(d.application, "Hello");
        assert_eq!(std::fs::read_to_string(&d.disk).unwrap(), "disk");
        assert_eq!(std::fs::read_to_string(d.pram.unwrap()).unwrap(), "pram");
        assert!(d.run_dir.starts_with(dir.join("runs")));
        assert_eq!(std::fs::read_to_string(&base).unwrap(), "disk");
    }

    #[test]
    fn an_app_that_isnt_built_is_said() {
        let dir = scratch("nobuild");
        let hfs = fake_hfsutils(&dir, None);
        let err = deploy(
            &hfs,
            &dir,
            "t",
            &dir,
            None,
            &dir.join("Nope.bin"),
            STARTUP_ITEMS,
        )
        .unwrap_err();
        assert!(err.to_string().contains("build"), "{err}");
    }

    /// An hfsutils that has one file, `:Report`, with this content, and says
    /// there is none other
    fn fake_reader(dir: &Path, content: &[u8]) -> Hfsutils {
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let content_file = dir.join("content");
        std::fs::write(&content_file, content).unwrap();
        let hcopy = format!(
            "[ \"$1\" = -r ] && [ \"$2\" = :Report ] && exec cp {content_file:?} \"$3\"\n\
             echo 'no such file' >&2\nexit 1"
        );
        for (name, body) in [
            ("hmount", "exit 0"),
            ("humount", "exit 0"),
            ("hcopy", &hcopy),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Hfsutils::in_dir(bin)
    }

    /// A folder with a disk image in a run folder of its own, and an hfsutils
    /// that reads `content`
    fn reader(name: &str, content: &[u8]) -> (Scratch, Hfsutils, PathBuf) {
        let dir = scratch(name);
        let hfs = fake_reader(&dir, content);
        let run = dir.join("run");
        std::fs::create_dir(&run).unwrap();
        let disk = run.join("hdd0.img");
        std::fs::write(&disk, "disk").unwrap();
        (dir, hfs, disk)
    }

    /// What is in the run folder: only the disk, if nothing was left behind
    fn left_in_run_folder(disk: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(disk.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_floppy_is_800k_with_the_program_copied_onto_it() {
        let dir = scratch("floppy");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "Hello.bin", b"Hello");
        let image = dir.join("program.img");
        let name = hfs.make_floppy(&app, &image, &dir).unwrap();
        assert_eq!(name, "Hello");
        assert_eq!(std::fs::metadata(&image).unwrap().len(), FLOPPY_BYTES);
        // Formatted, then mounted, copied to, unmounted: in that order
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        let calls: Vec<&str> = log
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(calls, ["hformat", "hmount", "hcopy", "humount"]);
        assert!(log.contains("hformat") && log.contains("-f -l Snow"));
    }

    #[test]
    fn a_program_too_big_for_a_floppy_is_said() {
        let dir = scratch("floppybig");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "Big.bin", b"Big");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&app)
            .unwrap()
            .set_len(FLOPPY_BYTES)
            .unwrap();
        let image = dir.join("program.img");
        let err = hfs.make_floppy(&app, &image, &dir).unwrap_err();
        assert!(err.to_string().contains("800K floppy"), "{err}");
        // Nothing made
        assert!(!image.exists());
    }

    #[test]
    fn a_floppy_isnt_made_over_a_file() {
        let dir = scratch("floppyexists");
        let hfs = fake_hfsutils(&dir, None);
        let app = macbinary(&dir, "Hello.bin", b"Hello");
        let image = dir.join("program.img");
        std::fs::write(&image, "mine").unwrap();
        assert!(hfs.make_floppy(&app, &image, &dir).is_err());
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "mine");
    }

    #[test]
    fn a_file_is_read_as_mac_text() {
        // \x8E is e acute in MacRoman; a Mac ends a line with a carriage return
        let (_dir, hfs, disk) = reader("readfile", b"line one\rcaf\x8E\r");
        let read = read_file(&hfs, &disk, ":Report", 1000).unwrap();
        assert_eq!(
            read,
            FileRead {
                text: "line one\ncaf\u{e9}\n".to_string(),
                truncated: false
            }
        );
        // The copy is gone, and the disk is as it was
        assert_eq!(left_in_run_folder(&disk), ["hdd0.img"]);
        assert_eq!(std::fs::read_to_string(&disk).unwrap(), "disk");
    }

    #[test]
    fn a_long_file_is_cut() {
        let (_dir, hfs, disk) = reader("readlong", b"line one\rline two\r");
        let read = read_file(&hfs, &disk, ":Report", 4).unwrap();
        assert_eq!((read.text.as_str(), read.truncated), ("line", true));
        // Exactly the limit isn't cut
        let read = read_file(&hfs, &disk, ":Report", 19).unwrap();
        assert!(!read.truncated);
    }

    #[test]
    fn a_missing_file_is_said() {
        let (_dir, hfs, disk) = reader("readmissing", b"x");
        let err = read_file(&hfs, &disk, ":Nope", 1000).unwrap_err();
        assert!(format!("{err:#}").contains("no file \":Nope\""), "{err:#}");
        assert_eq!(left_in_run_folder(&disk), ["hdd0.img"]);
    }

    #[test]
    fn a_path_that_is_an_option_is_refused() {
        let (_dir, hfs, disk) = reader("readoption", b"x");
        for path in ["", "-r", "--help"] {
            assert!(read_file(&hfs, &disk, path, 1000).is_err(), "{path:?}");
        }
        assert_eq!(left_in_run_folder(&disk), ["hdd0.img"]);
    }
}
