//! The `rest` command.

mod names;
mod templates;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use names::Name;

const HELP: &str = "\
rest - create and extend Rest.rs applications

USAGE:
    rest new <name>                    Create a project in ./<name>
    rest generate resource <name>      Add a feature: module, controller, service, DTOs, tests
    rest generate module <name>        Add an empty feature module
    rest --help | --version

`generate` can be shortened to `g`. Run it from the project's root folder.

OPTIONS for `new`:
    --rest-rs-path <dir>    Depend on a local checkout of rest-rs instead of crates.io
    --rest-rs-git <url>     Depend on a git repository instead of crates.io

EXAMPLES:
    rest new shop
    cd shop
    rest g resource product
    cargo run
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(
        &args,
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    ) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Run one command in `directory`; the text to show on success, or why it failed.
fn run(args: &[String], directory: &Path) -> Result<String, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["--help" | "-h" | "help"] => Ok(HELP.to_owned()),
        ["--version" | "-V"] => Ok(format!("rest {}", env!("CARGO_PKG_VERSION"))),
        ["new", name, options @ ..] => new_project(directory, name, options),
        ["generate" | "g", "resource" | "res", name] => generate(directory, name, Kind::Resource),
        ["generate" | "g", "module" | "mo", name] => generate(directory, name, Kind::Module),
        ["generate" | "g", ..] => Err(
            "expected `rest generate resource <name>` or `rest generate module <name>`".to_owned(),
        ),
        [other, ..] => Err(format!("unknown command `{other}`; run `rest --help`")),
    }
}

/// How the new project depends on rest-rs.
fn dependency(directory: &Path, options: &[&str]) -> Result<String, String> {
    let quote = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    match options {
        [] => Ok(format!("\"{}\"", minor_version())),
        ["--rest-rs-path", path] => {
            // Cargo reads a relative path from the new project's folder,
            // not from where this command runs: write the full path.
            let full = fs::canonicalize(directory.join(path))
                .map_err(|e| format!("`--rest-rs-path {path}`: {e}"))?;
            Ok(format!(
                "{{ path = {} }}",
                quote(&full.display().to_string())
            ))
        }
        ["--rest-rs-git", url] => Ok(format!("{{ git = {} }}", quote(url))),
        _ => Err(format!(
            "unexpected arguments `{}`; run `rest --help`",
            options.join(" ")
        )),
    }
}

/// `0.1` for version `0.1.3`: new projects accept compatible updates.
fn minor_version() -> String {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    format!(
        "{}.{}",
        parts.next().unwrap_or("0"),
        parts.next().unwrap_or("1")
    )
}

fn new_project(directory: &Path, raw_name: &str, options: &[&str]) -> Result<String, String> {
    let name = Name::parse(raw_name)?;
    let dependency = dependency(directory, options)?;
    // The folder and package keep dashes, as Cargo prefers; the crate name uses underscores.
    let package = name.snake.replace('_', "-");
    let root = directory.join(&package);
    if root.exists() {
        return Err(format!("`{}` already exists", root.display()));
    }

    let cargo_toml = templates::CARGO_TOML
        .replace("{{package}}", &package)
        .replace("{{rest_rs}}", &dependency);
    let files = [
        ("Cargo.toml", cargo_toml),
        (".gitignore", templates::GITIGNORE.to_owned()),
        ("README.md", templates::render(templates::README_MD, &name)),
        ("AGENTS.md", templates::AGENTS_MD.to_owned()),
        ("src/main.rs", templates::render(templates::MAIN_RS, &name)),
        ("src/lib.rs", templates::LIB_RS.to_owned()),
        ("src/config.rs", templates::CONFIG_RS.to_owned()),
        ("src/health.rs", templates::HEALTH_RS.to_owned()),
        (
            "tests/api.rs",
            templates::render(templates::API_TEST_RS, &name),
        ),
    ];
    for (path, content) in &files {
        write_new(&root.join(path), content)?;
    }
    format(
        &files
            .iter()
            .map(|(path, _)| root.join(path))
            .collect::<Vec<_>>(),
    );
    Ok(format!(
        "Created `{package}` ({} files).\n\nNext:\n    cd {package}\n    rest generate resource <name>\n    cargo run",
        files.len()
    ))
}

enum Kind {
    Resource,
    Module,
}

fn generate(directory: &Path, raw_name: &str, kind: Kind) -> Result<String, String> {
    let name = Name::parse(raw_name)?;
    let lib_path = directory.join("src/lib.rs");
    let lib = fs::read_to_string(&lib_path).map_err(|_| {
        "no `src/lib.rs` here; run this from the root of a project made with `rest new`".to_owned()
    })?;
    let folder = directory.join("src").join(&name.snake);
    if folder.exists()
        || directory
            .join("src")
            .join(format!("{}.rs", name.snake))
            .exists()
    {
        return Err(format!("`src/{}` already exists", name.snake));
    }
    let package = package_name(directory)?;

    let files: Vec<(PathBuf, &str)> = match kind {
        Kind::Resource => vec![
            (folder.join("mod.rs"), templates::RESOURCE_MOD_RS),
            (folder.join("dto.rs"), templates::RESOURCE_DTO_RS),
            (
                folder.join("repository.rs"),
                templates::RESOURCE_REPOSITORY_RS,
            ),
            (folder.join("service.rs"), templates::RESOURCE_SERVICE_RS),
            (
                folder.join("controller.rs"),
                templates::RESOURCE_CONTROLLER_RS,
            ),
            (
                directory.join("tests").join(format!("{}.rs", name.snake)),
                templates::RESOURCE_TEST_RS,
            ),
        ],
        Kind::Module => vec![(folder.join("mod.rs"), templates::MODULE_MOD_RS)],
    };
    // All or nothing: a file in the way is found before anything is written.
    if let Some((taken, _)) = files.iter().find(|(path, _)| path.exists()) {
        return Err(format!(
            "`{}` already exists; nothing was created",
            taken.strip_prefix(directory).unwrap_or(taken).display()
        ));
    }
    let mut written = Vec::new();
    let mut created = vec![lib_path.clone()];
    for (path, template) in files {
        let content =
            templates::render(template, &name).replace("{{package}}", &package.replace('-', "_"));
        write_new(&path, &content)?;
        created.push(path.clone());
        written.push(
            path.strip_prefix(directory)
                .unwrap_or(&path)
                .display()
                .to_string(),
        );
    }

    let mut message = format!("Created:\n    {}", written.join("\n    "));
    match register(&lib, &name) {
        Some(updated) => {
            fs::write(&lib_path, updated).map_err(|e| format!("could not update src/lib.rs: {e}"))?;
            message.push_str(&format!("\nUpdated src/lib.rs: `{}Module` is imported by `AppModule`.", name.pascal));
        }
        None => message.push_str(&format!(
            "\n\nsrc/lib.rs was not changed (its layout is not the generated one). Add by hand:\n    pub mod {};\nand `{}::{}Module` to the `imports(..)` of your root module.",
            name.snake, name.snake, name.pascal
        )),
    }
    format(&created);
    if matches!(kind, Kind::Resource) {
        message.push_str(&format!(
            "\n\nRoutes: /{}  (see them at /docs when the app runs)",
            name.route
        ));
    }
    Ok(message)
}

/// `src/lib.rs` with the new module declared and imported, or `None` if
/// the file does not have the shape `rest new` wrote.
fn register(lib: &str, name: &Name) -> Option<String> {
    let declaration = format!("pub mod {};", name.snake);
    // After the last `pub mod x;` line.
    let last_mod = lib
        .lines()
        .rfind(|line| line.starts_with("pub mod ") && line.ends_with(';'))?;
    let position = lib.find(last_mod)? + last_mod.len();
    let mut updated = format!("{}\n{declaration}{}", &lib[..position], &lib[position..]);

    // First entry of the root module's `imports(`.
    let marker = "#[module(imports(";
    let position = updated.find(marker)? + marker.len();
    updated.insert_str(
        position,
        &format!("crate::{}::{}Module, ", name.snake, name.pascal),
    );
    Some(updated)
}

/// The `name = ".."` of the `[package]` in `Cargo.toml`.
fn package_name(directory: &Path) -> Result<String, String> {
    let manifest = fs::read_to_string(directory.join("Cargo.toml"))
        .map_err(|_| "no `Cargo.toml` here; run this from the project's root folder".to_owned())?;
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package {
            if let Some(value) = line
                .strip_prefix("name")
                .map(str::trim_start)
                .and_then(|rest| rest.strip_prefix('='))
            {
                return Ok(value.trim().trim_matches('"').to_owned());
            }
        }
    }
    Err("`Cargo.toml` has no `[package]` name".to_owned())
}

/// Write a file that must not exist yet, creating its folders.
/// Format generated Rust files the way `cargo fmt` would. How a template
/// wraps depends on the length of the name put into it, so this cannot be
/// done ahead of time. Without `rustfmt` the files are left as written.
fn format(paths: &[PathBuf]) {
    let rust: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .collect();
    if rust.is_empty() {
        return;
    }
    let _ = std::process::Command::new("rustfmt")
        .args(["--edition", "2021"])
        .args(rust)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn write_new(path: &Path, content: &str) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "`{}` already exists; nothing was overwritten",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create `{}`: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("could not write `{}`: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn temp(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("rest-cli-unit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn help_version_and_unknown_commands() {
        let here = Path::new(".");
        assert!(run(&args(""), here).unwrap().contains("USAGE"));
        assert!(run(&args("--version"), here).unwrap().starts_with("rest "));
        assert!(run(&args("deploy"), here)
            .unwrap_err()
            .contains("unknown command"));
        assert!(run(&args("g thing x"), here)
            .unwrap_err()
            .contains("expected"));
        assert!(run(&args("new shop --what"), here)
            .unwrap_err()
            .contains("unexpected arguments"));
    }

    #[test]
    fn new_then_generate_wires_the_module_in() {
        let directory = temp("wire");
        let created = run(&args("new my-shop"), &directory).unwrap();
        assert!(created.contains("cd my-shop"), "{created}");
        let root = directory.join("my-shop");
        assert!(fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("name = \"my-shop\""));
        assert!(fs::read_to_string(root.join("src/main.rs"))
            .unwrap()
            .contains("use my_shop::{configure, AppModule};"));

        run(&args("g resource order-item"), &root).unwrap();
        run(&args("generate module billing"), &root).unwrap();
        let lib = fs::read_to_string(root.join("src/lib.rs")).unwrap();
        for declaration in ["pub mod health;", "pub mod order_item;", "pub mod billing;"] {
            assert!(lib.contains(declaration), "{lib}");
        }
        // rustfmt decides the line breaks; the order is what matters.
        let compact: String = lib.split_whitespace().collect();
        assert!(
            compact.contains("imports(crate::billing::BillingModule,crate::order_item::OrderItemModule,HealthModule"),
            "{lib}"
        );
        let controller = fs::read_to_string(root.join("src/order_item/controller.rs")).unwrap();
        assert!(controller.contains("#[controller(\"/order-items\")]"));
        assert!(fs::read_to_string(root.join("tests/order_item.rs"))
            .unwrap()
            .contains("use my_shop::{configure, AppModule};"));

        // Nothing is ever overwritten.
        assert!(run(&args("g resource order-item"), &root)
            .unwrap_err()
            .contains("already exists"));
        assert!(run(&args("new my-shop"), &directory)
            .unwrap_err()
            .contains("already exists"));
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn generate_outside_a_project_or_with_an_edited_lib() {
        let directory = temp("outside");
        assert!(run(&args("g resource product"), &directory)
            .unwrap_err()
            .contains("no `src/lib.rs`"));

        fs::create_dir_all(directory.join("src")).unwrap();
        fs::write(
            directory.join("Cargo.toml"),
            "[package]\nname = \"custom\"\n",
        )
        .unwrap();
        fs::write(directory.join("src/lib.rs"), "// laid out by hand\n").unwrap();
        let message = run(&args("g resource product"), &directory).unwrap();
        assert!(message.contains("Add by hand"), "{message}");
        assert_eq!(
            fs::read_to_string(directory.join("src/lib.rs")).unwrap(),
            "// laid out by hand\n"
        );
        assert!(directory.join("src/product/service.rs").exists());
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn dependency_forms() {
        let here = temp("dependency");
        assert_eq!(
            dependency(&here, &[]).unwrap(),
            format!("\"{}\"", minor_version())
        );
        assert_eq!(
            dependency(&here, &["--rest-rs-git", "https://example.com/r.git"]).unwrap(),
            "{ git = \"https://example.com/r.git\" }"
        );

        // A relative path is written in full: Cargo would read it from the
        // new project's folder, one level further down.
        fs::create_dir_all(here.join("vendor/rest-rs")).unwrap();
        let written = dependency(&here, &["--rest-rs-path", "vendor/rest-rs"]).unwrap();
        let full = fs::canonicalize(here.join("vendor/rest-rs")).unwrap();
        assert_eq!(written, format!("{{ path = \"{}\" }}", full.display()));
        assert!(dependency(&here, &["--rest-rs-path", "no/such/dir"]).is_err());
    }

    #[test]
    fn generate_writes_everything_or_nothing() {
        let directory = temp("atomic");
        run(&args("new shop"), &directory).unwrap();
        let project = directory.join("shop");
        // A test file with the resource's name is already there.
        fs::write(project.join("tests/product.rs"), "// mine").unwrap();

        let error = run(&args("g resource product"), &project).unwrap_err();
        assert!(error.contains("tests/product.rs"), "{error}");
        assert!(
            !project.join("src/product").exists(),
            "nothing half-written"
        );
        assert_eq!(
            fs::read_to_string(project.join("tests/product.rs")).unwrap(),
            "// mine"
        );

        // With the file out of the way the same command works.
        fs::remove_file(project.join("tests/product.rs")).unwrap();
        run(&args("g resource product"), &project).unwrap();
        assert!(project.join("src/product/controller.rs").exists());
    }
}
