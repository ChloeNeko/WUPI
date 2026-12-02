"""Trains a LoRA adapter for the interpreter on labeled turns (data/labeled.jsonl).

The adapter has to be made for the exact model WUPI runs: models/model.gguf is Fenrir X 26B A4B,
whose full weights are https://huggingface.co/Vortex5/Fenrir-X-26B-A4B (engine/train/gguf_name.py
shows this for any GGUF). Training it needs a GPU with about 24 GB or more (4 bit QLoRA of a 26B
model), so it's meant for a rented cloud GPU, not a 12 GB card. Only the attention layers are
trained: the adapter stays small and llama.cpp's converter handles it, where expert layers in a
mixture of experts model it may not.

Each example is the request exactly as WUPI sent it (instructions, worked examples, the turn),
and the online model's answer; only the answer is learned.

    pip install torch transformers peft bitsandbytes datasets accelerate
    python train.py --base Vortex5/Fenrir-X-26B-A4B --out interpreter-lora
    python <llama.cpp>/convert_lora_to_gguf.py interpreter-lora --base <the base model folder> --outfile interpreter-lora.gguf

Then put interpreter-lora.gguf in WUPI's models folder. WUPI loads it on start, only interpreter
requests use it, and if it doesn't load, WUPI starts without it and says so in the session log.
"""

import argparse
import json
from pathlib import Path

import torch
from datasets import Dataset
from peft import LoraConfig, get_peft_model, prepare_model_for_kbit_training
from transformers import AutoModelForCausalLM, AutoTokenizer, BitsAndBytesConfig, Trainer, TrainingArguments

END = "<turn|>"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="Vortex5/Fenrir-X-26B-A4B")
    ap.add_argument("--data", default=str(Path(__file__).parent / "data" / "labeled.jsonl"))
    ap.add_argument("--out", default="interpreter-lora")
    ap.add_argument("--epochs", type=float, default=2)
    ap.add_argument("--max-len", type=int, default=6144)
    a = ap.parse_args()

    rows = [json.loads(l) for l in Path(a.data).read_text(encoding="utf-8").splitlines() if l.strip()]
    if len(rows) < 200:
        print(f"Only {len(rows)} labeled turns: a few hundred at least are worth training on. Going on anyway.")

    tok = AutoTokenizer.from_pretrained(a.base)

    def encode(r):
        # The prompt as sent (it already starts with <bos>), then the right answer and the turn's end.
        prompt = tok(r["prompt"], add_special_tokens=False)["input_ids"]
        answer = tok(json.dumps(r["label"], separators=(",", ":")) + END, add_special_tokens=False)["input_ids"]
        ids = (prompt + answer)[-a.max_len :]
        keep = min(len(answer), len(ids))
        labels = [-100] * (len(ids) - keep) + ids[-keep:]
        return {"input_ids": ids, "attention_mask": [1] * len(ids), "labels": labels}

    ds = Dataset.from_list([encode(r) for r in rows]).shuffle(seed=7)

    model = AutoModelForCausalLM.from_pretrained(
        a.base,
        quantization_config=BitsAndBytesConfig(load_in_4bit=True, bnb_4bit_quant_type="nf4", bnb_4bit_compute_dtype=torch.bfloat16),
        torch_dtype=torch.bfloat16,
        device_map="auto",
    )
    model = prepare_model_for_kbit_training(model)
    model = get_peft_model(model, LoraConfig(r=16, lora_alpha=16, lora_dropout=0.05, target_modules=["q_proj", "k_proj", "v_proj", "o_proj"], task_type="CAUSAL_LM"))
    model.print_trainable_parameters()

    def collate(batch):
        n = max(len(b["input_ids"]) for b in batch)
        pad = tok.pad_token_id if tok.pad_token_id is not None else 0
        return {
            "input_ids": torch.tensor([b["input_ids"] + [pad] * (n - len(b["input_ids"])) for b in batch]),
            "attention_mask": torch.tensor([b["attention_mask"] + [0] * (n - len(b["attention_mask"])) for b in batch]),
            "labels": torch.tensor([b["labels"] + [-100] * (n - len(b["labels"])) for b in batch]),
        }

    Trainer(
        model=model,
        args=TrainingArguments(
            output_dir=a.out,
            num_train_epochs=a.epochs,
            per_device_train_batch_size=1,
            gradient_accumulation_steps=8,
            learning_rate=1e-4,
            lr_scheduler_type="cosine",
            warmup_ratio=0.05,
            bf16=True,
            logging_steps=10,
            save_strategy="no",
            gradient_checkpointing=True,
            report_to=[],
        ),
        train_dataset=ds,
        data_collator=collate,
    ).train()
    model.save_pretrained(a.out)
    tok.save_pretrained(a.out)
    print(f"Adapter saved to {a.out}. Convert it with llama.cpp's convert_lora_to_gguf.py (see the top of this file).")


if __name__ == "__main__":
    main()
