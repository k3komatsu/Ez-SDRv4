//! `ezsdr-server [--runs-dir <path>]`: serves one Session over standard input and output (EA-2, EA-8); the process is `ezsdr_server::run_process` (EA-15).

use std::process::ExitCode;

/// The status of the fail-stop backstop (EA-15).
const FAILSTOP_STATUS: i32 = 3;

/// Ends the process at once with status 3 through `_exit`, not `exit`: no atexit handler or C++ static destructor (libuhd's) runs,
/// so none can hang the fail-stop while another thread is stuck in a device call (EA-15's "no cleanup").
fn fail_stop() -> ! {
    unsafe extern "C" {
        fn _exit(status: i32) -> !;
    }
    // SAFETY: `_exit` accepts any status, never returns and touches no Rust state.
    unsafe { _exit(FAILSTOP_STATUS) }
}

fn main() -> ExitCode {
    ezsdr_server::run_process("ezsdr-server", std::env::args().skip(1), Vec::new(), Vec::new(), fail_stop)
}
