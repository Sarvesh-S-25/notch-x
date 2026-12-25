//! Whisper on the processor. The model comes as a whisper.cpp file and is rewritten once into
//! the form candle reads, with everything else it needs (word list, filters) beside it.

use crate::net::Net;
use candle_core::quantized::{ggml_file::qtensor_from_ggml, gguf_file, GgmlDType};
use candle_core::{Device, Result, Tensor};
use candle_transformers::models::whisper::{self, Config};
use candle_transformers::quantized_var_builder::VarBuilder;
use std::path::Path;

pub const RATE: usize = 16_000;
const EOT: u32 = 50257;
const SOT: u32 = 50258;
const LANGS: usize = 99;
const TRANSCRIBE: u32 = 50359;
const NO_SPEECH: u32 = 50362;
const NO_TIMES: u32 = 50363;

pub const CODES: [&str; LANGS] = [
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it", "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur", "hr",
    "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn", "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si", "km", "sn",
    "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo", "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln", "ha", "ba", "jw", "su",
];

fn bad(s: &str) -> candle_core::Error {
    candle_core::Error::Msg(s.into())
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.0.len() {
            return Err(bad("the file ends too early"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn int(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }
}

/// What stands before the numbers: sizes, filters and the word list.
struct Head {
    size: [usize; 11],
    filters: Vec<f32>,
    words: Vec<Vec<u8>>,
}

impl Head {
    fn read(b: &mut Bytes) -> Result<Head> {
        if b.int()? != 0x67676d6c {
            return Err(bad("not a speech model"));
        }
        let mut size = [0; 11];
        for s in &mut size {
            *s = b.int()?;
        }
        let n = b.int()?.checked_mul(b.int()?).filter(|n| *n < 100_000).ok_or(bad("odd filters"))?;
        let filters = b.take(n * 4)?.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        let words = (0..b.int()?.min(100_000)).map(|_| { let n = b.int()?; Ok(b.take(n)?.to_vec()) }).collect::<Result<Vec<_>>>()?;
        Ok(Head { size, filters, words })
    }
}

/// OpenAI's name for a part, in the words candle uses. None for what isn't needed.
fn renamed(n: &str) -> Option<String> {
    if n == "encoder.positional_embedding" {
        return None;
    }
    let mut n = format!("model.{n}");
    for (a, b) in [
        ("decoder.positional_embedding", "decoder.embed_positions.weight"), ("token_embedding", "embed_tokens"), ("ln_post", "layer_norm"), ("decoder.ln.", "decoder.layer_norm."), (".blocks.", ".layers."),
        (".cross_attn_ln", ".encoder_attn_layer_norm"), (".cross_attn", ".encoder_attn"), (".attn_ln", ".self_attn_layer_norm"), (".attn.", ".self_attn."), (".query", ".q_proj"), (".key", ".k_proj"),
        (".value", ".v_proj"), ("attn.out", "attn.out_proj"), (".mlp.0", ".fc1"), (".mlp.2", ".fc2"), (".mlp_ln", ".final_layer_norm"),
    ] {
        n = n.replace(a, b);
    }
    Some(n)
}

/// Rewrites a downloaded model as `to`.gguf and `to`.head.
pub fn convert(from: &Path, to: &Path) -> Result<()> {
    let all = std::fs::read(from)?;
    let mut b = Bytes(&all);
    Head::read(&mut b)?;
    std::fs::write(to.with_extension("head"), &all[..all.len() - b.0.len()])?;
    let mut parts = vec![];
    while !b.0.is_empty() {
        let (dims, name, kind) = (b.int()?, b.int()?, b.int()?);
        let mut d = (0..dims.min(4)).map(|_| b.int()).collect::<Result<Vec<_>>>()?;
        d.reverse();
        let name = String::from_utf8_lossy(b.take(name)?).into_owned();
        let kind = match kind {
            0 => GgmlDType::F32,
            1 => GgmlDType::F16,
            8 => GgmlDType::Q8_0,
            _ => return Err(bad("an unknown kind of numbers")),
        };
        let bytes = b.take(d.iter().product::<usize>() / kind.block_size() * kind.type_size())?;
        if name.ends_with("conv1.bias") || name.ends_with("conv2.bias") {
            d.retain(|n| *n != 1);
        }
        if let Some(n) = renamed(&name) {
            parts.push((n, qtensor_from_ggml(kind, bytes, d, &Device::Cpu)?));
        }
    }
    let tmp = to.with_extension("part");
    let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    gguf_file::write(&mut f, &[], &parts.iter().map(|p| (p.0.as_str(), &p.1)).collect::<Vec<_>>())?;
    std::io::Write::flush(&mut f)?;
    drop(f);
    std::fs::rename(tmp, to.with_extension("gguf"))?;
    Ok(())
}

pub struct Said {
    pub text: String,
    pub lang: usize,
    /// How sure it is, per word piece: 0 is certain, below -1 is guessing.
    pub sure: f32,
    pub silence: f32,
}

pub struct Ear {
    net: Net,
    config: Config,
    head: Head,
}

impl Ear {
    pub fn load(at: &Path) -> Result<Ear> {
        let h = std::fs::read(at.with_extension("head"))?;
        let head = Head::read(&mut Bytes(&h))?;
        let s = head.size;
        if s[0] != 51865 {
            return Err(bad("this model isn't made for many languages"));
        }
        let c = Config { vocab_size: s[0], max_source_positions: s[1], d_model: s[2], encoder_attention_heads: s[3], encoder_layers: s[4], max_target_positions: s[5], decoder_attention_heads: s[7], decoder_layers: s[8], num_mel_bins: s[9], suppress_tokens: vec![] };
        let vb = VarBuilder::from_gguf(at.with_extension("gguf"), &Device::Cpu)?;
        Ok(Ear { net: Net::load(&vb, &c)?, config: c, head })
    }

    /// Up to 30 seconds of speech as text. `room` is how much silence is imagined after it:
    /// the model was trained on 30 seconds, but listening to less is quicker.
    /// Nothing comes back if `stop` says there is something better to do.
    pub fn hear(&mut self, pcm: &[f32], lang: Option<usize>, prior: &dyn Fn(usize) -> f32, room: usize, stop: &dyn Fn() -> bool) -> Result<Option<Said>> {
        let cpu = Device::Cpu;
        let pcm = &pcm[..pcm.len().min(30 * RATE)];
        let bins = self.config.num_mel_bins;
        let mel = whisper::audio::pcm_to_mel(&self.config, pcm, &self.head.filters);
        let len = mel.len() / bins;
        let frames = ((pcm.len() / whisper::HOP_LENGTH + room * 100).div_ceil(100) * 100).clamp(100, 3000);
        let mel = Tensor::from_vec(mel, (1, bins, len), &cpu)?.narrow(2, 0, frames)?.contiguous()?;
        self.net.listen(&mel)?;
        if stop() {
            return Ok(None);
        }
        let mut out = vec![SOT];
        let first = self.net.next(&out)?;
        let p = soft(&first);
        let silence = p[NO_SPEECH as usize];
        let lang = lang.unwrap_or_else(|| {
            let at = |i: usize| p[SOT as usize + 1 + i] * prior(i);
            (0..LANGS).max_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap_or(0)
        });
        out.extend([SOT + 1 + lang as u32, TRANSCRIBE, NO_TIMES]);
        let from = out.len();
        let mut told = 1;
        let (mut sure, most) = (0.0, (pcm.len() / RATE * 8 + 12).min(200));
        while out.len() - from < most {
            if stop() {
                return Ok(None);
            }
            let mut l = self.net.next(&out[told..])?;
            told = out.len();
            // Only words: no marks of any kind, and not nothing at all.
            l[EOT as usize + 1..].fill(f32::NEG_INFINITY);
            if out.len() == from {
                l[EOT as usize] = f32::NEG_INFINITY;
                l[220] = f32::NEG_INFINITY;
            }
            let (t, _) = l.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
            sure += soft(&l)[t].max(1e-9).ln();
            if t as u32 == EOT {
                break;
            }
            if let Some(more) = stuck(&out[from..], t as u32, room < 5) {
                // Once is enough.
                out.truncate(out.len() - more);
                break;
            }
            out.push(t as u32);
        }
        let n = out.len() - from;
        let bytes: Vec<u8> = out[from..].iter().flat_map(|t| self.head.words.get(*t as usize).cloned().unwrap_or_default()).collect();
        Ok(Some(Said { text: String::from_utf8_lossy(&bytes).trim().to_string(), lang, sure: sure / (n + 1) as f32, silence }))
    }
}

fn soft(l: &[f32]) -> Vec<f32> {
    let m = l.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let e: Vec<f32> = l.iter().map(|x| (x - m).exp()).collect();
    let s: f32 = e.iter().sum();
    e.iter().map(|x| x / s).collect()
}

/// These models sometimes say the same thing over and over. How many pieces of that are too many.
/// In a first guess a long row said twice is one too; in the end somebody may have meant it.
fn stuck(out: &[u32], next: u32, guess: bool) -> Option<usize> {
    let mut v = out.to_vec();
    v.push(next);
    (1..=24).find_map(|n| {
        let times = match n { 1..=3 => 5, _ if n > 5 && guess => 2, _ => 3 };
        let same = v.len() >= n * times && (1..times).all(|k| v[v.len() - n..] == v[v.len() - n * (k + 1)..v.len() - n * k]);
        same.then_some(n * (times - 1) - 1)
    })
}

#[cfg(test)]
mod tests {
    use super::stuck;

    #[test]
    fn once_is_enough() {
        let row = |s: &str| s.bytes().map(|b| b as u32).collect::<Vec<_>>();
        let cut = |s: &str, guess| { let v = row(s); stuck(&v[..v.len() - 1], v[v.len() - 1], guess).map(|n| s[..s.len() - 1 - n].to_string()) };
        assert_eq!(cut("so my fellow, so my fellow, ", true).as_deref(), Some("so my fellow, "));
        assert_eq!(cut("so my fellow, so my fellow, ", false), None);
        assert_eq!(cut("so my fellow, so my fellow, so my fellow, ", false).as_deref(), Some("so my fellow, "));
        assert_eq!(cut("no no no", true), None);
        assert_eq!(cut("okokokokok", false).as_deref(), Some("ok"));
        assert_eq!(cut("a longer sentence without that", true), None);
    }
}
