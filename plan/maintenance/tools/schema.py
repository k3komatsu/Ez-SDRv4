#!/usr/bin/env python3
"""Mutant schemata for Rust files: combine switchable rows into one build.

Standard library only; uses `anchor._tokens` to lift each switchable mutation
to the body of its innermost enclosing non-`const`, non-RPIT (`-> impl`) `fn`
and wraps each mutant arm in a zero-dependency `OnceLock<u32>` switch reading
`EZSDR_MUTANT`. Lifting only at the `fn`-body boundary (where parameter and
return types are explicitly fixed by the signature) isolates every local
variable, closure, macro binding, and type-inference variable inside its own
arm, eliminating cross-arm type-inference or scope contamination. Rows outside
eligible `fn` bodies (or that fail typechecking in a combined build) fall back
to textual mutation in `mutate.py`.
"""
import os
import subprocess
import sys
import tempfile
sys.dont_write_bytecode = True
import anchor

# One relaxed atomic load after first call; zero unsafe code, zero crate imports.
SWITCH_EXPR = (
    "{ static __EZSDR_M: ::std::sync::OnceLock<u32> = ::std::sync::OnceLock::new(); "
    "*__EZSDR_M.get_or_init(|| ::std::env::var(\"EZSDR_MUTANT\").ok()"
    ".and_then(|s| s.parse().ok()).unwrap_or(0)) }"
)


def _is_comment(tok):
    v = tok.value
    return v.startswith("//") or v.startswith("/*")


def _parse_structure(text):
    """Tokenize `text`, strip comments, match delimiters, and find eligible `fn` bodies + forbidden ranges."""
    raw = anchor._tokens(text)
    toks = [t for t in raw if not _is_comment(t)]
    n = len(toks)
    match = {}
    stack = []
    for i, t in enumerate(toks):
        v = t.value
        if v in "([{":
            stack.append((v, i))
        elif v in ")]}":
            want = {")": "(", "]": "[", "}": "{"}[v]
            if stack and stack[-1][0] == want:
                _, j = stack.pop()
                match[j] = i
                match[i] = j

    fn_bodies = set()        # `{` indices that are bodies of eligible non-const, non-RPIT `fn` items
    forbidden_ranges = []    # char ranges (start, end) where runtime switching is illegal

    # Find forbidden item/attribute ranges: #[...], const/static items, macro_rules!
    i = 0
    while i < n:
        v = toks[i].value
        if v == "#" and i + 1 < n:
            j = i + 2 if toks[i + 1].value == "!" else i + 1
            if j < n and toks[j].value == "[" and j in match:
                end = match[j]
                forbidden_ranges.append((toks[i].start, toks[end].end))
                i = end + 1
                continue
        if v == "macro_rules" and i + 1 < n and toks[i + 1].value == "!":
            j = i + 2
            while j < n and toks[j].value not in "([{;":
                j += 1
            if j < n and j in match:
                end = match[j]
                forbidden_ranges.append((toks[i].start, toks[end].end))
                i = end + 1
                continue
        if v in ("const", "static"):
            if i + 1 < n and toks[i + 1].value == "{":
                if i + 1 in match:
                    end = match[i + 1]
                    forbidden_ranges.append((toks[i].start, toks[end].end))
                    i = end + 1
                    continue
            elif not (i + 1 < n and toks[i + 1].value in ("fn", "unsafe", "extern")):
                j, depth = i + 1, 0
                while j < n:
                    tv = toks[j].value
                    if tv in "([{":
                        depth += 1
                    elif tv in ")]}":
                        if depth == 0:
                            break
                        depth -= 1
                    elif tv == ";" and depth == 0:
                        forbidden_ranges.append((toks[i].start, toks[j].end))
                        j += 1
                        break
                    j += 1
                i = j
                continue
        i += 1

    # Exclude tokens inside macro invocations (`foo!(...)`, `foo![...]`, `foo!{...}`).
    macro_toks = set()
    for i, t in enumerate(toks):
        if t.value == "!" and i + 1 < n and toks[i + 1].value in "([{" and i + 1 in match:
            macro_toks.update(range(i + 1, match[i + 1] + 1))

    # Forward-scan from every `fn` item keyword (never backward across completed `{...}` blocks)
    # following Rust's grammar: `[const ...] fn <ident> [<generics>] ( <params> ) [-> <ret>] [where ...] { <body> }`.
    for i, t in enumerate(toks):
        if t.value != "fn" or i in macro_toks or (i > 0 and toks[i - 1].value == "#"):
            continue
        if i + 1 >= n or toks[i + 1].value in ("(", "<", ";", "{", "}", ")", "]", ","):
            continue
        j = i + 2
        if j < n and toks[j].value == "<":
            gdepth = 0
            while j < n:
                gv = toks[j].value
                if gv in "([":
                    j = match.get(j, j) + 1
                    continue
                if gv == "<":
                    gdepth += 1
                elif gv == ">":
                    gdepth -= 1
                    if gdepth == 0:
                        j += 1
                        break
                elif gv in (";", "{", "}"):
                    break
                j += 1
        if j >= n or toks[j].value != "(" or j not in match:
            continue
        j = match[j] + 1
        has_rpit = False
        in_ret = False
        saw_where = False
        body_open = None
        while j < n:
            jv = toks[j].value
            if jv == ";":
                break
            if jv == "{" and j in match:
                body_open = j
                break
            if jv == "-" and j + 1 < n and toks[j + 1].value == ">":
                if not saw_where:
                    in_ret = True
                j += 2
                continue
            if jv == "where":
                saw_where = True
                in_ret = False
                j += 1
                continue
            if jv in "([":
                end_d = match.get(j, j)
                if in_ret:
                    for m in range(j + 1, end_d):
                        if toks[m].value == "impl":
                            has_rpit = True
                            break
                j = end_d + 1
                continue
            if in_ret and jv == "impl":
                has_rpit = True
            j += 1

        if body_open is None or body_open in macro_toks:
            continue
        body_close = match[body_open]
        saw_const = False
        k = i - 1
        while k >= 0 and toks[k].value not in (";", "{", "}", "]", ",", "=", "(", ":"):
            if toks[k].value in ")]":
                k = match.get(k, k) - 1
                continue
            if toks[k].value == "const":
                saw_const = True
            k -= 1
        if saw_const:
            forbidden_ranges.append((toks[i].start, toks[body_close].end))
        else:
            forbidden_ranges.append((toks[i].start, toks[body_open].start))
            if not has_rpit:
                fn_bodies.add(body_open)

    return toks, match, fn_bodies, forbidden_ranges


def _is_forbidden(lo, hi, forbidden_ranges):
    for a, b in forbidden_ranges:
        if a < hi and lo < b:
            return True
    return False


def _enclosing_braces(toks, match, lo, hi):
    """Return list of `(open_idx, close_idx)` for all `{ ... }` strictly containing `[lo, hi)`, innermost first."""
    out = []
    for o, c in match.items():
        if o < c and toks[o].value == "{":
            if toks[o].end <= lo and hi <= toks[c].start:
                out.append((o, c))
    out.sort(key=lambda pair: toks[pair[1]].end - toks[pair[0]].start)
    return out


def _apply_row_in_slice(text, span, row, s1, s2_post):
    a, b = span
    sub = text[a:b]
    r0, r1 = s1[0] - a, s1[1] - a
    if r0 < 0 or r1 > len(sub):
        return None
    mut = sub[:r0] + row["new"] + sub[r1:]
    if "old2" in row:
        if s2_post is None:
            return None
        delta = len(row["new"]) - (s1[1] - s1[0])
        post_b = b + delta
        if s2_post[0] < a or s2_post[1] > post_b:
            return None
        q0, q1 = s2_post[0] - a, s2_post[1] - a
        if q0 < 0 or q1 > len(mut):
            return None
        mut = mut[:q0] + row["new2"] + mut[q1:]
    return mut


def _balanced_delims(code):
    """Sanity check that a mutated snippet has balanced (), [], {} (ignoring strings/comments)."""
    try:
        toks = [t for t in anchor._tokens(code) if not _is_comment(t)]
    except anchor.AnchorError:
        return False
    stack = []
    for t in toks:
        v = t.value
        if v in "([{":
            stack.append(v)
        elif v in ")]}":
            want = {")": "(", "]": "[", "}": "{"}[v]
            if not stack or stack[-1] != want:
                return False
            stack.pop()
    return not stack


def find_lifted_site(text, struct, row):
    """Return `("block", (char_lo, char_hi), mutated_fn_body)` for a switchable Rust row, or `None`.
    Only lifts the innermost enclosing non-`const`, non-RPIT `fn` body."""
    toks, match, fn_bodies, forbidden_ranges = struct
    path, scope = row["file"], row.get("scope")
    try:
        s1 = anchor._one(text, row["old"], scope, path, "old")
        s2_post = None
        if "old2" in row:
            m1 = anchor._replace(text, s1, row["new"])
            s2_post = anchor._one(m1, row["old2"], scope, path, "old2")
            delta = len(row["new"]) - (s1[1] - s1[0])
            if s2_post[0] >= s1[0] + len(row["new"]):
                s2_orig = (s2_post[0] - delta, s2_post[1] - delta)
            elif s2_post[1] <= s1[0]:
                s2_orig = s2_post
            else:
                s2_orig = s1
            lo, hi = min(s1[0], s2_orig[0]), max(s1[1], s2_orig[1])
        else:
            lo, hi = s1
    except anchor.AnchorError:
        return None

    if _is_forbidden(lo, hi, forbidden_ranges):
        return None

    for o, c in _enclosing_braces(toks, match, lo, hi):
        if o in fn_bodies:
            blk_span = (toks[o].start, toks[c].end)
            mut = _apply_row_in_slice(text, blk_span, row, s1, s2_post)
            if mut is not None and _balanced_delims(mut):
                return ("block", blk_span, mut)
            return None
    return None


def build_file_schema(text, items, max_block_lines=250, max_same_big_block=16, big_block_lines=80):
    """Build schema-instrumented Rust source for one file.

    `items` is `[(mut_id: int, row: dict), ...]`.
    Returns `(new_text, included_ids: set[int], id_line_ranges: dict[int, tuple[int, int]])`.
    """
    struct = _parse_structure(text)
    by_span = {}
    for mut_id, row in items:
        res = find_lifted_site(text, struct, row)
        if res is None:
            continue
        _kind, span, mut_slice = res
        lines = text[span[0]:span[1]].count("\n") + 1
        if lines > max_block_lines:
            continue
        slot = by_span.get(span)
        if slot is None:
            by_span[span] = {"entries": [(mut_id, mut_slice)], "lines": lines}
        else:
            if lines > big_block_lines and len(slot["entries"]) >= max_same_big_block:
                continue
            slot["entries"].append((mut_id, mut_slice))

    if not by_span:
        return text, set(), {}

    ordered = sorted(by_span.keys(), key=lambda s: (s[0], -(s[1] - s[0])))
    accepted = []
    for sp in ordered:
        if any(prev[0] < sp[0] < prev[1] < sp[1] or sp[0] < prev[0] < sp[1] < prev[1] for prev in accepted):
            continue
        accepted.append(sp)

    children = {sp: [] for sp in accepted}
    roots = []
    for sp in accepted:
        parent = None
        for cand in accepted:
            if cand != sp and cand[0] <= sp[0] and sp[1] <= cand[1]:
                if parent is None or (cand[1] - cand[0]) < (parent[1] - parent[0]):
                    parent = cand
        if parent is None:
            roots.append(sp)
        else:
            children[parent].append(sp)
    roots.sort()
    for ch in children.values():
        ch.sort()

    included = set()
    chunks = []
    arm_byte_ranges = {}
    out_len = 0

    def emit(s):
        nonlocal out_len
        chunks.append(s)
        out_len += len(s)

    def emit_range_with_kids(lo, hi, kids):
        pos = lo
        for ksp in kids:
            emit(text[pos:ksp[0]])
            emit_node(ksp)
            pos = ksp[1]
        emit(text[pos:hi])

    def emit_node(sp):
        entries = by_span[sp]["entries"]
        kids = children[sp]
        for mid, _ in entries:
            included.add(mid)

        node_start = out_len
        emit("{ ")
        if len(entries) == 1:
            mid, mslice = entries[0]
            emit(f"if {SWITCH_EXPR} == {mid} ")
            a = out_len
            emit(mslice)
            emit("\n")
            arm_byte_ranges[mid] = (a, out_len)
            emit(" else ")
            emit_range_with_kids(sp[0], sp[1], kids)
            emit("\n")
        else:
            emit(f"match {SWITCH_EXPR} {{ ")
            for mid, mslice in entries:
                emit(f"{mid} => ")
                a = out_len
                emit(mslice)
                emit("\n")
                arm_byte_ranges[mid] = (a, out_len)
                emit(", ")
            emit("_ => ")
            emit_range_with_kids(sp[0], sp[1], kids)
            emit("\n }")
        emit(" }")
        if len(entries) == 1:
            arm_byte_ranges[entries[0][0]] = (node_start, out_len)

    emit_range_with_kids(0, len(text), roots)
    new_text = "".join(chunks)

    id_line_ranges = {}
    for mid, (a, b) in arm_byte_ranges.items():
        l1 = new_text.count("\n", 0, a) + 1
        l2 = new_text.count("\n", 0, b) + 1
        id_line_ranges[mid] = (l1, l2)
    return new_text, included, id_line_ranges


def self_test():
    src = (
        "const C: usize = 10;\n"
        "const fn cf(x: usize) -> usize { x + 1 }\n"
        "fn rpit() -> impl ::std::fmt::Debug { 1u8 }\n"
        "macro_rules! def_b { ($id:ident, $v:expr) => { let $id: i32 = $v; }; }\n"
        "fn work(a: i32, b: i32) -> i32 {\n"
        "    fn inner(v: i32) -> i32 { v * 2 }\n"
        "    let x: i32 = a + b;\n"
        "    if x > 0 {\n"
        "        return inner(x);\n"
        "    }\n"
        "    x - 1\n"
        "}\n"
        "fn infer_let() -> bool {\n"
        "    let x = 1u8;\n"
        "    x == 1 || ::std::mem::size_of_val(&x) == 4\n"
        "}\n"
        "fn infer_assign() -> bool {\n"
        "    let x;\n"
        "    x = 1u8;\n"
        "    x == 1 || ::std::mem::size_of_val(&x) == 4\n"
        "}\n"
        "fn infer_annotated_ref() -> bool {\n"
        "    let y = 1;\n"
        "    let ok: bool = y == 1u8 || ::std::mem::size_of_val(&y) == 4;\n"
        "    ok\n"
        "}\n"
        "fn infer_tail() -> bool {\n"
        "    let x = 1;\n"
        "    x == 1u8 || ::std::mem::size_of_val(&x) == 4\n"
        "}\n"
        "fn infer_vec() -> bool {\n"
        "    let mut v = Vec::new();\n"
        "    v.push(1u8);\n"
        "    v[0] == 1 || ::std::mem::size_of_val(&v[0]) == 4\n"
        "}\n"
        "fn infer_if_block(c: bool) -> bool {\n"
        "    let x = if c { 1u8 } else { 3 };\n"
        "    x == 1 || ::std::mem::size_of_val(&x) == 4\n"
        "}\n"
        "fn infer_after_helper() -> bool {\n"
        "    let x;\n"
        "    fn helper() {}\n"
        "    { x = 1u8; }\n"
        "    x == 1 || ::std::mem::size_of_val(&x) == 4\n"
        "}\n"
        "fn infer_closure() -> bool {\n"
        "    let f = |z| z == 1u8 || ::std::mem::size_of_val(&z) == 4;\n"
        "    f(1)\n"
        "}\n"
        "fn scoped_two() -> i32 {\n"
        "    let mut v: i32 = 1;\n"
        "    v += 10;\n"
        "    v += 20;\n"
        "    v\n"
        "}\n"
        "fn macro_bind() -> i32 {\n"
        "    let b: i32 = 100;\n"
        "    def_b!(b, 7);\n"
        "    b + 1\n"
        "}\n"
        "fn main() {\n"
        "    let _ = format!(\"{:?}\", rpit());\n"
        "    println!(\"{},{},{},{},{},{},{},{},{},{},{},{}\",\n"
        "        work(2, 3), work(-2, 2), infer_let(), infer_assign(), infer_annotated_ref(),\n"
        "        infer_tail(), infer_vec(), infer_if_block(true), infer_after_helper(), infer_closure(), scoped_two(), macro_bind());\n"
        "}\n"
    )
    rows = [
        (1, {"file": "t.rs", "old": "a + b", "new": "a - b"}),
        (2, {"file": "t.rs", "old": "v * 2", "new": "v * 3"}),
        (3, {"file": "t.rs", "old": "const C: usize = 10;", "new": "const C: usize = 20;"}),
        (4, {"file": "t.rs", "old": "x + 1", "new": "x + 2"}),
        (5, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_let"}),
        (6, {"file": "t.rs", "old": "v += 10;", "new": "v += 10000;", "old2": "v += 20;", "new2": "v += 200;", "scope": "fn scoped_two"}),
        (7, {"file": "t.rs", "old": "x > 0", "new": "x >= 0"}),
        (8, {"file": "t.rs", "old": "a + b", "new": "a * b"}),
        (9, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_assign"}),
        (10, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_annotated_ref"}),
        (11, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_tail"}),
        (12, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_vec"}),
        (13, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_if_block"}),
        (14, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_closure"}),
        (15, {"file": "t.rs", "old": "def_b!(b, 7);", "new": "def_b!(b, 9);", "scope": "fn macro_bind"}),
        (16, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn rpit"}),
        (17, {"file": "t.rs", "old": "1u8", "new": "2", "scope": "fn infer_after_helper"}),
    ]
    # Verify ordinary block `{ x = 1u8; }` after `fn helper() {}` is NOT in `fn_bodies` (lifts `infer_after_helper` body).
    st = _parse_structure(src)
    assign_blk_pos = src.index("{ x = 1u8; }")
    assert all(st[0][o].start != assign_blk_pos for o in st[2]), "self-test: ordinary block after local fn must not be in fn_bodies"
    site17 = find_lifted_site(src, st, rows[16][1])
    assert site17 is not None and "fn helper()" in site17[2], f"self-test: block after helper lifts enclosing fn body: {site17}"

    out, inc, ranges = build_file_schema(src, rows)
    want_inc = {1, 2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 17}
    assert inc == want_inc, f"self-test: expected non-const, non-RPIT runtime rows only: {inc}"
    assert 3 not in inc and 4 not in inc and 16 not in inc, "self-test: const, const fn, and -> impl Trait excluded"
    # Nested `fn inner` inside `fn work`: parent (work) mutant arms contain uninstrumented `v * 2`,
    # while child (inner: `v * 3`) appears only inside work's `_ =>` original arm.
    p_idx, c_idx = out.index("x >= 0"), out.index("v * 3")
    assert p_idx < c_idx and "EZSDR_MUTANT" not in out[p_idx:out.index("_ => ", p_idx)], "self-test: nested fn child only in parent original arm"
    assert set(ranges) == want_inc and all(1 <= a <= b for a, b in ranges.values()), f"self-test: valid line ranges: {ranges}"

    # Compiled differential oracle with real `rustc`: compile the schema binary once, compile the uninstrumented
    # original and EVERY included textual mutant independently, and assert exact output equality for 0 and every mid.
    def compile_and_run(tmp, name, code, env=None):
        rs, exe = os.path.join(tmp, f"{name}.rs"), os.path.join(tmp, name)
        with open(rs, "w", encoding="utf-8") as f:
            f.write(code)
        comp = subprocess.run(["rustc", "--edition=2021", rs, "-o", exe], capture_output=True, text=True)
        assert comp.returncode == 0, f"self-test: rustc failed on {name}:\n{comp.stderr}\n{code}"
        return subprocess.run([exe], env=env, capture_output=True, text=True, check=True).stdout.strip()

    with tempfile.TemporaryDirectory() as tmp:
        schema_rs, schema_exe = os.path.join(tmp, "schema.rs"), os.path.join(tmp, "schema")
        with open(schema_rs, "w", encoding="utf-8") as f:
            f.write(out)
        comp = subprocess.run(["rustc", "--edition=2021", schema_rs, "-o", schema_exe], capture_output=True, text=True)
        assert comp.returncode == 0, f"self-test: rustc failed on schema output:\n{comp.stderr}\n{out}"
        run_sel = lambda sel: subprocess.run([schema_exe], env=dict(os.environ, EZSDR_MUTANT=str(sel)), capture_output=True, text=True, check=True).stdout.strip()

        orig_out = compile_and_run(tmp, "orig", src)
        assert run_sel(0) == orig_out, f"self-test: switch 0 ({run_sel(0)}) != orig ({orig_out})"
        for mid, row in rows:
            if mid not in inc:
                continue
            textual_src = anchor.apply(src, row)
            textual_out = compile_and_run(tmp, f"mut_{mid}", textual_src)
            schema_out = run_sel(mid)
            assert schema_out == textual_out, f"self-test: mutant {mid} schema ({schema_out}) != textual ({textual_out})"

    print("schema.py self-test: ok")
    return 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--self-test"]:
        sys.exit(self_test())
    print(__doc__)
    sys.exit(2)
