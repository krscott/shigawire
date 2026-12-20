# Shigawire

Shigawire is an offline-first personal knowledge base in early development.
The CLI currently provides help and version information.

With Nix flakes enabled, run these commands from the repository root.

```sh
nix run                 # Show help
nix run . -- --version  # Print the package version
nix build               # Build ./result/bin/shigawire
```

## Development

Enter the Rust development shell with `nix develop`.

```sh
just build
just run --help
just test
just format
just check
```

`just check` checks formatting, runs Clippy, ShellCheck and Cargo tests, then
builds and smoke-tests the Nix package. Formatting and shell checks cover
tracked files, so stage new files to include them.

Run the storage integration test separately with a disposable, loopback-only
CouchDB server. It creates temporary credentials and data and needs no existing
server.

```sh
nix develop .#couchdb -c cargo test --locked --test couchdb -- --ignored
```

Run `just install-hooks` to format fully staged files on commit. The hook
leaves partially staged files alone.

See the [offline retrieval benchmark](examples/retrieval/README.md) to score ranked memory IDs.

Update Rust dependencies in `Cargo.lock` with `cargo update`.

Update dependencies with `nix flake update`.

## License

Shigawire is licensed under the [GNU General Public License, version 3 or later](LICENSE)
(`GPL-3.0-or-later`).
