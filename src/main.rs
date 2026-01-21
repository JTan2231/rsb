use bundler::cli::{Cli, Commands};
use bundler::{Result, bundle, compile, verify};
use clap::Parser;

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Bundle(args) => bundle::run(&args),
        Commands::Compile(args) => compile::run(&args),
        Commands::Verify(args) => verify::run(&args),
    }
}
