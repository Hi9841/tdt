"""quiet.py MODEL [sure]: how often the model changes real sentences that nobody chose for this, and the owner's takes."""
import glob, random, sys, torch
from transformers import AutoModelForTokenClassification, AutoTokenizer
from evaluate import predict
from marks import result
torch.set_num_threads(2); sure = float(sys.argv[2]) if len(sys.argv) > 2 else .9
tok = AutoTokenizer.from_pretrained(sys.argv[1]); m = AutoModelForTokenClassification.from_pretrained(sys.argv[1]).cuda()
R = random.Random(5)
sets = {n: R.sample([l.strip() for l in open(f'corpora/{n}.txt', encoding='utf-8')], 60000) for n in ('unseen',)}
sets['takes'] = [t for t in (open(f, encoding='utf-8').read().strip() for f in glob.glob(r'C:/Users/hi/AppData/Local/TDT/takes/*.txt')) if t]
for n, rows in sets.items():
    w = [r.split() for r in rows]; got = predict(m, tok, w, sure); hit = [(' '.join(a), result(a, g)) for a, g in zip(w, got) if any(g)]
    print(f'{n}: {len(hit)} of {len(rows)} changed ({len(hit) / len(rows):.3%})')
    for a, b in R.sample(hit, min(len(hit), 14)): print('   ', a, '\n     ->', b)
