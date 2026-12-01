#[path = "changelog_generator.rs"]
mod changelog_generator;

use std::{env, fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())?
}

fn main() {
    println!("cargo:rerun-if-env-changed=MULTIBOT_BUILD_VERSION");
    for path in [
        "build.rs",
        "changelog_generator.rs",
        "../../.git/HEAD",
        "../../.git/packed-refs",
        "../../CHANGELOG.md",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory");
    let root = Path::new(&manifest).join("../..");
    // Resolve Git's paths too: worktrees have a .git file, not a directory.
    for name in ["HEAD", "packed-refs", "refs/tags"] {
        if let Some(path) = git(&root, &["rev-parse", "--git-path", name]) {
            println!(
                "cargo:rerun-if-changed={}",
                root.join(path.trim()).display()
            );
        }
    }
    if let Some(branch) = git(&root, &["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git(&root, &["rev-parse", "--git-path", branch.trim()]) {
            println!(
                "cargo:rerun-if-changed={}",
                root.join(path.trim()).display()
            );
        }
    }
    let generated = (|| {
        if git(&root, &["rev-parse", "--is-shallow-repository"])?.trim() != "false" {
            return None;
        }
        let tags = git(
            &root,
            &[
                "tag",
                "--list",
                "v0.1.*",
                "--merged",
                "HEAD",
                "--sort=-version:refname",
            ],
        )?;
        // One extra tag supplies the lower boundary of the oldest visible release.
        let tags: Vec<_> = tags
            .lines()
            .filter(|tag| changelog_generator::is_release_tag(tag))
            .take(41)
            .collect();
        changelog_generator::generate_changelog(
            &tags,
            env::var("MULTIBOT_BUILD_VERSION").ok().as_deref(),
            |range| git(&root, &["log", "--no-merges", "--format=%s", range, "--"]),
        )
    })();
    let markdown = generated.unwrap_or_else(|| {
        println!("cargo:warning=Release history unavailable; using archived CHANGELOG.md");
        fs::read_to_string(root.join("CHANGELOG.md")).expect("read fallback changelog")
    });
    let output = env::var_os("OUT_DIR").expect("Cargo output directory");
    fs::write(Path::new(&output).join("generated_changelog.md"), markdown)
        .expect("write generated changelog");
}
