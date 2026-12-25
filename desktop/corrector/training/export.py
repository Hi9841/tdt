# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy==2.2.6", "safetensors==0.8.0", "tokenizers==0.23.3"]
# ///
"""Writes a fine-tuned ElectraForTokenClassification as one file for the Rust runtime.

usage: uv run --no-project export.py FOLDER OUT [--f32]

FOLDER has config.json, model.safetensors, and tokenizer.json or vocab.txt. `--f32` keeps
the matrices as f32, to see how much of a difference comes from int8.

The file, all little endian (rust/src/file.rs reads it):

    magic        8 bytes, "TDTFIX01"
    header       14 x u32: vocabulary, embedding, hidden, layers, heads, ffn, positions,
                 matrix kind (0 int8, 1 f32), longest word, unknown id, cls id, sep id,
                 bytes of the vocabulary; then the layer norm epsilon as f32
    vocabulary   the pieces in the order of their ids, each with a line feed after it
    characters   what the tokenizer does with each character, in three lists. Each list has
                 its length (u32) first.
                   dropped: (first, last)     these are taken out
                   alone:   (first, last)     each of these is a word of its own
                   mapped:  (from, a, b, c)   becomes a, b, c (0: none), before "alone"
                 A character in no list stays. Hangul syllables are not in "mapped".
    weights      word embeddings, positions (f32, with the type 0 embedding added), norm;
                 embedding projection (only when embedding != hidden);
                 for each layer: query, key, value, output, norm, ffn in, ffn out, norm;
                 classifier
                 A matrix is rows x columns i8 and then one f32 scale for each row, or f32.
                 A linear layer is its matrix and then its bias. A norm is weight and bias.
    checksum     u64, FNV-1a over the u64 words of all before it (the last one filled with 0)
"""
import argparse
import json
import struct
import sys
from pathlib import Path

import numpy as np
from safetensors.numpy import load_file
from tokenizers import BertWordPieceTokenizer, Tokenizer

LABELS = 4
HANGUL = range(0xAC00, 0xAC00 + 11172)


def load_tokenizer(folder):
    if (folder / "tokenizer.json").exists():
        return Tokenizer.from_file(str(folder / "tokenizer.json"))
    settings = folder / "tokenizer_config.json"
    settings = json.loads(settings.read_text(encoding="utf-8")) if settings.exists() else {}
    return BertWordPieceTokenizer(
        str(folder / "vocab.txt"),
        lowercase=settings.get("do_lower_case", True),
        strip_accents=settings.get("strip_accents"),
        handle_chinese_chars=settings.get("tokenize_chinese_chars", True),
    )._tokenizer


def ranges(codes):
    found = []
    for code in codes:
        if found and found[-1][1] == code - 1:
            found[-1][1] = code
        else:
            found.append([code, code])
    return found


def characters(tokenizer):
    """The three lists of the header, from what the tokenizer really does."""
    normalize = tokenizer.normalizer.normalize_str
    split = tokenizer.pre_tokenizer.pre_tokenize_str
    dropped, alone, mapped = [], [], []
    for code in range(0x110000):
        if 0xD800 <= code < 0xE000:
            continue
        char = chr(code)
        text = normalize(char)
        if not text:
            dropped.append(code)
            continue
        kept = text.strip(" ")
        if not kept:
            continue
        # The normalizer puts spaces around a Chinese character, and the pre-tokenizer
        # cuts at punctuation. Both make a word of one character.
        if len(split("a" + char)) == 2 or text[0] == " ":
            alone.append(code)
        if kept != char and code not in HANGUL:
            if len(kept) > 3 or " " in kept:
                raise SystemExit(f"U+{code:04X} becomes {kept!r}, which the file cannot say")
            mapped.append([code] + [ord(c) for c in kept.ljust(3, "\0")])
    return ranges(dropped), ranges(alone), mapped


def checksum(data):
    data += b"\0" * (-len(data) % 8)
    value = 0xCBF29CE484222325
    for word in np.frombuffer(data, "<u8").tolist():
        value = (value ^ word) * 0x100000001B3 & 0xFFFFFFFFFFFFFFFF
    return value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("folder", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--f32", action="store_true")
    args = parser.parse_args()

    config = json.loads((args.folder / "config.json").read_text(encoding="utf-8"))
    for key, wanted in (("model_type", "electra"), ("hidden_act", "gelu")):
        if config.get(key) != wanted:
            sys.exit(f"config.json: {key} is {config.get(key)!r}, not {wanted!r}")
    if config.get("position_embedding_type", "absolute") != "absolute":
        sys.exit("config.json: only absolute positions are supported")
    hidden, embedding, ffn = (config[k] for k in ("hidden_size", "embedding_size", "intermediate_size"))
    positions = config["max_position_embeddings"]

    tokenizer = load_tokenizer(args.folder)
    model = json.loads(tokenizer.to_str())["model"]
    if model["type"] != "WordPiece" or model["continuing_subword_prefix"] != "##":
        sys.exit("the tokenizer is not a BERT WordPiece tokenizer")
    vocabulary = sorted(model["vocab"], key=model["vocab"].get)
    if [model["vocab"][piece] for piece in vocabulary] != list(range(len(vocabulary))):
        sys.exit("the ids of the vocabulary have a hole")
    pieces = "".join(piece + "\n" for piece in vocabulary).encode()
    if pieces.count(b"\n") != len(vocabulary):
        sys.exit("a piece of the vocabulary has a line feed")

    tensors = load_file(args.folder / "model.safetensors")
    used = set()
    out = bytearray()

    def tensor(name, *shape):
        used.add(name)
        values = tensors[name].astype(np.float32)
        if values.shape != shape:
            sys.exit(f"{name} is {values.shape}, not {shape}")
        if not np.isfinite(values).all():
            sys.exit(f"{name} has a value that is not finite")
        return values

    def floats(values):
        out.extend(values.astype("<f4").tobytes())

    def matrix(values):
        if args.f32:
            return floats(values)
        scales = np.abs(values).max(axis=1) / 127
        scales[scales == 0] = 1
        out.extend(np.rint(values / scales[:, None]).clip(-127, 127).astype(np.int8).tobytes())
        floats(scales)

    def linear(name, inputs, outputs):
        matrix(tensor(f"{name}.weight", outputs, inputs))
        floats(tensor(f"{name}.bias", outputs))

    def norm(name, size):
        floats(tensor(f"{name}.weight", size))
        floats(tensor(f"{name}.bias", size))

    words = "electra.embeddings.word_embeddings.weight"
    # A matrix that was made larger than the vocabulary has rows that no text reaches.
    matrix(tensor(words, len(tensors[words]), embedding)[: len(vocabulary)])
    types = tensor("electra.embeddings.token_type_embeddings.weight", config["type_vocab_size"], embedding)
    floats(tensor("electra.embeddings.position_embeddings.weight", positions, embedding) + types[0])
    norm("electra.embeddings.LayerNorm", embedding)
    if embedding != hidden:
        linear("electra.embeddings_project", embedding, hidden)
    for i in range(config["num_hidden_layers"]):
        layer = f"electra.encoder.layer.{i}"
        for name in ("query", "key", "value"):
            linear(f"{layer}.attention.self.{name}", hidden, hidden)
        linear(f"{layer}.attention.output.dense", hidden, hidden)
        norm(f"{layer}.attention.output.LayerNorm", hidden)
        linear(f"{layer}.intermediate.dense", hidden, ffn)
        linear(f"{layer}.output.dense", ffn, hidden)
        norm(f"{layer}.output.LayerNorm", hidden)
    linear("classifier", hidden, LABELS)
    if left := set(tensors) - used - {"electra.embeddings.position_ids"}:
        sys.exit(f"model.safetensors has weights that this model does not use: {sorted(left)}")

    head = bytearray(b"TDTFIX01")
    head += struct.pack(
        "<13If",
        len(vocabulary), embedding, hidden, config["num_hidden_layers"],
        config["num_attention_heads"], ffn, positions, int(args.f32),
        model["max_input_chars_per_word"],
        *(model["vocab"][piece] for piece in (model["unk_token"], "[CLS]", "[SEP]")),
        len(pieces), config["layer_norm_eps"],
    )  # fmt: skip
    head += pieces
    for rows in characters(tokenizer):
        head += struct.pack("<I", len(rows)) + np.array(rows, "<u4").tobytes()
    data = bytes(head + out)
    data += struct.pack("<Q", checksum(data))
    args.out.write_bytes(data)
    print(f"{args.out}: {len(data):,} bytes, {config['num_hidden_layers']} layers, {len(vocabulary):,} pieces")


if __name__ == "__main__":
    main()
