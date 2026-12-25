"""Training data for the correction model, as (words, marks).

Sources: the written files (data/written), Disfl-QA (real human corrections, CC BY 4.0), and corrections that this
program puts into real sentences of open corpora. The signals ("no wait", "I mean") are the ones that people wrote in
those two sources, so there is no list of them here."""
import collections, glob, json, random, re
from marks import KEEP, OLD, CUT, NEW, parse, result, split, upper

R = random.Random(7)
norm = lambda w: re.sub(r"[^a-z0-9']", '', w.lower())


def written(files):
    rows = []
    for f in files:
        for line in open(f, encoding='utf-8'):
            if line.strip():
                rows.append(parse(line.strip()))
    return rows


def disfl(split_name, signals):
    """Disfl-QA as marks: the words that the fluent question does not have are old words and then a signal."""
    rows = []
    for v in json.load(open(f'corpora/disfl_{split_name}.json', encoding='utf-8')).values():
        said, want = v['disfluent'].split(), v['original'].split()
        a, b = [norm(w) for w in said], [norm(w) for w in want]
        cut = len(a) - len(b)
        if cut < 2:
            continue
        # One gap: a prefix and a suffix of the question. Take the gap that ends latest, as the repair stays.
        for start in range(len(b), -1, -1):
            if a[:start] == b[:start] and a[start + cut:] == b[start:]:
                break
        else:
            continue
        gap = a[start:start + cut]
        n = next((n for n in range(min(5, cut - 1), 0, -1) if tuple(gap[-n:]) in signals), 0)
        if not n:
            continue
        rows.append((said, [KEEP] * start + [OLD] * (cut - n) + [CUT] * n + [KEEP] * (len(a) - start - cut)))
    return rows


def signals_of(rows):
    """How people announce a correction: the cut words right after old words, with their punctuation."""
    found = collections.Counter()
    for words, marks in rows:
        i = 0
        while i < len(words):
            if marks[i] == CUT and i and marks[i - 1] in (OLD, KEEP):
                j = i
                while j < len(words) and marks[j] == CUT:
                    j += 1
                if j - i <= 6:
                    found[' '.join(words[i:j])] += 1
                i = j
            i += 1
    return found


class Synth:
    """Puts a correction into a sentence: a span of its words becomes the new words, and a span that stands at the
    same place in another sentence becomes the old ones."""

    def __init__(self, sentences, signals):
        self.signals, self.weights = zip(*[(s, min(c, 12)) for s, c in signals.items()])
        # Spans by what stands around them: words that can take the place of each other.
        self.after = collections.defaultdict(list)
        self.kind = collections.defaultdict(list)
        for s in sentences:
            w = s.split()
            for i in range(1, len(w)):
                core, end = split(w[i])
                if norm(core):
                    self.after[norm(w[i - 1])].append(core)
                    self.kind[self.kind_of(core)].append(core)

    @staticmethod
    def kind_of(w):
        if re.fullmatch(r"\d[\d:.,]*(am|pm)?", w.lower()): return 'number'
        if w[0].isupper(): return 'name'
        return w[-3:].lower() if len(w) > 5 else 'short'

    def other(self, words, i, n):
        """n words that could stand at i instead."""
        out = []
        prev = norm(words[i - 1]) if i else ''
        for k in range(n):
            core = split(words[i + k])[0]
            pool = self.after.get(prev) if R.random() < .6 else None
            pool = pool if pool and len(pool) > 20 else self.kind[self.kind_of(core)]
            pick = R.choice(pool) if pool else core
            out.append(core if n > 1 and R.random() < .35 else pick)
            prev = norm(out[-1])
        return out

    def signal(self):
        s = R.choices(self.signals, self.weights)[0].split()
        return s

    def swap(self, sentence, i, old):
        """`make` for a span with old words that a language model gave."""
        return self.make(sentence, i, old)

    def make(self, sentence, i=None, old=None):
        words = sentence.split()
        if len(words) < 4:
            return None
        if old:
            n, old = len(old), list(old)
        else:
            n = R.choices([1, 2, 3, 4], [55, 25, 12, 8])[0]
            i = R.randrange(0 if R.random() < .1 else 1, max(2, len(words) - n + 1))
        if i + n > len(words) or any(split(w)[1] for w in words[i:i + n - 1]):
            return None
        new = words[i:i + n]
        old = old or self.other(words, i, n)
        if [norm(w) for w in old] == [norm(split(w)[0]) for w in new] or not all(norm(w) for w in old):
            return None
        sig = self.signal()
        comma = R.random()
        old[-1] += ',' if comma < .6 else '' if comma < .9 else '.'
        if R.random() < .5: sig[-1] = split(sig[-1])[0] + ('' if R.random() < .6 else ',')
        # The person often says a few words before the correction again.
        again = 0
        if i and R.random() < .35:
            again = R.randint(1, min(3, i))
        kind = R.random()
        if kind < .8 or len(words) - i - n < 1:
            repeat = [split(w)[0] for w in words[i - again:i]] if again else []
            repeat = [w if w == 'I' or w[1:2].isupper() else w.lower() for w in repeat]
            out = words[:i] + old + sig + repeat + new + words[i + n:]
            m = [KEEP] * i + [OLD] * n + [CUT] * (len(sig) + len(repeat)) + [NEW] * n + [KEEP] * (len(words) - i - n)
        else:
            # The correction comes later: words stay between.
            gap = R.randint(1, min(5, len(words) - i - n))
            mid, rest = words[i + n:i + n + gap], words[i + n + gap:]
            if any(c in '.?!' for w in mid[:-1] for c in w[-1]):
                return None
            tail_mark = split(mid[-1])[1]
            old[-1] = split(old[-1])[0]
            mid = mid[:-1] + [split(mid[-1])[0] + (',' if R.random() < .7 else '')]
            repeat = [split(w)[0].lower() for w in words[i - again:i]] if again else []
            moved = [split(w)[0] for w in new]
            moved[-1] += tail_mark if rest else (split(words[-1])[1] or '.')
            out = words[:i] + old + mid + sig + repeat + moved + rest
            m = [KEEP] * i + [OLD] * n + [KEEP] * gap + [CUT] * (len(sig) + len(repeat)) + [NEW] * n + [KEEP] * len(rest)
        return out, m


def rough(row):
    """The same text as a recognizer or a person without punctuation would give it."""
    words, m = row
    r = R.random()
    if r < .12:
        words = [split(w)[0].lower() for w in words]
    elif r < .2:
        words = [split(w)[0] if R.random() < .5 else w for w in words]
    elif r < .26:
        words = [w.lower() for w in words]
    return words, m


def beside(row, sentences, chance=.35):
    """The text between other sentences, as in a longer dictation."""
    words, m = row
    if R.random() < chance:
        k = R.randint(1, 3)
        for _ in range(k):
            s = R.choice(sentences).split()
            if s[-1][-1] not in '.?!': s[-1] += '.'
            if R.random() < .5: words, m = s + words, [KEEP] * len(s) + m
            elif words[-1][-1] in '.?!': words, m = words + s, m + [KEEP] * len(s)
    return words, m


if __name__ == '__main__':
    rows = written(glob.glob('data/written/*.txt'))
    sig = signals_of(rows)
    print(len(rows), 'written,', len(sig), 'signals', sig.most_common(12))
    known = {tuple(norm(w) for w in s.split()) for s in sig}
    d = disfl('train', known)
    print(len(d), 'from Disfl-QA'); 
    sents = [l.strip() for f in ('spoken', 'plain') for l in open(f'corpora/{f}.txt', encoding='utf-8')][:200000:5]
    s = Synth(sents, sig)
    n = 0
    while n < 14:
        row = s.make(R.choice(sents))
        if row: n += 1; print(' '.join(row[0]), '\n   ->', result(*row))
    for row in R.sample(d, 4): print(' '.join(row[0]), '\n   =>', result(*row))
