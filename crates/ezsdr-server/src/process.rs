//! The process around `serve_watched` (EA-2, EA-8, EA-15): the arguments, the environment and the fail-stop backstop of a server binary. The shipped `ezsdr-server` and an
//! embedding server (one that compiles its own implementations in, EA-7) both call [`run_process`], so the fail-stop is one piece of code.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ezsdr_exec_native::Implementation;

use crate::{Config, Exit, serve_watched};

const FAILSTOP_SECS: u64 = 60;

/// The input, which starts the backstop's timer when it ends or fails: a server still alive `after` that calls `fail_stop`, so a hung one never outlives its client.
struct Backstop<R> {
    input: R,
    after: Duration,
    fail_stop: fn() -> !,
}

impl<R: Read> Read for Backstop<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.input.read(buffer);
        if matches!(read, Ok(0)) || read.as_ref().is_err_and(|error| error.kind() != io::ErrorKind::Interrupted) {
            let (after, fail_stop) = (self.after, self.fail_stop);
            // A timer that cannot be created is the same fail-stop at once: this thread would otherwise panic
            // before it fires the watch, and the server would outlive its input with no timer.
            let timer = std::thread::Builder::new().name("ezsdr-failstop".to_owned()).spawn(move || {
                std::thread::sleep(after);
                fail_stop();
            });
            if timer.is_err() {
                fail_stop();
            }
        }
        read
    }
}

/// Serves one Session over standard input and output as `program` (`--runs-dir <path>`, `--help`), with `implementations` compiled into its native Executor (EA-7).
/// `EZSDR_PROFILE`, when set, names the BindingProfile `connect` without a profile uses (EA-9); `EZSDR_SERVER_FAILSTOP_SECS` (default 60) is how long the process may outlive
/// the end of its input before it calls `fail_stop`, which must end the process with status 3 and no cleanup (EA-15). That is a cutoff, not a bound on cleanup: RS-8a bounds
/// each cleanup step, not the whole cleanup, so a cleanup still running when the delay ends is cut and writes no Manifest. Diagnostics go to standard error.
pub fn run_process(program: &str, args: impl Iterator<Item = String>, implementations: Vec<Implementation>, fail_stop: fn() -> !) -> ExitCode {
    let usage = |message: &str| {
        eprintln!("{program}: {message}\nusage: {program} [--runs-dir <path>]");
        ExitCode::from(2)
    };
    let mut runs_dir = PathBuf::from("ezsdr-runs");
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runs-dir" => match args.next() {
                Some(path) => runs_dir = PathBuf::from(path),
                None => return usage("--runs-dir needs a path"),
            },
            "--help" | "-h" => {
                println!("{program} [--runs-dir <path>]: serves one Session over stdin/stdout (ezsdr.protocol 2)");
                return ExitCode::SUCCESS;
            }
            other => return usage(&format!("unknown argument {other}")),
        }
    }
    let mut config = Config::new(runs_dir);
    config.implementations = implementations;
    // The lab server's own default profile (EA-9, VE-5); the library's `Config` reads no environment.
    config.default_profile = std::env::var_os("EZSDR_PROFILE").filter(|path| !path.is_empty()).map(PathBuf::from);
    let after = match std::env::var("EZSDR_SERVER_FAILSTOP_SECS") {
        Ok(secs) => match secs.parse() {
            Ok(secs) => Duration::from_secs(secs),
            Err(_) => return usage("EZSDR_SERVER_FAILSTOP_SECS is not a whole number of seconds"),
        },
        Err(_) => Duration::from_secs(FAILSTOP_SECS),
    };
    match serve_watched(Backstop { input: io::stdin(), after, fail_stop }, io::stdout().lock(), config) {
        Ok(Exit::Replied | Exit::EndOfInput) => ExitCode::SUCCESS,
        Ok(Exit::BadFrame) => ExitCode::from(2),
        // EA-15: a reply the client is no longer there to read is its departure.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{program}: {error}");
            ExitCode::FAILURE
        }
    }
}
