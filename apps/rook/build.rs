use std::path::Path;
use std::process::Command;

fn main() {
    // Emit rerun-if-changed unconditionally so Cargo knows when to rebuild
    println!("cargo:rerun-if-changed=public/build");
    println!("cargo:rerun-if-changed=resources/js");
    println!("cargo:rerun-if-changed=resources/static");
    println!("cargo:rerun-if-changed=vite.config.ts");
    println!("cargo:rerun-if-changed=package.json");
    println!("cargo:rerun-if-changed=resources/views");

    // Only build dashboard if node_modules/.bin/vite exists (i.e. deps are installed)
    // This allows `cargo check` to pass without running the full vite build
    let dashboard_dir = Path::new(".");
    let vite_path = dashboard_dir.join("node_modules/.bin/vite");

    if vite_path.exists() {
        let status = Command::new("sh")
            .current_dir(dashboard_dir)
            .arg("-c")
            .arg("./node_modules/.bin/vite build")
            .status()
            .expect("failed to run dashboard build: sh or vite not found");

        if !status.success() {
            eprintln!("dashboard build failed with exit code: {}", status);
            std::process::exit(1);
        }
        if !dashboard_dir.join("public/build/manifest.json").is_file() {
            eprintln!("error: dashboard build did not produce public/build/manifest.json");
            std::process::exit(1);
        }
    } else {
        let profile = std::env::var("PROFILE").unwrap_or_default();
        let dist_dir = dashboard_dir.join("public/build");

        // In release mode, fail only if vite is missing AND public/build/ doesn't exist
        // This allows CI to use pre-built dashboard artifacts
        if profile == "release" && (!dist_dir.exists() || !dist_dir.join("manifest.json").is_file())
        {
            eprintln!("error: node_modules/.bin/vite not found in release mode");
            eprintln!("hint: run `pnpm install` and build the dashboard before building release");
            std::process::exit(1);
        }

        if dist_dir.exists() {
            println!(
                "cargo:warning=using pre-built dashboard from public/build/ (vite not found, skipping build)"
            );
        } else {
            println!("cargo:warning=node_modules/.bin/vite not found, skipping dashboard build");
            println!(
                "cargo:warning=hint: run `pnpm install` in the repo root to enable dashboard embedding"
            );
        }
    }
}
