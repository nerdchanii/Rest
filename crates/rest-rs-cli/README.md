# rest-rs-cli

The `rest` command for [Rest.rs](https://github.com/nerdchanii/rest): create a project and add features to it.

```bash
cargo install rest-rs-cli
```

```bash
rest new shop
cd shop
rest generate resource product
cargo run
```

| Command | What it does |
|---|---|
| `rest new <name>` | A project with configuration, a health check, OpenAPI at `/docs`, tests, and an `AGENTS.md` |
| `rest generate resource <name>` | A feature folder: module, controller (CRUD), service, DTOs with validation, tests. Wires it into `AppModule` |
| `rest generate module <name>` | An empty feature module, wired into `AppModule` |

`generate` can be shortened to `g`. Nothing is ever overwritten.
