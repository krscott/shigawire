# Shigawire

Shigawire is an offline-first personal knowledge base in early development.
The CLI saves Markdown in local CouchDB without waiting for indexing or replication.

With Nix flakes enabled, run these commands from the repository root.

```sh
nix run                 # Show help
nix run . -- --version  # Print the package version
nix build               # Build ./result/bin/shigawire
```

## Opt-in agent skills

Run `shigawire --skill-remember` or `shigawire --skill-recall` to print the
instructions without configuration or database access. Paste the output
and explicitly ask your agent to follow it for a specific task. Tool
approvals still apply and do not count as invoking a skill.

The Nix package ships both directories in `share/shigawire/skills/` without
registering them. If you opt into native discovery in Codex (`$remember`,
`$recall`) or Claude Code (`/remember`, `/recall`), keep the entire skill
directory, including `agents/openai.yaml`, where only that client scans.
OpenCode also scans `.claude/skills` and `.agents/skills`. For shared paths,
OpenCode, Antigravity, T3 or any client where user-only invocation is
uncertain, skip discovery and use printed text only.

## Home Manager

With `shigawire` in scope as a flake input, import its optional module in
your Home Manager configuration. Enabling it installs `shigawire` with the
default CPU model. The installed command overrides the three connection
variables. To use another database via environment variables, run the
package directly with `nix run`.

```nix
{
  imports = [ shigawire.homeManagerModules.default ];
  programs.shigawire = {
    enable = true;
    url = "http://127.0.0.1:5984/memories";
    username = "writer";
    passwordFile = "/run/secrets/shigawire";
  };
}
```

Use an existing database and a database-scoped account. Supply the absolute
path as a quoted string. The CLI reads the private, single-line password
at runtime. Keep the password out of Nix.

With Home Manager on NixOS and an existing Heighliner Database Client named
`notes` for this user, take `osConfig` as a Home Manager module argument
and replace the three connection settings with

```nix
inherit (osConfig.services.heighliner.databases.clients.notes) url username passwordFile;
```

Use a trusted host. If CouchDB goes down, another local process can claim
its loopback port and receive the password.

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

### Conversation sources

`remember`, `correct`, `forget` and `restore` save the short Unix hostname
when available. They also look for these identifiers in the invoking
process's environment.

| Variable | Saved as |
| --- | --- |
| `CODEX_THREAD_ID` | Harness `codex` and native conversation UUID |
| `CLAUDE_CODE_SESSION_ID` | Harness `claude-code` and native session UUID |
| `T3CODE_THREAD_ID` | T3 thread ID |

Missing or malformed values are skipped. If both harnesses are present,
specify `--harness` to select one. The CLI ignores `CODEX_SESSION_ID`,
which can differ from the conversation ID. Use `--machine`, `--harness`,
`--native-session` and `--t3-thread` to supply or override values.
If the harness, native session or thread conflicts with detected values,
only explicit metadata is saved to avoid mixing conversations. Otherwise
the CLI assumes supplied IDs refer to the current conversation.

Pass the T3 environment ID with `--t3-environment` (available to T3 agents
as `environmentId` from `t3_environment_read({})`). When a memory's source
has both T3 IDs, `show` prints a link to reopen the thread. Supply `--model`
and `--item-id` only when known. The CLI never looks up a transcript or
contacts a harness.

These fields and each separate `--source` citation replicate with the operation.
The generated link is only for display.

## List and show

Use the same database settings as `remember`.

```sh
./result/bin/shigawire list
./result/bin/shigawire show "$id" --project example.org/team/maps
./result/bin/shigawire list --include-project example.org/team/atlas --json
```

Both commands include global memories and the current Git project, or just
global memories if Git discovery fails. Use `--project KEY` to replace the
detected project, repeat `--include-project KEY` to add projects, or use
`--all-projects` alone to include every project. Keys match exactly.

Each read scans local history into memory and resolves corrections and
forgetting across all projects. A missing, hidden, superseded or out-of-scope
ID gives the same error. Concurrent corrections remain separate.

`list` shows UTC dates, IDs, scopes and previews, newest capture first
with ties by ascending ID. Copy an ID into `show` for the text and sources.
`--json` returns full memories as an array for `list` or one object for
`show`, with `id`, `author`, `scope`, `markdown` and `capture` (including
`captured_at_ms` in Unix milliseconds).

## Forget and restore

`forget` hides a visible memory. It leaves the text and all records intact
in CouchDB and replicas. Anyone with database access can still read them.

```sh
forget_id=$(./result/bin/shigawire forget "$id")
./result/bin/shigawire forgotten
./result/bin/shigawire forgotten --project example.org/team/maps --json
./result/bin/shigawire restore --forget "$forget_id"
```

These commands use the same project selection as `show`. Selection limits
which memories you can target or inspect. The effects cross project boundaries.
Forgetting covers the target, its earlier versions and all corrections derived
from any of them, including concurrent corrections. Forgetting one input of
a consolidation hides the combined memory but leaves independent inputs
outside that Forget. Forgetting the combined memory covers all its inputs.
Hidden corrections still supersede their inputs.

`forgotten` lists hidden memories, including superseded ones, with active
Forget IDs beside their direct targets. Its JSON adds `forget_ids` to each
full memory. An empty array means the memory is hidden indirectly. Use
`forgotten --all-projects` to look for targets in other projects. If a
target hasn't replicated yet, its Forget ID stays unavailable until it arrives.

Repeat `--forget ID` to undo several Forgets together. Each must be active
and its direct target must be in the selection. Restore cancels only those
IDs. Other Forgets, even ones that arrive later from offline writers, can
keep a memory hidden. Restoring never undoes corrections.

Both writes accept the activity, authorization and source options of
`remember` and follow its output and retry rules. The returned ID identifies
the new Forget or Restore operation.

## History and activity

```sh
./result/bin/shigawire history "$id"
./result/bin/shigawire history "$id" --include-forgotten --json
./result/bin/shigawire activity
./result/bin/shigawire activity --activity-id "$activity_id" --project example.org/team/maps --json
```

`history` starts from any selected memory ID and follows corrections in both
directions, including concurrent branches and consolidations. Links can cross
projects. Both commands use the project options of `show` and print only
selected versions, project keys and links. Forget and Restore appear through
their selected direct targets. Forgotten versions show their IDs and current
status but omit text (`markdown: null` in JSON) unless you pass `--include-forgotten`.

`--json` returns an array with one row per local operation. Each row includes
`id`, `activity_id`, `captured_at_ms` and `operation`. Rows sort by capture time,
oldest first, then ID. `activity` keeps each group together, ordered by its
first selected row. Use `supersedes` links to trace corrections across clocks.

For related writes, pass the same `--activity-id` and save each exit status
and JSON receipt. Each write is atomic and independent. A later rejection
(exit 1 or argument error 2) leaves earlier successes (exit 0) saved. On
exit 3, check the reported operation ID before resubmitting. Compare IDs
with `activity` using the right projects. Local history cannot tell how many
writes you intended, which failed or were never submitted, or what has yet
to replicate.

## Correct

Write a complete replacement using the same Markdown, metadata, output and
retry rules as `remember`. Repeat `--id` to consolidate independent memories
or concurrent corrections. Only the named memories are superseded.

```sh
./result/bin/shigawire correct --id "$id" 'Use centimetres for heights.'
./result/bin/shigawire correct --id "$left" --id "$right" --global < combined.md
./result/bin/shigawire correct --id "$old" --project example.org/team/maps \
  --to-project example.org/team/atlas --json < updated.md
```

Every ID must be visible under the same project selection as `show`.
On `correct`, `--project` only selects memories to replace.
The replacement inherits the full scope shared by the inputs. To change
it, use `--global` or repeat `--to-project KEY` for the complete new set.
You must choose one of these when the input scopes differ.

The CLI checks local history after reading Markdown. Another writer can
still act concurrently or offline. After replication, use `list --all-projects`
to find separate corrections, even if their scopes changed. Pass
`--all-projects` to `correct` to select across projects by ID.

## Recall

On Unix, search Markdown with the same database settings and project options
as `list`. By default this includes global memories and the current Git project.

```sh
./result/bin/shigawire recall 'height units' --limit 5
./result/bin/shigawire recall --keyword 'LUX-471' --include-project example.org/team/maps --json
./result/bin/shigawire recall --keyword -- '--dry-run'
```

By default, recall ranks visible, in-scope memories by exact cosine similarity
using the bundled MiniLM model on the local CPU. Matches can share no words
with the query. Refine the query if the closest matches are weak.
Use `--keyword` for literal identifiers. It searches with SQLite FTS5 without
loading the model or accessing the vector cache. Neither mode fetches sources
or generates answers.

Quote the query as one argument (up to 128 characters). For keyword search,
any whitespace-separated term can match. Punctuation usually
separates adjacent tokens within a term, so `LUX-471` also finds `lux 471`.
FTS operators are ordinary text. Arguments may appear in process listings
and shell history.

Results show full memories as in `show`, or a JSON array with `--json`.
The default limit is 10 (range 1–100). Ties break by ascending ID.
Keyword relevance (BM25) uses word statistics across all visible projects.

The first search can take longer while MiniLM embeds uncached memories.
If model loading, inference or vector caching fails, recall warns on stderr
and returns fresh keyword matches only. Semantic search skips memories with
no MiniLM tokens and warns with the count. Use `--keyword` to search those
memories too.

## Local index

**After replacing, restoring or purging CouchDB at the same URL, run
`./result/bin/shigawire reindex` before recall.** This rebuilds the entire
history and keyword index from local CouchDB. No initial setup is required.
Semantic recall rebuilds missing vectors on demand for the selected memories,
reusing validated vectors for identical text. `reindex` itself needs no model.

Each `recall` validates the local cache and polls local CouchDB from the saved
checkpoint through the first empty changes page. A missing, incompatible
or damaged cache, or a different database URL, starts a full scan. A failed
refresh returns an error without serving cached results. Capture and direct
reads such as `list` and `show` remain independent of the index.

Changes cause visibility to be recomputed across all projects. History,
visibility, the keyword index of visible memories and the checkpoint are
published together by replacing `$XDG_CACHE_HOME/shigawire/index.sqlite3`
(default `~/.cache/shigawire/index.sqlite3`).

Use a trusted, user-owned cache root. The private directory (0700) and file
(0600) contain the database URL and plaintext history, including forgotten
records. If the index is unrecognizable or SQLite sidecars are present,
inspect and move them aside privately before retrying. Once no update is
running, you can discard leftover private `index.sqlite3.tmp-*` files.

### Vector search

On Unix, pass a loaded MiniLM session, query, visible in-scope ID-to-Markdown
map and limit (1–100) to `shigawire::index::vectors::search`. It ranks only
those inputs and reports how many produced no tokens. Errors return no ranking.

The separate private `shigawire/vectors/cache.sqlite3` under the cache root
retains embeddings and hashes, including for forgotten memories. Identical
Markdown shares a vector within one encoder version. Damaged vectors are
recomputed on demand. Keep the cache directory stable during search.
If the database is unreadable or recovery fails, stop vector searches and
move the `vectors` directory aside privately. The next search recreates it.

## Recovery with Heighliner

For a mistaken Forget, use [`forgotten` and `restore`](#forget-and-restore).
For lost data, check each replica's `activity --all-projects --json` against
saved operation IDs. A disconnected writer can have records that never
reached the backed-up Node. Replication alone keeps no independent snapshot.

Include the local Database name in the Heighliner Backup's `databases`.
Keep the restic password available separately. Follow Heighliner's
[restore procedure](https://github.com/krscott/heighliner#restoring-a-database)
to extract the snapshot's NDJSON dump privately and load it with
`heighliner db restore`. Compare the Database UUID, document IDs, revisions
and records, including corrections, Forgets and Restores. A dump can span
multiple writes and contains forgotten text.

The new database is for administrator inspection only. Keep it isolated.
Do not grant it a Database Client or point Shigawire at it. Neither tool
promotes it. After a separately planned replacement at the same URL,
**run `shigawire reindex` on every affected client before recall**.
The old checkpoint can leave stale results. Check `list --all-projects`,
`forgotten --all-projects` and recall against the expected history.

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
builds and checks the Nix package and Home Manager module. Formatting and
shell checks cover tracked files, so stage new files to include them.

Run the storage and CLI integration test separately with Git on `PATH`.
It starts a disposable, loopback-only CouchDB server and creates temporary
credentials, data and a Git repository.

```sh
nix develop .#couchdb -c cargo test --locked --test couchdb -- --ignored
```

### Shadow fleet acceptance test

On x86-64 Linux with local KVM, run this separately from `just check`.

```sh
nix build --builders '' --no-link -L -f tests/shadow.nix
```

The test extends Heighliner's pinned NixOS fleet with packaged Shigawire.
Three disposable guests run Headscale and two Nodes with synthetic data
and test credentials. It disconnects one Node, checks both sides' writes,
then checks replication, conflict resolution, forgetting, recall, reindex
and an isolated restore from a restic snapshot. The test driver tears down
the guests on exit. Add `--rebuild` to rerun a cached success.

### Development tools

Run `just install-hooks` to format fully staged files on commit. The hook
leaves partially staged files alone.

See the [retrieval benchmark](examples/retrieval/README.md) to score ranked IDs
or measure packaged CLI recall at scale.

Update Rust dependencies in `Cargo.lock` with `cargo update`.

Update dependencies with `nix flake update`.

## License

Shigawire is licensed under the [GNU General Public License, version 3 or later](LICENSE)
(`GPL-3.0-or-later`).
