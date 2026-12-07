//! `feilian` entry point.
//!
//! M0 will wire `serve` / `run` / the TUI in here. Until then the binary exists so
//! the toolchain (fmt, clippy, test, build) is exercised end to end.

use std::process::ExitCode;

fn main() -> ExitCode {
    println!("feilian (protocol v{})", feilian_protocol::PROTOCOL_VERSION);
    ExitCode::SUCCESS
}
