use std::io::IsTerminal;

use clap::Parser;

fn main() {
    // Text logs carry colours only on a terminal: the log layer leaves them out when `NO_COLOR` is
    // set (https://no-color.org/), so set it when stdout is a pipe or a file and the caller did
    // not decide.
    if std::env::var_os("NO_COLOR").is_none() && !std::io::stdout().is_terminal() {
        // SAFETY: the process has a single thread here; the runtime starts below.
        unsafe { std::env::set_var("NO_COLOR", "1") };
    }
    fastproof_blob::install_crypto_provider();
    let cli = fastproof_server::cli::Cli::parse();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: starting the runtime failed: {e}");
            std::process::exit(1);
        }
    };
    let code = match rt.block_on(fastproof_server::cli::run(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}
