//! Shares this machine's screen, and manages which browsers may open it.

fn main() -> std::process::ExitCode {
    client::cli::main(std::env::args().skip(1).collect())
}
