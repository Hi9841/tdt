"""evaluate.py MODEL FILE... [--sure X] [--wrong N]: scores the RESULT texts, not the marks.
fixed: corrections with the right text; harmed: corrections with a wrong new text; false: texts without a correction
that the model changed."""
import sys, torch
from decode import decode
from marks import KEEP, parse, result


@torch.no_grad()
def predict(model, tok, texts, sure=0.0):
    """Marks for each list of words. A text stays as it is when a mark is less sure than `sure`, or makes no sense."""
    model.eval(); out = [None] * len(texts); order = sorted(range(len(texts)), key=lambda i: len(texts[i]))
    for b in range(0, len(order), 128):
        part = order[b:b + 128]
        x = tok([texts[i] for i in part], is_split_into_words=True, truncation=True, max_length=512, padding=True, return_tensors='pt')
        probs = model(**x.to(model.device)).logits.float().softmax(-1).cpu()
        for k, i in enumerate(part):
            rows, last = [None] * len(texts[i]), None
            for t, w in enumerate(x.word_ids(k)):
                if w is not None and w != last: rows[w] = probs[k, t].tolist()
                last = w
            marks, low = decode([q or [1., 0., 0., 0.] for q in rows])
            out[i] = marks if low >= sure else [KEEP] * len(marks)
    return out


def evaluate(model, tok, rows, sure=0.0, wrong=None):
    got = predict(model, tok, [r[0] for r in rows], sure)
    n = {'fixed': 0, 'harmed': 0, 'missed': 0, 'false': 0, 'corrections': 0, 'plain': 0}
    same = lambda a, b: ' '.join(a.lower().split()) == ' '.join(b.lower().split())
    for (words, marks), g in zip(rows, got):
        want, have = result(words, marks), result(words, g)
        if any(marks):
            n['corrections'] += 1; kind = 'fixed' if same(want, have) else 'harmed' if any(g) else 'missed'
        else:
            n['plain'] += 1; kind = 'false' if any(g) else None
        if kind: n[kind] += 1
        if kind in ('harmed', 'false', 'missed') and wrong is not None: wrong.append((kind, ' '.join(words), have, want))
    c, q = max(n['corrections'], 1), max(n['plain'], 1)
    return {**n, 'fixed': n['fixed'] / c, 'harmed': n['harmed'] / c, 'missed': n['missed'] / c, 'false': n['false'] / q}


def show(s): return f"fixed {s['fixed']:.1%} harmed {s['harmed']:.1%} missed {s['missed']:.1%} false {s['false']:.2%} (of {s['corrections']}+{s['plain']})"


if __name__ == '__main__':
    from transformers import AutoModelForTokenClassification, AutoTokenizer
    args = sys.argv[1:]; opt = lambda n, d: type(d)(args.pop(args.index(n) + 1)) if n in args else d
    sure = opt('--sure', 0.); many = opt('--wrong', 0); args = [x for x in args if not x.startswith('--')]
    torch.set_num_threads(2); tok = AutoTokenizer.from_pretrained(args[0]); m = AutoModelForTokenClassification.from_pretrained(args[0]).cuda()
    for f in args[1:]:
        rows = [parse(l) for l in open(f, encoding='utf-8') if l.strip()]
        for x in ([sure] if sure else [0., .5, .7, .8, .9, .95]):
            w = []; print(f.split('/')[-1], x, show(evaluate(m, tok, rows, x, w)))
        for k, a, b, c in w[:many]: print(' ', k, '|', a, '\n      got ', b, '\n      want', c)
