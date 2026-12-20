//! Phase 2 acceptance tests (plan/phase2/00-overview.md §8).
//! The library holds the experiments and the assembly helper; the tests are in tests/.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod beacon;
pub mod example_server;
pub mod experiments;
pub mod generator;
pub mod lab;
pub mod layout;
pub mod pdu_chain;
pub mod responder;
pub mod rig;
pub mod squelch;
pub mod stream_clock;
