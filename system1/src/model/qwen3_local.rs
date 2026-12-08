//! The Qwen3 decoder, adapted from candle-transformers 0.11.1 `src/models/qwen3.rs`
//! (<https://github.com/huggingface/candle>, Copyright The HuggingFace Inc. team, licensed
//! MIT OR Apache-2.0).
//!
//! Changes for reranking: no KV cache, so a whole batch runs in one pass; left-padded batches
//! under a causal plus padding mask; only the last position comes out; and the token
//! embeddings stay in their stored dtype.

use super::{TokenEmbeddings, attention_bias, rotary_tables};
use anyhow::Result;
use candle_core::{Device, IndexOp, Tensor};
use candle_nn::{Activation, Linear, RmsNorm, VarBuilder, linear_b, linear_no_bias, rms_norm};
use candle_transformers::models::qwen3::Config;
use candle_transformers::utils::repeat_kv;

struct Attention {
    q_proj: Linear,
    k_proj: Linear,
    v_proj: Linear,
    o_proj: Linear,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    heads: usize,
    kv_heads: usize,
    head_dim: usize,
}

impl Attention {
    fn load(config: &Config, vb: VarBuilder) -> Result<Self> {
        let (hidden, head_dim, bias) = (config.hidden_size, config.head_dim, config.attention_bias);
        let (heads, kv_heads) = (config.num_attention_heads, config.num_key_value_heads);
        Ok(Self {
            q_proj: linear_b(hidden, heads * head_dim, bias, vb.pp("q_proj"))?,
            k_proj: linear_b(hidden, kv_heads * head_dim, bias, vb.pp("k_proj"))?,
            v_proj: linear_b(hidden, kv_heads * head_dim, bias, vb.pp("v_proj"))?,
            o_proj: linear_b(heads * head_dim, hidden, bias, vb.pp("o_proj"))?,
            q_norm: rms_norm(head_dim, config.rms_norm_eps, vb.pp("q_norm"))?,
            k_norm: rms_norm(head_dim, config.rms_norm_eps, vb.pp("k_norm"))?,
            heads,
            kv_heads,
            head_dim,
        })
    }

    fn forward(
        &self,
        xs: &Tensor,
        bias: &Tensor,
        (cos, sin): (&Tensor, &Tensor),
    ) -> Result<Tensor> {
        let (batch, seq, _) = xs.dims3()?;
        // (batch, seq, heads * head_dim) -> per-head RMSNorm -> (batch, heads, seq, head_dim)
        let heads = |proj: &Linear, heads: usize, norm: Option<&RmsNorm>| -> Result<Tensor> {
            let mut x = xs
                .apply(proj)?
                .reshape((batch, seq, heads, self.head_dim))?;
            if let Some(norm) = norm {
                x = x.apply(norm)?;
            }
            Ok(x.transpose(1, 2)?.contiguous()?)
        };
        let q = heads(&self.q_proj, self.heads, Some(&self.q_norm))?;
        let k = heads(&self.k_proj, self.kv_heads, Some(&self.k_norm))?;
        let v = heads(&self.v_proj, self.kv_heads, None)?;
        let q = candle_nn::rotary_emb::rope(&q, cos, sin)?;
        let k = candle_nn::rotary_emb::rope(&k, cos, sin)?;
        let groups = self.heads / self.kv_heads;
        let k = repeat_kv(k, groups)?.contiguous()?;
        let v = repeat_kv(v, groups)?.contiguous()?;

        let scores = (q.matmul(&k.t()?)? / (self.head_dim as f64).sqrt())?.broadcast_add(bias)?;
        let context = candle_nn::ops::softmax_last_dim(&scores)?.matmul(&v)?;
        let context = context
            .transpose(1, 2)?
            .reshape((batch, seq, self.heads * self.head_dim))?;
        Ok(context.apply(&self.o_proj)?)
    }
}

struct Mlp {
    gate_proj: Linear,
    up_proj: Linear,
    down_proj: Linear,
    activation: Activation,
}

impl Mlp {
    fn load(config: &Config, vb: VarBuilder) -> Result<Self> {
        let (hidden, inner) = (config.hidden_size, config.intermediate_size);
        Ok(Self {
            gate_proj: linear_no_bias(hidden, inner, vb.pp("gate_proj"))?,
            up_proj: linear_no_bias(hidden, inner, vb.pp("up_proj"))?,
            down_proj: linear_no_bias(inner, hidden, vb.pp("down_proj"))?,
            activation: config.hidden_act,
        })
    }

    fn forward(&self, xs: &Tensor) -> Result<Tensor> {
        let gate = xs.apply(&self.gate_proj)?.apply(&self.activation)?;
        Ok((gate * xs.apply(&self.up_proj)?)?.apply(&self.down_proj)?)
    }
}

struct Layer {
    attention: Attention,
    mlp: Mlp,
    input_norm: RmsNorm,
    post_attention_norm: RmsNorm,
}

pub(super) struct Qwen3 {
    embeddings: TokenEmbeddings,
    layers: Vec<Layer>,
    norm: RmsNorm,
    head_dim: usize,
    rope_theta: f64,
}

impl Qwen3 {
    /// `vb` holds the f32 weights; `embeddings` the token table, in its stored dtype.
    pub(super) fn load(
        config: &Config,
        vb: VarBuilder,
        embeddings: TokenEmbeddings,
    ) -> Result<Self> {
        anyhow::ensure!(
            !config.use_sliding_window,
            "sliding window is not supported"
        );
        let eps = config.rms_norm_eps;
        let layers = (0..config.num_hidden_layers)
            .map(|index| {
                let vb = vb.pp(format!("model.layers.{index}"));
                Ok(Layer {
                    attention: Attention::load(config, vb.pp("self_attn"))?,
                    mlp: Mlp::load(config, vb.pp("mlp"))?,
                    input_norm: rms_norm(config.hidden_size, eps, vb.pp("input_layernorm"))?,
                    post_attention_norm: rms_norm(
                        config.hidden_size,
                        eps,
                        vb.pp("post_attention_layernorm"),
                    )?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            embeddings,
            layers,
            norm: rms_norm(config.hidden_size, eps, vb.pp("model.norm"))?,
            head_dim: config.head_dim,
            rope_theta: config.rope_theta,
        })
    }

    /// Runs a left-padded `(batch, seq)` batch and returns the final-normed hidden state at the
    /// last position, `(batch, hidden)`: the only one a yes/no score needs.
    pub(super) fn last_hidden(&self, ids: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let seq = ids.dim(1)?;
        let bias = attention_bias(mask)?.broadcast_add(&causal_bias(seq)?)?;
        let (cos, sin) = rotary_tables(seq, self.head_dim, self.rope_theta, 1.0)?;

        let mut xs = self.embeddings.forward(ids)?;
        for layer in &self.layers {
            let attention =
                layer
                    .attention
                    .forward(&xs.apply(&layer.input_norm)?, &bias, (&cos, &sin))?;
            xs = (xs + attention)?;
            let mlp = layer.mlp.forward(&xs.apply(&layer.post_attention_norm)?)?;
            xs = (xs + mlp)?;
        }
        Ok(xs.i((.., seq - 1))?.apply(&self.norm)?)
    }
}

/// Additive `(seq, seq)` bias that hides later tokens.
fn causal_bias(seq: usize) -> Result<Tensor> {
    let bias: Vec<f32> = (0..seq)
        .flat_map(|i| (0..seq).map(move |j| if j > i { f32::MIN } else { 0.0 }))
        .collect();
    Ok(Tensor::from_vec(bias, (seq, seq), &Device::Cpu)?)
}
