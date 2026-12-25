//! The network itself. Like candle's own Whisper, but the text half remembers what it worked
//! out for the words before, and the word table stays packed.

use candle_core::quantized::{GgmlDType, QTensor};
use candle_core::{Device, Module, Result, Tensor};
use candle_nn::{ops::softmax_last_dim, Conv1d, Conv1dConfig, LayerNorm};
use candle_transformers::models::whisper::Config;
use candle_transformers::quantized_nn::{layer_norm, linear, linear_no_bias, Linear};
use candle_transformers::quantized_var_builder::VarBuilder;
use std::sync::Arc;

struct Attention {
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    heads: usize,
    seen: Option<(Tensor, Tensor)>,
}

impl Attention {
    fn load(n: usize, heads: usize, vb: VarBuilder) -> Result<Self> {
        Ok(Self { q: linear(n, n, vb.pp("q_proj"))?, k: linear_no_bias(n, n, vb.pp("k_proj"))?, v: linear(n, n, vb.pp("v_proj"))?, out: linear(n, n, vb.pp("out_proj"))?, heads, seen: None })
    }

    fn split(&self, x: &Tensor) -> Result<Tensor> {
        let (b, len, n) = x.dims3()?;
        x.reshape((b, len, self.heads, n / self.heads))?.transpose(1, 2)?.contiguous()
    }

    fn keys(&self, x: &Tensor) -> Result<(Tensor, Tensor)> {
        Ok((self.split(&self.k.forward(x)?)?, self.split(&self.v.forward(x)?)?))
    }

    fn look(&self, x: &Tensor, k: &Tensor, v: &Tensor, mask: Option<&Tensor>) -> Result<Tensor> {
        let q = self.split(&self.q.forward(x)?)?;
        let scale = (q.dim(3)? as f64).powf(-0.5);
        let mut w = (q.matmul(&k.t()?)? * scale)?;
        if let Some(m) = mask {
            w = w.broadcast_add(m)?;
        }
        self.out.forward(&softmax_last_dim(&w)?.matmul(v)?.transpose(1, 2)?.flatten_from(2)?)
    }

    /// Looks at itself; with `keep`, also at everything it was given before.
    fn inward(&mut self, x: &Tensor, mask: Option<&Tensor>, keep: bool) -> Result<Tensor> {
        let (mut k, mut v) = self.keys(x)?;
        if keep {
            if let Some((a, b)) = &self.seen {
                k = Tensor::cat(&[a, &k], 2)?;
                v = Tensor::cat(&[b, &v], 2)?;
            }
            self.seen = Some((k.clone(), v.clone()));
        }
        self.look(x, &k, &v, mask)
    }

    /// Looks at the sound, which stays the same for a whole phrase.
    fn outward(&mut self, x: &Tensor, sound: &Tensor) -> Result<Tensor> {
        if self.seen.is_none() {
            self.seen = Some(self.keys(sound)?);
        }
        let (k, v) = self.seen.as_ref().unwrap();
        self.look(x, k, v, None)
    }
}

struct Block {
    own: Attention,
    own_ln: LayerNorm,
    sound: Option<(Attention, LayerNorm)>,
    up: Linear,
    down: Linear,
    ln: LayerNorm,
}

impl Block {
    fn load(n: usize, heads: usize, cross: bool, vb: VarBuilder) -> Result<Self> {
        let sound = if cross { Some((Attention::load(n, heads, vb.pp("encoder_attn"))?, layer_norm(n, 1e-5, vb.pp("encoder_attn_layer_norm"))?)) } else { None };
        Ok(Self {
            own: Attention::load(n, heads, vb.pp("self_attn"))?,
            own_ln: layer_norm(n, 1e-5, vb.pp("self_attn_layer_norm"))?,
            sound,
            up: linear(n, n * 4, vb.pp("fc1"))?,
            down: linear(n * 4, n, vb.pp("fc2"))?,
            ln: layer_norm(n, 1e-5, vb.pp("final_layer_norm"))?,
        })
    }

    fn forward(&mut self, x: &Tensor, sound: Option<&Tensor>, mask: Option<&Tensor>) -> Result<Tensor> {
        let mut x = (x + self.own.inward(&self.own_ln.forward(x)?, mask, sound.is_some())?)?;
        if let (Some((a, ln)), Some(s)) = (&mut self.sound, sound) {
            x = (&x + a.outward(&ln.forward(&x)?, s)?)?;
        }
        &x + self.down.forward(&self.up.forward(&self.ln.forward(&x)?)?.gelu()?)?
    }

    fn forget(&mut self) {
        self.own.seen = None;
        if let Some((a, _)) = &mut self.sound {
            a.seen = None;
        }
    }
}

/// Every word piece's vector, still packed eight bits to the number.
struct Words {
    table: Arc<QTensor>,
    out: candle_core::quantized::QMatMul,
}

impl Words {
    fn rows(&self, t: &[u32]) -> Result<Tensor> {
        let n = self.table.shape().dims2()?.1;
        let data = self.table.data()?;
        let mut v = Vec::with_capacity(t.len() * n);
        for t in t {
            // 32 numbers share one scale, a half-size float before them.
            let row = n / 32 * 34;
            for b in data[*t as usize * row..][..row].chunks_exact(34) {
                let s = half::f16::from_le_bytes([b[0], b[1]]).to_f32();
                v.extend(b[2..].iter().map(|x| *x as i8 as f32 * s));
            }
        }
        Tensor::from_vec(v, (1, t.len(), n), &Device::Cpu)
    }
}

pub struct Net {
    conv1: Conv1d,
    conv2: Conv1d,
    enc_pos: Tensor,
    enc: Vec<Block>,
    enc_ln: LayerNorm,
    words: Words,
    dec_pos: Tensor,
    dec: Vec<Block>,
    dec_ln: LayerNorm,
    sound: Option<Tensor>,
    at: usize,
}

fn conv(a: usize, b: usize, stride: usize, vb: VarBuilder) -> Result<Conv1d> {
    let c = Conv1dConfig { padding: 1, stride, ..Default::default() };
    Ok(Conv1d::new(vb.get((b, a, 3), "weight")?.dequantize(vb.device())?, Some(vb.get(b, "bias")?.dequantize(vb.device())?), c))
}

fn waves(len: usize, n: usize) -> Result<Tensor> {
    let step = 10000f32.ln() / (n / 2 - 1) as f32;
    let v = (0..len).flat_map(|t| (0..n).map(move |i| { let a = t as f32 * (-step * (i % (n / 2)) as f32).exp(); if i < n / 2 { a.sin() } else { a.cos() } })).collect::<Vec<f32>>();
    Tensor::from_vec(v, (len, n), &Device::Cpu)
}

impl Net {
    pub fn load(vb: &VarBuilder, c: &Config) -> Result<Self> {
        let (e, d, n) = (vb.pp("model.encoder"), vb.pp("model.decoder"), c.d_model);
        let table = d.get((c.vocab_size, n), "embed_tokens.weight")?;
        if table.dtype() != GgmlDType::Q8_0 {
            candle_core::bail!("the word table is packed in another way");
        }
        Ok(Net {
            conv1: conv(c.num_mel_bins, n, 1, e.pp("conv1"))?,
            conv2: conv(n, n, 2, e.pp("conv2"))?,
            enc_pos: waves(c.max_source_positions, n)?,
            enc: (0..c.encoder_layers).map(|i| Block::load(n, c.encoder_attention_heads, false, e.pp(format!("layers.{i}")))).collect::<Result<_>>()?,
            enc_ln: layer_norm(n, 1e-5, e.pp("layer_norm"))?,
            words: Words { out: candle_core::quantized::QMatMul::from_arc(table.clone())?, table },
            dec_pos: d.get((c.max_target_positions, n), "embed_positions.weight")?.dequantize(&Device::Cpu)?,
            dec: (0..c.decoder_layers).map(|i| Block::load(n, c.decoder_attention_heads, true, d.pp(format!("layers.{i}")))).collect::<Result<_>>()?,
            dec_ln: layer_norm(n, 1e-5, d.pp("layer_norm"))?,
            sound: None,
            at: 0,
        })
    }

    /// Takes in a new phrase and forgets the one before.
    pub fn listen(&mut self, mel: &Tensor) -> Result<()> {
        let x = self.conv2.forward(&self.conv1.forward(mel)?.gelu()?)?.gelu()?.transpose(1, 2)?.contiguous()?;
        let mut x = x.broadcast_add(&self.enc_pos.narrow(0, 0, x.dim(1)?)?)?;
        for b in &mut self.enc {
            x = b.forward(&x, None, None)?;
        }
        self.sound = Some(self.enc_ln.forward(&x)?);
        self.at = 0;
        self.dec.iter_mut().for_each(Block::forget);
        Ok(())
    }

    /// Adds word pieces and says how likely each possible next one is.
    pub fn next(&mut self, new: &[u32]) -> Result<Vec<f32>> {
        let n = new.len();
        let mut x = self.words.rows(new)?.broadcast_add(&self.dec_pos.narrow(0, self.at, n)?)?;
        // Nothing may look at what comes after it.
        let mask = if n > 1 {
            let all = self.at + n;
            let v = (0..n).flat_map(|i| (0..all).map(move |j| if j > all - n + i { f32::NEG_INFINITY } else { 0.0 })).collect::<Vec<f32>>();
            Some(Tensor::from_vec(v, (n, all), &Device::Cpu)?)
        } else {
            None
        };
        for b in &mut self.dec {
            x = b.forward(&x, self.sound.as_ref(), mask.as_ref())?;
        }
        self.at += n;
        self.words.out.forward(&self.dec_ln.forward(&x.narrow(1, n - 1, 1)?)?)?.flatten_all()?.to_vec1()
    }
}
