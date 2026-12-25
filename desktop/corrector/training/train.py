"""Trains the correction model.  usage: train.py OUT [--base NAME] [--epochs N] [--lr X] [--from DIR] [--seed N]"""
import argparse, glob, json, os, random, re, time, zlib
import torch
from transformers import AutoModelForTokenClassification, AutoTokenizer, get_cosine_schedule_with_warmup
import synth
from marks import KEEP, parse, result
from evaluate import evaluate, show

p = argparse.ArgumentParser(); p.add_argument('out'); p.add_argument('--base', default='google/electra-small-discriminator')
p.add_argument('--epochs', type=int, default=8); p.add_argument('--lr', type=float, default=1.5e-4); p.add_argument('--seed', type=int, default=1)
p.add_argument('--batch', type=int, default=64); p.add_argument('--real', type=int, default=24000); p.add_argument('--made', type=int, default=16000)
p.add_argument("--memory", type=float, default=.2); p.add_argument('--keep', type=float, default=1.0, help='weight of the words to keep: above 1 gives fewer wrong corrections')
p.add_argument('--teacher', help='a trained model whose probabilities this one learns'); p.add_argument('--heat', type=float, default=1.5)
p.add_argument('--start', help='go on from this trained model')
a = p.parse_args()
torch.set_num_threads(2); torch.cuda.set_per_process_memory_fraction(a.memory); torch.manual_seed(a.seed); R = synth.R; R.seed(a.seed)
DEV = 10  # 1 of 10 written lines is for the choice of the model, and never for training
is_dev = lambda line: zlib.crc32(line.strip().lower().encode()) % DEV == 0

lines = [l.strip() for f in sorted(glob.glob('data/written/*.txt')) for l in open(f, encoding='utf-8') if l.strip()]
written = [parse(l) for l in lines if not is_dev(l)]; dev = [parse(l) for l in lines if is_dev(l)]
signals = synth.signals_of(written)
known = {tuple(synth.norm(w) for w in s.split()) for s in signals}
disfl = synth.disfl('train', known); disfl_dev = synth.disfl('dev', known)
signals = type(signals)({s: c for s, c in signals.items() if c > 1 or len(s.split()) <= 3})
# A real sentence with one of the common signals can hold a real correction that nobody marked.
doubt = re.compile(r"\b(no wait|i mean|scratch that|actually no|or rather|make that|sorry i|sorry no|wait no|no make|no actually)\b")
sents = [l.strip() for f in ('spoken', 'plain') for l in open(f'corpora/{f}.txt', encoding='utf-8')]
sents = [s for s in sents if not doubt.search(re.sub(r'[^a-z ]', '', s.lower()))]; R.shuffle(sents)
swaps = [json.loads(l) for l in open('corpora/swaps.jsonl', encoding='utf-8')] if os.path.exists('corpora/swaps.jsonl') else []
maker = synth.Synth(sents[:40000], signals)
print(f'{len(written)} written, {len(dev)} dev, {len(disfl)} disfl, {len(signals)} signals, {len(sents)} real, {len(swaps)} swaps', flush=True)

tok = AutoTokenizer.from_pretrained(a.base)
model = AutoModelForTokenClassification.from_pretrained(a.start or a.base, num_labels=4).cuda()
teacher = AutoModelForTokenClassification.from_pretrained(a.teacher).cuda().eval() if a.teacher else None


def epoch():
    rows = [r for r in written for _ in range(2)] + disfl
    rows += [(w, [KEEP] * len(w)) for w in (result(*r).split() for r in written if any(r[1])) if w and R.random() < .7]
    rows += [(s.split(), [KEEP] * len(s.split())) for s in R.sample(sents, a.real)]
    made = 0
    while made < a.made:
        row = maker.swap(*R.choice(swaps)) if swaps else maker.make(R.choice(sents))
        if row: rows.append(row); made += 1
    R.shuffle(rows)
    return [synth.rough(synth.beside(r, sents)) for r in rows]


def batches(rows):
    # Similar lengths together, then a random order.
    for i in range(0, len(rows), a.batch * 50):
        part = sorted(rows[i:i + a.batch * 50], key=lambda r: len(r[0]))
        group = [part[j:j + a.batch] for j in range(0, len(part), a.batch)]; R.shuffle(group); yield from group


def encode(rows):
    x = tok([r[0] for r in rows], is_split_into_words=True, truncation=True, max_length=192, padding=True, return_tensors='pt')
    y = torch.full(x.input_ids.shape, -100)
    for k, (_, m) in enumerate(rows):
        last = None
        for t, w in enumerate(x.word_ids(k)):
            if w is not None and w != last: y[k, t] = m[w]
            last = w
    return x.to('cuda'), y.cuda()


opt = torch.optim.AdamW([{'params': [q for n, q in model.named_parameters() if q.dim() > 1], 'weight_decay': .01}, {'params': [q for n, q in model.named_parameters() if q.dim() < 2], 'weight_decay': 0}], lr=a.lr)
weight = torch.tensor([a.keep, 1., 1., 1.]).cuda(); best = -1; steps = None; t0 = time.time()
for e in range(a.epochs):
    rows = epoch(); model.train(); total = 0
    if steps is None:
        steps = a.epochs * (len(rows) // a.batch + 1); sched = get_cosine_schedule_with_warmup(opt, steps // 12, steps)
    for n, part in enumerate(batches(rows)):
        x, y = encode(part)
        with torch.autocast('cuda', dtype=torch.bfloat16): logits = model(**x).logits
        loss = torch.nn.functional.cross_entropy(logits.float().view(-1, 4), y.view(-1), weight=weight, ignore_index=-100, label_smoothing=.02)
        if teacher:
            with torch.no_grad(), torch.autocast('cuda', dtype=torch.bfloat16): t = teacher(**x).logits
            seen = y >= 0
            soft = torch.nn.functional.kl_div((logits.float()[seen] / a.heat).log_softmax(-1), (t.float()[seen] / a.heat).log_softmax(-1), log_target=True, reduction='none').sum(-1)
            # Most words stay: the words of corrections count for as much as all others.
            near = 1 - t.float()[seen].softmax(-1)[:, KEEP]
            loss = .3 * loss + .7 * a.heat ** 2 * (soft.mean() + (soft * near).sum() / near.sum().clamp(min=1))
        loss.backward(); torch.nn.utils.clip_grad_norm_(model.parameters(), 1.); opt.step(); sched.step(); opt.zero_grad(); total += loss.item()
    s = evaluate(model, tok, dev); d = evaluate(model, tok, disfl_dev); c = evaluate(model, tok, dev, .9)
    print(f'epoch {e + 1}: loss {total / (n + 1):.4f}, dev {show(s)} | sure {show(c)} | disfl {d['fixed']:.1%} | {time.time() - t0:.0f} s', flush=True)
    score = s['fixed'] - s['harmed'] - 2 * s['false'] + c['fixed'] - 2 * c['harmed'] - 10 * c['false']
    if score > best:
        best = score; model.save_pretrained(a.out, safe_serialization=True); tok.save_pretrained(a.out)
print('best', round(best, 4))
