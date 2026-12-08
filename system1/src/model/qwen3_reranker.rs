//! Qwen/Qwen3-Reranker-0.6B: a Qwen3 language model asked whether the document meets the query.
//! The score is P(yes) from the "yes"/"no" logits at the last position, with the prompt from the
//! model card.

use super::{Scorer, read_config, tokenizer, weights};
use anyhow::{Context, Result};
use candle_core::{Device, IndexOp, Tensor};
use candle_transformers::models::qwen3::{Config, Model};
use std::path::Path;
use tokenizers::Tokenizer;

pub const REPO: &str = "Qwen/Qwen3-Reranker-0.6B";

const PREFIX: &str = "<|im_start|>system\nJudge whether the Document meets the requirements based on the Query and the Instruct provided. Note that the answer can only be \"yes\" or \"no\".<|im_end|>\n<|im_start|>user\n";
const SUFFIX: &str = "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";
/// The model card's default instruction.
const INSTRUCTION: &str =
    "Given a web search query, retrieve relevant passages that answer the query";

pub struct Qwen3Reranker {
    model: Model,
    tokenizer: Tokenizer,
    prefix: Vec<u32>,
    suffix: Vec<u32>,
    /// The `lm_head` rows of "no" and "yes", `(2, hidden)`: the only logits the score needs.
    no_yes_head: Tensor,
}

impl Qwen3Reranker {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        let vb = weights(repo_dir)?;
        let tokenizer = tokenizer(repo_dir)?;
        let token = |text: &str| {
            tokenizer
                .token_to_id(text)
                .with_context(|| format!("no {text:?} token"))
        };
        let no_yes = Tensor::new(&[token("no")?, token("yes")?], &Device::Cpu)?;
        let head_name = if config.tie_word_embeddings {
            "model.embed_tokens.weight"
        } else {
            "lm_head.weight"
        };
        let head = vb.get((config.vocab_size, config.hidden_size), head_name)?;
        Ok(Self {
            model: Model::new(&config, vb)?,
            prefix: encode_raw(&tokenizer, PREFIX)?,
            suffix: encode_raw(&tokenizer, SUFFIX)?,
            no_yes_head: head.index_select(&no_yes, 0)?,
            tokenizer,
        })
    }

    fn score_one(&self, query: &str, doc: &str) -> Result<f32> {
        let text = format!("<Instruct>: {INSTRUCTION}\n<Query>: {query}\n<Document>: {doc}");
        let ids = [
            self.prefix.as_slice(),
            &encode_raw(&self.tokenizer, &text)?,
            &self.suffix,
        ]
        .concat();
        let input = Tensor::new(ids.as_slice(), &Device::Cpu)?.unsqueeze(0)?;
        // candle keeps the KV cache inside the model and does not expose a way to clear it, so
        // each pair runs on a fresh clone; cloning only bumps the weights' reference counts.
        let hidden = self.model.clone().forward(&input, 0)?;
        let last = hidden.i((0, ids.len() - 1))?.unsqueeze(1)?;
        let no_yes: Vec<f32> = self.no_yes_head.matmul(&last)?.squeeze(1)?.to_vec1()?;
        // softmax over ["no", "yes"], read at "yes"
        Ok(1.0 / (1.0 + (no_yes[0] - no_yes[1]).exp()))
    }
}

/// Token ids of `text` with no special tokens added, as the model card encodes each part.
fn encode_raw(tokenizer: &Tokenizer, text: &str) -> Result<Vec<u32>> {
    let encoding = tokenizer.encode(text, false).map_err(anyhow::Error::msg)?;
    Ok(encoding.get_ids().to_vec())
}

impl Scorer for Qwen3Reranker {
    fn score(&self, query: &str, docs: &[&str]) -> Result<Vec<f32>> {
        docs.iter().map(|doc| self.score_one(query, doc)).collect()
    }
}
