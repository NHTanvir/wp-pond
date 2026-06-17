//! Embeds a `requireAdministrator` manifest on Windows so that launching the
//! helper triggers a UAC prompt. The GUI invokes it via ShellExecuteExW "runas".

fn main() {
    #[cfg(windows)]
    {
        use embed_manifest::manifest::ExecutionLevel;
        use embed_manifest::{embed_manifest, new_manifest};

        // Only embed the elevation manifest in release builds. In debug/test the
        // manifest would make Windows refuse to launch the test harness un-elevated
        // (error 740); UAC is only needed for the shipped binary.
        let is_release = std::env::var("PROFILE").as_deref() == Ok("release");
        if is_release && std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
            embed_manifest(
                new_manifest("WPPond.Helper")
                    .requested_execution_level(ExecutionLevel::RequireAdministrator),
            )
            .expect("unable to embed the helper manifest");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
