# Shigawire

Shigawire is an offline-first personal knowledge base in early development.
The CLI saves Markdown to a local CouchDB database without waiting for indexing or replication.

With Nix flakes enabled, run these commands from the repository root.

```sh
nix run                 # Show help
nix run . -- --version  # Print the package version
nix build               # Build ./result/bin/shigawire
```

## Remember

Use an existing local database and a database-scoped account. Set these
environment variables, keeping the single-line password in a private runtime
file outside the Nix store.

```sh
export SHIGAWIRE_DATABASE_URL=http://127.0.0.1:5984/memories
export SHIGAWIRE_USERNAME=writer
export SHIGAWIRE_PASSWORD_FILE="$XDG_RUNTIME_DIR/shigawire-password"

./result/bin/shigawire remember -- '- Use **metric** units.'
./result/bin/shigawire remember --project example.org/team/maps --author agent \
  --authorization approved --source https://example.org/units --json < note.md
```

Quote Markdown as one argument and put `--` before text starting with a hyphen.
Omit the argument to pipe UTF-8 Markdown (up to 1 MiB) verbatim. Use stdin
for private text and agent input. Arguments may appear in process listings
and shell history. Scope defaults to global even inside a Git repository.
Repeat `--project` for exact canonical project keys and `--source` for citations.
See `./result/bin/shigawire remember --help` for optional session metadata.

Success prints the saved ID or, with `--json`, an object containing `id` and
`activity_id`. Pass that activity UUID to `--activity-id` to group distinct
memories. Each invocation creates a fresh record ID. If an acknowledgement
is lost, the CLI retries once with the identical record. If the outcome
remains uncertain, check the document ID reported on stderr in local CouchDB
before submitting again to avoid duplicates. Exit code 3 means the record
may already be saved, including when writing the result to stdout failed.
Agents must avoid automatic resubmission in that case.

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
