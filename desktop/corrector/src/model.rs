//! ELECTRA with a token classifier: `ElectraForTokenClassification` of transformers.

use std::mem;

use crate::file::Reader;
use crate::math::{add, gelu, multiply, pack, softmax, Kind, Linear, Norm, Table, Work, PANEL};
use crate::tokenizer::Tokenizer;

/// The marks.
pub const LABELS: usize = 4;

#[derive(Debug)]
pub struct Model {
    /// The size of an embedding.
    embedding: usize,
    /// The most tokens, with the first and the last one.
    pub positions: usize,
    cls: u32,
    sep: u32,
    heads: usize,
    words: Table,
    places: Vec<f32>,
    norm: Norm,
    project: Option<Linear>,
    layers: Vec<Layer>,
    classifier: Linear,
}

#[derive(Debug)]
struct Layer {
    query: Linear,
    key: Linear,
    value: Linear,
    output: Linear,
    attention_norm: Norm,
    ffn_in: Linear,
    ffn_out: Linear,
    ffn_norm: Norm,
}

/// Reads a whole model file.
pub fn read(file: &[u8]) -> Result<(Tokenizer, Model), String> {
    let mut file = Reader::new(file)?;
    let file = &mut file;
    let vocabulary = file.size("vocabulary", 1..=1 << 20)?;
    let embedding = file.size("embedding", 1..=1 << 13)?;
    let hidden = file.size("hidden", 1..=1 << 13)?;
    let layers = file.size("layers", 1..=64)?;
    let heads = file.size("heads", 1..=64)?;
    let ffn = file.size("ffn", 1..=1 << 14)?;
    let positions = file.size("positions", 8..=1 << 12)?;
    let kind = match file.size("matrix kind", 0..=1)? {
        0 => Kind::Int8,
        _ => Kind::F32,
    };
    let longest = file.size("longest word", 1..=1 << 12)?;
    let last = vocabulary as u32 - 1;
    let [unknown, cls, sep] = [
        file.size("unknown id", 0..=last)?,
        file.size("cls id", 0..=last)?,
        file.size("sep id", 0..=last)?,
    ]
    .map(|id| id as u32);
    let bytes = file.size("vocabulary bytes", 1..=1 << 28)?;
    let epsilon = file.floats(1)?[0];
    if hidden % heads != 0 {
        return Err(format!(
            "the model file has {heads} heads for {hidden} values"
        ));
    }
    let tokenizer = Tokenizer::read(file, vocabulary, bytes, longest, unknown)?;
    let model = Model {
        embedding,
        positions,
        cls,
        sep,
        heads,
        words: Table::read(file, vocabulary, embedding, kind)?,
        places: file.floats(positions * embedding)?,
        norm: Norm::read(file, embedding, epsilon)?,
        project: (embedding != hidden)
            .then(|| Linear::read(file, embedding, hidden, kind))
            .transpose()?,
        layers: (0..layers)
            .map(|_| {
                Ok(Layer {
                    query: Linear::read(file, hidden, hidden, kind)?,
                    key: Linear::read(file, hidden, hidden, kind)?,
                    value: Linear::read(file, hidden, hidden, kind)?,
                    output: Linear::read(file, hidden, hidden, kind)?,
                    attention_norm: Norm::read(file, hidden, epsilon)?,
                    ffn_in: Linear::read(file, hidden, ffn, kind)?,
                    ffn_out: Linear::read(file, ffn, hidden, kind)?,
                    ffn_norm: Norm::read(file, hidden, epsilon)?,
                })
            })
            .collect::<Result<_, String>>()?,
        classifier: Linear::read(file, hidden, LABELS, kind)?,
    };
    file.end()?;
    Ok((tokenizer, model))
}

impl Model {
    /// The probabilities of the marks for each of `tokens`, which are at most
    /// `positions - 2`: this adds the first and the last token.
    pub fn run(&self, tokens: &[u32]) -> Vec<[f32; LABELS]> {
        let count = tokens.len() + 2;
        let ids = [&[self.cls], tokens, &[self.sep]].concat();
        let mut x = vec![0.0; count * self.embedding];
        for ((x, &id), place) in x
            .chunks_exact_mut(self.embedding)
            .zip(&ids)
            .zip(self.places.chunks_exact(self.embedding))
        {
            self.words.row(id as usize, x);
            add(x, place);
        }
        self.norm.apply(&mut x);
        let work = &mut Work::default();
        let mut y = Vec::new();
        if let Some(project) = &self.project {
            project.apply(&x, &mut y, work);
            mem::swap(&mut x, &mut y);
        }
        let mut attention = Attention::default();
        let mut inner = Vec::new();
        for layer in &self.layers {
            attention.run(layer, &x, count, self.heads, work);
            layer.output.apply(&attention.mixed, &mut y, work);
            add(&mut x, &y);
            layer.attention_norm.apply(&mut x);
            layer.ffn_in.apply(&x, &mut inner, work);
            gelu(&mut inner);
            layer.ffn_out.apply(&inner, &mut y, work);
            add(&mut x, &y);
            layer.ffn_norm.apply(&mut x);
        }
        self.classifier.apply(&x, &mut y, work);
        let mut out = y.as_chunks().0[1..count - 1].to_vec();
        for scores in &mut out {
            softmax(scores);
        }
        out
    }
}

/// Self-attention before its output layer, with memory that is kept between layers.
#[derive(Default)]
struct Attention {
    query: Vec<f32>,
    key: Vec<f32>,
    value: Vec<f32>,
    /// The queries of one head.
    head: Vec<f32>,
    /// The keys, then the values, of one head.
    packed: Vec<[f32; PANEL]>,
    /// How much each token takes from each token, for one head.
    shares: Vec<f32>,
    /// The result for one head.
    part: Vec<f32>,
    /// The result for all heads.
    mixed: Vec<f32>,
}

impl Attention {
    fn run(&mut self, layer: &Layer, x: &[f32], count: usize, heads: usize, work: &mut Work) {
        let hidden = x.len() / count;
        let size = hidden / heads;
        let scale = 1.0 / (size as f32).sqrt();
        for (linear, out) in [
            (&layer.query, &mut self.query),
            (&layer.key, &mut self.key),
            (&layer.value, &mut self.value),
        ] {
            linear.apply(x, out, work);
        }
        self.head.resize(count * size, 0.0);
        self.part.resize(count * size, 0.0);
        self.shares.resize(count * count, 0.0);
        self.mixed.resize(x.len(), 0.0);
        for first in (0..hidden).step_by(size) {
            for (head, query) in self
                .head
                .chunks_exact_mut(size)
                .zip(self.query.chunks_exact(hidden))
            {
                for (head, query) in head.iter_mut().zip(&query[first..]) {
                    *head = query * scale;
                }
            }
            pack(size, count, &mut self.packed, |i, token| {
                self.key[token * hidden + first + i]
            });
            multiply(&self.head, size, &self.packed, count, &mut self.shares);
            for row in self.shares.chunks_exact_mut(count) {
                softmax(row);
            }
            pack(count, size, &mut self.packed, |token, i| {
                self.value[token * hidden + first + i]
            });
            multiply(&self.shares, count, &self.packed, size, &mut self.part);
            for (mixed, part) in self
                .mixed
                .chunks_exact_mut(hidden)
                .zip(self.part.chunks_exact(size))
            {
                mixed[first..first + size].copy_from_slice(part);
            }
        }
    }
}
