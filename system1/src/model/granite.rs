//! ibm-granite/granite-embedding-97m-multilingual-r2: a ModernBERT encoder, CLS-pooled, with no
//! query or document prompts.
//!
//! candle-transformers has ModernBERT, but it hard-codes the GeGLU activation and a `model.`
//! weight prefix; this checkpoint uses SiLU and no prefix, so the encoder is ported here from
//! transformers' `modeling_modernbert.py`.

use super::{
    Embedder, MAX_TOKENS, TokenEmbeddings, attention_bias, encode, read_config, rotary_tables,
    self_attention, tokenizer, unit_rows, weights,
};
use anyhow::Result;
use candle_core::{D, Device, IndexOp, Tensor};
use candle_nn::{Activation, LayerNorm, Linear, VarBuilder, layer_norm_no_bias, linear_no_bias};
use serde::Deserialize;
use std::path::Path;
use tokenizers::Tokenizer;

pub const REPO: &str = "ibm-granite/granite-embedding-97m-multilingual-r2";

#[derive(Deserialize)]
struct Config {
    hidden_size: usize,
    intermediate_size: usize,
    num_hidden_layers: usize,
    num_attention_heads: usize,
    norm_eps: f64,
    hidden_activation: Activation,
    global_attn_every_n_layers: usize,
    global_rope_theta: f64,
    local_rope_theta: f64,
    /// Width of the sliding window that local-attention layers see.
    local_attention: usize,
}

struct Layer {
    /// The first layer has none: the embedding norm precedes it.
    attn_norm: Option<LayerNorm>,
    qkv: Linear,
    attn_out: Linear,
    mlp_norm: LayerNorm,
    mlp_in: Linear,
    mlp_out: Linear,
    /// Local layers attend only within the sliding window; the rest attend globally.
    local: bool,
}

impl Layer {
    fn load(vb: VarBuilder, config: &Config, index: usize) -> Result<Self> {
        let (hidden, eps) = (config.hidden_size, config.norm_eps);
        let attn_norm = match index {
            0 => None,
            _ => Some(layer_norm_no_bias(hidden, eps, vb.pp("attn_norm"))?),
        };
        Ok(Self {
            attn_norm,
            qkv: linear_no_bias(hidden, 3 * hidden, vb.pp("attn.Wqkv"))?,
            attn_out: linear_no_bias(hidden, hidden, vb.pp("attn.Wo"))?,
            mlp_norm: layer_norm_no_bias(hidden, eps, vb.pp("mlp_norm"))?,
            mlp_in: linear_no_bias(hidden, 2 * config.intermediate_size, vb.pp("mlp.Wi"))?,
            mlp_out: linear_no_bias(config.intermediate_size, hidden, vb.pp("mlp.Wo"))?,
            local: !index.is_multiple_of(config.global_attn_every_n_layers),
        })
    }
}

pub struct Granite {
    embeddings: TokenEmbeddings,
    embedding_norm: LayerNorm,
    layers: Vec<Layer>,
    final_norm: LayerNorm,
    /// RoPE cos/sin tables for global and for local layers, for up to `MAX_TOKENS`.
    global_rope: (Tensor, Tensor),
    local_rope: (Tensor, Tensor),
    config: Config,
    tokenizer: Tokenizer,
}

impl Granite {
    pub fn load(repo_dir: &Path) -> Result<Self> {
        let config: Config = read_config(repo_dir)?;
        let vb = weights(repo_dir)?;
        let (hidden, eps) = (config.hidden_size, config.norm_eps);
        let layers = (0..config.num_hidden_layers)
            .map(|index| Layer::load(vb.pp(format!("layers.{index}")), &config, index))
            .collect::<Result<_>>()?;
        let head_dim = hidden / config.num_attention_heads;
        Ok(Self {
            embeddings: TokenEmbeddings::load(repo_dir, "embeddings.tok_embeddings.weight")?,
            embedding_norm: layer_norm_no_bias(hidden, eps, vb.pp("embeddings.norm"))?,
            layers,
            final_norm: layer_norm_no_bias(hidden, eps, vb.pp("final_norm"))?,
            global_rope: rotary_tables(MAX_TOKENS, head_dim, config.global_rope_theta, 1.0)?,
            local_rope: rotary_tables(MAX_TOKENS, head_dim, config.local_rope_theta, 1.0)?,
            config,
            tokenizer: tokenizer(repo_dir)?,
        })
    }

    /// Final-layer hidden states, `(batch, seq, hidden)`.
    fn hidden_states(&self, ids: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let config = &self.config;
        let seq = ids.dim(1)?;
        let global_bias = attention_bias(mask)?;
        let local_bias =
            global_bias.broadcast_add(&window_bias(seq, config.local_attention / 2)?)?;

        let mut xs = self.embeddings.forward(ids)?.apply(&self.embedding_norm)?;
        for layer in &self.layers {
            let (bias, (cos, sin)) = if layer.local {
                (&local_bias, &self.local_rope)
            } else {
                (&global_bias, &self.global_rope)
            };
            let normed = match &layer.attn_norm {
                Some(norm) => xs.apply(norm)?,
                None => xs.clone(),
            };
            let qkv = normed.apply(&layer.qkv)?;
            let attention = self_attention(&qkv, config.num_attention_heads, bias, (cos, sin))?;
            xs = (xs + attention.apply(&layer.attn_out)?)?;

            let gated = xs
                .apply(&layer.mlp_norm)?
                .apply(&layer.mlp_in)?
                .chunk(2, D::Minus1)?;
            let mlp = (gated[0].apply(&config.hidden_activation)? * &gated[1])?;
            xs = (xs + mlp.apply(&layer.mlp_out)?)?;
        }
        Ok(xs.apply(&self.final_norm)?)
    }
}

/// Additive `(seq, seq)` bias that hides tokens more than `half_window` positions away.
fn window_bias(seq: usize, half_window: usize) -> Result<Tensor> {
    let bias: Vec<f32> = (0..seq)
        .flat_map(|i| {
            (0..seq).map(move |j| {
                if i.abs_diff(j) > half_window {
                    f32::MIN
                } else {
                    0.0
                }
            })
        })
        .collect();
    Ok(Tensor::from_vec(bias, (seq, seq), &Device::Cpu)?)
}

impl Embedder for Granite {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let (ids, mask) = encode(&self.tokenizer, texts.to_vec())?;
        let cls = self.hidden_states(&ids, &mask)?.i((.., 0))?;
        unit_rows(&cls)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        Ok(self.embed(&[query])?.remove(0))
    }
}
