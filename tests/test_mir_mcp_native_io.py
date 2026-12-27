"""Native handoff IO and Git oracles against the standalone Python server."""
from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys

from support_mcp_native import REFERENCE, ask, both, request, run, still, structured, wire
from support_mcp_native import independent as independent
from support_mcp_native import native as native
from support_mcp_server import (
    FIXED_METADATA,
    METADATA_REDIRECTIONS,
    PROTECTED_NAMES,
    READ_REDIRECTION_KEYS,
    git_directory,
    setup_git,
)

POSIX = sys.platform != 'win32'
SECRET = 'DO_NOT_DISCLOSE_SENTINEL'
MAPPING = {'contract': {'id': 'mir.common-semantics', 'version': '1.1.0'},
           'domain': {'concepts': [{'name': 'source', 'ref': 'source.txt'}] * 2}}


class Table:
    """Requests with a directory for each state; one server run answers all of them."""

    def __init__(self, base):
        self.base, self.rows, self.codes = base, [], {}

    def target(self, name, files=None, profile='slug = "fixture"\n', mapping=None):
        root = self.base / name
        for relative, raw in {
            '.mir/repo-profile.toml': profile.encode(),
            '.mir/ontology-map.json': (mapping or json.dumps(MAPPING)).encode(),
            'source.txt': b'source\r\n\x1a\x00\xff', 'second.txt': b'second\n', **(files or {}),
        }.items():
            (root / relative).parent.mkdir(parents=True, exist_ok=True)
            (root / relative).write_bytes(raw)
        return root

    def add(self, name, code, root, paths=('source.txt',), **extra):
        self.codes[name] = code
        self.rows.append((name, 'handoff_pins', {
            'target_root': str(root), 'paths': paths, **extra}))

    def answers(self, command):
        replies = both(command, self.rows, still)
        for name, code in self.codes.items():
            assert (name, (replies[name]['error'] or {}).get('code')) == (name, code)
        assert 'SENTINEL' not in json.dumps(list(replies.values()))
        return replies


def commit(root):
    setup_git(root, 'init', '-q')
    # Git for Windows needs long-path support for a deep fixture; the server keeps
    # repository configuration, so a real long-path repository is represented.
    if not POSIX:
        setup_git(root, 'config', 'core.longpaths', 'true')
    setup_git(root, 'add', '--', '.')
    setup_git(root, 'commit', '-qm', 'fixture')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_handoff_refusals(independent, tmp_path):
    table = Table(tmp_path)
    plain = table.target('plain', {'large': b'x' * 1048577,
                                   **dict.fromkeys(PROTECTED_NAMES, SECRET.encode())})
    for name in PROTECTED_NAMES:
        table.add(name, 'E_PROTECTED', plain, [name])
    for name, code, paths, extra in [
        ('parent', 'E_PATH', ['nested/../../outside'], {}),
        ('absolute', 'E_PATH', ['/absolute'], {}),
        ('over the file limit', 'E_LIMIT', ['large'], {}),
        ('page size is a boolean', 'E_SCHEMA', ['source.txt'], {'page_size': True}),
        ('page size is a float', 'E_SCHEMA', ['source.txt'], {'page_size': 1.0}),
        ('page size 0', 'E_SCHEMA', ['source.txt'], {'page_size': 0}),
        ('page size over 64', 'E_SCHEMA', ['source.txt'], {'page_size': 65}),
        ('no paths', 'E_SCHEMA', [], {}),
        ('a path twice', 'E_SCHEMA', ['source.txt', 'source.txt'], {}),
        ('an empty path', 'E_SCHEMA', [''], {}),
        ('paths are a text', 'E_SCHEMA', 'source.txt', {}),
    ]:
        table.add(name, code, plain, paths, **extra)
    if POSIX:
        (plain / 'link').symlink_to(plain / 'source.txt')
        table.add('link inside the root', 'E_PATH', plain, ['link'])
        os.mkfifo(plain / 'fifo')
        table.add('FIFO does not block', 'E_PATH', plain, ['fifo'])
        table.add('root with a NUL', 'E_FORMAT', f'{plain}/invalid\0root')
    else:
        for path, code in {'.env::$DATA': 'E_PATH', 'NUL.txt': 'E_PATH', 'name.': 'E_PATH'}.items():
            table.add(path, code, plain, [path])
    for name, code, root in [
        ('relative root', 'E_PATH', 'relative'),
        ('root through its parent', 'E_PATH', plain / '..' / plain.name),
        ('missing root', 'E_IO', tmp_path / 'missing'),
        ('root is a file', 'E_IO' if POSIX else 'E_PATH', plain / 'source.txt'),
    ]:
        table.add(name, code, root)
    for name, code, profile in [
        ('malformed profile', 'E_FORMAT', 'malformed = ['),
        ('profile section is a text', 'E_FORMAT', 'paths = "invalid"\n'),
        ('protected paths are a text', 'E_FORMAT', '[paths]\nprotected_paths="source.txt"\n'),
        ('protected path is a boolean', 'E_FORMAT', '[safety]\nsecret_paths=[false]\n'),
        ('protected at the top', 'E_PROTECTED', 'protected_paths=["source.txt"]\n'),
        ('protected in paths', 'E_PROTECTED', '[paths]\nprotected_paths=["source.txt"]\n'),
        ('secret in paths', 'E_PROTECTED', '[paths]\nsecret_paths=["source.txt"]\n'),
        ('protected in safety', 'E_PROTECTED', '[safety]\nprotected_paths=["source.txt"]\n'),
        ('secret in safety', 'E_PROTECTED', '[safety]\nsecret_paths=["source.txt"]\n'),
        ('secrets in boundaries', 'E_PROTECTED', '[boundaries]\nsecrets=["source.txt"]\n'),
    ]:
        table.add(name, code, table.target(name, profile=profile))
    for name, code, mapping in [
        ('duplicate key in the map', 'E_FORMAT', '{"contract":{"id":"a","id":"b"}}'),
        ('contract is a list', 'E_FORMAT', '{"contract":[]}'),
        ('contract version is a number', 'E_FORMAT', '{"contract":{"version":1}}'),
        ('reference outside', 'E_PATH', '{"domain":{"concepts":[{"ref":"../outside"}]}}'),
        ('reference protected', 'E_GIT', '{"domain":{"concepts":[{"ref":".env"}]}}'),
    ]:
        table.add(name, code, table.target(name, mapping=mapping))
    deep = {f'{"/".join(str(i) + "a" * 95 for i in range(8))}/source-{i}.txt': b'fixture\n'
            for i in range(16)}
    table.add('unknowns over the envelope', 'E_LIMIT', table.target('w', deep), list(deep),
              page_size=16)
    table.answers(independent)


def test_handoff_pins(independent, tmp_path):
    table = Table(tmp_path)
    paths = ['source.txt', 'second.txt', 'missing.txt']
    plain = table.target('plain', {'full': b'x' * 1048576})
    unmapped, unborn = table.target('unmapped'), table.target('unborn')
    (unmapped / '.mir/ontology-map.json').unlink()
    setup_git(unborn, 'init', '-q')
    work = table.target('work tree', {'.env': SECRET.encode()})
    commit(work)
    (work / 'second.txt').write_bytes(b'committed later\n')
    setup_git(work, 'commit', '-qam', 'second')
    (work / 'second.txt').write_bytes(b'changed\n')
    (work / '.env').write_text(SECRET + ' changed')
    deep = {f'{"/".join(str(i) + "a" * 95 for i in range(8))}/source-{i}.txt': b'fixture\n'
            for i in range(16)}
    wide = table.target('w', deep)
    commit(wide)
    table.add('plain', 'E_GIT', plain, [*paths, 'full'])
    table.add('unmapped', 'E_GIT', unmapped)
    table.add('unborn', None, unborn, paths)
    table.add('work', None, work, paths)
    table.add('wide', None, wide, list(deep), page_size=16)
    replies = table.answers(independent)

    pins = {name: reply['data'] for name, reply in replies.items()}
    first, _, missing, full = pins['plain']['sources']
    assert first['sha256'] == digest(plain / 'source.txt')
    assert full['sha256'] == digest(plain / 'full')
    assert missing['sha256'] is missing['revision'] is None
    assert any(item.startswith('missing.txt:') for item in pins['plain']['unknowns'])
    assert pins['plain']['head'] is pins['unborn']['head'] is None
    assert pins['unmapped']['mapping_sha256'] is None
    assert pins['unmapped']['sources'][0]['sha256'] == digest(unmapped / 'source.txt')
    head, before = (setup_git(work, 'rev-parse', name) for name in ('HEAD', 'HEAD~1'))
    assert (pins['work']['head'], pins['work']['dirty']) == (head, True)
    assert [(source['revision'], source['modified_vs_head'])
            for source in pins['work']['sources'][:2]] == [(before, False), (head, True)]
    # Sixteen long paths do not fit into one answer: the page shrinks and goes on.
    assert 0 < len(pins['wide']['sources']) < 16 and replies['wide']['next_cursor']
    assert len(json.dumps(replies['wide'], ensure_ascii=False, separators=(',', ':'))
               .encode()) <= 15360


def test_handoff_pins_leave_the_index_alone(independent, tmp_path):
    """`git diff` would write new file times into it, also with `--no-optional-locks`."""
    table = Table(tmp_path)
    root = table.target('work')
    commit(root)
    index = root / '.git/index'
    before = index.read_bytes()
    for path in ('source.txt', 'second.txt'):
        os.utime(root / path, (1_000_000_000, 1_000_000_000))
    (root / 'second.txt').write_bytes(b'changed\n')
    table.add('touched', None, root, ['source.txt', 'second.txt'])
    for command in (REFERENCE, independent):
        sources = structured(ask(command, table.rows)['touched'])['data']['sources']
        assert [source['modified_vs_head'] for source in sources] == [False, True]
        assert index.read_bytes() == before


# The dialect itself is in `git.rs`; these rows prove that the handoff asks before it runs Git.
CONFIGS = ['[InClUdE.path]\nvalue = /outside/SENTINEL\n', '[filter "a"]\nclean = SENTINEL\n',
           '[submodule "a"]\nactive = true\n', '[extensions]\nworktreeConfig = true\n',
           '[core]\ngitDir = /outside/SENTINEL\n', '[bad section\n', '[core]\n1invalid = true\n',
           *(f'[{section}]\n{key} = /outside/SENTINEL\n' for section, key in READ_REDIRECTION_KEYS)]


def test_handoff_keeps_its_file_pins_when_git_is_refused(independent, tmp_path):
    table = Table(tmp_path / 'targets')
    outside = tmp_path / 'outside'
    outside.write_text(SECRET)

    def state(name):
        root = table.target(f'{len(table.rows)}')
        table.add(name, 'E_GIT', root)
        return root, git_directory(root)

    for config in CONFIGS:
        (state(config)[1] / 'config').write_text(config)
    for relative in METADATA_REDIRECTIONS:
        path = state(f'{relative} exists')[0] / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('/outside/SENTINEL\n')
    for relative in FIXED_METADATA if POSIX else []:
        root, metadata = state(f'{relative} is a link')
        path = root / relative
        if path.is_dir():
            path.rename(metadata / (path.name + '-original'))
        elif path.exists():
            path.unlink()
        path.symlink_to(outside)
    if POSIX:
        _, metadata = state('refs are a link behind a detached head')
        (metadata / 'HEAD').write_text('a' * 40 + '\n')
        (metadata / 'refs').rename(metadata / 'original')
        (metadata / 'refs').symlink_to(metadata / 'original', target_is_directory=True)
        for name, place in [('.git is a link', lambda path: path.symlink_to(
                git_directory(tmp_path / 'other'), target_is_directory=True)),
                            ('.git is a FIFO', os.mkfifo)]:
            table.add(name, 'E_GIT', table.target(name))
            place(tmp_path / 'targets' / name / '.git')
    table.add('.git is a file', 'E_GIT', table.target(
        'file', {'.git': b'gitdir: /outside/SENTINEL\n'}))
    for name, reply in table.answers(independent).items():
        pins, [source] = reply['data'], reply['data']['sources']
        assert (pins['head'], pins['dirty'], source['revision'], source['modified_vs_head']) == (
            None, None, None, None), name
        assert source['sha256'] == digest(tmp_path / 'targets/0/source.txt'), name
        assert pins['mapping_sha256'], name


def test_handoff_cursor_continues_in_the_other_runtime(independent, tmp_path):
    target = Table(tmp_path).target('work tree')
    commit(target)
    paths = ['source.txt', 'second.txt', 'missing.txt']

    def page(name, **extra):
        return name, 'handoff_pins', {'target_root': str(target), 'paths': paths,
                                      'page_size': 1, **extra}

    # Each invocation starts a new process; either runtime can consume the cursor.
    first = structured(ask(REFERENCE, [page('first')])['first'])['next_cursor']
    second = both(independent, [page('second', cursor=first)], still)['second']
    third = both(independent, [page('third', cursor=second['next_cursor'])], still)['third']
    assert [[source['path'] for source in value['data']['sources']]
            for value in (second, third)] == [paths[1:2], paths[2:]]
    assert third['next_cursor'] is None
    refused = both(independent, [page('size', cursor=first, page_size=2),
                                 page('paths', cursor=first, paths=paths[::-1])])
    (target / 'source.txt').write_bytes(b'changed\n')
    refused |= both(independent, [page('source', cursor=first)])
    assert {name: value['error'] for name, value in refused.items()} == dict.fromkeys(
        ('size', 'paths', 'source'), {'code': 'E_CURSOR'})


def test_native_worker_is_argv_only_and_cannot_forward(native, tmp_path):
    payload = wire(request('tools/call', {'name': 'ontology_lookup', 'arguments': {
        'target_root': str(tmp_path), 'paths': ['file']}}))
    assert structured(run([native[0], '--internal-native'], payload))['error'] == {
        'code': 'E_SCHEMA'}
    bad = subprocess.run([native[0], '--internal-native', 'extra'], input=payload,
                         capture_output=True, timeout=5)
    assert (bad.returncode, bad.stdout, bad.stderr) == (2, b'', b'')
