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

Inference in `src/kernel.rs` uses hand-written AVX2 on `x86_64` and NEON on `aarch64` with a portable scalar fallback; every target produces the exact same integer sums.

## Threshold and accuracy

TDT applies a correction only when the lowest probability among non-`Keep` marks is at least `0.98` (`desktop/src/stt/corrections.rs`). A missed correction costs little; a wrong one loses what the user said.

| Set | Exact fix | Harmed | False positive |
|---|---|---|---|
| Locked `people.txt` (300 corrections + 300 plain) | 51.7% | 4.3% | 0.33% (1/300) |
| Locked `adversarial.txt` (250 hard + 250 traps) | 38.4% | 4.8% | 4.40% (11/250) |
| Unseen real sentences (60,000, Taskmaster/Common Voice) | — | — | 0.025% (15/60,000; 6 are real corrections) |
| Owner's saved takes (162) | — | — | 0.000% (0/162) |

At `0.98`, Rust int8 inference matches Python f32 (`training/train.py`) on the written benchmark lines with only borderline threshold flips.

## Training and export

Scripts and datasets live under [`training/`](training/):

1. `corpora.py` and `plausible.py` prepare clean real sentences and context-fit word swaps from openly licensed sources (Disfl-QA, Taskmaster, Common Voice).
2. `train.py` fine-tunes a teacher (`google/electra-base-discriminator`) and distills the small student (`google/electra-small-discriminator`).
3. `evaluate.py` and `quiet.py` score the exact output text on the locked sets (`training/data/locked/`, SHA-256 pinned in `SHA256`) and unseen corpora.
4. `export.py` writes the `TDTFIX01` int8 binary consumed by `Corrector::from_bytes`.

See [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md) for base model and dataset licenses.
