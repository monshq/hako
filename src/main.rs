use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match gameui::cli::run(&args) {
        None => gameui::ui::run(),
        Some(Ok(())) => {}
        Some(Err(message)) => {
            eprintln!("gameui: {message}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
