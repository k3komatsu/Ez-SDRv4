//! `ezsdr-example-server [--runs-dir <path>]`: the shipped server's protocol with the squelch and the responder compiled in (`ezsdr_acceptance::example_server`).

use std::process::ExitCode;

/// The status of the fail-stop backstop (EA-15).
const FAILSTOP_STATUS: i32 = 3;

/// EA-15's fail-stop, as the shipped server's: `_exit`, not `exit`, so no atexit handler or C++ static destructor (libuhd's, in a build with the feature `uhd`) runs and none can hang it.
fn fail_stop() -> ! {
    unsafe extern "C" {
        fn _exit(status: i32) -> !;
    }
    // SAFETY: `_exit` accepts any status, never returns and touches no Rust state.
    unsafe { _exit(FAILSTOP_STATUS) }
}

fn main() -> ExitCode {
    ezsdr_server::run_process("ezsdr-example-server", std::env::args().skip(1), ezsdr_acceptance::example_server::implementations(), ezsdr_acceptance::example_server::stages(), fail_stop)
}
