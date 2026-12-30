# Trit in TDT

The Windows app links the Rust crate in this directory. It was imported
from [Trit 0.30.5](https://github.com/Hi9841/trit/tree/96f407cfccf29754efb454ac97d1c1d698b1e990)
at commit `96f407cfccf29754efb454ac97d1c1d698b1e990`. The source, licenses,
CUDA regeneration tool and Cargo files are included. The upstream FFI
workspace member is omitted. The repository's top-level `trit/` remains
available for the earlier safetensors benchmarks.

## Local changes

- Cohere V2 builds the SentencePiece dictionary already used by Canary.
  The CPU uses greedy decoding with per-token scoring when a dictionary
  is present. The CUDA and wgpu decoders score start and continuation
  tokens on the device. A high bit on the chosen token tells the host
  whether a bonus changed the winner. The host applies spelling and
  word-boundary rules using the same trie.
- Parakeet checks the GPU greedy result for possible dictionary matches.
  Unambiguous spelling changes reuse the tokens and frame indices. For
  acoustic checks CUDA copies the existing projected frames and loads
  only the CPU decoder head. Other GPU paths can still re-encode.
  These features remain available to native callers. The desktop now
  formats all dictionary entries after transcription.
- `Trit::uses_gpu()` reports the execution path selected at load. The
  desktop benchmark also checks stderr for fallback messages.
- CUDA's C2DecArgs and its Rust counterpart must change together. The
  bundled PTX and sm_80 / sm_120 binaries were rebuilt with Clang 22.1.8
  and ptxas 12.9.86. To regenerate them from this folder, run
  `uv run --no-project python tools/cuda_ptx.py --ptxas <path-to-ptxas>`.
  Verify them with `uv run --no-project python tools/cuda_ptx.py --check`.
  End users need an NVIDIA driver, no CUDA toolkit.

## Verification

Run `cargo test --release --lib gpu_dictionary` here. Build TDT from
`desktop/` with `forge build --release --locked --bin TDT --bin bench-asr`.
See [the speech benchmark](../../bench/README.md) for audio tests.
