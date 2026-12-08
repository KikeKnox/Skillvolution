//! The four System 1 candidate models, run in candle on the CPU.

pub mod e5;
pub mod granite;
pub mod gte_reranker;
mod qwen3_local;
pub mod qwen3_reranker;

use anyhow::{Context, Result};
use candle_core::safetensors::MmapedSafetensors;
use candle_core::{D, DType, Device, Tensor};
use candle_nn::VarBuilder;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use tokenizers::{EncodeInput, Encoding, PaddingStrategy, Tokenizer, TruncationParams};

/// Scores how useful each document is for `query`; higher is more useful.
pub trait Scorer {
    fn score(&self, query: &str, docs: &[&str]) -> Result<Vec<f32>>;
}

/// Turns texts into unit vectors, so a dot product is their cosine similarity.
pub trait Embedder {
    /// Embeds documents (item descriptions).
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;

    /// Embeds the query, which asymmetric models (like e5) encode differently from documents.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>>;
}

/// The files every candidate needs, all at its repository root.
const MODEL_FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

/// Longer inputs are truncated; item descriptions stay far below it.
const MAX_TOKENS: usize = 512;

/// Rerankers cut each document to this many tokens, which bounds the cost of a long one.
const MAX_DOC_TOKENS: usize = 256;

/// Downloads `repo` into the default Hugging Face cache (once) and returns its local directory.
pub fn fetch(repo: &str) -> Result<PathBuf> {
    let api = hf_hub::api::sync::Api::new()?.model(repo.to_string());
    let mut dir = PathBuf::new();
    for file in MODEL_FILES {
        let path = api
            .get(file)
            .with_context(|| format!("downloading {file} from {repo}"))?;
        dir = path
            .parent()
            .context("cached file without a directory")?
            .into();
    }
    Ok(dir)
}

fn read_config<T: DeserializeOwned>(repo_dir: &Path) -> Result<T> {
    let path = repo_dir.join("config.json");
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    Ok(serde_json::from_str(&text)?)
}

/// Memory-maps the weights; candle converts each tensor to f32 as the model takes it.
fn weights(repo_dir: &Path) -> Result<VarBuilder<'static>> {
    let path = repo_dir.join("model.safetensors");
    // SAFETY: the file sits in the hf-hub cache, which nothing rewrites while the model loads.
    let vb = unsafe { VarBuilder::from_mmaped_safetensors(&[path], DType::F32, &Device::Cpu)? };
    Ok(vb)
}

/// One tensor in the dtype it is stored in, rather than converted to f32 like `weights` does.
fn stored_tensor(repo_dir: &Path, name: &str) -> Result<Tensor> {
    // SAFETY: as in `weights`.
    let file = unsafe { MmapedSafetensors::new(repo_dir.join("model.safetensors"))? };
    Ok(file.load(name, &Device::Cpu)?)
}

/// A token-embedding table kept in its stored dtype: for f16/bf16 checkpoints that halves its
/// memory. Only the rows looked up become f32.
struct TokenEmbeddings(Tensor);

impl TokenEmbeddings {
    fn load(repo_dir: &Path, name: &str) -> Result<Self> {
        Ok(Self(stored_tensor(repo_dir, name)?))
    }

    /// `(batch, seq)` token ids to `(batch, seq, hidden)` f32 embeddings.
    fn forward(&self, ids: &Tensor) -> Result<Tensor> {
        let (batch, seq) = ids.dims2()?;
        let rows = self.0.index_select(&ids.flatten_all()?, 0)?;
        Ok(rows.to_dtype(DType::F32)?.reshape((batch, seq, ()))?)
    }
}

/// Loads `tokenizer.json`, padding each batch to its longest input.
fn tokenizer(repo_dir: &Path) -> Result<Tokenizer> {
    let mut tokenizer =
        Tokenizer::from_file(repo_dir.join("tokenizer.json")).map_err(anyhow::Error::msg)?;
    let mut padding = tokenizer.get_padding().cloned().unwrap_or_default();
    padding.strategy = PaddingStrategy::BatchLongest;
    tokenizer.with_padding(Some(padding));
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length: MAX_TOKENS,
            ..Default::default()
        }))
        .map_err(anyhow::Error::msg)?;
    Ok(tokenizer)
}

/// Tokenizes a batch into `(token ids, attention mask)`, both `(batch, seq)` u32 tensors.
fn encode<'s, E>(tokenizer: &Tokenizer, inputs: Vec<E>) -> Result<(Tensor, Tensor)>
where
    E: Into<EncodeInput<'s>> + Send,
{
    let encodings = tokenizer
        .encode_batch(inputs, true)
        .map_err(anyhow::Error::msg)?;
    tensors(&encodings)
}

/// Padded encodings to `(token ids, attention mask)`, both `(batch, seq)` u32 tensors.
fn tensors(encodings: &[Encoding]) -> Result<(Tensor, Tensor)> {
    let rows = |row: fn(&Encoding) -> &[u32]| -> Result<Tensor> {
        let rows = encodings
            .iter()
            .map(|encoding| Tensor::new(row(encoding), &Device::Cpu))
            .collect::<candle_core::Result<Vec<_>>>()?;
        Ok(Tensor::stack(&rows, 0)?)
    };
    Ok((rows(|e| e.get_ids())?, rows(|e| e.get_attention_mask())?))
}

/// Turns a `(batch, seq)` 0/1 mask into an additive `(batch, 1, 1, seq)` attention bias.
fn attention_bias(mask: &Tensor) -> Result<Tensor> {
    let mask = mask.to_dtype(DType::F32)?.unsqueeze(1)?.unsqueeze(1)?;
    Ok(((1.0 - mask)? * f32::MIN as f64)?)
}

/// RoPE cos/sin tables of shape `(seq_len, head_dim / 2)`. `scale` divides every frequency
/// (linear RoPE scaling); 1.0 leaves them as they are.
fn rotary_tables(
    seq_len: usize,
    head_dim: usize,
    theta: f64,
    scale: f64,
) -> Result<(Tensor, Tensor)> {
    let inv_freq: Vec<f32> = (0..head_dim)
        .step_by(2)
        .map(|i| (1.0 / theta.powf(i as f64 / head_dim as f64) / scale) as f32)
        .collect();
    let inv_freq = Tensor::from_vec(inv_freq, (1, head_dim / 2), &Device::Cpu)?;
    let positions = Tensor::arange(0u32, seq_len as u32, &Device::Cpu)?
        .to_dtype(DType::F32)?
        .reshape((seq_len, 1))?;
    let freqs = positions.matmul(&inv_freq)?;
    Ok((freqs.cos()?, freqs.sin()?))
}

/// Bidirectional multi-head attention over a fused `[q | k | v]` projection of shape
/// `(batch, seq, 3 * hidden)`, with rotary position embeddings on q and k (tables at least
/// `seq` rows long). Returns the per-token context `(batch, seq, hidden)`, before the output
/// projection.
fn self_attention(
    qkv: &Tensor,
    heads: usize,
    bias: &Tensor,
    (cos, sin): (&Tensor, &Tensor),
) -> Result<Tensor> {
    let (batch, seq, width) = qkv.dims3()?;
    let head_dim = width / 3 / heads;
    let qkv = qkv
        .reshape((batch, seq, 3, heads, head_dim))?
        .permute((2, 0, 3, 1, 4))?;
    let (cos, sin) = (&cos.narrow(0, 0, seq)?, &sin.narrow(0, 0, seq)?);
    let q = candle_nn::rotary_emb::rope(&qkv.get(0)?.contiguous()?, cos, sin)?;
    let k = candle_nn::rotary_emb::rope(&qkv.get(1)?.contiguous()?, cos, sin)?;
    let v = qkv.get(2)?.contiguous()?;
    let scores = (q.matmul(&k.t()?)? / (head_dim as f64).sqrt())?.broadcast_add(bias)?;
    let context = candle_nn::ops::softmax_last_dim(&scores)?.matmul(&v)?;
    Ok(context.transpose(1, 2)?.reshape((batch, seq, width / 3))?)
}

/// Scales each row of a `(batch, dim)` tensor to unit length.
fn unit_rows(xs: &Tensor) -> Result<Vec<Vec<f32>>> {
    let norms = xs.sqr()?.sum_keepdim(D::Minus1)?.sqrt()?;
    Ok(xs.broadcast_div(&norms)?.to_vec2()?)
}
