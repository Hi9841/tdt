"""The text of a take follows its audio, never a clock."""

MESSAGE = (
    "Do not let time choose the text of a take: join the read of its whole audio. "
    "TDT 0.9.12 to 0.9.35 took a read that was ready within 10 ms and had missed up to 120 ms "
    "of speech, so takes lost their last word on some computers and not on others. "
    "Only `Preview`, which is never the text, may look at whether a read is done."
)

FILES = [f"desktop/src/stt/{name}.rs" for name in ("take", "engine", "segment")]
# A wait that can end before the read does.
TIMED = {"recv_timeout", "recv_deadline", "wait_for", "wait_until", "wait_timeout", "wait_while_for", "park_timeout"}
# A look at whether the read is done, which has another answer on each computer.
LOOKS = {"is_done", "is_finished", "try_recv"}
# Where a look cannot change the text.
FREE = {"Preview", "Background"}

BAD = [
    {
        "desktop/src/stt/engine.rs": """
fn finish_rolling_read(rolling: BackgroundRead, latest: Option<String>) -> Option<String> {
    match rolling.result.recv_timeout(ROLLING_FINISH_WAIT) {
        Ok(text) => Some(text),
        Err(_) => latest,
    }
}
"""
    },
    {
        "desktop/src/stt/take.rs": """
impl Take {
    fn finish(self) -> String {
        if self.preview.read.is_done() { self.preview.words } else { self.read_all() }
    }
}
"""
    },
    {
        "desktop/src/stt/take.rs": """
impl Take {
    fn finish(self) -> String {
        self.ahead.result.try_recv().unwrap_or(self.words)
    }
}
"""
    },
]
GOOD = [
    {
        "desktop/src/stt/take.rs": """
impl Take {
    fn finish(self) -> String {
        self.ahead.join().unwrap_or_else(|| self.read_all())
    }
}
impl Preview {
    fn update(&mut self) {
        if !self.read.is_done() { return; }
    }
}
impl<T> Background<T> {
    fn is_done(&self) -> bool { self.thread.is_finished() }
}
fn receive(audio: &Receiver<LiveAudio>) {
    let next = audio.try_recv();
}
"""
    },
    {"desktop/src/stt/models.rs": "fn wait(rx: Receiver<u8>) { let _ = rx.recv_timeout(LIMIT); }"},
]


def check(repo):
    for path in [path for pattern in FILES for path in repo.files(pattern)]:
        for call in repo.tree(path).find_all(kind="call_expression"):
            callee = call.field("function")
            if callee is None or callee.kind() != "field_expression":
                continue
            name = callee.field("field").text()
            if name in TIMED:
                yield path, call
            elif name in LOOKS and not allowed(call, callee, name):
                yield path, call


def allowed(call, callee, name):
    # The audio channel: the pump ends each take with `Finish`, so an empty
    # channel only means that there is no more audio yet.
    if name == "try_recv" and callee.field("value").text() == "audio":
        return True
    for node in call.ancestors():
        if node.kind() == "impl_item":
            owner = node.field("type").text().split("<")[0]
            return owner in FREE
    return False
