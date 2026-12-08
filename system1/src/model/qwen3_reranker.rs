//! Qwen/Qwen3-Reranker-0.6B: a Qwen3 language model asked whether the document meets the query.
//! The score is P(yes) from the "yes"/"no" logits at the last position, with the prompt from the
//! model card. All pairs run as one left-padded batch.

use super::qwen3_local::Qwen3;
use super::{MAX_DOC_TOKENS, Scorer, TokenEmbeddings, read_config, tokenizer, weights};
use anyhow::{Context, Result, ensure};
use candle_core::{DType, Device, Tensor};
use candle_transformers::models::qwen3::Config;
use std::path::Path;
use tokenizers::Tokenizer;

pub const REPO: &str = "Qwen/Qwen3-Reranker-0.6B";

const PREFIX: &str = "<|im_start|>system\nJudge whether the Document meets the requirements based on the Query and the Instruct provided. Note that the answer can only be \"yes\" or \"no\".<|im_end|>\n<|im_start|>user\n";
const SUFFIX: &str = "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";
/// The model card's default instruction.
const INSTRUCTION: &str =
    "Given a web search query, retrieve relevant passages that answer the query";

pub struct Qwen3Reranker {
    model: Qwen3,
    tokenizer: Tokenizer,
    prefix: Vec<u32>,
    suffix: Vec<u32>,
    /// The `lm_head` rows of "no" and "yes", `(hidden, 2)`: the only logits the score needs.
    no_yes_head: Tensor,
}

impl Qwen3Reranker {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        // The head rows come from the embedding table, so no separate `lm_head` is loaded.
        ensure!(config.tie_word_embeddings, "expected tied word embeddings");
        let tokenizer = tokenizer(repo_dir)?;
        let token = |text: &str| {
            tokenizer
                .token_to_id(text)
                .with_context(|| format!("no {text:?} token"))
        };
        let no_yes = Tensor::new(&[token("no")?, token("yes")?], &Device::Cpu)?;
        let embeddings = TokenEmbeddings::load(repo_dir, "model.embed_tokens.weight")?;
        let no_yes_head = embeddings
            .0
            .index_select(&no_yes, 0)?
            .to_dtype(DType::F32)?;
        Ok(Self {
            model: Qwen3::load(&config, weights(repo_dir)?, embeddings)?,
            prefix: encode_raw(&tokenizer, PREFIX)?,
            suffix: encode_raw(&tokenizer, SUFFIX)?,
            no_yes_head: no_yes_head.t()?,
            tokenizer,
        })
    }

    /// The prompt's token ids for one pair, with the document cut to `MAX_DOC_TOKENS`.
    fn prompt(&self, query: &str, doc: &str) -> Result<Vec<u32>> {
        let head = format!("<Instruct>: {INSTRUCTION}\n<Query>: {query}\n<Document>:");
        // The leading space stays with the document's first word, as when the card encodes
        // the whole text at once.
        let mut doc = encode_raw(&self.tokenizer, &format!(" {doc}"))?;
        doc.truncate(MAX_DOC_TOKENS);
        Ok([
            self.prefix.as_slice(),
            &encode_raw(&self.tokenizer, &head)?,
            &doc,
            &self.suffix,
        ]
        .concat())
    }
}

/// Token ids of `text` with no special tokens added, as the model card encodes each part.
fn encode_raw(tokenizer: &Tokenizer, text: &str) -> Result<Vec<u32>> {
    let encoding = tokenizer.encode(text, false).map_err(anyhow::Error::msg)?;
    Ok(encoding.get_ids().to_vec())
}

/// Left-pads the prompts into `(token ids, attention mask)` `(batch, seq)` tensors, so that every
/// prompt ends at the last position. The pad id is arbitrary: the mask hides it.
fn left_padded(prompts: &[Vec<u32>]) -> Result<(Tensor, Tensor)> {
    let seq = prompts.iter().map(Vec::len).max().unwrap_or(0);
    let (mut ids, mut mask) = (Vec::new(), Vec::new());
    for prompt in prompts {
        let padding = seq - prompt.len();
        ids.extend(std::iter::repeat_n(0, padding).chain(prompt.iter().copied()));
        mask.extend(std::iter::repeat_n(0u32, padding).chain(std::iter::repeat_n(1, prompt.len())));
    }
    let shape = (prompts.len(), seq);
    Ok((
        Tensor::from_vec(ids, shape, &Device::Cpu)?,
        Tensor::from_vec(mask, shape, &Device::Cpu)?,
    ))
}

impl Scorer for Qwen3Reranker {
    fn score(&self, query: &str, docs: &[&str]) -> Result<Vec<f32>> {
        let prompts = docs
            .iter()
            .map(|doc| self.prompt(query, doc))
            .collect::<Result<Vec<_>>>()?;
        let (ids, mask) = left_padded(&prompts)?;
        let no_yes = self
            .model
            .last_hidden(&ids, &mask)?
            .matmul(&self.no_yes_head)?;
        // softmax over ["no", "yes"], read at "yes"
        let p_yes = candle_nn::ops::softmax_last_dim(&no_yes)?.narrow(1, 1, 1)?;
        Ok(p_yes.squeeze(1)?.to_vec1()?)
    }
}
