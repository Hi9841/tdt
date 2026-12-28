//! ELECTRA with a token classifier: `ElectraForTokenClassification` of transformers.

use std::cell::UnsafeCell;
use std::mem;
use std::sync::Mutex;

use crate::file::Reader;
use crate::math::{add, gelu, multiply, pack, softmax, Kind, Linear, Norm, Table, Work, PANEL};
use crate::team::{default_threads, Team};
use crate::tokenizer::Tokenizer;

/// The marks.
pub const LABELS: usize = 4;

/// Raw pointer wrapper for disjoint element writes across a barriered team.
#[derive(Clone, Copy)]
struct SharedPtr(*mut f32);
impl SharedPtr {
    #[inline(always)]
    fn get(self) -> *mut f32 {
        self.0
    }
}
// SAFETY: callers always partition writes into strictly disjoint element ranges per worker.
unsafe impl Send for SharedPtr {}
// SAFETY: callers always partition writes into strictly disjoint element ranges per worker.
unsafe impl Sync for SharedPtr {}

/// Per-worker persistent scratch buffers (allocated once and reused across layers and calls).
#[derive(Debug, Default)]
struct WorkerScratch {
    work: Work,
    y: Vec<f32>,
    inner: Vec<f32>,
    head: Vec<f32>,
    packed_k: Vec<[f32; PANEL]>,
    packed_v: Vec<[f32; PANEL]>,
    shares: Vec<f32>,
    part: Vec<f32>,
}

/// UnsafeCell wrapper so worker `tid` has exclusive mutable access to `workers[tid]`.
#[derive(Debug)]
struct SyncWorkers(Vec<UnsafeCell<WorkerScratch>>);
impl SyncWorkers {
    /// # Safety
    /// Caller ensures `tid` is accessed exclusively by one thread at a time.
    #[inline(always)]
    #[allow(clippy::mut_from_ref)]
    unsafe fn get_mut(&self, tid: usize) -> &mut WorkerScratch {
        // SAFETY: caller guarantees exclusive access to index `tid`.
        unsafe { &mut *self.0[tid].get() }
    }
}
// SAFETY: inside `Team::session`, each `tid` exclusively accesses index `tid`.
unsafe impl Sync for SyncWorkers {}

/// Persistent buffers cached inside `Model` so repeat runs perform zero heap allocations.
#[derive(Debug)]
struct RunState {
    ids: Vec<u32>,
    x: Vec<f32>,
    y: Vec<f32>,
    query: Vec<f32>,
    key: Vec<f32>,
    value: Vec<f32>,
    mixed: Vec<f32>,
    workers: SyncWorkers,
}

impl RunState {
    fn new(n_threads: usize) -> Self {
        Self {
            ids: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            query: Vec::new(),
            key: Vec::new(),
            value: Vec::new(),
            mixed: Vec::new(),
            workers: SyncWorkers(
                (0..n_threads)
                    .map(|_| UnsafeCell::new(WorkerScratch::default()))
                    .collect(),
            ),
        }
    }
}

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
    team: Team,
    state: Mutex<RunState>,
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
    let team = Team::new(default_threads());
    let n_threads = team.n_threads();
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
        team,
        state: Mutex::new(RunState::new(n_threads)),
    };
    file.end()?;
    Ok((tokenizer, model))
}

/// Evenly partitions `total` items across `n` workers.
#[inline]
fn split_range(total: usize, tid: usize, n: usize) -> (usize, usize) {
    let base = total / n;
    let rem = total % n;
    let start = tid * base + tid.min(rem);
    let end = start + base + usize::from(tid < rem);
    (start, end)
}

#[inline]
fn ensure_len(v: &mut Vec<f32>, len: usize) {
    if v.len() < len {
        v.resize(len, 0.0);
    }
}

impl Model {
    /// The probabilities of the marks for each of `tokens`, which are at most
    /// `positions - 2`: this adds the first and the last token.
    pub fn run(&self, tokens: &[u32]) -> Vec<[f32; LABELS]> {
        let count = tokens.len() + 2;
        let mut st_guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *st_guard;
        st.ids.clear();
        st.ids.reserve(count);
        st.ids.push(self.cls);
        st.ids.extend_from_slice(tokens);
        st.ids.push(self.sep);

        let emb_len = count * self.embedding;
        ensure_len(&mut st.x, emb_len);
        for ((row, &id), place) in st.x[..emb_len]
            .chunks_exact_mut(self.embedding)
            .zip(&st.ids)
            .zip(self.places.chunks_exact(self.embedding))
        {
            self.words.row(id as usize, row);
            add(row, place);
        }
        self.norm.apply(&mut st.x[..emb_len]);

        let hidden = self
            .layers
            .first()
            .map_or(self.embedding, |l| l.query.outputs());
        let act_len = count * hidden;
        if let Some(project) = &self.project {
            ensure_len(&mut st.y, act_len);
            // SAFETY: single-threaded before session starts; index 0 is exclusive.
            let w0 = unsafe { &mut *st.workers.0[0].get() };
            project.apply_into(&st.x[..emb_len], &mut st.y[..act_len], &mut w0.work);
            mem::swap(&mut st.x, &mut st.y);
        }

        ensure_len(&mut st.query, act_len);
        ensure_len(&mut st.key, act_len);
        ensure_len(&mut st.value, act_len);
        ensure_len(&mut st.mixed, act_len);

        let n = self.team.n_threads();
        let heads = self.heads;
        let size = hidden / heads;
        let scale = 1.0 / (size as f32).sqrt();
        let ffn = self.layers.first().map_or(0, |l| l.ffn_in.outputs());
        let num_layers = self.layers.len();

        let RunState {
            x,
            y,
            query,
            key,
            value,
            mixed,
            workers,
            ..
        } = &mut *st;

        let workers: &SyncWorkers = &*workers;
        self.team.session(|session| {
            // Barrier 0: Row-owned Q, K, V for layer 0.
            if let Some(first_layer) = self.layers.first() {
                let x_ref = &x[..act_len];
                let q_ptr = SharedPtr(query.as_mut_ptr());
                let k_ptr = SharedPtr(key.as_mut_ptr());
                let v_ptr = SharedPtr(value.as_mut_ptr());
                session.run(|tid| {
                    let (rs, re) = split_range(count, tid, n);
                    if rs == re {
                        return;
                    }
                    let off = rs * hidden;
                    let len = (re - rs) * hidden;
                    // SAFETY: each `tid` owns `workers[tid]` and strictly disjoint row ranges.
                    unsafe {
                        let w = workers.get_mut(tid);
                        let x_slice = &x_ref[off..off + len];
                        let q_in = first_layer.query.quantize(x_slice, &mut w.work);
                        first_layer.query.apply_quantized_into(
                            &q_in,
                            x_slice,
                            std::slice::from_raw_parts_mut(q_ptr.get().add(off), len),
                        );
                        first_layer.key.apply_quantized_into(
                            &q_in,
                            x_slice,
                            std::slice::from_raw_parts_mut(k_ptr.get().add(off), len),
                        );
                        first_layer.value.apply_quantized_into(
                            &q_in,
                            x_slice,
                            std::slice::from_raw_parts_mut(v_ptr.get().add(off), len),
                        );
                    }
                });
            }

            // Each layer needs ONLY 2 barriers: (A) Attention, (B) Row-owned Fused FFN + next QKV.
            for (layer_idx, layer) in self.layers.iter().enumerate() {
                let next_layer = self.layers.get(layer_idx + 1);

                // Barrier A: Parallel attention across heads, splitting query rows when `n >= 2 * heads`.
                let q_ref = &query[..act_len];
                let k_ref = &key[..act_len];
                let v_ref = &value[..act_len];
                let mixed_ptr = SharedPtr(mixed.as_mut_ptr());
                let splits = if n >= 2 * heads && count >= 16 {
                    n / heads
                } else {
                    1
                };
                session.run(|tid| {
                    // SAFETY: each `tid` exclusively owns `workers[tid]`.
                    let w = unsafe { workers.get_mut(tid) };
                    if splits > 1 {
                        if tid >= heads * splits {
                            return;
                        }
                        let h = tid / splits;
                        let sub = tid % splits;
                        let (qs, qe) = split_range(count, sub, splits);
                        if qs < qe {
                            run_head_rows(
                                h, qs, qe, count, hidden, size, scale, q_ref, k_ref, v_ref,
                                mixed_ptr, w,
                            );
                        }
                    } else {
                        let mut h = tid;
                        while h < heads {
                            run_head_rows(
                                h, 0, count, count, hidden, size, scale, q_ref, k_ref, v_ref,
                                mixed_ptr, w,
                            );
                            h += n;
                        }
                    }
                });

                // Barrier B: Row-owned fused output -> add -> norm -> ffn_in -> gelu -> ffn_out -> add -> norm -> next QKV.
                let mixed_ref = &mixed[..act_len];
                let x_ptr = SharedPtr(x.as_mut_ptr());
                let q_ptr = SharedPtr(query.as_mut_ptr());
                let k_ptr = SharedPtr(key.as_mut_ptr());
                let v_ptr = SharedPtr(value.as_mut_ptr());
                let is_last = layer_idx + 1 == num_layers;
                let cls_out_ptr = if is_last {
                    ensure_len(y, count * LABELS);
                    SharedPtr(y.as_mut_ptr())
                } else {
                    SharedPtr(std::ptr::null_mut())
                };
                session.run(|tid| {
                    let (rs, re) = split_range(count, tid, n);
                    if rs == re {
                        return;
                    }
                    let nr = re - rs;
                    let off = rs * hidden;
                    let len = nr * hidden;
                    let ffn_len = nr * ffn;
                    // SAFETY: each `tid` owns `workers[tid]` and strictly disjoint token rows `rs..re`.
                    unsafe {
                        let w = workers.get_mut(tid);
                        ensure_len(&mut w.y, len);
                        ensure_len(&mut w.inner, ffn_len);
                        let x_rows = std::slice::from_raw_parts_mut(x_ptr.get().add(off), len);
                        let m_rows = &mixed_ref[off..off + len];
                        let y_local = &mut w.y[..len];
                        let inner_local = &mut w.inner[..ffn_len];

                        // Output proj + residual + attention norm
                        layer.output.apply_into(m_rows, y_local, &mut w.work);
                        add(x_rows, y_local);
                        layer.attention_norm.apply(x_rows);

                        // FFN-in + GELU + FFN-out + residual + FFN norm (hot in L1/L2!)
                        layer.ffn_in.apply_into(x_rows, inner_local, &mut w.work);
                        gelu(inner_local);
                        layer.ffn_out.apply_into(inner_local, y_local, &mut w.work);
                        add(x_rows, y_local);
                        layer.ffn_norm.apply(x_rows);

                        if let Some(next) = next_layer {
                            let q_in = next.query.quantize(x_rows, &mut w.work);
                            next.query.apply_quantized_into(
                                &q_in,
                                x_rows,
                                std::slice::from_raw_parts_mut(q_ptr.get().add(off), len),
                            );
                            next.key.apply_quantized_into(
                                &q_in,
                                x_rows,
                                std::slice::from_raw_parts_mut(k_ptr.get().add(off), len),
                            );
                            next.value.apply_quantized_into(
                                &q_in,
                                x_rows,
                                std::slice::from_raw_parts_mut(v_ptr.get().add(off), len),
                            );
                        } else {
                            let cls_slice = std::slice::from_raw_parts_mut(
                                cls_out_ptr.get().add(rs * LABELS),
                                nr * LABELS,
                            );
                            self.classifier.apply_into(x_rows, cls_slice, &mut w.work);
                        }
                    }
                });
            }
        });

        let mut out = y[..count * LABELS].as_chunks::<LABELS>().0[1..count - 1].to_vec();
        for scores in &mut out {
            softmax(scores);
        }
        out
    }
}

/// Computes attention for one head `h` over query rows `qs..qe`, reusing worker-local scratch
/// buffers and writing exclusively to columns `h * size .. (h + 1) * size` of rows `qs..qe`.
#[allow(clippy::too_many_arguments)]
fn run_head_rows(
    h: usize,
    qs: usize,
    qe: usize,
    count: usize,
    hidden: usize,
    size: usize,
    scale: f32,
    q_ref: &[f32],
    k_ref: &[f32],
    v_ref: &[f32],
    mixed_ptr: SharedPtr,
    w: &mut WorkerScratch,
) {
    let first = h * size;
    let qn = qe - qs;
    ensure_len(&mut w.head, qn * size);
    ensure_len(&mut w.part, qn * size);
    ensure_len(&mut w.shares, qn * count);

    let head = &mut w.head[..qn * size];
    for (local_row, token) in (qs..qe).enumerate() {
        let q_row = &q_ref[token * hidden + first..token * hidden + first + size];
        let dst = &mut head[local_row * size..(local_row + 1) * size];
        for (d, &s) in dst.iter_mut().zip(q_row) {
            *d = s * scale;
        }
    }

    pack(size, count, &mut w.packed_k, |i, token| {
        k_ref[token * hidden + first + i]
    });
    let pk_len = count.div_ceil(PANEL) * size;
    let shares = &mut w.shares[..qn * count];
    multiply(head, size, &w.packed_k[..pk_len], count, shares);
    for row in shares.chunks_exact_mut(count) {
        softmax(row);
    }

    pack(count, size, &mut w.packed_v, |token, i| {
        v_ref[token * hidden + first + i]
    });
    let pv_len = size.div_ceil(PANEL) * count;
    let part = &mut w.part[..qn * size];
    multiply(shares, count, &w.packed_v[..pv_len], size, part);

    // SAFETY: each worker handles a strictly disjoint `(qs..qe) x (first..first + size)` block,
    // writing only individual row slices `token * hidden + first .. + size`.
    unsafe {
        let mp = mixed_ptr.get();
        for (local_row, token) in (qs..qe).enumerate() {
            let dst = std::slice::from_raw_parts_mut(mp.add(token * hidden + first), size);
            dst.copy_from_slice(&part[local_row * size..(local_row + 1) * size]);
        }
    }
}
