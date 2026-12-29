pub mod provisioner;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name="mcserv", about="CLI tool used to help manage a Minecraft server.")]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    #[command(about="Display current server status")]
    Status,

    #[command(about="Start the Minecraft server")]
    Start,

    #[command(about="Gracefully stop the Minecraft server")]
    Stop,

    #[command(about="Configure the server's jar version, MOTD, difficulty, world, etc...")]
    Config,

    #[command(about="Create and manage worlds")]
    World,

    #[command(about="Modify the whitelist for the server")]
    Whitelist,

    #[command(about="Configure how worlds are backed up")]
    Backup,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Status => println!("Status"),
        Commands::Start => {
            println!("Start");
            
        },
        Commands::Stop => println!("Stop"),
        Commands::Config => println!("Config"),
        Commands::World => println!("World"),
        Commands::Whitelist => println!("Whitelist"),
        Commands::Backup => println!("Backup"),
    }

    Ok(())
}