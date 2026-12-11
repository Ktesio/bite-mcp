//! bite — Rust control plane over a native Swift helper.

mod cli;
mod clients;
mod daemon;
mod dispatch;
mod doctor;
mod helper;
mod idempotency;
mod index;
mod jobs;
mod login_item;
mod maildisk;
mod mcp;
mod probe;
mod setup;
mod toolchain;

fn main() {
    let parsed = clap::Parser::parse();
    std::process::exit(dispatch::run(parsed));
}
