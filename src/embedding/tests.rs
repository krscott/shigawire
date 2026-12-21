use std::fs;

use super::*;

fn cosine(a: &Embedding, b: &Embedding) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
fn missing_or_invalid_tokenizer() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Tokenizer)
    ));
    fs::write(dir.path().join("tokenizer.json"), "{}").unwrap();
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Tokenizer)
    ));
}

#[test]
#[ignore = "requires the cached MiniLM model and CPU ONNX Runtime"]
fn offline_minilm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tokenizer.json");
    let tokenizer = fs::read(bundle().unwrap().join("tokenizer.json")).unwrap();
    fs::write(&path, &tokenizer).unwrap();
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Runtime(_))
    ));

    // A failed attempt must not poison process-wide runtime initialization.
    let mut model = MiniLm::load().unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(model.embed("   "), Err(Error::Empty)));

    // Reference cosines from the unpadded Python ONNX Runtime pipeline.
    let question = "How does a wheelchair user get upstairs?";
    let markdown = "Give visitors who cannot climb stairs the brass key for the freight lift.";
    let query = model.embed(question).unwrap();
    let memory = model.embed(markdown).unwrap();
    assert!((cosine(&query, &memory) - 0.417726).abs() < 1e-5);

    #[cfg(unix)]
    {
        // Share this test's process-wide runtime initialization.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let id = crate::RecordId(uuid::NonNilUuid::new_v4());
        let eligible = [(id, markdown)].into();
        for _ in 0..2 {
            let ranking =
                crate::index::vectors::search_at(dir.path(), &mut model, question, &eligible, 1)
                    .unwrap();
            assert_eq!(ranking.hits[0].0, id);
            assert!((ranking.hits[0].1 - 0.417726).abs() < 1e-5);
        }
    }

    // Two full windows and one final word that must reach the third.
    let prefix = "stage ".repeat(508);
    let rain = model.embed(&format!("{prefix}rain")).unwrap();
    let lift = model.embed(&format!("{prefix}lift")).unwrap();
    assert!((cosine(&rain, &lift) - 0.9993484).abs() < 1e-5);
    for vector in [query, memory, rain, lift] {
        assert!(vector.iter().all(|x| x.is_finite()));
        assert!((cosine(&vector, &vector) - 1.).abs() < 1e-5);
    }

    // The CPU runtime is now shared, but each session still opens its own graph.
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Model(_))
    ));
    fs::write(dir.path().join("model.onnx"), b"invalid").unwrap();
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Model(_))
    ));

    // The vocabulary alone cannot detect a tokenizer that treats a sentence as one word.
    let mut config: serde_json::Value = serde_json::from_slice(&tokenizer).unwrap();
    config["pre_tokenizer"] = serde_json::Value::Null;
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
    assert!(matches!(
        MiniLm::from_directory(dir.path()),
        Err(Error::Tokenizer)
    ));
}

#[test]
fn reject_degenerate_vectors() {
    for bad in [0., f64::INFINITY, f64::NAN] {
        let mut sum = [0.; 384];
        sum[0] = bad;
        assert!(matches!(normalize(sum), Err(Error::Output)));
    }
}
