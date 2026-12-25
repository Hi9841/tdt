"""corpora/swaps.jsonl: for spans of real sentences, other words that could stand there (sampled from DistilRoBERTa).
usage: plausible.py N"""
import json, random, sys, torch
from transformers import AutoModelForMaskedLM, AutoTokenizer
from marks import split
R = random.Random(11); torch.manual_seed(11); torch.set_num_threads(2); torch.cuda.set_per_process_memory_fraction(.08)
N = int(sys.argv[1]); name = 'distilbert/distilroberta-base'
tok = AutoTokenizer.from_pretrained(name); model = AutoModelForMaskedLM.from_pretrained(name, dtype=torch.float16).cuda().eval()
sents = [l.strip() for l in open('corpora/spoken.txt', encoding='utf-8')][:N * 2 // 3] + [l.strip() for l in open('corpora/plain.txt', encoding='utf-8')][:N // 3]
jobs = []
for s in sents:
    w = s.split()
    if not 5 <= len(w) <= 45: continue
    for _ in range(2):
        n = R.choices([1, 2, 3], [60, 27, 13])[0]; i = R.randrange(0 if R.random() < .12 else 1, max(2, len(w) - n + 1))
        if i + n > len(w) or any(split(x)[1] for x in w[i:i + n - 1]): continue
        core, end = split(w[i + n - 1])
        jobs.append((s, i, n, ' '.join(w[:i]), core, end, ' '.join(w[i + n:])))
R.shuffle(jobs); jobs.sort(key=lambda j: len(j[0])); out = open('corpora/swaps.jsonl', 'w', encoding='utf-8', newline='\n'); kept = 0
special = torch.tensor([tok.mask_token_id] + tok.all_special_ids).cuda()
word = {i: t for t, i in tok.get_vocab().items()}
starts = torch.tensor([word[i].startswith('Ġ') and word[i][1:].isalnum() for i in range(len(word))]).cuda()
with torch.no_grad():
    for b in range(0, len(jobs), 256):
        part = jobs[b:b + 256]
        text = [(p + ' ' if p else '') + ' '.join([tok.mask_token] * n) + e + (' ' + q if q else '') for s, i, n, p, c, e, q in part]
        x = tok(text, return_tensors='pt', padding=True, truncation=True, max_length=96).to('cuda')
        ids = x.input_ids
        # One mask after the other, so that the words fit together.
        for _ in range(3):
            left = ids == tok.mask_token_id
            if not left.any(): break
            hidden = model.roberta(input_ids=ids, attention_mask=x.attention_mask).last_hidden_state
            first = left & (left.cumsum(1) == 1); rows, cols = first.nonzero(as_tuple=True)
            # Only the masked words: all positions would take 7 GB.
            l = model.lm_head(hidden[rows, cols]).float() / 1.1; l[:, ~starts] = -1e4; top = l.topk(60).values[:, -1:]; l[l < top] = -1e4
            ids[rows, cols] = torch.multinomial(l.softmax(-1), 1).squeeze(1)
        was = tok(text, padding=True, truncation=True, max_length=96, return_tensors='pt').input_ids == tok.mask_token_id
        for k, (s, i, n, *_r) in enumerate(part):
            new = [word[int(t)][1:] for t in ids[k][was[k].cuda()]]
            old = [split(x)[0] for x in s.split()[i:i + n]]
            if len(new) == n and [a.lower() for a in new] != [a.lower() for a in old] and new[-1].lower() != old[-1].lower():
                out.write(json.dumps([s, i, new]) + '\n'); kept += 1
print(len(jobs), 'jobs,', kept, 'kept')
