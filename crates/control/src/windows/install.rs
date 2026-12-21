//! Installing to and removing from Program Files, the one place where a
//! service with system rights can run from without users being able to swap
//! its program.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath};

use super::helper::Helper;
use super::{elevate, nrpt, scm, wide};
use crate::{Error, Failure, ServiceState};

pub const SERVICE_EXE: &str = "dodpi-service.exe";
const INTERFACE_EXE: &str = "dodpi.exe";

/// `%ProgramFiles%\DODPI`. Asks Windows, because the environment variable can
/// be changed by the user.
pub fn install_dir() -> Result<PathBuf, Error> {
    let mut path = null_mut();
    // SAFETY: on success `path` is a NUL-terminated string; it has to be freed
    // in either case.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut path);
        let dir = (result == 0).then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
        });
        CoTaskMemFree(path.cast());
        dir.map(|dir| Path::new(&dir).join("DODPI"))
            .ok_or_else(|| Error::new(Failure::Files, "Program Files not found"))
    }
}

pub(super) fn installed_exe() -> Result<PathBuf, Error> {
    Ok(install_dir()?.join(SERVICE_EXE))
}

pub fn log_dir() -> Result<PathBuf, Error> {
    Ok(install_dir()?.join("logs"))
}

/// Whether the installed service is the same build as `helper`. When there is
/// no helper there is nothing to update from, so what is installed is fine.
pub(super) fn is_current(helper: &Helper) -> bool {
    let Ok(helper) = helper.contents() else {
        return true;
    };
    installed_exe().is_ok_and(|exe| fs::read(exe).is_ok_and(|installed| installed == *helper))
}

/// Installs the running program and the interface next to it, or updates what
/// is installed. Needs administrator rights.
pub fn install(autostart: Option<bool>, start: bool) -> Result<(), Error> {
    require_admin()?;
    let source = std::env::current_exe().map_err(|e| Error::new(Failure::Files, e))?;
    let dir = install_dir()?;

    let was_running = matches!(
        scm::status()?.state,
        ServiceState::Running | ServiceState::Starting
    );
    if was_running {
        scm::stop()?;
    }
    let updated = copy_programs(&source, &dir)
        .map_err(|e| Error::new(Failure::Files, format!("{}: {e}", dir.display())))
        .and_then(|()| scm::register(&dir.join(SERVICE_EXE), autostart));
    if updated.is_err() && was_running {
        let _ = scm::start(); // Better the old version than none.
    }
    updated?;
    if start || was_running {
        scm::start()?;
    }
    Ok(())
}

/// Removes the service, the DNS policy and the files. Needs administrator
/// rights. Also cleans up after a broken install.
pub fn uninstall() -> Result<(), Error> {
    require_admin()?;
    let service = scm::unregister();
    let policy = nrpt::clear();
    service?;
    policy?;
    let dir = install_dir()?;
    remove_dir(&dir).map_err(|e| Error::new(Failure::Files, format!("{}: {e}", dir.display())))
}

fn require_admin() -> Result<(), Error> {
    if elevate::is_elevated() {
        Ok(())
    } else {
        Err(Failure::NeedsAdmin.into())
    }
}

/// `source` is the service program. New files get their permissions from
/// `dir`, so only administrators can write to them.
fn copy_programs(source: &Path, dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    if source.parent().map(fs::canonicalize).transpose()? == Some(fs::canonicalize(dir)?) {
        return Ok(()); // runs from the installed copy
    }
    place(source, &dir.join(SERVICE_EXE))?;
    let interface = source.with_file_name(INTERFACE_EXE);
    if interface.is_file() {
        place(&interface, &dir.join(INTERFACE_EXE))?;
    }
    Ok(())
}

/// Copies `source` over `target`, which may be running.
fn place(source: &Path, target: &Path) -> io::Result<()> {
    let new = target.with_extension("new");
    fs::copy(source, &new)?;
    retry(|| fs::rename(&new, target)).or_else(|_| {
        discard(target)?;
        fs::rename(&new, target)
    })
}

/// Deletes a file. Windows cannot delete a running program but can move it, so
/// that is moved out of the way and deleted at the next start of Windows.
fn discard(file: &Path) -> io::Result<()> {
    if fs::remove_file(file).is_ok() || !file.exists() {
        return Ok(());
    }
    // Next to the install folder: writable by administrators only, and the
    // same drive. The name must not be reused by a later install.
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let trash = file
        .parent()
        .unwrap_or(file)
        .with_extension(format!("{}.delete", since_epoch.as_nanos()));
    fs::rename(file, &trash)?;
    // SAFETY: a NUL-terminated string, and no new name, which means delete.
    if unsafe { MoveFileExW(wide(&trash).as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    // A folder that is some process's current folder cannot be deleted.
    if let Some(parent) = dir.parent() {
        std::env::set_current_dir(parent)?;
    }
    for name in [SERVICE_EXE, INTERFACE_EXE] {
        let file = dir.join(name);
        if file.exists() {
            // Waiting will not help if it is this very program.
            if std::env::current_exe().is_ok_and(|exe| exe == file) {
                discard(&file)?;
            } else {
                retry(|| fs::remove_file(&file)).or_else(|_| discard(&file))?;
            }
        }
    }
    retry(|| fs::remove_dir_all(dir))
}

/// A program stays locked for a moment after it ends, or while it is scanned.
pub(super) fn retry(mut action: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for _ in 0..10 {
        if action().is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(200));
    }
    action()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dodpi-{}-{name}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // `remove_dir` made it this process's current folder.
            std::env::set_current_dir(std::env::temp_dir()).unwrap();
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn install_dir_is_in_program_files() {
        let dir = install_dir().unwrap();
        assert!(dir.is_absolute() && dir.ends_with("DODPI"));
        assert_eq!(
            dir.parent(),
            std::env::var_os("ProgramFiles").as_deref().map(Path::new)
        );
    }

    #[test]
    fn copies_updates_and_removes() {
        let temp = TempDir::new("copy");
        let source = temp.0.join("build");
        let dir = temp.0.join("installed");
        fs::create_dir(&source).unwrap();
        let service = source.join(SERVICE_EXE);
        fs::write(&service, "v1").unwrap();

        copy_programs(&service, &dir).unwrap();
        assert_eq!(fs::read(dir.join(SERVICE_EXE)).unwrap(), b"v1");
        assert!(!dir.join(INTERFACE_EXE).exists());

        fs::write(&service, "v2").unwrap();
        fs::write(source.join(INTERFACE_EXE), "ui").unwrap();
        copy_programs(&service, &dir).unwrap();
        assert_eq!(fs::read(dir.join(SERVICE_EXE)).unwrap(), b"v2");
        assert_eq!(fs::read(dir.join(INTERFACE_EXE)).unwrap(), b"ui");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

        // Run from the installed copy.
        copy_programs(&dir.join(SERVICE_EXE), &dir).unwrap();
        assert_eq!(fs::read(dir.join(SERVICE_EXE)).unwrap(), b"v2");

        fs::create_dir(dir.join("logs")).unwrap();
        fs::write(dir.join("logs").join("dodpi.log"), "x").unwrap();
        remove_dir(&dir).unwrap();
        assert!(!dir.exists());
        remove_dir(&dir).unwrap();
    }
}
