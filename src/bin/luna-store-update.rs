//! `luna-store-update` — bezokienkowe sprawdzanie aktualizacji dla systemd.

use std::process::ExitCode;

fn main() -> ExitCode {
    match luna_store::updater::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("luna-store-update: {err}");
            ExitCode::FAILURE
        }
    }
}
