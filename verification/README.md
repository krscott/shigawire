# Verification

On x86_64 Linux with Nix flakes enabled, run `nix develop -c just verify`
from the repository root, or `just verify` inside the development shell.
The separate CI job runs the same command on GitHub-hosted Linux.

Nix fetches the verifier on demand. Once the inputs are cached, verification
works offline. The default build, development shell and `just check` do not
download or run Verus.

## Coverage and trust

[Supersession](../src/resolve/supersession.rs) runs after duplicate and
conflict handling, before logical forgetting. For the known Remember IDs
`K` and the union `P` of all parents named by Remembers, Verus checks that
the two outputs are exactly `K − P` and `K ∩ P`. Two corrections sharing a
parent both remain tips until named themselves. A consolidation replaces
each known parent it names. A missing parent appears in neither output.

[The harness](lib.rs) checks the production loops, including iteration,
insertion and membership against Verus's standard library specifications.
It calls supersession on two maps whose Remember entries match the sets
of delivered (ID, parent set) pairs. Equal delivery sets give equal outputs
regardless of order or repetition.

The proof assumes well-formed trees and one immutable payload per ID.
It models IDs as `u128` and records as an optional parent set (`Some` for
Remember, including an empty set). UUID ordering, the Rust projection in
[parents](../src/resolve.rs), validation, conflict rejection and construction
of the deduplicated maps are outside the proof. Resolver tests exercise
these boundaries. The proof covers neither Forget/Restore nor networking.

We trust the pinned Verus driver, its standard library specifications, Rust
and the bundled Z3 solver. Proofs establish the stated properties under their
preconditions. They cannot tell us whether those properties capture all the
intended behavior.

## Adding proofs

- Include proof modules from [lib.rs](lib.rs). A file on its own is unchecked.
- Check which functions Verus verifies. Plain Rust outside `verus!` is
  external by default. Document any trusted external code or exceptions to
  termination checking.
- Verify production functions directly. State the property, explain any
  preconditions and document what remains unverified here.
- Keep `--no-cheating` enabled. Verus rejects shortcuts such as `assume` and
  `admit`. Check that weakening the implementation or strengthening an
  assertion can make the proof fail.
- Keep property and integration tests for concrete inputs, caller obligations
  and behavior across boundaries such as storage and I/O.

## Updating Verus

In [verus.nix](verus.nix), pin the
[Linux release](https://github.com/verus-lang/verus/releases) and its hash.
Match both Rust archives to the toolchain in the ZIP's `version.json`,
updating the distribution date and hashes together. Run `just verify` and
confirm a temporarily false assertion fails before restoring it.
