//! Test support shared by the unit and the integration tests (tests/rm_recover.rs): fake
//! programs that stand in for rm_recover and uuu. The app never calls it.

use std::path::{Path, PathBuf};

/// Writes `script`, a POSIX shell script (its first line `#!/bin/sh`), as a program named
/// `name` in `dir`, and gives the path to run.
/// - Unix: the script itself, mode 755.
/// - Windows: `<name>.cmd`, which runs `<name>.sh` with Git for Windows' sh (found from git on
///   PATH) and passes its arguments and exit code through, so one script serves every OS.
pub fn fake_program(dir: &Path, name: &str, script: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[cfg(windows)]
    {
        std::fs::write(dir.join(format!("{name}.sh")), script).unwrap();
        let p = dir.join(format!("{name}.cmd"));
        std::fs::write(&p, format!("@\"{}\" \"%~dp0{name}.sh\" %*\r\n", git_sh().display())).unwrap();
        p
    }
}

/// Git for Windows' sh.exe: beside git's `cmd` folder, in `bin` or `usr\bin`.
#[cfg(windows)]
pub fn git_sh() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        if !d.join("git.exe").is_file() {
            continue;
        }
        for c in [d.join("sh.exe"), d.join("..").join("bin").join("sh.exe"), d.join("..").join("usr").join("bin").join("sh.exe")] {
            if c.is_file() {
                return c;
            }
        }
    }
    panic!("no sh.exe from Git for Windows next to a git.exe on PATH; the fake programs need it");
}
