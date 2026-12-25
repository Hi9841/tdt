# Self-correction model (`corrector`)

TDT's built-in model that drops self-corrections from dictated text:

> "Let's meet on Friday, no wait, Thursday at 3 PM." -> "Let's meet on Thursday at 3 PM."

## How it works

The model is a distilled ELECTRA-small token classifier (`desktop/assets/corrector.bin`, 14.3 MB, int8 weights, zero external dependencies). For each word it predicts one of four marks defined in [`training/SPEC.md`](training/SPEC.md):

- `Keep` — the word stays as it is.
- `Old` (`[ ]`) — words the speaker took back.
- `Cut` (`{ }`) — correction signals ("no wait", "I mean", "scratch that") and repeated words.
- `New` (`< >`) — words that replace the `Old` span.

A deterministic decoder (`src/decode.rs`) finds the highest-scoring valid mark sequence, and `src/result.rs` builds the output text from those marks. Because the model never generates text, the output can only contain words the speaker actually said.

Inference in `src/kernel.rs` packs weights into `[N/16][K/4][16][4]` panels and dynamically quantizes activations per row to `u8`, running hand-written AVX-512VNNI, AVX-VNNI, and AVX2 kernels on `x86_64`, NEON on `aarch64`, and a portable scalar fallback, parallelized across a persistent spin-team pool (`src/team.rs`). Every target and thread count produces bit-for-bit identical outputs.

## Threshold and accuracy

TDT applies a correction only when the lowest probability among non-`Keep` marks is at least `0.997` (`desktop/src/stt/corrections.rs`). A missed correction costs little; a wrong one loses what the user said.

| Set | Exact fix | Harmed | False positive |
|---|---|---|---|
| Locked `people.txt` (300 corrections + 300 plain) | 57.7% | 5.0% | 0.33% (1/300) |
| Locked `adversarial.txt` (250 hard + 250 traps) | 48.0% | 4.8% | 4.00% (10/250) |
| Unseen real sentences (182,335, Taskmaster/Common Voice) | — | — | 0.0252% (46/182,335; mostly real corrections) |
| Owner's saved takes (162) | — | — | 0.000% (0/162) |

On an AMD Ryzen 9 7950X3D (8 threads, AVX-512VNNI, steady-state `corrector-check time`): 17 tokens `0.45 ms` p50, 36 tokens `0.67 ms` p50, 74 tokens `1.20 ms` p50, 147 tokens `2.70 ms` p50.

## Training and export

Scripts and datasets live under [`training/`](training/):

1. `corpora.py` and `plausible.py` prepare clean real sentences and context-fit word swaps from openly licensed sources (Disfl-QA, Taskmaster, Common Voice).
2. `train.py` fine-tunes a teacher (`google/electra-base-discriminator`) and distills the small student (`google/electra-small-discriminator`).
3. `evaluate.py` and `quiet.py` score the exact output text on the locked sets (`training/data/locked/`, SHA-256 pinned in `SHA256`) and unseen corpora.
4. `export.py` writes the `TDTFIX01` int8 binary consumed by `Corrector::from_bytes`.

See [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md) for base model and dataset licenses.
