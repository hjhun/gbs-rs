//! Leveled, optionally colored logging. Like gbp, info/debug go to stdout and
//! warning/error to stderr.
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);
static DEBUG_NAMES: AtomicBool = AtomicBool::new(false);

/// Configures verbosity. `debug` implies verbose and adds the logger name.
pub fn setup(verbose: bool, debug: bool) {
    VERBOSE.store(verbose || debug, Ordering::Relaxed);
    DEBUG_NAMES.store(debug, Ordering::Relaxed);
}

/// Whether `-d` (logger names) is on.
pub fn is_debug() -> bool {
    DEBUG_NAMES.load(Ordering::Relaxed)
}

/// Whether debug messages are printed.
pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

fn emit(level: &str, color: u8, msg: &str, to_stdout: bool) {
    let name = if DEBUG_NAMES.load(Ordering::Relaxed) {
        "gbs:"
    } else {
        ""
    };
    let tty = if to_stdout {
        std::io::stdout().is_terminal()
    } else {
        std::io::stderr().is_terminal()
    };
    let line = if tty {
        format!("\x1b[{color}m{name}{level}: \x1b[0m{msg}")
    } else {
        format!("{name}{level}: {msg}")
    };
    if to_stdout {
        println!("{line}");
    } else {
        eprintln!("{line}");
    }
}

/// Logs a debug message (only with -v or -d).
pub fn debug(msg: &str) {
    if is_verbose() {
        emit("debug", 35, msg, true);
    }
}
/// Logs an informational message.
pub fn info(msg: &str) {
    emit("info", 32, msg, true);
}
/// Logs a warning.
pub fn warning(msg: &str) {
    emit("warning", 33, msg, false);
}
/// Logs an error.
pub fn error(msg: &str) {
    emit("error", 31, msg, false);
}
