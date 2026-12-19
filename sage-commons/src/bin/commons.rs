use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = sage_commons::cli::parse();
    if let Err(err) = sage_commons::cli::enforce_as_handle_policy(&cli) {
        eprintln!("{err}");
        return ExitCode::from(2);
    }
    sage_commons::cli::main_with(cli).await
}
