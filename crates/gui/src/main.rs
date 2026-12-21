#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;
use std::sync::Arc;

/// Set by `scripts/release.ps1`, so that the download is a single file.
#[cfg(built_in_service)]
const SERVICE: Option<&[u8]> = Some(include_bytes!(env!("DODPI_BUILT_IN_SERVICE")));
#[cfg(not(built_in_service))]
const SERVICE: Option<&[u8]> = None;

fn main() -> ExitCode {
    let controller = dodpi_control::SystemController {
        built_in_helper: SERVICE,
    };
    match dodpi_gui::run(Arc::new(controller)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            report(&format!(
                "DODPI could not open its window. Updating the graphics driver may help.\n\n{e}"
            ));
            ExitCode::FAILURE
        }
    }
}

/// There is neither a window nor a console to show the error in.
#[cfg(windows)]
fn report(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(text), wide("DODPI"));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(not(windows))]
fn report(text: &str) {
    eprintln!("{text}");
}
