"""The cases that `result` must get right; the Rust port uses the same ones."""
import re
import marks
CASES = r"""
I wanna eat [pizza] for lunch, {wait, no, I want} <tacos.> -> I wanna eat tacos for lunch.
Let's meet on [Friday,] {no wait,} <Thursday> at 3 PM. -> Let's meet on Thursday at 3 PM.
[Turn left at the light.] {No, sorry,} <turn right at the light.> -> Turn right at the light.
Buy milk [and eggs.] {Actually, no eggs,} {just milk.} -> Buy milk.
[Send it to Bob.] {Scratch that.} Call Alice. -> Call Alice.
My flight is on [Monday,] {no,} [Tuesday,] {no wait,} <Wednesday> morning. -> My flight is on Wednesday morning.
We meet at [five,] <six,> {I mean.} -> We meet at six.
We meet at [five,] {no,} <six,> {I mean} -> We meet at six
We meet at [five,] <six,> {I mean,} at the cafe. -> We meet at six, at the cafe.
Can you buy milk? [And eggs?] {No, forget the eggs.} -> Can you buy milk?
Can we meet on [Monday?] {No,} <Tuesday.> -> Can we meet on Tuesday?
The sofa is [red.] {No. Wait.} <Blue.> -> The sofa is blue.
Send it to [Bob.] {No.} <Sarah.> -> Send it to Sarah.
Use [the first one.] {No.} <CSS> is better. -> Use CSS is better.
Ship it [today.] {Wait, no.} <Tomorrow.> Thanks. -> Ship it tomorrow. Thanks.
Call mom [and dad,] {actually just mom,} before dinner. -> Call mom, before dinner.
i need [two] {no} <three> chairs -> i need three chairs
Hi Sam. [Let's talk at 5.] {No, scratch that.} let's talk tomorrow. -> Hi Sam. Let's talk tomorrow.
I'll be there in [ten] minutes, {no,} <twenty> {minutes.} -> I'll be there in twenty minutes.
[send it to bob] {scratch that} call alice -> call alice
[monday] {no} <tuesday> works -> tuesday works
Get [the red one] from the shop, {sorry,} <the blue one,> and pay cash. -> Get the blue one from the shop, and pay cash.
"""
if __name__ == '__main__':
    bad = 0
    for l in CASES.strip().split('\n'):
        said, want = l.split(' -> '); got = marks.result(*marks.parse(said))
        if got != want: bad += 1; print('BAD', said, '\n    got ', got, '\n    want', want)
    print('bad', bad)
