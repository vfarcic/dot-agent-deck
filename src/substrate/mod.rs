//! PRD #2662: running deck agents in Agent Substrate. This first part
//! connects a deck to a Substrate cluster: the daemon-owned settings
//! ([`settings`]), the connection check ([`check`]) and the clients it needs —
//! Kubernetes ([`kube`], [`cluster`]), the control API ([`control`]) and the
//! router ([`router`]). The `substrate` command group is [`cli`].
//!
//! The daemon is the only Substrate client; no agent receives any of this.

// Generated from Substrate's ateapi.proto by scripts/substrate-proto-gen.sh.
#[allow(
    clippy::all,
    clippy::pedantic,
    rustdoc::all,
    missing_docs,
    dead_code,
    unused_qualifications
)]
#[rustfmt::skip]
pub mod ateapi_v1;
pub mod check;
pub mod cli;
pub mod cluster;
pub mod control;
pub mod kube;
pub mod router;
pub mod settings;
