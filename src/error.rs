//! Error type shared by all subcommands.
use std::fmt;

/// A user-facing failure. The display form matches the legacy `<kind>message` output.
#[derive(Debug)]
pub enum Error {
    /// Invalid combination of command line options.
    Usage(String),
    /// Problem in a gbs.conf file.
    Config(String),
    /// Failure talking to the OBS server.
    Obs(String),
    /// Failure downloading a URL.
    Url(String),
    /// Any other gbs failure.
    Gbs(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(m) => write!(f, "<usage>{m}, please use \"--help\" for more info"),
            Error::Config(m) => write!(f, "<config>{m}"),
            Error::Obs(m) => write!(f, "<obs>{m}"),
            Error::Url(m) => write!(f, "<url>{m}"),
            Error::Gbs(m) => write!(f, "<gbs>{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Gbs(e.to_string())
    }
}

/// Crate-wide result alias.
pub type Result<T> = std::result::Result<T, Error>;

/// Shorthand for a generic gbs error.
pub fn gbs<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Gbs(msg.into()))
}
