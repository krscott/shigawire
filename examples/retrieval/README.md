# Offline retrieval benchmark

These English memories and questions were written for a fictitious theatre.
This small set is a reproducible smoke test. It cannot establish general model quality.

From the repository root with the locked Rust dependencies cached, run

```sh
cargo run --locked --offline --example retrieval < examples/retrieval/sample.json
```

```text
queries=10 missing=1 hit@1=0.4000 hit@3=0.7000 MRR=0.5583
eligibility violations=2
q08 rank 2: d14 (other project)
q09 rank 1: d15 (superseded)
```

## Comparing candidates

Use all ten questions in [queries.json](queries.json) for both runs. They cover
paraphrases (q01–q05), similar identifiers (q06–q07), and project scope,
correction and forgetting (q08–q10). Each has one expected document.

- **Raw models** rank only entries in [records.json](records.json) without
  an `exclude` field. Feed the model just the query `text` and each memory's
  `record.operation.remember.markdown`. This measures relevance with eligibility
  already decided.
- **End-to-end retrieval** ingests every v1 `record`, including the forget
  operation. Ask each question in the specified `project` and map returned
  record IDs back to document keys. The hand-authored exclusions test eligibility.
  Keep `exclude` and `expected` out of the system under test.

Emit a JSON array like [sample.json](sample.json) on stdout and pipe it into
the same command in place of the input redirection. Each row has a `query`
key and a `ranked` array of document keys, best first. Use the same depth
and deterministic tie break (ascending key) across candidates. Unknown keys,
repeated queries and duplicate documents within a ranking are errors.

Hit@k is the fraction of questions answered within the first k positions.
MRR averages 1/rank over the supplied lists, starting at rank 1. Missing
questions, empty lists and absent answers score zero in every metric.

Eligibility checks cover only the submitted ranks. Every excluded result is
reported separately, even after a hit. Its position still counts. The command
exits successfully when it can score the input. For eligibility, require
zero reported violations regardless of relevance.

## Offline CPU inference

The default Nix package bundles the pinned
[all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2)
model (Apache-2.0), its tokenizer and CPU ONNX Runtime in
`result/share/shigawire/`. Nix supplies the absolute bundle path at compile
time. Default `recall` ranks by cosine similarity using this bundle. The scorer
and `recall --keyword` never load it.

Call `shigawire::embedding::MiniLm::load()?` once and reuse the session.
Pass one unprefixed query or memory to `embed`. Text that produces no tokens
returns an error. In a plain Cargo build without the Nix bundle,
`MiniLm::load()` returns `MissingBundle` and recall falls back to keyword search.

The encoder disables fixed padding and 128-token truncation. To fit the
[sentence model's 256-token limit](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/blob/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/sentence_bert_config.json),
each nonoverlapping window holds up to 254 WordPiece tokens plus `[CLS]`
and `[SEP]`. The model takes `input_ids`, `attention_mask` and `token_type_ids`
as int64 tensors. The encoder pools `last_hidden_state` across all unpadded
tokens, including each window's special tokens, and L2-normalizes once per text. This gives
one 384-dimensional vector, with each window weighted by token count.

`nix build` runs an offline inference test as part of the package build.
To rerun it separately, cache the development shell and Cargo dependencies
before going offline.

```sh
nix develop -c cargo test --locked --lib --no-run
nix develop --offline -c cargo test --locked --offline --lib offline_minilm -- --ignored
```

## Packaged CLI at scale

Run explicitly on Linux from the repository root. Allow several minutes and
space for temporary databases. Use `BENCH_SIZE=100` for a smoke test.

```sh
nix build
nix develop .#couchdb -c env SHIGAWIRE_CLI="$PWD/result/bin/shigawire" BENCH_SIZE=100000 \
  cargo test --locked --example retrieval scale::benchmark -- --ignored --nocapture
```

The harness starts a private loopback CouchDB with temporary credentials and
loads all 20 fixture records (16 eligible). It then adds deterministic theatre
jobs in the selected project to reach the requested **eligible** count. Each
has distinct Markdown. These short, templated distractors share words with
the questions. Treat only the labelled answer as relevant. Ten questions
cannot predict accuracy or latency for a real archive.

Compare `recall --keyword` (FTS5) with default `recall` (exact semantic
search). Each size and mode starts q01 with empty application caches.
Then each question runs once against those warm caches, with a fresh CLI
process every time. CouchDB keeps running and the OS page cache isn't
flushed. Score the top 10 as returned, counting distractor positions.
The harness rejects warnings (including keyword fallback), excluded results
and unexpected vector counts.

Finally it adds one job, then another 1,000. Each time it queries the latest
job code. The unique literal must rank first in keyword mode. Semantic search
can miss it, so the harness reports its rank or absence from the top 10.

Wall milliseconds include GNU time, process startup, refresh, inference
when applicable and JSON output. They exclude bulk writes and scoring.
GNU time reports CLI peak RSS in KiB and CPU seconds. File sizes in bytes
cover the published SQLite files, excluding temporary files and CouchDB.
