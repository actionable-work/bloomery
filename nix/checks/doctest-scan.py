"""Compare individual scan decisions with one batched rustdoc discovery."""
import itertools
import json
import os
from pathlib import Path
import re
import subprocess
import sys

os.chdir(os.environ["TMPDIR"])
cases = []
modules = []
expected = {}
ignored = set()


def add(source, keep, kind=None):
    name = f"case{len(cases)}"
    if kind is not None:
        modules.append(f"pub mod {name} {{\n{source}\n}}")
        expected[name] = keep
        if kind == "ignore":
            ignored.add(name)
    cases.append((source, keep))


def comment(form, body):
    if form.startswith("//"):
        return "\n".join(f"{form} {line}" for line in body.splitlines())
    if form.startswith("/*"):
        return f"{form}\n{body}\n*/"
    attr = f'doc = r#"{body}"#'
    if form == "cfg":
        attr = f"cfg_attr(all(), {attr})"
    return f"#[{attr}]"


forms = ["///", "//!", "/**", "/*!", "doc", "cfg"]
languages = ["text", "toml", "json"]
kinds = ["plain", "indent", "rust", "ignore", "no_run", "compile_fail", "should_panic", *languages]
for form, nested, attribute, kind in itertools.product(forms, [False, True], ["", "#[cfg(all())]"], kinds):
    body = {"plain": "Prose.", "indent": "Example\n\n    f();"}.get(kind, f"```{kind}\nf();\n```")
    source = f"{comment(form, body)}\n{attribute}\npub fn f() {{}}"
    if nested:
        source = f"pub mod inner {{\n{source}\n}}"
    add(source, kind != "plain" and kind not in languages, kind)

for example in [False, True]:
    body = "~~~\nf();\n~~~" if example else "Prose."
    add(f'#[doc = {json.dumps(body)}]\npub fn f() {{}}', example, "literal")
    add("macro_rules! m { () => {\n" + comment("///", body) + "\npub fn f() {} } }\nm!();", example, "macro")
    # Give rustdoc real sibling modules and external files. An external
    # target remains unknown to the scanner even when this copy is empty.
    for directive, external in [
        ('#[path = "child.rs"] pub mod child;', False),
        ('#[cfg_attr(all(), path="child.rs")] pub mod child;', False),
        ('include!("child.rs");', False),
        ('#[path = "../outside.rs"] pub mod child;', True),
        ('include!("../outside.rs");', True),
        ('#![doc = include_str!("../notes.md")]', True),
        ('#![cfg_attr(all(), doc = include_str!("../notes.md"))]', True),
    ]:
        name = f"case{len(cases)}"
        folder = Path(name)
        folder.mkdir()
        modules.append(f"pub mod {name};")
        expected[name] = example
        (folder / "mod.rs").write_text(directive.replace("../", f"../{name}-"))
        child = Path(f"{name}-outside.rs") if external else folder / "child.rs"
        child.write_text(comment("///", body) + "\npub fn f() {}")
        Path(f"{name}-notes.md").write_text(body)
        cases.append(({"folder": name}, external or example))

for source in [
    'let path = "file";', 'let path="../file";', 'let doc = "text";',
    'const DATA: &str = include_str!("data");', '#[doc(hidden)]', '#[cfg_attr(all(), doc(hidden))]',
    '// ```rust', '/// Prose.\npub const FENCE: &str = "```";', 'let glob = "src/**";',
]:
    add(source, False)
for source in [
    '#![doc = include_str!("notes.md")]', '#[cfg_attr(all(), doc = include_str!("notes.md"))]',
    '#[path = "../external.rs"]', '#[cfg_attr(all(), path = "../external.rs")]',
    '# [ path /* gap */ = "../external.rs"]', 'include ! ("../external.rs");',
    'include!(concat!(env!("OUT_DIR"), "/code.rs"));', '#[doc = concat!("a", "b")]',
    'macro_rules! m { ($d:expr) => { #[doc = $d] pub fn f() {} } }',
    'macro_rules! m { ($key:ident) => { #[$key = "    f();"] pub fn f() {} } }',
    '///     code', '//!\t\tcode', '/**\n *     code\n */', '/*!\n *     code\n */',
]:
    add(source, True)

Path("lib.rs").write_text("\n".join(modules))
Path(os.environ["cases"]).write_text(json.dumps([source for source, _ in cases]))
actual = json.loads(subprocess.check_output(["nix-instantiate", "--eval", "--strict", "--json", sys.argv[1]]))


def discover(*flags):
    output = subprocess.check_output(["rustdoc", "--edition=2021", "--test", "lib.rs",
                                      "--test-args=--list", *flags], text=True)
    return set(re.findall(r"\bcase\d+\b", output))


found = discover()
assert found == {name for name, keep in expected.items() if keep}, found ^ {n for n in expected if expected[n]}
assert discover("--test-args=--ignored") == ignored
print(f"rustdoc listed {len(found)} examples, {len(ignored)} ignored (not run)")
errors = [i for i, (scan, (_, keep)) in enumerate(zip(actual, cases, strict=True)) if scan != keep]
if errors:
    sys.exit(f"scan mismatches {errors}")
