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
Path("macros.rs").write_text("""
macro_rules! item { ($m:meta) => { #[$m] pub fn f() {} } }
macro_rules! api { ($text:expr) => { #[doc = $text] pub fn f() {} } }
pub(crate) use api;
""")
modules = ["#[macro_use] mod macros;"]
expected = {}
ignored = set()


def add(source, keep, kind=None, *, listed=None):
    name = f"case{len(cases)}"
    if kind is not None:
        modules.append(f"pub mod {name} {{\n{source}\n}}")
        expected[name] = keep if listed is None else listed
        if kind == "ignore":
            ignored.add(name)
    cases.append((source, keep))


def comment(form, body):
    if form.startswith("//"):
        return "\n".join(f"{form} {line}" for line in body.split("\n"))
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

for hashes, cfg, suffix in itertools.product(
    [1, 2, 7], [False, True], ["", "\n\n```\nf();\n```", "\n\n    f();"]
):
    delimiter = "#" * hashes
    body = 'Say "hi".' + (' "' + delimiter[:-1] if hashes > 1 else "") + suffix
    attr = f'doc = r{delimiter}"{body}"{delimiter}'
    if cfg:
        attr = f"cfg_attr(all(), {attr})"
    add(f"#[{attr}]\npub fn f() {{}}", bool(suffix), "quoted")

for body in ["\r\n```\r\nf();\r\n```", "\n>     f();", "\n-     f();", "Example\n\n\t\tf();",
             "```text\nprose\n```\n\n```\nf();\n```", "x" * 161 + "\n\n    f();"]:
    for form in forms:
        add(comment(form, body) + "\npub fn f() {}", True, "markdown")

for form in ["/**", "/*!"]:
    add(f"{form}\n * Example\n *\n *     f();\n */\npub fn f() {{}}", True, "starred")

for call in [
    '#![doc = {}] pub fn f() {{}}',
    '#![cfg_attr(all(), doc = {})] pub fn f() {{}}',
    "crate::macros::api!({});",
    "crate::macros::api!{{ {} }}",
    "#[examples::example({})] pub fn f() {{}}",
    "#[examples::example(doc = {})] pub fn f() {{}}",
    "#[derive(examples::Example)] #[example_text(doc = {})] pub struct F;",
    "item!(doc = {});",
    "#[derive(examples::Example)] #[example_text({})] pub struct F;",
]:
    add(call.format('"```\\nf();\\n```"'), True, "fenced")
    if "doc = {}" in call and not call.startswith("#!"):
        add(call.format('"Example\\n\\n    f();"'), True, "named")
    for example in [False, True]:
        name = f"case{len(cases)}"
        folder = Path(name)
        (folder / "src").mkdir(parents=True)
        expected[name] = example
        (folder / "src/mod.rs").write_text(call.format('include_str!("../notes.md")'))
        (folder / "notes.md").write_text("Example\n\n    f();" if example else "Prose.")
        modules.append(f'#[path="{name}/src/mod.rs"] pub mod {name};')
        cases.append(({"root": name}, example))

for left, right in [("(", ");"), ("[", "];"), ("{", "}")]:
    add(f'item!{left}doc = "    f();"{right}', True, "single-indent", listed=False)
    add(f'item!{left}doc = "Prose."{right}', True, "forwarded-prose", listed=False)
    for literal in ['"```\\nf();\\n```"', '"Example\\n\\n    f();"']:
        add(f"item!{left}doc = {literal}{right}", True, "forwarded")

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
        ('include!(concat!(env!("OUT_DIR"), "/generated.rs"));', True),
        ('#![doc = include_str!("../notes.md")]', True),
        ('#![cfg_attr(all(), doc = include_str!("../notes.md"))]', True),
    ]:
        name = f"case{len(cases)}"
        folder = Path(name)
        folder.mkdir()
        modules.append(f"pub mod {name};")
        expected[name] = example
        directive = directive.replace("../", f"../{name}-").replace("/generated.rs", f"/{name}-outside.rs")
        (folder / "mod.rs").write_text(directive)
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
    'doc_comment::doc_comment!(include_str!("../README.md"));',
    '#[examples::example(doc = "Prose.")] pub fn f() {}',
    '#[derive(Example)] #[helper(doc = "Prose.")] pub struct F;',
    'api!(other, doc = "Prose.");', 'api!{other; doc = "Prose."}',
    '#![doc = include_str!("notes.md")]', '#[cfg_attr(all(), doc = include_str!("notes.md"))]',
    '#[path = "../external.rs"]', '#[cfg_attr(all(), path = "../external.rs")]',
    '# [ path /* gap */ = "../external.rs"]', 'include ! ("../external.rs");',
    'include!(concat!(env!("OUT_DIR"), "/code.rs"));', '#[doc = concat!("a", "b")]',
    'macro_rules! m { ($d:expr) => { #[doc = $d] pub fn f() {} } }',
    'macro_rules! m { ($key:ident) => { #[$key = "    f();"] pub fn f() {} } }',
    '///     code', '//!\t\tcode', '/**\n *     code\n */', '/*!\n *     code\n */',
]:
    add(source, True)

os.environ["OUT_DIR"] = os.environ["TMPDIR"]
Path("lib.rs").write_text("\n".join(modules))
Path(os.environ["cases"]).write_text(json.dumps([source for source, _ in cases]))
actual = json.loads(subprocess.check_output(["nix-instantiate", "--eval", "--strict", "--json", sys.argv[1]]))


def discover(*flags):
    output = subprocess.check_output(["rustdoc", "--edition=2021", "--test", "lib.rs",
                                      "--test-args=--list", "--extern", "examples=libexamples.so", *flags], text=True)
    return set(re.findall(r"\bcase\d+\b", output))


found = discover()
assert found == {name for name, keep in expected.items() if keep}, found ^ {n for n in expected if expected[n]}
assert discover("--test-args=--ignored") == ignored
print(f"rustdoc listed {len(found)} examples, {len(ignored)} ignored (not run)")
errors = [i for i, (scan, (_, keep)) in enumerate(zip(actual, cases, strict=True)) if scan != keep]
if errors:
    sys.exit(f"scan mismatches {errors}")
