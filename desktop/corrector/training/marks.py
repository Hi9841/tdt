"""The markup of SPEC.md: parse, make the result, and check files.

usage: python marks.py check FILE...    checks each line; prints problems, and counts
       python marks.py show FILE [N]    prints N random lines with their results (default 25)
"""
import random
import re
import sys

KEEP, OLD, CUT, NEW = range(4)
OPEN = {"[": OLD, "{": CUT, "<": NEW}
CLOSE = {"]": OLD, "}": CUT, ">": NEW}
END = ".?!"


def parse(line):
    """(words, marks) of one marked line."""
    words, marks, mark = [], [], KEEP
    for token in re.findall(r"[\[\{<]|[\]\}>]|[^\s\[\]\{\}<>]+", line):
        if token in OPEN:
            if mark != KEEP:
                raise ValueError("a mark inside a mark")
            mark = OPEN[token]
        elif token in CLOSE:
            if mark != CLOSE[token]:
                raise ValueError(f"`{token}` closes no mark")
            mark = KEEP
        else:
            words.append(token)
            marks.append(mark)
    if mark != KEEP:
        raise ValueError("a mark is not closed")
    return words, marks


def split(word):
    """The word and the punctuation at its end."""
    core = word.rstrip(".,;:?!")
    return (core, word[len(core):]) if core else (word, "")


def upper(word):
    for i, c in enumerate(word):
        if c.isalpha():
            return word[:i] + c.upper() + word[i + 1:]
    return word


def groups(marks):
    """(old, end, new) of each correction, as index ranges: the first run of old words, the
    index after the last marked word with the start of what comes after the words that stay,
    and the run of new words. Raises ValueError for marks that make no correction.

    The order is: old, words that stay, cut, new, cut. The new words can also come before
    the only cut words ("at five, six, I mean")."""
    found, i, n = [], 0, len(marks)

    def run(mark):
        nonlocal i
        a = i
        while i < n and marks[i] == mark:
            i += 1
        return a, i

    while i < n:
        if marks[i] == KEEP:
            i += 1
            continue
        if marks[i] != OLD:
            raise ValueError("a cut or new word with no old word before it")
        old = run(OLD)
        run(KEEP)
        start = i
        new = run(NEW)
        cut = run(CUT)
        if cut[0] == cut[1]:
            raise ValueError("an old word with no cut word after it")
        if new[0] == new[1]:
            # "Monday, no, Tuesday, no wait, Wednesday": old words again.
            while i < n and marks[i] == OLD:
                run(OLD)
                if run(CUT) == (i, i):
                    raise ValueError("an old word with no cut word after it")
            new = run(NEW)
            if new[0] < new[1]:
                run(CUT)
        found.append((old, (start, i), new))
    return found


def ends(punctuation):
    return any(c in END for c in punctuation)


def result(words, marks):
    """The text without the corrections. Marks that make no sense change nothing."""
    try:
        corrections = groups(marks)
    except ValueError:
        return " ".join(words)
    out, at = [], 0
    for old, (start, end), new in corrections:
        out += words[at:old[0]]
        first = not out or ends(out[-1][-1])
        between = words[old[1]:start]
        moved = words[new[0]:new[1]]
        last = split(words[end - 1])[1]
        after = end < len(words)
        # A text with no capitals stays so.
        capital = words[old[0]][:1] != words[old[0]][:1].lower()
        question = "?" in split(words[old[1] - 1])[1]
        if moved:
            if first and capital:
                moved[0] = upper(moved[0])
            elif not first and ends(words[new[0] - 1][-1]) and words[old[0]][0].islower() and moved[0][1:2] != moved[0][1:2].upper():
                # It had a capital only because it started a sentence.
                moved[0] = moved[0][0].lower() + moved[0][1:]
            if between:
                moved[-1] = split(moved[-1])[0] + split(words[old[1] - 1])[1]
        out += moved + between
        if out and not (first and not moved and not between):
            # The word that now ends the correction takes the punctuation of its end.
            core, own = split(out[-1])
            if moved and not between and new[1] == end:
                mark = own
            elif ends(own) and not (moved and not between):
                mark = own
            elif ends(last):
                mark = last
            else:
                mark = last if after else ""
            if question and not between and ends(mark):
                mark = "?"
            out[-1] = core + mark
        at = end
        if not moved and not between and first and after and capital:
            words = words[:at] + [upper(words[at])] + words[at + 1:]
    return " ".join(out + words[at:])


def main():
    command, *files = sys.argv[1:]
    if command == "show":
        lines = [l.strip() for l in open(files[0], encoding="utf-8") if l.strip()]
        for line in random.sample(lines, min(len(lines), int(files[1]) if len(files) > 1 else 25)):
            print(line, "\n   ->", result(*parse(line)))
        return
    bad = 0
    for name in files:
        seen, fixed, plain = {}, 0, 0
        for number, line in enumerate(open(name, encoding="utf-8"), 1):
            line = line.strip()
            if not line:
                continue
            try:
                words, marks = parse(line)
                if not words:
                    raise ValueError("no words")
                groups(marks)
                if any(marks) and not result(words, marks).strip():
                    raise ValueError("the result is empty")
            except ValueError as error:
                bad += 1
                print(f"{name}:{number}: {error}: {line}")
                continue
            key = " ".join(words).lower()
            if key in seen:
                bad += 1
                print(f"{name}:{number}: same text as line {seen[key]}")
            seen[key] = number
            fixed += any(marks)
            plain += not any(marks)
        print(f"{name}: {fixed} with a correction, {plain} without, {bad} problems so far")
    sys.exit(bad > 0)


if __name__ == "__main__":
    main()
