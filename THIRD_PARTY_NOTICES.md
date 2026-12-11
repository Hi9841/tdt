# Third-party notices

TDT bundles or downloads components maintained by other projects. Their
licenses remain applicable to those components.

- Cohere Transcribe 2 Q8_0 GGUF (Apache-2.0), quantized by CrispStrobe.
  Model weights: https://huggingface.co/cstr/cohere-transcribe-2.0-GGUF.
- CrispASR v0.8.59 (MIT), downloaded with Cohere Transcribe 2.
  The release archive includes its license and third-party notices.
  Source and release: https://github.com/CrispStrobe/CrispASR/releases/tag/v0.8.59.
- NVIDIA Parakeet Unified English 0.6B, in ggml's Q8_0 GGUF format from
  https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf
  (base model https://huggingface.co/nvidia/parakeet-unified-en-0.6b).
  Licensed by NVIDIA Corporation under the NVIDIA Open Model License:
  https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/
  Downloaded on demand into `%LOCALAPPDATA%\TDT\models\parakeet-unified-en-gguf\`.
- TDT speech engine: TDT's own Rust implementation of the Parakeet TDT
  network. Its structure follows the Hugging Face Transformers Parakeet
  implementation (Apache-2.0, https://github.com/huggingface/transformers).
- GPUI, CPAL, and Rust crates: each crate's license is recorded in Cargo's
  lockfile and upstream package metadata. See `desktop/Cargo.toml` and
  https://crates.io/

Older components (Parakeet Redux on desktop, Photon, Sherpa-ONNX, the ONNX Parakeet Unified 0.6B, Parakeet TDT 0.6B v3, Parakeet Ultra, Moonshine, SenseVoice, Whisper)
are no longer used or offered in Settings. Files already on disk are left in place.
