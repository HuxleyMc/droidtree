//! Failures that droidtree expects, each with its own exit code and a message naming the next step.

use std::fmt;

/// Exit codes. They are part of the stable interface: agents branch on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Failure = 1,
    Usage = 2,
    NotInWorktree = 3,
    SdkMissing = 4,
    NoTemplate = 5,
    LimitReached = 6,
    NotRunning = 7,
    BootTimeout = 8,
    EmulatorExited = 9,
    TemplateBusy = 10,
    RootUnavailable = 11,
    DiskFull = 12,
    BadConfig = 13,
}

impl Code {
    #[cfg(test)]
    pub const ALL: [Code; 13] = [
        Code::Failure,
        Code::Usage,
        Code::NotInWorktree,
        Code::SdkMissing,
        Code::NoTemplate,
        Code::LimitReached,
        Code::NotRunning,
        Code::BootTimeout,
        Code::EmulatorExited,
        Code::TemplateBusy,
        Code::RootUnavailable,
        Code::DiskFull,
        Code::BadConfig,
    ];

    pub fn number(self) -> i32 {
        self as i32
    }

    /// Failures that point at a bug in droidtree rather than at the user's setup.
    pub fn unexpected(self) -> bool {
        matches!(self, Code::BootTimeout | Code::EmulatorExited)
    }
}

/// An error with a specific exit code. Other errors exit with 1 and count as unexpected.
#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

/// Returns early with a [`Failure`].
macro_rules! fail {
    ($code:ident, $($arg:tt)+) => {
        return Err(anyhow::Error::new($crate::error::Failure::new(
            $crate::error::Code::$code,
            format!($($arg)+),
        )))
    };
}
pub(crate) use fail;

/// Builds a [`Failure`] as an `anyhow::Error`, for use in `ok_or_else` and `map_err`.
pub fn failure(code: Code, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Failure::new(code, message))
}

/// The exit code and whether the error is unexpected, for any error.
pub fn classify(error: &anyhow::Error) -> (Code, bool) {
    match error.downcast_ref::<Failure>() {
        Some(failure) => (failure.code, failure.code.unexpected()),
        None => (Code::Failure, true),
    }
}

#[cfg(test)]
mod tests {
    use super::Code;

    /// The skill's table is how agents learn the codes, so it must list each one.
    #[test]
    fn skill_lists_every_exit_code() {
        let skill = crate::skill::SKILL;
        for code in Code::ALL {
            let row = format!("| {} |", code.number());
            assert!(
                skill.contains(&row),
                "SKILL.md has no row for exit code {}",
                code.number()
            );
        }
    }

    #[test]
    fn codes_are_distinct() {
        let mut numbers: Vec<i32> = Code::ALL.iter().map(|c| c.number()).collect();
        numbers.dedup();
        assert_eq!(numbers.len(), Code::ALL.len());
    }
}
