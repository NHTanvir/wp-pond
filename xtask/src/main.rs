//! xtask — WP Pond developer task runner. Run as `cargo xtask <task>`.
//! See the testing strategy in the plan, §12.

use std::process::Command;

fn main() {
    let task = std::env::args().nth(1).unwrap_or_default();
    let result = match task.as_str() {
        "check" => Command::new("cargo")
            .args(["check", "--workspace"])
            .status(),
        "fmt" => Command::new("cargo").args(["fmt", "--all"]).status(),
        "clippy" => Command::new("cargo")
            .args(["clippy", "--workspace", "--", "-D", "warnings"])
            .status(),
        "test-unit" => Command::new("cargo").args(["test", "--workspace"]).status(),
        other => {
            eprintln!("unknown task: {other:?}");
            eprintln!("usage: cargo xtask <check|fmt|clippy|test-unit>");
            std::process::exit(2);
        }
    };
    let code = result.ok().and_then(|s| s.code()).unwrap_or(1);
    std::process::exit(code);
}
