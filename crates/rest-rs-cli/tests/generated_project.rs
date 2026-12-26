//! The real check: what the tool generates must build and pass its own tests.

use std::path::{Path, PathBuf};
use std::process::Command;

fn rest(directory: &Path, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_rest"))
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "rest {args:?} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_generated_project_builds_and_passes_its_tests() {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    // Outside the repository, so Cargo does not take it for a workspace member.
    let directory = std::env::temp_dir().join(format!("rest-cli-generated-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();

    let rest_rs = workspace.join("crates/rest-rs");
    rest(
        &directory,
        &[
            "new",
            "demo-shop",
            "--rest-rs-path",
            rest_rs.to_str().unwrap(),
        ],
    );
    let project = directory.join("demo-shop");
    rest(&project, &["generate", "resource", "product"]);
    rest(&project, &["g", "resource", "order-item"]);
    rest(&project, &["g", "module", "billing"]);

    // Build artifacts are kept between runs so only the first one is slow.
    let target = workspace.join("target/generated-project");
    let output = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .current_dir(&project)
        .env("CARGO_TARGET_DIR", &target)
        .env("RUSTFLAGS", "-D warnings")
        .output()
        .unwrap();
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "the generated project does not pass `cargo test`:\n{log}"
    );
    // 3 tests from `new`, 3 for each of the two resources.
    assert!(log.matches("test result: ok").count() >= 3, "{log}");

    // What the generated AGENTS.md asks for before finishing must already
    // hold for a fresh project: formatted, and free of lint warnings.
    for arguments in [
        &["fmt", "--check"][..],
        &["clippy", "--quiet", "--all-targets", "--", "-D", "warnings"][..],
    ] {
        let output = Command::new(env!("CARGO"))
            .args(arguments)
            .current_dir(&project)
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "`cargo {}` fails on a freshly generated project:\n{}{}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&directory);
}
