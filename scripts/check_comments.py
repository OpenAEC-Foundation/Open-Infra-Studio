#!/usr/bin/env python3
import ast
import io
import os
import re
import subprocess
import sys
import tokenize
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PYTHON_DIRECTIVE = re.compile(r'#\s*(noqa\b|type:|pragma\b|fmt:|-\*-\s*coding)')
IDENT = re.compile(r'[A-Za-z0-9_]')
HEREDOC = re.compile(r'<<(-?)\s*([\'"]?)([A-Za-z_][A-Za-z0-9_]*)\2')


def rust_comments(text):
    found = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith('//', i):
            end = text.find('\n', i)
            end = n if end < 0 else end
            found.append((i, end))
            i = end
        elif text.startswith('/*', i):
            start, depth = i, 0
            while i < n:
                if text.startswith('/*', i):
                    depth += 1
                    i += 2
                elif text.startswith('*/', i):
                    depth -= 1
                    i += 2
                    if depth == 0:
                        break
                else:
                    i += 1
            found.append((start, i))
        elif c == '"':
            i = skip_string(text, i + 1)
        elif c in 'rbc' and (i == 0 or not IDENT.match(text[i - 1])):
            j = i + 1
            if c in 'bc' and j < n and text[j] == 'r':
                j += 1
            if text[j - 1] == 'r':
                k = j
                while k < n and text[k] == '#':
                    k += 1
                if k < n and text[k] == '"':
                    close = '"' + '#' * (k - j)
                    i = text.index(close, k + 1) + len(close)
                    continue
            if c in 'bc' and j < n and text[j] == '"':
                i = skip_string(text, j + 1)
            elif c == 'b' and j < n and text[j] == "'":
                i = skip_char(text, j)
            else:
                i = skip_ident(text, i)
        elif c == "'":
            i = skip_char(text, i)
        elif IDENT.match(c):
            i = skip_ident(text, i)
        else:
            i += 1
    return found


def skip_string(text, i):
    while text[i] != '"':
        i += 2 if text[i] == '\\' else 1
    return i + 1


def skip_char(text, i):
    if text[i + 1] == '\\':
        return text.index("'", i + 3) + 1
    if i + 2 < len(text) and text[i + 2] == "'":
        return i + 3
    return i + 1


def skip_ident(text, i):
    while i < len(text) and IDENT.match(text[i]):
        i += 1
    return i


def shell_comments(text):
    found, heredocs, n = [], [], len(text)

    def skip_heredocs(i):
        while heredocs and i < n:
            end = text.find('\n', i)
            end = n if end < 0 else end
            word, strip_tabs = heredocs[0]
            if (text[i:end].lstrip('\t') if strip_tabs else text[i:end]) == word:
                heredocs.pop(0)
            i = end + 1
        return i

    def double_quoted(i):
        while text[i] != '"':
            if text[i] == '\\':
                i += 2
            elif text.startswith('$(', i):
                i = code(i + 2, nested=True)
            else:
                i += 1
        return i + 1

    def code(i, nested=False):
        depth = 0
        while i < n:
            c = text[i]
            if c == '\n':
                i = skip_heredocs(i + 1)
            elif c == '\\':
                i += 2
            elif c == "'":
                i = text.index("'", i + 1) + 1
            elif c == '"':
                i = double_quoted(i + 1)
            elif text.startswith('$(', i):
                i = code(i + 2, nested=True)
            elif nested and c == '(':
                depth += 1
                i += 1
            elif nested and c == ')':
                if depth == 0:
                    return i + 1
                depth -= 1
                i += 1
            elif text.startswith('<<', i) and not text.startswith('<<<', i):
                match = HEREDOC.match(text, i)
                if match:
                    heredocs.append((match.group(3), bool(match.group(1))))
                    i = match.end()
                else:
                    i += 2
            elif c == '#' and (i == 0 or text[i - 1] in ' \t\n;|&()') and not (i == 0 and text.startswith('#!')):
                end = text.find('\n', i)
                end = n if end < 0 else end
                found.append((i, end))
                i = end
            else:
                i += 1
        return i

    code(0)
    return found


def python_comments(text):
    found = []
    lines = [part + '\n' for part in text.split('\n')]
    lines[-1] = lines[-1][:-1]
    offsets = [0]
    for line in lines:
        offsets.append(offsets[-1] + len(line))
    for tok in tokenize.generate_tokens(io.StringIO(text).readline):
        if tok.type != tokenize.COMMENT:
            continue
        if tok.start[0] == 1 and tok.string.startswith('#!'):
            continue
        if PYTHON_DIRECTIVE.match(tok.string):
            continue
        start = offsets[tok.start[0] - 1] + tok.start[1]
        found.append((start, start + len(tok.string)))
    def offset(line, byte_col):
        return offsets[line - 1] + len(lines[line - 1].encode()[:byte_col].decode())

    tree = ast.parse(text)
    for node in docstring_nodes(tree, uses_module_doc(tree)):
        doc = node.body[0]
        found.append((offset(doc.lineno, doc.col_offset), offset(doc.end_lineno, doc.end_col_offset)))
    return sorted(found)


def uses_module_doc(tree):
    return any(isinstance(node, ast.Name) and node.id == '__doc__' for node in ast.walk(tree))


def docstring_nodes(tree, module_doc_used):
    kinds = (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
    for node in ast.walk(tree):
        if not isinstance(node, kinds) or not node.body:
            continue
        first = node.body[0]
        if not (isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant) and isinstance(first.value.value, str)):
            continue
        if isinstance(node, ast.Module) and module_doc_used:
            continue
        yield node


LANGUAGES = {'.rs': rust_comments, '.py': python_comments, '.sh': shell_comments}


def read(path):
    if path.suffix == '.py':
        with tokenize.open(path) as source:
            return source.read()
    return path.read_text()


def comments(path, text):
    return LANGUAGES[path.suffix](text) if path.suffix in LANGUAGES else []


def tracked():
    patterns = [f'*{suffix}' for suffix in LANGUAGES]
    out = subprocess.run(['git', 'ls-files', '-z', *patterns], cwd=ROOT, capture_output=True, check=True).stdout
    return [ROOT / os.fsdecode(p) for p in out.split(b'\0') if p]


def main(paths):
    failed = 0
    for path in paths or tracked():
        text = read(path)
        for start, _ in comments(path, text):
            line = text.count('\n', 0, start) + 1
            print(f'{path.relative_to(ROOT)}:{line}: comment')
            failed += 1
    if failed:
        print(f'XX  {failed} comments. Code explains itself: say it with a name, a type or a test.')
        return 1
    print('OK  no comments')
    return 0


if __name__ == '__main__':
    sys.exit(main([Path(p).resolve() for p in sys.argv[1:]]))
