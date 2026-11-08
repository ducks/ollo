//! Deny-only fail-safe for Claux `--permission-gate`.
fn main() -> std::process::ExitCode {
    match ollo::claux_gate::deny(std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // Requests may contain sensitive input; never print their contents.
        Err(_) => std::process::ExitCode::from(1),
    }
}
