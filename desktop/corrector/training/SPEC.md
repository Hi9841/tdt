# Self-corrections in dictation: the task

A person dictates. Now and then they correct themselves: "I wanna eat pizza for lunch,
wait, no, I want tacos." TDT should then write "I wanna eat tacos for lunch."

A small model marks each word of the text with one of four marks. A fixed program then
makes the new text from the marks. The model never writes a word, so the result has only
words that the person said.

## Markup

One text for each line. The marks are brackets around whole words. A word keeps its
punctuation inside the brackets.

| Mark | Written as | Meaning |
|---|---|---|
| keep | no brackets | the word stays as it is |
| old | `[ ]` | the words that the person takes back |
| cut | `{ }` | the words that say "I correct myself", and words of the correction that repeat what already stands |
| new | `< >` | the words that take the place of the old ones |

    I wanna eat [pizza] for lunch, {wait, no, I want} <tacos.>
    -> I wanna eat tacos for lunch.
    Let's meet on [Friday,] {no wait,} <Thursday> at 3 PM.
    -> Let's meet on Thursday at 3 PM.
    [Turn left at the light.] {No, sorry,} <turn right at the light.>
    -> Turn right at the light.
    Buy milk [and eggs.] {Actually, no eggs,} {just milk.}
    -> Buy milk.
    [Send it to Bob.] {Scratch that.} Call Alice.
    -> Call Alice.
    My flight is on [Monday,] {no,} [Tuesday,] {no wait,} <Wednesday> morning.
    -> My flight is on Wednesday morning.

Rules:

1. A correction is `[old]`, then `{cut}`, then maybe `<new>`. `{cut}` always has at least
   one word. Between `[old]` and `{cut}` there can be words that stay.
2. `<new>` goes to the place of the `[old]` before it. A correction with no `<new>` only
   takes words away.
3. Mark as few words as you can. Words that stay correct are not marked: write
   "at [five,] {no,} <six> tomorrow", not "[at five,] {no,} <at six> tomorrow", when the
   person did not repeat "at". When they did ("at five, no, at six"), mark
   "at [five,] {no, at} <six>".
4. The result must be what the person would have typed: a complete, natural sentence with
   the meaning of the correction, and with nothing else changed.
5. No mark for a filler (um, like, you know), a stutter ("I I want"), a false start with no
   sign of a correction, slang, or bad grammar. TDT does not touch the way a person talks.
6. When a careful reader cannot be sure that it is a correction, there is no mark. A missed
   correction costs little. A wrong one destroys what the person said.

## Texts with no correction (most of real life)

These look like corrections and are none. They have no marks at all:

- "No, I don't want to go." (an answer)
- "Wait for me at the station." / "There is no wait today."
- "Actually, that works." / "I actually like it."
- "I mean it." / "What I mean is that we should ship."
- "It costs twenty dollars, not thirty." / "Use tabs, not spaces." (a contrast)
- "I want pizza, and she wants tacos." / "Buy milk, eggs, and bread." (a list)
- "He said no wait, I said yes." / "She told me to scratch that." (reported speech)
- "Sorry, I'm late." / "Is it Monday or Tuesday?" / "Either Monday or, better, Tuesday."
- "Tell him I was wrong, it is Tuesday." (a message about an error, dictated on purpose)

## What the texts look like

They come from a speech recognizer: sentences with capitals and punctuation, usually good,
sometimes with a comma or a full stop in a strange place, sometimes none. Numbers can be
words or digits. No emoji, no quotes around speech.
