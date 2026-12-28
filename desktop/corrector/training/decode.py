"""The most likely marks that make valid corrections (marks.py `groups`), and how sure they are.

The model scores each word alone. This looks for the best row of marks that follows the order of a correction."""
import math
from marks import KEEP, OLD, CUT, NEW

# state: (mark, the states that can come before it). The first state is 0.
KEPT, FIRST, BETWEEN, CUTS, AGAIN, NEWS, AFTER, EARLY, CLOSE = range(9)
MARK = [KEEP, OLD, KEEP, CUT, OLD, NEW, CUT, NEW, CUT]
OPEN = (KEPT, CUTS, NEWS, AFTER, CLOSE)  # a text can end here, and a new correction can start
FROM = [
    OPEN,                         # KEPT
    (FIRST, KEPT, NEWS, AFTER, CLOSE),  # FIRST: after CUTS, old words belong to the same correction (AGAIN)
    (BETWEEN, FIRST),             # BETWEEN
    (CUTS, FIRST, BETWEEN, AGAIN),  # CUTS
    (AGAIN, CUTS),                # AGAIN
    (NEWS, CUTS),                 # NEWS
    (AFTER, NEWS),                # AFTER
    (EARLY, FIRST, BETWEEN),      # EARLY: the new words before the only cut words
    (CLOSE, EARLY),               # CLOSE
]
START = (KEPT, FIRST)


def decode(probabilities):
    """(marks, sure) for one text: `sure` is the lowest probability of a marked word."""
    if not probabilities:
        return [], 1.0
    logs = [[math.log(max(p, 1e-9)) for p in row] for row in probabilities]
    score = [logs[0][MARK[s]] if s in START else -math.inf for s in range(9)]
    back = []
    for row in logs[1:]:
        best = [max(FROM[s], key=lambda b: score[b]) for s in range(9)]
        score = [score[best[s]] + row[MARK[s]] for s in range(9)]
        back.append(best)
    state = max(OPEN, key=lambda s: score[s])
    states = [state]
    for best in reversed(back):
        state = best[state]
        states.append(state)
    marks = [MARK[s] for s in reversed(states)]
    return marks, min((p[m] for p, m in zip(probabilities, marks) if m != KEEP), default=1.0)


if __name__ == '__main__':
    import glob, random
    from marks import groups, parse
    # All valid marks must come back when the model is certain, and all results must be valid.
    n = 0
    for f in glob.glob('data/*/*.txt'):
        for l in open(f, encoding='utf-8'):
            if l.strip():
                _, m = parse(l); got, _ = decode([[.97 if k == x else .01 for k in range(4)] for x in m]); assert got == m, (l, got); n += 1
    R = random.Random(1)
    for _ in range(20000):
        rows = [[R.random() ** 3 + 1e-6 for _ in range(4)] for _ in range(R.randint(1, 14))]
        rows = [[p / sum(r) for p in r] for r in rows]; groups(decode(rows)[0])
    print(n, 'marked lines come back, 20000 random ones are valid')
