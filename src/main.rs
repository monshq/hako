use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match hako::cli::run(&args) {
        None => {
            hako::ui::run();
            ExitCode::SUCCESS
        }
        Some(Ok(code)) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Some(Err(message)) => {
            eprintln!("hako: {message}");
            ExitCode::FAILURE
        }
    }
}
