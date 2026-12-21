//! `dodpi-service.exe` as the interface uses it: run as administrator, wherever
//! it comes from.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::{elevate, install};
use crate::{ControlError, Failure};

pub(super) enum Helper {
    File(PathBuf),
    /// Part of the interface, so that the download is a single file.
    BuiltIn(&'static [u8]),
}

impl Helper {
    /// The one that came with the interface: built in, or else next to it.
    pub fn new(built_in: Option<&'static [u8]>) -> Result<Self, ControlError> {
        if let Some(contents) = built_in {
            return Ok(Self::BuiltIn(contents));
        }
        std::env::current_exe()
            .map(|exe| Self::File(exe.with_file_name(install::SERVICE_EXE)))
            .map_err(|e| ControlError::Failed(format!("Could not locate DODPI: {e}")))
    }

    /// For an existing service its own copy, because other programs of the user
    /// could have replaced a file next to the interface.
    pub fn installed(built_in: Option<&'static [u8]>) -> Result<Self, ControlError> {
        match install::installed_exe() {
            Ok(exe) if exe.is_file() => Ok(Self::File(exe)),
            _ => Self::new(built_in),
        }
    }

    pub fn contents(&self) -> io::Result<Cow<'static, [u8]>> {
        match self {
            Self::File(path) => fs::read(path).map(Cow::Owned),
            Self::BuiltIn(contents) => Ok(Cow::Borrowed(contents)),
        }
    }

    /// Runs it as administrator and waits for it to finish.
    pub fn run(&self, arguments: &str) -> Result<(), ControlError> {
        let code = match self {
            Self::File(path) if !path.is_file() => {
                return Err(ControlError::HelperMissing(path.clone()));
            }
            Self::File(path) => elevate::run(path, arguments)?,
            Self::BuiltIn(contents) => {
                let unpacked = Unpacked::new(contents).map_err(|e| {
                    ControlError::Failed(format!("Could not unpack the DODPI service: {e}"))
                })?;
                elevate::run(&unpacked.path(), arguments)?
            }
        };
        check_exit(code)
    }
}

fn check_exit(code: u32) -> Result<(), ControlError> {
    match (code, Failure::from_code(code)) {
        (0, _) => Ok(()),
        (_, Some(failure)) => Err(ControlError::Failed(failure.message().to_owned())),
        (_, None) => Err(ControlError::Failed(format!(
            "{} (code {code:#x})",
            Failure::Unexpected.message()
        ))),
    }
}

/// The built-in helper as a file of its own, deleted when dropped.
struct Unpacked {
    dir: PathBuf,
    /// While this is open, nobody can change, replace or delete the file. It is
    /// about to run as administrator from a folder every program of the user can
    /// write to.
    lock: Option<File>,
}

impl Unpacked {
    fn new(contents: &[u8]) -> io::Result<Self> {
        let since_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let name = format!("DODPI-{}-{}", std::process::id(), since_epoch.as_nanos());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir)?; // Fails if somebody prepared the folder.
        let mut unpacked = Self { dir, lock: None };
        fs::write(unpacked.path(), contents)?;
        unpacked.lock = Some(
            File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(unpacked.path())?,
        );
        // Somebody may have been quicker than the lock.
        if fs::read(unpacked.path())? != contents {
            return Err(io::Error::other("the file was changed"));
        }
        Ok(unpacked)
    }

    fn path(&self) -> PathBuf {
        self.dir.join(install::SERVICE_EXE)
    }
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        self.lock = None;
        // If it cannot be deleted, it is one file among the temporary ones.
        let _ = install::retry(|| fs::remove_dir_all(&self.dir));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn missing_helper_is_named() {
        let helper = PathBuf::from(r"C:\no such folder\dodpi-service.exe");
        let error = Helper::File(helper.clone()).run("stop").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("dodpi-service.exe is missing.")
        );
        assert!(matches!(error, ControlError::HelperMissing(path) if path == helper));
    }

    #[test]
    fn exit_codes_become_readable() {
        let text = |code| check_exit(code).unwrap_err().to_string();
        assert!(check_exit(0).is_ok());
        assert_eq!(text(10), Failure::AddressInUse.message());
        assert!(text(0xC000_0005).contains("0xc0000005"));
    }

    #[test]
    fn a_built_in_helper_is_preferred() {
        assert!(matches!(Helper::new(Some(b"x")), Ok(Helper::BuiltIn(b"x"))));
        assert!(
            matches!(Helper::new(None), Ok(Helper::File(p)) if p.ends_with(install::SERVICE_EXE))
        );
    }

    /// Any program will do; this one is on every Windows.
    fn cmd() -> Vec<u8> {
        let windows = std::env::var_os("WINDIR").unwrap();
        fs::read(PathBuf::from(windows).join(r"System32\cmd.exe")).unwrap()
    }

    #[test]
    fn an_unpacked_helper_runs_but_cannot_be_swapped() {
        let contents = cmd();
        let unpacked = Unpacked::new(&contents).unwrap();
        let (dir, path) = (unpacked.dir.clone(), unpacked.path());

        assert!(fs::write(&path, "evil").is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, dir.join("moved.exe")).is_err());
        assert!(fs::rename(&dir, dir.with_extension("moved")).is_err());
        assert_eq!(fs::read(&path).unwrap(), contents);

        let status = Command::new(&path).args(["/c", "exit 7"]).status().unwrap();
        assert_eq!(status.code(), Some(7));

        // Installing copies the running helper.
        let installed = dir.with_extension("installed");
        fs::copy(&path, &installed).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), contents);
        fs::remove_file(&installed).unwrap();

        drop(unpacked);
        assert!(!dir.exists());
    }

    /// Leaked, because a built-in helper lives as long as the program.
    #[test]
    #[ignore = "shows an administrator prompt"]
    fn a_built_in_helper_runs_as_administrator() {
        let helper = Helper::BuiltIn(cmd().leak());
        assert!(helper.run("/c exit 0").is_ok());
        let error = helper.run("/c exit 10").unwrap_err();
        assert_eq!(error.to_string(), Failure::AddressInUse.message());
        // Succeeds only for administrators.
        assert!(helper.run("/c fltmc >nul").is_ok());
    }
}
