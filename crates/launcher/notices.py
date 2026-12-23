# Writes THIRD-PARTY.txt: the notices of everything in winarny.exe that others
# made. check.sh runs it before each build, from the project's main folder. It
# fails if a library has a license that nobody has looked at yet.
import glob, html, json, os, re, subprocess

# These allow passing the program on as long as their notice comes with it.
KNOWN = {"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "0BSD", "ISC", "Zlib", "Unlicense", "Unicode-3.0"}
LINUX = ["agent", "session", "video", "driver", "for-hyprland", "for-programs"]
WINDOWS = ["host", "launcher"]


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout


def read(path):
    return open(path, encoding="utf-8").read()


def pick(names):
    """Of the files with a license, those that have to come along: MIT is
    nearly always one of the choices, and the shortest."""
    mit = [n for n in names if "mit" in n.lower()]
    return mit or [n for n in names if "apache" not in n.lower()] or names


def check(name, terms):
    # "A OR B" leaves the choice, "A AND B" doesn't.
    for part in re.split(r"\bAND\b", terms):
        if not any(t.strip(" ()") in KNOWN for t in re.split(r"\bOR\b|/", part)):
            raise SystemExit(f"{name} has the license {terms}. Look at it, then add it in {__file__}")


class Section:
    """Texts, each once, with the names of all that have it."""

    def __init__(self, title):
        self.title, self.texts = title, {}

    def add(self, name, text):
        text = "\n".join(line.rstrip() for line in text.strip().splitlines())
        self.texts.setdefault(" ".join(text.split()), (text, []))[1].append(name)

    def print(self, out):
        out.append("#" * 78 + f"\n# {self.title}\n" + "#" * 78)
        for text, names in self.texts.values():
            out.append(", ".join(dict.fromkeys(names)) + "\n" + "-" * 78 + "\n" + text)


def used(crates, target):
    packages = [a for c in crates for a in ("-p", f"winarny-{c}")]
    tree = run("cargo", "tree", "--locked", "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}", "--target", target, *packages)
    found = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    return {(n, v[1:]) for n, v in found if not n.startswith("winarny")}


crates = used(LINUX, "x86_64-unknown-linux-gnu") | used(WINDOWS, "x86_64-pc-windows-gnu")
where = {(p["name"], p["version"]): p for p in json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))["packages"]}
libraries, protocols = Section("Rust libraries"), Section("Wayland protocols, from which code is made")
for name, version in sorted(crates):
    package = where[name, version]
    check(name, package["license"] or "none")
    folder = os.path.dirname(package["manifest_path"])
    files = [f for f in sorted(os.listdir(folder)) if re.match(r"(un)?licen[sc]e|copying", f, re.I)]
    if not files:
        raise SystemExit(f"{name} comes without its license")
    for file in pick(files):
        libraries.add(f"{name} {version}", read(f"{folder}/{file}"))
    if name.startswith("wayland"):
        for file in sorted(glob.glob(folder + "/**/*.xml", recursive=True)):
            for text in re.findall(r"<copyright>(.*?)</copyright>", read(file), re.S):
                lines = "\n".join(line.strip() for line in text.replace("<![CDATA[", "").replace("]]>", "").splitlines())
                protocols.add(os.path.basename(file), html.unescape(lines))

# Rust's own library: its notices, and those of the crates built into it.
root = run("rustc", "--print", "sysroot").strip()
doc = root + "/share/doc/rust"
page = read(doc + "/COPYRIGHT-library.html")
# Those that are the library's own.
OWN = {"alloc", "compiler_builtins", "core", "panic_abort", "panic_unwind", "proc_macro", "profiler_builtins", "std", "std_detect", "sysroot", "test", "unwind"}
OWN |= {f"rustc_std_workspace_{c}" for c in ("alloc", "core", "std")}
inside = {re.match(r"lib(.+)-[0-9a-f]+\.rlib", os.path.basename(f))[1] for f in glob.glob(root + "/lib/rustlib/x86_64-*/lib/*.rlib")}
own, *others = page.split("<h3>📦 ")
own = html.unescape(re.sub(r"<[^>]*>", "", own.split('<h2 id="in-tree-files">')[1].split('<h2 id="out-of-tree')[0]))
rust = Section("Rust's standard library, " + run("rustc", "--version").strip())
rust.add("The library itself", "\n".join(" ".join(line.split()) for line in own.splitlines() if line.strip()))
for file in ("MIT", "Unicode-3.0", "BSD-2-Clause", "LLVM-exception"):
    rust.add(file, read(f"{doc}/licenses/{file}.txt"))
inside -= OWN
found, late = set(), set()
# The library's page leaves out some that the compiler's has.
for other in others + read(doc + "/COPYRIGHT.html").split("<h3>📦 ")[1:]:
    name, version = other.split("</h3>")[0].rsplit("-", 1)
    if name.replace("-", "_") in inside and (other in others or name.replace("-", "_") not in found):
        found.add(name.replace("-", "_")) if other in others else late.add(name.replace("-", "_"))
        check(name, re.search(r"License:</b> (.*?)</p>", other)[1].replace("Apache-2.0 WITH LLVM-exception", "Apache-2.0"))
        notices = dict(re.findall(r"<summary><code>(.*?)</code></summary>\s*<pre>(.*?)</pre>", other, re.S))
        for file in pick(list(notices)):
            rust.add(f"{name} {version}", html.unescape(notices[file]))

if inside - found - late:
    raise SystemExit(f"no notices found for {inside - found - late} in Rust's library")

mingw = Section("MinGW-w64, whose start-up code is in every Windows program built with it")
mingw.add("Runtime", read("/usr/share/licenses/mingw-w64-crt/COPYING.MinGW-w64-runtime.txt"))
headers = Section("Definitions made from C headers")
headers.add("crates/sys", read("crates/sys/NOTICES.txt"))

out = ["winarny.exe contains the following work of others. Where they offer several\nlicenses to choose from, the MIT license is used. The terms of Apache-2.0 are at\nthe end."]
for section in (libraries, rust, protocols, mingw, headers):
    section.print(out)
with open("THIRD-PARTY.txt", "w", encoding="utf-8", newline="\n") as f:
    f.write("\n\n".join(out) + "\n")
print(f"notices of {len(crates)} libraries, {os.path.getsize('THIRD-PARTY.txt') // 1024} KB")
