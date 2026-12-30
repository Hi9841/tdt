# Third-party notices

## Cohere Transcribe 2.0 Nano

[Original weights](https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano) under Apache-2.0. TDT downloads the selected [handy-computer GGUF](https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf) on request.

## Parakeet Redux (speech model)

- Source: https://huggingface.co/moondream/parakeet-redux
- Authors: Moondream (M87 Labs), based on NVIDIA Parakeet TDT 0.6B v3.
- License: CC-BY-4.0. TDT downloads the unmodified weights on first run and does not redistribute them.

## Trit (speech engine)

- Source: https://github.com/Hi9841/trit
- License: [MIT](../desktop/vendor/trit/LICENSE). Built from source into `libtdt_engine.so`, with mimalloc (MIT) and the Rust crates that Trit's `THIRD_PARTY_NOTICES.md` lists.

## Voz (speech model and SDK)

- Source: https://github.com/Desert-Ant-Labs/desert-ant-core (`ai.desertant:voz`), weights at https://huggingface.co/desert-ant-labs/voz
- Authors: Desert Ant Labs.
- License: Desert Ant Labs Source-Available License (https://license.desertant.com/1.0). Free for most apps; at scale it needs a commercial license (licensing@desertant.com). The SDK downloads the weights when the user picks Voz.
- The SDK brings LiteRT (Apache-2.0) as `libLiteRt.so` and `libLiteRtClGlAccelerator.so`.
