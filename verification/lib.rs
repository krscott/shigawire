use vstd::prelude::*;

verus! {

proof fn halve_rounds_down(n: nat) {
    assert(2 * (n / 2) <= n < 2 * (n / 2 + 1));
}

}
