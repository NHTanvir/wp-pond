//! wppond — headless CLI over the WP Pond core libraries. Scaffold (plan §1);
//! grows real site commands in v1.

use anyhow::Result;
use clap::{Parser, Subcommand};
use wppond_core::{GlobalConfig, Paths};

#[derive(Parser)]
#[command(
    name = "wppond",
    version,
    about = "WP Pond — local WordPress development (headless)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print resolved paths and effective config.
    Info,
    /// List sites recorded in the metadata store.
    List,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::discover()?;
    paths.ensure_all()?;
    let cfg = GlobalConfig::load(&paths.global_config())?;

    match cli.cmd {
        Cmd::Info => {
            println!("data dir    : {}", paths.data_dir().display());
            println!("config file : {}", paths.global_config().display());
            println!("database    : {}", paths.db_path().display());
            println!("default php : {}", cfg.default_php);
            println!("default db  : {}", cfg.default_mariadb);
            println!("router mode : {:?}", cfg.router_mode);
        }
        Cmd::List => {
            let db = wppond_store::Db::open(&paths.db_path())?;
            let sites = wppond_store::repo::sites::list_sites(&db)?;
            if sites.is_empty() {
                println!("(no sites yet)");
            }
            for s in sites {
                println!("{:<20} {:<26} {}", s.name, s.domain, s.status.as_str());
            }
        }
    }
    Ok(())
}
