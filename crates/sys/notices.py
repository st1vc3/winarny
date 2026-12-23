# Writes the copyright notices of the headers named on standard input, for
# NOTICES.txt. generate.sh calls it. Those that share a license share its text.
import re, sys

APACHE = "/usr/share/licenses/spdx/Apache-2.0.txt"
groups = {}
for path in sorted(set(sys.stdin.read().split())):
    owners, terms = [], []
    for comment in re.findall(r"/\*.*?\*/", open(path, encoding="utf-8").read(), re.S):
        if not re.search(r"^\W*(copyright\b|SPDX-)", comment, re.I | re.M):
            continue
        for line in comment.removeprefix("/*").removesuffix("*/").splitlines():
            line = re.sub(r"^\s*\*{1,2} ?", "", line).strip()
            (owners if re.match(r"copyright\b", line, re.I) else terms).append(line)
    if not owners:
        sys.exit(f"{path} has no copyright notice")
    name = path.removeprefix("/usr/include/")
    text = re.sub(r"\n{3,}", "\n\n", "\n".join(terms)).strip()
    groups.setdefault(text, []).append((name, owners))

print("""The files in src are made from the C headers below: bindgen translated their
definitions into Rust, and left out the notices, which are here instead.
"SPDX-License-Identifier: MIT" means the terms in LICENSE, in this project's
main folder; those of Apache-2.0 are at the end.""")
for text, headers in groups.items():
    print("\n" + "=" * 78 + "\n")
    for name, owners in headers:
        print(name, *("    " + owner for owner in owners), sep="\n")
    print("\n" + text)
if any("Apache-2.0" in text for text in groups):
    print("\n" + "=" * 78 + "\n\n" + open(APACHE, encoding="utf-8").read().strip())
