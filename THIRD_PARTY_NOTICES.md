# Third-party notices

TDT bundles or downloads components maintained by other projects. Their
licenses remain applicable to those components.

- Cohere Transcribe 2 Q8_0 GGUF (Apache-2.0), quantized by Glimpse Dictation.
  Model weights: https://huggingface.co/Glimpse-Dictation/Cohere-Transcribe-2.0-gguf.
- NVIDIA Parakeet Unified English 0.6B, in ggml's Q8_0 GGUF format from
  https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf
  (base model https://huggingface.co/nvidia/parakeet-unified-en-0.6b).
  Licensed by NVIDIA Corporation under the NVIDIA Open Model License:
  https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/
  Downloaded on demand into `%LOCALAPPDATA%\TDT\models\parakeet-unified-en-gguf\`.
- NVIDIA Parakeet TDT 0.6B v3. TDT downloads either the
  [original checkpoint](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)
  or [handy-computer's Q8_0 GGUF](https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf)
  when you select that model.
- [Trit](https://github.com/Hi9841/trit) speech engine (MIT). See the license below.
- [Rune](https://github.com/anomalyco/rune) desktop UI (MIT). See the license below.
- See the upstream package metadata for CPAL and other Rust crates listed in
  `desktop/Cargo.lock`.

Older components (Parakeet Redux on desktop, Photon, Sherpa-ONNX, the ONNX Parakeet Unified 0.6B, ONNX Parakeet TDT 0.6B v3, Parakeet Ultra, Moonshine, SenseVoice, Whisper)
are no longer used or offered in Settings. Files already on disk are left in place.

## Trit

MIT License

Copyright (c) 2026 Hi9841

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Rune

MIT License

Copyright (c) 2026 Anomaly

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
