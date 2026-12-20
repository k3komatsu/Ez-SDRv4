//! The example embedding server (spec 16 EA-7, Phase 10 stage F3): the shipped catalogue plus the implementations a Session's `session_spec` may name, compiled into the native Executor.
//! The binary `ezsdr-example-server` serves it over standard input and output through `ezsdr_server::run_process`; the tests build the same server in process with [`server`].
//! It also carries the stages `lab.memory_polynomial` and `lab.phase_noise` and the RF front end `lab.iq_mixer` for `sim.radios` (`--list-stages`).
//! It is the one example that does not run on the shipped server; it exists so a client can run a component of its own in a Session (README).

use std::path::PathBuf;

use ezsdr_exec_native::Implementation;
use ezsdr_server::{Config, Server};
use ezsdr_sim::stage::StageImpl;

/// The implementations the example server compiles in: the squelch and the Mini Reactive Radio's responder.
pub fn implementations() -> Vec<Implementation> {
    vec![crate::squelch::implementation(), crate::responder::implementation()]
}

/// The stage and front-end implementations the example server compiles in for `sim.radios` (EA-7).
pub fn stages() -> Vec<StageImpl> {
    crate::lab::stages()
}

/// The example server's configuration with `runs_dir` as its Session directory's parent.
pub fn config(runs_dir: PathBuf) -> Config {
    Config { implementations: implementations(), stages: stages(), ..Config::new(runs_dir) }
}

/// An example server that has not been greeted.
pub fn server(runs_dir: PathBuf) -> Server {
    Server::new(config(runs_dir))
}
