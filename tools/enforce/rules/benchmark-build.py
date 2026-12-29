"""Keep the documented CPU benchmark on the optimized compiler backend."""

MESSAGE = "Use forge build --llvm for benchmark binaries. Default Forge hid AVX-512 VNNI on Ryzen."
GUIDE = "desktop/bench/README.md"
BAD = [{GUIDE: "forge build --release --bin bench-asr"}]
GOOD = [{GUIDE: "forge build --llvm --release --bin bench-asr"}]


def check(repo):
    for path in repo.files("desktop/bench/**"):
        if path.endswith((".md", ".ps1", ".sh", ".py")):
            for number, line in enumerate(repo.read(path).splitlines(), 1):
                args = line.split()
                if args[:2] == ["forge", "build"] and "--llvm" not in args:
                    yield path, number
