#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""One-off: turn the CXX-Qt controllers of the Qt app into plain Rust.

usage: port-qt-bridge.py SRC.rs DST.rs RUSTSTRUCT NEWNAME

Properties become public fields, setters become assignments, Pin<&mut Self>
receivers become &mut self, and `qt_thread().queue(...)` becomes the
`Poster` in crate::controller, which runs the closure on the Slint event
loop. Kept in the repository as a record of how the Slint port was made.
"""
import re
import sys

src, dst, rust_struct, new = sys.argv[1:5]
s = open(src).read()

props = re.findall(r"#\[qproperty\(\s*[\w:<>]+\s*,\s*(\w+)\s*\)\]", s)
qobj_name = re.search(r"type (\w+) = super::" + rust_struct, s).group(1)

# Drop the bridge module (from #[cxx_qt::bridge] to its closing brace).
i = s.index("#[cxx_qt::bridge]")
j = s.index("{", i)
depth, k = 0, j
while True:
    if s[k] == "{":
        depth += 1
    elif s[k] == "}":
        depth -= 1
        if depth == 0:
            break
    k += 1
s = s[:i] + s[k + 1:].lstrip("\n")

for line in ["use core::pin::Pin;\n", "use std::pin::Pin;\n", "use cxx_qt_lib::QString;\n"]:
    s = s.replace(line, "")
s = re.sub(r"use cxx_qt::\{[^}]*\};\n", "", s)
s = re.sub(r"use cxx_qt::\w+;\n", "", s)

s = s.replace(rust_struct, new)
s = re.sub(r"impl cxx_qt::Initialize for qobject::" + qobj_name + r" \{\s*fn initialize\((mut )?self: Pin<&mut Self>\)",
           "impl " + new + " {\n    pub fn initialize(&mut self)", s)
s = s.replace("impl qobject::" + qobj_name, "impl " + new)
s = s.replace("qobject::" + qobj_name, new)
s = re.sub(r"(mut )?self: Pin<&mut Self>", "&mut self", s)
s = s.replace("self: &" + qobj_name, "&self")

# Thread posting.
s = re.sub(r"(\w+)\.qt_thread\(\)", "Poster", s)
s = re.sub(r"\.queue\(move \|mut qobj\|", ".queue(move |qobj: &mut " + new + "|", s)

# rust_mut()/rust() accessors.
for who in ["self", "qobj"]:
    s = re.sub(who + r"\s*\.as_mut\(\)\s*\.rust_mut\(\)\s*\.get_mut\(\)", who, s)
    s = re.sub(who + r"\s*\.as_mut\(\)\s*\.rust_mut\(\)", who, s)
    s = re.sub(who + r"\s*\.rust_mut\(\)\s*\.get_mut\(\)", who, s)
    s = re.sub(who + r"\s*\.rust\(\)(?=\s*\.)", who, s)
    s = re.sub(who + r"\s*\.rust\(\)", "&*" + who, s)


def replace_setters(text):
    pat = re.compile(r"\b(self|qobj)(\s*\.as_mut\(\))?\s*\.set_(\w+)\(")
    out, pos = [], 0
    while True:
        m = pat.search(text, pos)
        if not m:
            out.append(text[pos:])
            return "".join(out)
        name = m.group(3)
        if name not in props:
            out.append(text[pos:m.end()])
            pos = m.end()
            continue
        # Matching parenthesis.
        depth, k = 1, m.end()
        while depth:
            c = text[k]
            if c == "(":
                depth += 1
            elif c == ")":
                depth -= 1
            elif c == '"':  # skip string literals
                k += 1
                while text[k] != '"':
                    if text[k] == "\\":
                        k += 1
                    k += 1
            k += 1
        arg = text[m.end():k - 1].strip()
        out.append(text[pos:m.start()])
        out.append(f"{m.group(1)}.{name} = {arg}")
        pos = k


s = replace_setters(s)
for who in ["self", "qobj"]:
    s = re.sub(who + r"\s*\.as_mut\(\)\s*\.", who + ".", s)
    s = re.sub(who + r"\.as_mut\(\)", who, s)
    for p in props:
        s = re.sub(r"\*" + who + r"\." + p + r"\(\)", who + "." + p, s)
        s = re.sub(r"\b" + who + r"\." + p + r"\(\)", who + "." + p, s)

s = s.replace("QString::default()", "String::new()")
s = s.replace("QString::from(", "String::from(")
s = s.replace("&QString", "&str")
s = s.replace("QString", "String")
s = s.replace("#[derive(Default)]\npub struct " + new, "#[derive(Default)]\npub struct " + new)
# Fields of the old Rust struct become public so the UI layer can read them.
m = re.search(r"pub struct " + new + r" \{\n(.*?)\n\}", s, re.S)
if m:
    body = "\n".join(
        re.sub(r"^(\s+)(?!pub )(\w+):", r"\1pub \2:", l) if re.match(r"^\s+\w+:", l) else l
        for l in m.group(1).split("\n"))
    s = s[:m.start(1)] + body + s[m.end(1):]
header = "use crate::controller::Poster;\n"
s = re.sub(r"(//![^\n]*\n(?://![^\n]*\n)*)", lambda mm: mm.group(1) + "\n" + header, s, count=1)
open(dst, "w").write(s)
print(f"{dst}: {len(props)} properties")
