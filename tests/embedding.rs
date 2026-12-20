#![cfg(feature = "embedding")]

use std::{fs, path::Path};

use shigawire::embedding::{Embedding, Error, MiniLm};

fn cosine(a: &Embedding, b: &Embedding) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
fn missing_or_invalid_tokenizer() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(MiniLm::load(dir.path()), Err(Error::Tokenizer)));
    fs::write(dir.path().join("tokenizer.json"), "{}").unwrap();
    assert!(matches!(MiniLm::load(dir.path()), Err(Error::Tokenizer)));
}

#[test]
#[ignore = "requires the cached MiniLM model and CPU ONNX Runtime"]
fn offline_minilm() {
    let directory = Path::new("result-embedding-model");
    let mut model = MiniLm::load(directory).unwrap();
    assert!(matches!(model.embed("   "), Err(Error::Empty)));

    // Reference cosines from the unpadded Python ONNX Runtime pipeline.
    let query = model
        .embed("How does a wheelchair user get upstairs?")
        .unwrap();
    let memory = model
        .embed("Give visitors who cannot climb stairs the brass key for the freight lift.")
        .unwrap();
    assert!((cosine(&query, &memory) - 0.417726).abs() < 1e-5);

    // Two full windows and one final word that must reach the third.
    let prefix = "stage ".repeat(508);
    let rain = model.embed(&format!("{prefix}rain")).unwrap();
    let lift = model.embed(&format!("{prefix}lift")).unwrap();
    assert!((cosine(&rain, &lift) - 0.9993484).abs() < 1e-5);
    for vector in [query, memory, rain, lift] {
        assert!(vector.iter().all(|x| x.is_finite()));
        assert!((cosine(&vector, &vector) - 1.).abs() < 1e-5);
    }

    let dir = tempfile::tempdir().unwrap();
    fs::copy(
        directory.join("tokenizer.json"),
        dir.path().join("tokenizer.json"),
    )
    .unwrap();
    assert!(matches!(MiniLm::load(dir.path()), Err(Error::Model(_))));
    fs::write(dir.path().join("model.onnx"), b"invalid").unwrap();
    assert!(matches!(MiniLm::load(dir.path()), Err(Error::Model(_))));
}
