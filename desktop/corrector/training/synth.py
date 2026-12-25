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
    """How people announce a correction: the cut words right after old words (excluding echoed prefix words and
    intermediate chain connectors like 'or' in 'A, or B, wait no, C')."""
    found = collections.Counter()
    for words, marks in rows:
        i = 0
        while i < len(words):
            if marks[i] == CUT and i and marks[i - 1] in (OLD, KEEP):
                j = i
                while j < len(words) and marks[j] == CUT:
                    j += 1
                # Skip intermediate chain connectors followed by another OLD hop (e.g. "[A,] {or} [B,] {wait no,} <C>").
                if j >= len(marks) or marks[j] != OLD:
                    o = i - 1
                    while o > 0 and marks[o] == KEEP:
                        o -= 1
                    while o > 0 and marks[o - 1] == OLD:
                        o -= 1
                    before = {norm(w) for w in words[:o]}
                    k = j
                    while k > i and norm(words[k - 1]) in before:
                        k -= 1
                    if 0 < k - i <= 5:
                        found[' '.join(words[i:k])] += 1
                i = j
            i += 1
    return found


class Synth:
    """Puts a correction into a sentence: a span of its words becomes the new words, and a span that stands at the
    same place in another sentence becomes the old ones."""

    def __init__(self, sentences, signals):
        self.sentences = sentences
        self.signals, self.weights = zip(*[(s, min(c, 25)) for s, c in signals.items()])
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
            in_bounds = i + k < len(words)
            core = split(words[i + k] if in_bounds else words[-1])[0]
            pool = self.after.get(prev) if R.random() < .6 else None
            pool = pool if pool and len(pool) > 20 else self.kind[self.kind_of(core)]
            pick = R.choice(pool) if pool else core
            out.append(core if in_bounds and n > 1 and R.random() < .35 else pick)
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
        r_mode = R.random()
        # 1. Full-sentence restart / scratch-that (OLD + CUT + KEEP, no NEW needed)
        if old is None and r_mode < .12:
            other_s = R.choice(self.sentences).split()
            if len(other_s) >= 4:
                if other_s[-1][-1] not in '.?!':
                    other_s[-1] += '.'
                sig = R.choice([
                    ['Scratch', 'that.'], ['No,', 'scratch', 'that.'], ['Wait,', 'scratch', 'that.'],
                    ['Actually,', 'scratch', 'that.'], ['Never', 'mind.'], ['Forget', 'that.'],
                    ['Actually,', 'never', 'mind.'], ['No,', 'forget', 'that.'],
                ])
                if R.random() < .3:
                    sig = [w.lower() for w in sig]
                # 25% of full-sentence restarts are 2-hop chains: [S1.] {No,} [S2.] {Actually, scratch that.} S3.
                if R.random() < .25:
                    mid_s = R.choice(self.sentences).split()
                    if len(mid_s) >= 4:
                        if mid_s[-1][-1] not in '.?!':
                            mid_s[-1] += '.'
                        sig0 = R.choice([['No,'], ['Wait,'], ['Actually,']])
                        out = other_s + sig0 + mid_s + sig + words
                        m = [OLD] * len(other_s) + [CUT] * len(sig0) + [OLD] * len(mid_s) + [CUT] * len(sig) + [KEEP] * len(words)
                        return out, m
                out = other_s + sig + words
                m = [OLD] * len(other_s) + [CUT] * len(sig) + [KEEP] * len(words)
                return out, m

        if old:
            n, old = len(old), list(old)
            # ~25% of swaps: expand `new` to 2-3 words (mismatched len(old)=1 vs len(new)>1)
            if n == 1 and i + 2 <= len(words) and R.random() < .25:
                extra = R.randint(2, min(3, len(words) - i))
                if not any(split(w)[1] for w in words[i:i + extra - 1]):
                    n = extra
            # ~18% of 1-word swaps: carry the following word into BOTH old and new (shared head noun: "[red apples,] {no} <green apples>")
            elif n == 1 and i + 2 <= len(words) and not split(words[i])[1] and norm(words[i + 1]) and R.random() < .22:
                noun = split(words[i + 1])[0]
                old = [split(old[0])[0], noun]
                n = 2
        else:
            # ~15% of `make`: shared head noun with replaced modifier ("[hot coffee,] {no} <iced coffee>")
            if len(words) >= 5 and R.random() < .15:
                i = R.randrange(1, len(words) - 1)
                if not split(words[i])[1] and norm(words[i + 1]):
                    n = 2
                    alt = self.other(words, i, 1)
                    if norm(alt[0]) and norm(alt[0]) != norm(words[i]):
                        old = [split(alt[0])[0], split(words[i + 1])[0]]
                    else:
                        return None
                else:
                    n = R.choices([1, 2, 3, 4], [45, 27, 18, 10])[0]
                    i = R.randrange(0 if R.random() < .1 else 1, max(2, len(words) - n + 1))
            else:
                n = R.choices([1, 2, 3, 4], [45, 27, 18, 10])[0]
                i = R.randrange(0 if R.random() < .1 else 1, max(2, len(words) - n + 1))
        if i + n > len(words) or any(split(w)[1] for w in words[i:i + n - 1]):
            return None
        new = words[i:i + n]
        if old is None:
            # ~35% mismatched length between old and new (1w -> 2-4w or 2-4w -> 1w)
            old_n = n
            if R.random() < .35:
                old_n = 1 if n > 1 else R.choices([2, 3], [65, 35])[0]
            old = self.other(words, i, old_n)
        if [norm(w) for w in old] == [norm(split(w)[0]) for w in new] or not all(norm(w) for w in old):
            return None

        def casual_repeat(rep):
            if not rep or R.random() > .3:
                return rep
            s = ' '.join(rep)
            for a, b in [
                ('want to eat', 'wanna eat'), ('want to eat', 'want'), ('wanna eat', 'want'),
                ('want to', 'wanna'), ('wanna', 'want to'),
                ('going to', 'gonna'), ('gonna', 'going to'),
                ('have to', 'gotta'), ('gotta', 'have to'),
            ]:
                m_re = re.search(r'\b' + re.escape(a) + r'\b', s, flags=re.IGNORECASE)
                if m_re:
                    rep = (s[:m_re.start()] + b + s[m_re.end():]).split()
                    break
            return rep

        def make_sig(cap=False, comma_end=False, allow_bare_no=True):
            for _ in range(8):
                s = self.signal()
                if allow_bare_no or not (len(s) == 1 and norm(s[0]) == 'no'):
                    break
            if comma_end:
                s[-1] = split(s[-1])[0] + (',' if R.random() < .8 else '')
            elif R.random() < .5:
                s[-1] = split(s[-1])[0] + ('' if R.random() < .6 else ',')
            if not allow_bare_no and len(s) == 1 and norm(s[0]) == 'no':
                s = ['no,']
            if cap and s:
                s[0] = upper(s[0])
            return s

        # 2. Chained A -> B -> C corrections (~18% of synthetic examples!)
        if R.random() < .18:
            mid_old = self.other(words, i, R.choices([1, 2], [75, 25])[0])
            if [norm(w) for w in mid_old] == [norm(split(w)[0]) for w in new] or not all(norm(w) for w in mid_old):
                mid_old = self.other(words, i, 1)
            if not all(norm(w) for w in mid_old):
                return None
            again = R.randint(1, min(4, i)) if i and R.random() < .65 else 0
            rep_base = [split(w)[0] for w in words[i - again:i]] if again else []
            rep_base = [w if w == 'I' or w[1:2].isupper() else w.lower() for w in rep_base]
            tail_len = len(words) - i - n
            period_style = R.random() < .55 and i >= 1 and 1 <= tail_len <= 5
            if period_style:
                # "I wanna eat [tacos] for dinner. {No, I wanna eat} [pizza.] {No, actually I wanna eat} <some Jewish food.>"
                mid = words[i + n:]
                if any(c in '.?!' for w in mid[:-1] for c in w[-1]):
                    return None
                old[-1] = split(old[-1])[0]
                end_mark = split(mid[-1])[1]
                if not any(c in '.?!' for c in end_mark):
                    end_mark = '.'
                mid = mid[:-1] + [split(mid[-1])[0] + end_mark]
                mid_old[-1] = split(mid_old[-1])[0] + '.'
                sig1 = make_sig(cap=True, comma_end=bool(rep_base))
                sig2 = make_sig(cap=True, comma_end=bool(rep_base))
                rep1 = casual_repeat(list(rep_base))
                rep2 = casual_repeat(list(rep_base))
                moved = [split(w)[0] for w in new]
                moved[-1] += end_mark
                out = words[:i] + old + mid + sig1 + rep1 + mid_old + sig2 + rep2 + moved
                m = (
                    [KEEP] * i + [OLD] * len(old) + [KEEP] * len(mid)
                    + [CUT] * (len(sig1) + len(rep1))
                    + [OLD] * len(mid_old)
                    + [CUT] * (len(sig2) + len(rep2))
                    + [NEW] * len(moved)
                )
                return out, m
            else:
                # Inline chain: "Let's meet on [Monday,] {no,} [Tuesday,] {no actually,} <Wednesday> at 3."
                old[-1] = split(old[-1])[0] + (',' if R.random() < .7 else '')
                mid_old[-1] = split(mid_old[-1])[0] + (',' if R.random() < .7 else '')
                sig1 = make_sig(cap=False)
                sig2 = make_sig(cap=False)
                rep1 = casual_repeat(list(rep_base)) if R.random() < .4 else []
                rep2 = casual_repeat(list(rep_base)) if R.random() < .4 else []
                out = words[:i] + old + sig1 + rep1 + mid_old + sig2 + rep2 + new + words[i + n:]
                m = (
                    [KEEP] * i + [OLD] * len(old)
                    + [CUT] * (len(sig1) + len(rep1))
                    + [OLD] * len(mid_old)
                    + [CUT] * (len(sig2) + len(rep2))
                    + [NEW] * len(new) + [KEEP] * (len(words) - i - n)
                )
                return out, m

        same_struct = len(old) == len(new) and (
            len(old) == 1 or norm(old[-1]) == norm(split(new[-1])[0])
        )
        sig = make_sig(cap=False, allow_bare_no=same_struct)
        # For same-structure replacements (e.g. "[red apples,] {no} <green apples>"), sample bare "no" realistically (~12%).
        if same_struct and R.random() < .12:
            sig = ['no'] if R.random() < .7 else ['no,']
        comma = R.random()
        old[-1] += ',' if comma < .6 else '' if comma < .9 else '.'
        # The person often says a few words before the correction again (up to 4 words).
        again = 0
        if i and R.random() < .45:
            again = R.randint(1, min(4, i))
        kind = R.random()
        if kind < .65 or len(words) - i - n < 1:
            repeat = [split(w)[0] for w in words[i - again:i]] if again else []
            repeat = [w if w == 'I' or w[1:2].isupper() else w.lower() for w in repeat]
            repeat = casual_repeat(repeat)
            out = words[:i] + old + sig + repeat + new + words[i + n:]
            m = [KEEP] * i + [OLD] * len(old) + [CUT] * (len(sig) + len(repeat)) + [NEW] * len(new) + [KEEP] * (len(words) - i - n)
        else:
            # The correction comes later: words stay between (comma OR end-of-sentence period + repeated clause!).
            tail_len = len(words) - i - n
            use_period = i >= 1 and 1 <= tail_len <= 5 and R.random() < .45
            gap = tail_len if use_period else R.randint(1, min(5, tail_len))
            mid, rest = words[i + n:i + n + gap], words[i + n + gap:]
            if any(c in '.?!' for w in mid[:-1] for c in w[-1]):
                return None
            tail_mark = split(mid[-1])[1]
            old[-1] = split(old[-1])[0]
            if use_period:
                mid_punct = tail_mark if any(c in '.?!' for c in tail_mark) else '.'
            else:
                mid_punct = ',' if R.random() < .7 else ''
            mid = mid[:-1] + [split(mid[-1])[0] + mid_punct]
            repeat = [split(w)[0] for w in words[i - again:i]] if again else []
            repeat = [w if w == 'I' or w[1:2].isupper() else w.lower() for w in repeat]
            repeat = casual_repeat(repeat)
            if use_period:
                sig = make_sig(cap=True, comma_end=bool(repeat))
            moved = [split(w)[0] for w in new]
            moved[-1] += tail_mark if rest else (mid_punct if use_period else (split(words[-1])[1] or '.'))
            out = words[:i] + old + mid + sig + repeat + moved + rest
            m = [KEEP] * i + [OLD] * len(old) + [KEEP] * gap + [CUT] * (len(sig) + len(repeat)) + [NEW] * len(moved) + [KEEP] * len(rest)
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
