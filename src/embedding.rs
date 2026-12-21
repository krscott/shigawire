//! Local CPU inference with the pinned all-MiniLM-L6-v2 files.

use std::path::Path;

use once_cell::sync::OnceCell;
use ort::{environment::Environment, session::Session, value::Tensor};
use tokenizers::{
    Tokenizer, pre_tokenizers::PreTokenizerWrapper, processors::PostProcessorWrapper,
};

pub type Embedding = [f32; 384];

const CLS: u32 = 101;
const SEP: u32 = 102;
const WINDOW: usize = 256 - 2;

pub struct MiniLm {
    tokenizer: Tokenizer,
    session: Session,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("MiniLM bundle unavailable, build with Nix or run Cargo in nix develop")]
    MissingBundle,
    #[error("missing or incompatible MiniLM tokenizer.json, check the model bundle")]
    Tokenizer,
    #[error("could not load the bundled CPU ONNX Runtime: {0}")]
    Runtime(#[from] ort::LoadDynamicError),
    #[error("could not initialize the CPU session, check ONNX Runtime: {0}")]
    Setup(ort::Error),
    #[error("could not open the bundled MiniLM model.onnx: {0}")]
    Model(ort::Error),
    #[error("MiniLM tokenization failed, check tokenizer.json")]
    Tokenization,
    #[error("text has no MiniLM tokens")]
    Empty,
    #[error("MiniLM inference failed, check model.onnx and tokenizer.json: {0}")]
    Inference(#[from] ort::Error),
    #[error(
        "expected finite, nonzero MiniLM output from last_hidden_state [1, tokens, 384], check model.onnx"
    )]
    Output,
}

// Bump for changes to tokenization (including tokenizers crate updates),
// windowing, pooling, normalization or cached vector format.
#[cfg(unix)]
pub(crate) const ENCODING: &[u8] = b"minilm-v1\0";

pub(crate) fn bundle() -> Result<&'static Path, Error> {
    option_env!("SHIGAWIRE_MINILM")
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or(Error::MissingBundle)
}

impl MiniLm {
    /// Open the CPU runtime and model bundled at build time.
    pub fn load() -> Result<Self, Error> {
        Self::from_directory(bundle()?)
    }

    fn from_directory(directory: &Path) -> Result<Self, Error> {
        let mut tokenizer =
            Tokenizer::from_file(directory.join("tokenizer.json")).map_err(|_| Error::Tokenizer)?;
        if tokenizer.get_vocab_size(true) != 30522
            || tokenizer.token_to_id("[CLS]") != Some(CLS)
            || tokenizer.token_to_id("[SEP]") != Some(SEP)
            || !matches!(
                tokenizer.get_pre_tokenizer(),
                Some(PreTokenizerWrapper::BertPreTokenizer(_))
            )
        {
            return Err(Error::Tokenizer);
        }
        // Apply the single-sequence template ourselves after splitting into windows.
        tokenizer
            .with_post_processor(None::<PostProcessorWrapper>)
            .with_padding(None)
            .with_truncation(None)
            .map_err(|_| Error::Tokenizer)?;

        // ONNX Runtime permits only one environment per process, even after a session closes.
        static ENVIRONMENT: OnceCell<Environment> = OnceCell::new();
        let environment = ENVIRONMENT.get_or_try_init(|| -> Result<_, Error> {
            ort::init_from(directory.join("onnxruntime"))?
                .with_telemetry(false)
                .build()
                .map_err(Error::Setup)
        })?;
        let session = Session::builder(environment)
            .map_err(Error::Setup)?
            .with_intra_threads(1)
            .map_err(|e| Error::Setup(e.into()))?
            .commit_from_file(directory.join("model.onnx"))
            .map_err(Error::Model)?;
        Ok(Self { tokenizer, session })
    }

    /// Embed a query or memory. Pool all token states across nonoverlapping
    /// windows (including each window's special tokens), then normalize once.
    pub fn embed(&mut self, text: &str) -> Result<Embedding, Error> {
        let tokens = self
            .tokenizer
            .encode_fast(text, false)
            .map_err(|_| Error::Tokenization)?;
        if tokens.is_empty() {
            return Err(Error::Empty);
        }

        let mut sum = [0.0_f64; 384];
        for window in tokens.get_ids().chunks(WINDOW) {
            let ids: Vec<i64> = [CLS]
                .iter()
                .chain(window)
                .chain(&[SEP])
                .copied()
                .map(i64::from)
                .collect();
            let len = ids.len();
            // Single unpadded sequence, so every token participates in pooling.
            let outputs = self.session.run(ort::inputs! {
                "input_ids" => Tensor::from_array(([1, len], ids))?,
                "attention_mask" => Tensor::from_array(([1, len], vec![1_i64; len]))?,
                "token_type_ids" => Tensor::from_array(([1, len], vec![0_i64; len]))?,
            })?;
            let (shape, states) = outputs
                .get("last_hidden_state")
                .ok_or(Error::Output)?
                .try_extract_tensor::<f32>()?;
            if **shape != [1, len as i64, 384] {
                return Err(Error::Output);
            }
            for state in states.chunks_exact(384) {
                for (total, &value) in sum.iter_mut().zip(state) {
                    *total += f64::from(value);
                }
            }
        }
        normalize(sum)
    }
}

// Dividing by token count before L2 normalization would cancel out.
fn normalize(sum: [f64; 384]) -> Result<Embedding, Error> {
    let norm = sum.iter().map(|x| x * x).sum::<f64>().sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return Err(Error::Output);
    }
    Ok(sum.map(|x| (x / norm) as f32))
}

#[cfg(test)]
mod tests;
