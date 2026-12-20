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
