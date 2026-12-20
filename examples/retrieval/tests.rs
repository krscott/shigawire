use super::*;

fn ranking(query: &str, ranked: &[&str]) -> Ranking {
    Ranking {
        query: query.into(),
        ranked: ranked.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn perfect_rankings() {
    let (suite, _) = fixtures();
    let rankings = suite
        .queries
        .iter()
        .map(|q| ranking(&q.key, &[&q.expected]))
        .collect();
    let s = score(rankings).unwrap();
    assert_eq!((s.hit1, s.hit3, s.mrr), (1., 1., 1.));
    assert_eq!(s.missing, 0);
    assert!(s.violations.is_empty());
}

#[test]
fn missing_empty_and_irrelevant_are_all_misses() {
    let s = score(vec![ranking("q01", &[]), ranking("q02", &["d03"])]).unwrap();
    assert_eq!(s.missing, s.queries - 2);
    assert_eq!((s.hit1, s.hit3, s.mrr), (0., 0., 0.));
    assert!(s.violations.is_empty());
}

#[test]
fn sample_counts_ranks_three_and_four_and_keeps_missing_in_denominator() {
    let s = score(serde_json::from_str(include_str!("sample.json")).unwrap()).unwrap();
    assert_eq!((s.queries, s.missing), (10, 1));
    assert_eq!((s.hit1, s.hit3), (0.4, 0.7));
    assert!((s.mrr - (4. + 0.5 + 0.5 + 1. / 3. + 0.25) / 10.).abs() < 1e-12);
    assert_eq!(
        s.violations,
        [
            "q08 rank 2: d14 (other project)",
            "q09 rank 1: d15 (superseded)",
        ]
    );
}

#[test]
fn eligibility_checked_even_beyond_cutoff_and_after_a_hit() {
    let s = score(vec![ranking("q10", &["d17", "d20", "d01", "d18", "d19"])]).unwrap();
    assert_eq!((s.hit1, s.hit3, s.mrr), (0.1, 0.1, 0.1));
    assert_eq!(
        s.violations,
        [
            "q10 rank 4: d18 (forgotten)",
            "q10 rank 5: d19 (forget operation)",
        ]
    );
}

#[test]
fn reject_unknown_and_duplicate_keys() {
    for (input, reason) in [
        (vec![ranking("other", &[])], "unknown query"),
        (vec![ranking("q01", &["other"])], "unknown document"),
        (
            vec![ranking("q01", &[]), ranking("q01", &[])],
            "duplicate query",
        ),
        (vec![ranking("q01", &["d01", "d01"])], "duplicate document"),
    ] {
        assert!(score(input).unwrap_err().contains(reason));
    }
}
