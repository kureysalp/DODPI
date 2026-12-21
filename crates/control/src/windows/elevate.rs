//! Administrator rights.

use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::wide;
use crate::{ControlError, Failure};

/// More than stopping and starting the service can take together.
const HELPER_TIMEOUT_MS: u32 = 90_000;

/// Runs `program` as administrator and returns its exit code. Shows the
/// Windows administrator prompt, but no window.
pub(super) fn run(program: &Path, arguments: &str) -> Result<u32, ControlError> {
    let failed =
        |e: io::Error| ControlError::Failed(format!("Could not run the DODPI helper: {e}"));
    let (verb, program, arguments) = (wide("runas"), wide(program), wide(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: program.as_ptr(),
        lpParameters: arguments.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call; COM, which shell functions may
    // need, is released only if this call initialised it.
    let started = unsafe {
        let com = CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let started = ShellExecuteExW(&mut info);
        let error = io::Error::last_os_error();
        if com >= 0 {
            CoUninitialize();
        }
        if started == 0 { Err(error) } else { Ok(()) }
    };
    match started {
        Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED as i32) => {
            return Err(ControlError::ElevationDeclined);
        }
        started => started.map_err(failed)?,
    }

    let mut code = 0;
    // SAFETY: we own the process handle and close it once.
    unsafe {
        let finished = WaitForSingleObject(info.hProcess, HELPER_TIMEOUT_MS) == WAIT_OBJECT_0
            && GetExitCodeProcess(info.hProcess, &mut code) != 0;
        CloseHandle(info.hProcess);
        if !finished {
            return Err(ControlError::Failed(Failure::Timeout.message().to_owned()));
        }
    }
    Ok(code)
}

pub(super) fn is_elevated() -> bool {
    let (mut token, mut elevation, mut size) = (null_mut(), TOKEN_ELEVATION::default(), 0);
    // SAFETY: `elevation` is as large as stated, and the token is closed once.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}
