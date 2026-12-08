//! intfloat/multilingual-e5-small: a 12-layer BERT encoder, mean-pooled. It was trained with
//! a `query: ` prefix on queries and `passage: ` on documents, and expects both.

use super::{Embedder, encode, read_config, tokenizer, unit_rows, weights};
use anyhow::Result;
use candle_core::DType;
use candle_transformers::models::bert::{BertModel, Config};
use std::path::Path;
use tokenizers::Tokenizer;

pub const REPO: &str = "intfloat/multilingual-e5-small";

pub struct E5 {
    model: BertModel,
    tokenizer: Tokenizer,
}

impl E5 {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        Ok(Self {
            model: BertModel::load(weights(repo_dir)?, &config)?,
            tokenizer: tokenizer(repo_dir)?,
        })
    }

    fn embed_with_prefix(&self, prefix: &str, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let inputs: Vec<String> = texts.iter().map(|text| format!("{prefix}{text}")).collect();
        let (ids, mask) = encode(&self.tokenizer, inputs)?;
        let hidden = self.model.forward(&ids, &ids.zeros_like()?, Some(&mask))?;
        let mask = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
        let mean = hidden
            .broadcast_mul(&mask)?
            .sum(1)?
            .broadcast_div(&mask.sum(1)?)?;
        unit_rows(&mean)
    }
}

impl Embedder for E5 {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed_with_prefix("passage: ", texts)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        Ok(self.embed_with_prefix("query: ", &[query])?.remove(0))
    }
}
