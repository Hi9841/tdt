"""errors.py MODEL [N]: the mistakes on the dev lines (never on the locked tests)."""
import glob, sys, zlib, torch, collections
from transformers import AutoModelForTokenClassification, AutoTokenizer
from evaluate import evaluate, show
from marks import parse
torch.set_num_threads(2)
tok = AutoTokenizer.from_pretrained(sys.argv[1]); m = AutoModelForTokenClassification.from_pretrained(sys.argv[1]).cuda()
n = int(sys.argv[2]) if len(sys.argv) > 2 else 12
for f in sorted(glob.glob('data/written/*.txt')):
    rows = [parse(l) for l in open(f, encoding='utf-8') if l.strip() and zlib.crc32(l.strip().lower().encode()) % 10 == 0]
    for sure in (0., .9):
        w = []; print(f.replace('\\', '/').split('/')[-1], sure, show(evaluate(m, tok, rows, sure, w)))
    by = collections.defaultdict(list)
    for e in w: by[e[0]].append(e)
    for k in ('false', 'harmed', 'missed'):
        for _, a, b, c in by[k][:n if k != 'missed' else n // 3]: print('  ', k.upper(), a, *(['\n        got ', b] if k != 'missed' else []), *(['\n        want', c] if k != 'false' else []))
