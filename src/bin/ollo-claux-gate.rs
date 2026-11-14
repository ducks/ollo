//! Fail-closed Claux gate; bounded reads require explicit supervisor opt-in.
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => ollo::claux_gate::deny(std::io::stdin().lock(), std::io::stdout().lock()),
        #[cfg(unix)]
        [flag, path] if flag == "--socket" => ollo::claux_ipc::forward(
            std::path::Path::new(path),
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        ),
        #[cfg(unix)]
        [flag, path, read] if flag == "--socket" && read == "--allow-read" => {
            ollo::claux_ipc::forward_read(
                std::path::Path::new(path),
                std::io::stdin().lock(),
                std::io::stdout().lock(),
            )
        }
        _ => Err(anyhow::anyhow!("invalid arguments")),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // Requests may contain sensitive input; never print their contents.
        Err(_) => std::process::ExitCode::from(1),
    }
}
