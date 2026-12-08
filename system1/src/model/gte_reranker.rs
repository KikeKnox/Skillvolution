//! Alibaba-NLP/gte-multilingual-reranker-base: a cross-encoder over (query, document) pairs.
//!
//! Its "new"/GTE encoder is not in candle-transformers, so it is ported here from transformers'
//! `modeling_gte.py`: a post-LayerNorm BERT with rotary positions, a fused qkv projection and a
//! gated MLP, read straight from the checkpoint's original (`new.`-prefixed, fused) weights.

use super::{
    MAX_DOC_TOKENS, MAX_TOKENS, Scorer, TokenEmbeddings, attention_bias, read_config,
    rotary_tables, self_attention, tensors, tokenizer, weights,
};
use anyhow::Result;
use candle_core::{IndexOp, Tensor};
use candle_nn::{Activation, LayerNorm, Linear, VarBuilder, layer_norm, linear};
use serde::Deserialize;
use std::path::Path;
use tokenizers::{Tokenizer, TruncationDirection, pad_encodings};

pub const REPO: &str = "Alibaba-NLP/gte-multilingual-reranker-base";

#[derive(Deserialize)]
struct Config {
    hidden_size: usize,
    intermediate_size: usize,
    num_hidden_layers: usize,
    num_attention_heads: usize,
    layer_norm_eps: f64,
    hidden_act: Activation,
    rope_parameters: RopeParameters,
}

/// Linear RoPE scaling: every frequency is divided by `factor`.
#[derive(Deserialize)]
struct RopeParameters {
    rope_theta: f64,
    factor: f64,
}

struct Layer {
    qkv: Linear,
    attn_out: Linear,
    attn_norm: LayerNorm,
    up: Linear,
    gate: Linear,
    down: Linear,
    mlp_norm: LayerNorm,
}

impl Layer {
    fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        let (hidden, eps, inner) = (
            config.hidden_size,
            config.layer_norm_eps,
            config.intermediate_size,
        );
        // The checkpoint fuses `[up | gate]` into one matrix. Split in two, each output is
        // contiguous, and candle's activation runs about twice as fast on a contiguous tensor.
        let up_gate = vb.get((2 * inner, hidden), "mlp.up_gate_proj.weight")?;
        Ok(Self {
            qkv: linear(hidden, 3 * hidden, vb.pp("attention.qkv_proj"))?,
            attn_out: linear(hidden, hidden, vb.pp("attention.o_proj"))?,
            attn_norm: layer_norm(hidden, eps, vb.pp("attn_ln"))?,
            up: Linear::new(up_gate.narrow(0, 0, inner)?.contiguous()?, None),
            gate: Linear::new(up_gate.narrow(0, inner, inner)?.contiguous()?, None),
            down: linear(inner, hidden, vb.pp("mlp.down_proj"))?,
            mlp_norm: layer_norm(hidden, eps, vb.pp("mlp_ln"))?,
        })
    }
}

pub struct GteReranker {
    word_embeddings: TokenEmbeddings,
    /// The model has a single token type, so its one embedding row is added to every token.
    token_type_embedding: Tensor,
    embedding_norm: LayerNorm,
    layers: Vec<Layer>,
    pooler: Linear,
    classifier: Linear,
    /// RoPE cos/sin tables for up to `MAX_TOKENS`.
    rope: (Tensor, Tensor),
    config: Config,
    tokenizer: Tokenizer,
}

impl GteReranker {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        let vb = weights(repo_dir)?;
        let model = vb.pp("new");
        let hidden = config.hidden_size;
        let rope = &config.rope_parameters;
        let rope = rotary_tables(
            MAX_TOKENS,
            hidden / config.num_attention_heads,
            rope.rope_theta,
            rope.factor,
        )?;
        let layers = (0..config.num_hidden_layers)
            .map(|index| Layer::load(model.pp(format!("encoder.layer.{index}")), &config))
            .collect::<Result<_>>()?;
        Ok(Self {
            word_embeddings: TokenEmbeddings::load(
                repo_dir,
                "new.embeddings.word_embeddings.weight",
            )?,
            token_type_embedding: model
                .get((1, hidden), "embeddings.token_type_embeddings.weight")?,
            embedding_norm: layer_norm(
                hidden,
                config.layer_norm_eps,
                model.pp("embeddings.LayerNorm"),
            )?,
            layers,
            pooler: linear(hidden, hidden, model.pp("pooler.dense"))?,
            classifier: linear(hidden, 1, vb.pp("classifier"))?,
            rope,
            config,
            tokenizer: tokenizer(repo_dir)?,
        })
    }

    /// Tokenizes `(query, doc)` pairs into a padded batch, cutting each document to
    /// `MAX_DOC_TOKENS`. The tokenizer's own truncation could only cap the pair as a whole.
    fn encode_pairs(&self, query: &str, docs: &[&str]) -> Result<(Tensor, Tensor)> {
        let tokenizer = &self.tokenizer;
        let query = tokenizer.encode(query, false).map_err(anyhow::Error::msg)?;
        let mut pairs = docs
            .iter()
            .map(|doc| {
                let mut doc = tokenizer.encode(*doc, false)?;
                doc.truncate(MAX_DOC_TOKENS, 0, TruncationDirection::Right);
                tokenizer.post_process(query.clone(), Some(doc), true)
            })
            .collect::<tokenizers::Result<Vec<_>>>()
            .map_err(anyhow::Error::msg)?;
        if let Some(padding) = tokenizer.get_padding() {
            pad_encodings(&mut pairs, padding).map_err(anyhow::Error::msg)?;
        }
        tensors(&pairs)
    }

    /// One relevance logit per row, `(batch)`.
    fn logits(&self, ids: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let config = &self.config;
        let (cos, sin) = &self.rope;
        let bias = attention_bias(mask)?;

        let mut xs = self
            .word_embeddings
            .forward(ids)?
            .broadcast_add(&self.token_type_embedding)?
            .apply(&self.embedding_norm)?;
        for layer in &self.layers {
            let attention = self_attention(
                &xs.apply(&layer.qkv)?,
                config.num_attention_heads,
                &bias,
                (cos, sin),
            )?;
            xs = (xs + attention.apply(&layer.attn_out)?)?.apply(&layer.attn_norm)?;

            let gate = xs.apply(&layer.gate)?.apply(&config.hidden_act)?;
            let mlp = (xs.apply(&layer.up)? * gate)?;
            xs = (xs + mlp.apply(&layer.down)?)?.apply(&layer.mlp_norm)?;
        }
        let pooled = xs.i((.., 0))?.apply(&self.pooler)?.tanh()?;
        Ok(pooled.apply(&self.classifier)?.squeeze(1)?)
    }
}

impl Scorer for GteReranker {
    /// The relevance probability: the sigmoid of the model's logit.
    fn score(&self, query: &str, docs: &[&str]) -> Result<Vec<f32>> {
        let (ids, mask) = self.encode_pairs(query, docs)?;
        let logits = self.logits(&ids, &mask)?;
        Ok(candle_nn::ops::sigmoid(&logits)?.to_vec1()?)
    }
}
