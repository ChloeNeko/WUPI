# Teaching the Interpreter

Three steps, each optional, each building on the last. Every session already logs every interpreter call in full (`C:\WUPI\logs`), so the material collects itself as you play.

## 1. Export

```
node engine/train/export.mjs
```

Pulls every interpreter turn in the current shape out of the logs into `data/turns.jsonl`.

## 2. Label

```
node engine/train/label.mjs --limit 50
```

A stronger online model (the one set in Settings > API) reads each turn with the same instructions and schema. Writes `data/labeled.jsonl` and `data/review.md` (every turn where it and the local model disagree). It's stoppable and picks up where it left off. A turn is about 2,500 tokens in and 60 out, so a cheap model labels a few thousand turns for a few dollars.

## 3a. Bank (cheap, works right away)

```
node engine/train/bank.mjs            (preview only)
node engine/train/bank.mjs --install
```

Skim `review.md` first: the online model can be wrong too. Installing adds the turns the local model got wrong to `%APPDATA%\wupi\ai\examples\interpreter.jsonl`. Before each new turn, the interpreter sees the two most alike ones as worked examples. WUPI rereads the file whenever it changes.

## 3b. Train (later, once there are a few thousand turns)

`train.py` trains a small adapter (LoRA) on the labeled turns. It has to be made for the exact model WUPI runs (Fenrir X 26B A4B, `Vortex5/Fenrir-X-26B-A4B`), and training a 26B model needs about 24 GB of GPU memory, so it's meant for a rented cloud GPU (an hour or so). Convert it with llama.cpp's `convert_lora_to_gguf.py` and put `interpreter-lora.gguf` in `models/`. WUPI loads it on start for interpreter requests only. If it fails to load, WUPI starts without it and the session log says so.

`gguf_name.py` prints what any GGUF was made from.
