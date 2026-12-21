//! The program asks for administrator rights wherever it was unpacked, so a
//! library planted next to it must never be loaded.
#![cfg(windows)]

use std::process::Command;
use std::{env, fs, process};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetErrorMode(mode: u32) -> u32;
}
const SEM_FAILCRITICALERRORS: u32 = 1;

fn starts_next_to(library: &str) -> bool {
    let dir = env::temp_dir().join(format!("dodpi-planted-{}-{library}", process::id()));
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("dodpi-service.exe");
    fs::copy(env!("CARGO_BIN_EXE_dodpi-service"), &exe).unwrap();
    // Loading this fails, and then the program does not start.
    fs::write(dir.join(library), "not a library").unwrap();
    // SAFETY: only sets a flag, which child processes inherit: no message box.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let started = Command::new(&exe).arg("help").output().unwrap();
    fs::remove_dir_all(&dir).unwrap();
    started.status.success()
}

#[test]
fn imported_libraries_come_from_system32() {
    for library in ["bcrypt.dll", "bcryptprimitives.dll", "version.dll"] {
        assert!(starts_next_to(library), "{library}");
    }
}

#[test]
fn forwarded_libraries_come_from_system32() {
    assert!(starts_next_to("cryptbase.dll"));
}
