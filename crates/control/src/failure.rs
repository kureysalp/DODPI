//! Why an operation failed, as a number that survives crossing a process
//! boundary: it is the helper's exit code and the service's stop code.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Failure {
    Unexpected = 1,
    Usage = 2,
    NeedsAdmin = 3,
    NotInstalled = 4,
    Timeout = 5,
    Files = 6,
    ServiceManager = 7,
    PendingRemoval = 8,
    Unsupported = 9,
    AddressInUse = 10,
    Engine = 11,
    DnsPolicy = 12,
}

impl Failure {
    const ALL: [Self; 12] = [
        Self::Unexpected,
        Self::Usage,
        Self::NeedsAdmin,
        Self::NotInstalled,
        Self::Timeout,
        Self::Files,
        Self::ServiceManager,
        Self::PendingRemoval,
        Self::Unsupported,
        Self::AddressInUse,
        Self::Engine,
        Self::DnsPolicy,
    ];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|f| u32::from(f.code()) == code)
    }

    /// Text fit to show to the user.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unexpected => "Something unexpected went wrong",
            Self::Usage => "The command was not understood",
            Self::NeedsAdmin => "Administrator rights are needed",
            Self::NotInstalled => "The DODPI service is not installed",
            Self::Timeout => "The DODPI service did not respond in time",
            Self::Files => "Could not update the files in Program Files",
            Self::ServiceManager => "Windows reported a problem with the DODPI service",
            Self::PendingRemoval => {
                "Windows is still removing the old DODPI service. Close the Services window or restart the computer, then try again"
            }
            Self::Unsupported => "Not supported on this operating system",
            Self::AddressInUse => "Another program is using a network port DODPI needs",
            Self::Engine => "The Discord relay could not start",
            Self::DnsPolicy => "Could not set the Windows DNS rule for Discord",
        }
    }
}

/// A [`Failure`] with technical detail for the console and the log.
#[derive(Debug)]
pub struct Error {
    pub failure: Failure,
    pub detail: String,
}

impl Error {
    pub fn new(failure: Failure, detail: impl fmt::Display) -> Self {
        Self {
            failure,
            detail: detail.to_string(),
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        Self::new(failure, "")
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.failure.message())?;
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_distinct_and_map_back() {
        for failure in Failure::ALL {
            assert_eq!(Failure::from_code(failure.code().into()), Some(failure));
        }
        assert_eq!(Failure::from_code(0), None);
        assert_eq!(Failure::from_code(101), None);
        // Would be mistaken for a code of ours if it were cut to eight bits.
        assert_eq!(Failure::from_code(0x103), None);
    }
}
