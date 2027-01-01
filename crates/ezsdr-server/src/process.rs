//! The process around `serve_watched` (EA-2, EA-8, EA-15): the arguments, the environment and the fail-stop backstop of a server binary. The shipped `ezsdr-server` and an
//! embedding server (one that compiles its own implementations in, EA-7) both call [`run_process`], so the fail-stop is one piece of code.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ezsdr_exec_native::Implementation;
use ezsdr_kernel::manifest::BuildInfo;
use ezsdr_sim::stage::StageImpl;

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

/// Writes the stage table to `out`, one `<id>\t<version>\t<kind>` line per entry (a built-in's version is `-`, the kind `stage` or `frontend`), and exits 0; a refused table writes the refusal to `err`, nothing to `out`, and exits 2 (EA-7).
fn list_stage_table(program: &str, stages: &[StageImpl], out: &mut impl Write, err: &mut impl Write) -> ExitCode {
    let table = match ezsdr_sim::stage::table(stages) {
        Ok(table) => table,
        Err(error) => {
            let _ = writeln!(err, "{program}: EA-7: {error}");
            return ExitCode::from(2);
        }
    };
    // `table` puts the built-ins first (CH-13).
    let builtin = table.len() - stages.len();
    for (index, implementation) in table.iter().enumerate() {
        let version = if index < builtin { "-" } else { implementation.version.as_str() };
        let kind = implementation.make.kind().name();
        let _ = writeln!(out, "{}\t{}\t{}", implementation.id, version, kind);
    }
    ExitCode::SUCCESS
}

/// Serves one Session over standard input and output as `program` (`--runs-dir <path>`, `--list-stages`, `--help`), with `implementations` compiled into its native Executor (EA-7) and `stages`
/// registered for `sim.radios` (CH-13, MR-44). `--list-stages` prints the stage table, one line per entry (`<id>\t<version>\t<kind>`, a built-in's version `-`), and exits 0 without reading its input;
/// a table `ezsdr_sim::stage::table` refuses (a control character, a version of `-`, a repeated id) writes `<program>: EA-7: <its refusal>` to standard error and exits 2.
/// `EZSDR_PROFILE`, when set, names the BindingProfile `connect` without a profile uses (EA-9); `EZSDR_SERVER_FAILSTOP_SECS` (default 60) is how long the process may outlive
/// the end of its input before it calls `fail_stop`, which must end the process with status 3 and no cleanup (EA-15). The Manifest's `run.build` names `program` with this library's version and commit, not those of the caller's own code (RS-38). That is a cutoff, not a bound on cleanup: RS-8a bounds
/// each cleanup step, not the whole cleanup, so a cleanup still running when the delay ends is cut and writes no Manifest. Diagnostics go to standard error.
pub fn run_process(program: &str, args: impl Iterator<Item = String>, implementations: Vec<Implementation>, stages: Vec<StageImpl>, fail_stop: fn() -> !) -> ExitCode {
    let usage = |message: &str| {
        eprintln!("{program}: {message}\nusage: {program} [--runs-dir <path>] [--list-stages]");
        ExitCode::from(2)
    };
    let mut runs_dir = PathBuf::from("ezsdr-runs");
    let mut list_stages = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runs-dir" => match args.next() {
                Some(path) => runs_dir = PathBuf::from(path),
                None => return usage("--runs-dir needs a path"),
            },
            "--list-stages" => list_stages = true,
            "--help" | "-h" => {
                println!("{program} [--runs-dir <path>] [--list-stages]: serves one Session over stdin/stdout (ezsdr.protocol 2)");
                return ExitCode::SUCCESS;
            }
            other => return usage(&format!("unknown argument {other}")),
        }
    }
    if list_stages {
        return list_stage_table(program, &stages, &mut io::stdout().lock(), &mut io::stderr().lock());
    }
    let mut config = Config::new(runs_dir);
    config.implementations = implementations;
    config.stages = stages;
    // The lab server's own default profile (EA-9, VE-5); the library's `Config` reads no environment.
    config.default_profile = std::env::var_os("EZSDR_PROFILE").filter(|path| !path.is_empty()).map(PathBuf::from);
    // RS-38: `revision` and `modified` come from `build.rs`; the version is this library's, which every server binary is built with.
    let mut build = BuildInfo::new(program.to_owned(), env!("CARGO_PKG_VERSION").to_owned());
    build.revision = option_env!("EZSDR_GIT_REVISION").map(str::to_owned);
    build.modified = option_env!("EZSDR_GIT_MODIFIED").map(|modified| modified == "true");
    config.build = Some(build);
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

#[cfg(test)]
mod tests {
    use super::*;
    use ezsdr_sim::stage::Make;

    fn no_stage(_: &serde_json::Value, _: ezsdr_sim::stage::StageContext) -> Result<Box<dyn ezsdr_sim::stage::Stage>, String> {
        Err("not made".to_owned())
    }

    fn no_front_end(_: &serde_json::Value, _: &ezsdr_sim::frontend::FrontEndContext) -> Result<Box<dyn ezsdr_sim::frontend::FrontEnd>, String> {
        Err("not made".to_owned())
    }

    fn entry(id: &str, version: &str) -> StageImpl {
        StageImpl::new(id, version, Make::Stage(no_stage))
    }

    fn front_end_entry(id: &str, version: &str) -> StageImpl {
        StageImpl::new(id, version, Make::FrontEnd(no_front_end))
    }

    fn list(stages: &[StageImpl]) -> (ExitCode, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = list_stage_table("ezsdr-test", stages, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn ea_07_list_stages_refuses_a_repeated_id_in_words_and_lists_nothing() {
        let (code, out, err) = list(&[entry("test.twice", "a"), entry("test.twice", "b")]);
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::from(2)));
        assert_eq!(out, "");
        assert_eq!(err, "ezsdr-test: EA-7: two stage implementations are registered as test.twice\n");
        let (code, out, err) = list(&[entry("gain_table", "x")]);
        assert_eq!((format!("{code:?}"), out.as_str()), (format!("{:?}", ExitCode::from(2)), ""));
        assert_eq!(err, "ezsdr-test: EA-7: two stage implementations are registered as gain_table\n");
    }

    #[test]
    fn ea_07_list_stages_refuses_a_line_it_cannot_keep_to_three_columns() {
        let (code, out, err) = list(&[entry("lab.x", "1\tnext\nline")]);
        assert_eq!((format!("{code:?}"), out.as_str()), (format!("{:?}", ExitCode::from(2)), ""));
        assert_eq!(err, "ezsdr-test: EA-7: stage lab.x: an id or version must not contain a control character, and a version must not be \"-\"\n");
    }

    #[test]
    fn ea_07_list_stages_prints_a_built_in_with_a_dash_and_a_user_stage_with_its_hash() {
        let (code, out, err) = list(&[entry("lab.x", "lab.x 1"), entry("lab.y", "builtin"), front_end_entry("lab.z", "lab.z 1")]);
        assert_eq!((format!("{code:?}"), err.as_str()), (format!("{:?}", ExitCode::SUCCESS), ""));
        assert_eq!(
            out,
            "gain_table\t-\tstage\niq_imbalance\t-\tstage\ndc_offset\t-\tstage\npa_table\t-\tstage\nfir\t-\tstage\ndc_notch\t-\tstage\nlab.x\tlab.x 1\tstage\nlab.y\tbuiltin\tstage\nlab.z\tlab.z 1\tfrontend\n"
        );
    }
}
