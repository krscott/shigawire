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

[Logical forgetting](../src/resolve/forget.rs) collects the union of Forget
IDs named by Restores and starts from the targets of all remaining Forgets.
An unnamed Forget still applies even if it shares a target with a restored
one. Verus checks construction of the reverse index and both terminating
walks. Each returns the smallest set containing its starting IDs and closed
under its links. First follow parents, then follow children from that whole
set. Only delivered Remembers supply links. Missing IDs can connect known
corrections but contribute no outgoing parent links.

For independent inputs A and B consolidated into C, forgetting A hides C
and leaves B superseded. The walk never turns back up from C to B.
Forgetting C covers both inputs. A delayed or concurrent correction is
covered whenever its link into a hidden history is present on recomputation.

[The harness](lib.rs) calls the production loops on two deduplicated maps.
It compares delivered operations by ID, kind and referenced IDs, ignoring
the insertion order of parent and Restore sets. Equal deliveries give equal
suppression sets `H`, regardless of order or repetition. It checks the final
filters as set operations. Reported hidden IDs are `H ∩ K`, visible IDs are
`(K − P) − H`, and superseded IDs remain `K ∩ P`.

The proof assumes well-formed trees, one immutable payload per ID and
faithful deduplication. It models IDs as `u128` and retains only the operation
and its referenced IDs. UUID ordering, record projection, validation,
conflict handling and the two Rust `retain` calls in [resolve](../src/resolve.rs)
are outside the proof. Rust tests exercise these boundaries. There is no
claim about physical deletion or network convergence.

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
