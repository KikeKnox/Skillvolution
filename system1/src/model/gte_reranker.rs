//! Alibaba-NLP/gte-multilingual-reranker-base: a cross-encoder over (query, document) pairs.
//!
//! Its "new"/GTE encoder is not in candle-transformers, so it is ported here from transformers'
//! `modeling_gte.py`: a post-LayerNorm BERT with rotary positions, a fused qkv projection and a
//! gated MLP, read straight from the checkpoint's original (`new.`-prefixed, fused) weights.

use super::{
    Scorer, attention_bias, encode, read_config, rotary_tables, self_attention, tokenizer, weights,
};
use anyhow::Result;
use candle_core::{D, IndexOp, Tensor};
use candle_nn::{
    Activation, Embedding, LayerNorm, Linear, Module, VarBuilder, embedding, layer_norm, linear,
    linear_no_bias,
};
use serde::Deserialize;
use std::path::Path;
use tokenizers::Tokenizer;

pub const REPO: &str = "Alibaba-NLP/gte-multilingual-reranker-base";

#[derive(Deserialize)]
struct Config {
    vocab_size: usize,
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
    /// Projects to `[up | gate]`, in that order.
    up_gate: Linear,
    down: Linear,
    mlp_norm: LayerNorm,
}

impl Layer {
    fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        let (hidden, eps) = (config.hidden_size, config.layer_norm_eps);
        Ok(Self {
            qkv: linear(hidden, 3 * hidden, vb.pp("attention.qkv_proj"))?,
            attn_out: linear(hidden, hidden, vb.pp("attention.o_proj"))?,
            attn_norm: layer_norm(hidden, eps, vb.pp("attn_ln"))?,
            up_gate: linear_no_bias(
                hidden,
                2 * config.intermediate_size,
                vb.pp("mlp.up_gate_proj"),
            )?,
            down: linear(config.intermediate_size, hidden, vb.pp("mlp.down_proj"))?,
            mlp_norm: layer_norm(hidden, eps, vb.pp("mlp_ln"))?,
        })
    }
}

pub struct GteReranker {
    word_embeddings: Embedding,
    /// The model has a single token type, so its one embedding row is added to every token.
    token_type_embedding: Tensor,
    embedding_norm: LayerNorm,
    layers: Vec<Layer>,
    pooler: Linear,
    classifier: Linear,
    config: Config,
    tokenizer: Tokenizer,
}

impl GteReranker {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        let vb = weights(repo_dir)?;
        let model = vb.pp("new");
        let hidden = config.hidden_size;
        let layers = (0..config.num_hidden_layers)
            .map(|index| Layer::load(model.pp(format!("encoder.layer.{index}")), &config))
            .collect::<Result<_>>()?;
        Ok(Self {
            word_embeddings: embedding(
                config.vocab_size,
                hidden,
                model.pp("embeddings.word_embeddings"),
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
            config,
            tokenizer: tokenizer(repo_dir)?,
        })
    }

    /// One relevance logit per row, `(batch)`.
    fn logits(&self, ids: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let config = &self.config;
        let head_dim = config.hidden_size / config.num_attention_heads;
        let rope = &config.rope_parameters;
        let (cos, sin) = rotary_tables(ids.dim(1)?, head_dim, rope.rope_theta, rope.factor)?;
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
                (&cos, &sin),
            )?;
            xs = (xs + attention.apply(&layer.attn_out)?)?.apply(&layer.attn_norm)?;

            let up_gate = xs.apply(&layer.up_gate)?.chunk(2, D::Minus1)?;
            let mlp = (&up_gate[0] * up_gate[1].apply(&config.hidden_act)?)?;
            xs = (xs + mlp.apply(&layer.down)?)?.apply(&layer.mlp_norm)?;
        }
        let pooled = xs.i((.., 0))?.apply(&self.pooler)?.tanh()?;
        Ok(pooled.apply(&self.classifier)?.squeeze(1)?)
    }
}

impl Scorer for GteReranker {
    /// The relevance probability: the sigmoid of the model's logit.
    fn score(&self, query: &str, docs: &[&str]) -> Result<Vec<f32>> {
        let pairs: Vec<(&str, &str)> = docs.iter().map(|doc| (query, *doc)).collect();
        let (ids, mask) = encode(&self.tokenizer, pairs)?;
        let logits = self.logits(&ids, &mask)?;
        Ok(candle_nn::ops::sigmoid(&logits)?.to_vec1()?)
    }
}
