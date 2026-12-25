"""Native-only cold-process latency (run from repository root)."""
from __future__ import annotations

import json
import math
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from tests.support_handoff import PROMPT, packet  # noqa: E402

target = Path(os.environ.get('CARGO_TARGET_DIR', ROOT / 'native/handoff-packet/target'))
BINARY = target / 'release' / ('handoff-packet.exe' if os.name == 'nt' else 'handoff-packet')
scratch = tempfile.TemporaryDirectory(prefix='stop-benchmark-', dir=target)
repo = Path(scratch.name) / 'repo'
# The invented project of the console's case file, with the source that the prompt names.
case = json.loads((ROOT / 'native/handoff-packet/tests/fixtures/ontology/console.json').read_text())
for name, text in {**case['files'], 'src/example.py': 'pass\n'}.items():
    (repo / name).parent.mkdir(parents=True, exist_ok=True)
    (repo / name).write_text(text, encoding='utf-8')
for argv in [('init', '-q'), ('add', '-A'),
             ('-c', 'user.name=b', '-c', 'user.email=b@example.com', 'commit', '-qm', 'b')]:
    subprocess.run(['git', '-C', str(repo), *argv], check=True)
supply = dict(hook_event_name='UserPromptSubmit', cwd=str(repo), prompt=PROMPT)
answer = subprocess.run([str(BINARY)], input=json.dumps(supply).encode(), capture_output=True,
                        timeout=10, check=True).stdout
context = json.loads(answer)['hookSpecificOutput']['additionalContext']
PINS = context[context.index('handoff pins:'):context.index('\nOwner boundary')]
transcript = Path(scratch.name) / 'session.jsonl'
transcript.write_text(json.dumps({'type': 'user', 'message': {'content': PROMPT}}) + '\n',
                      encoding='utf-8')
stop_bodies = {'Stop no packet': 'Reading the sources.',
               'Stop valid': packet(PINS).replace('example:review', 'kettle:review'),
               'Stop defective': packet('')}
results = []
for label, tool, prompt in [('Read', 'Read', PROMPT + '\nNo commands.'),
                             ('Bash x', 'Bash', 'x'),
                             ('ordinary Bash', 'Bash', 'Inspect the repository.'),
                             ('handoff deny', 'Bash', PROMPT + '\nNo commands.'),
                             ('submit ordinary', '', 'Inspect the repository.'),
                             ('submit forbidden', '', PROMPT + '\nNo commands.'),
                             ('SessionStart', '', '')] + [
                                 (name, '', PROMPT) for name in stop_bodies]:
    raw = json.dumps(dict(hook_event_name='PreToolUse', tool_name=tool,
                          prompt=prompt, tool_input={'command': 'pwd'})).encode()
    if not tool:
        raw = json.dumps(dict(hook_event_name='UserPromptSubmit', prompt=prompt)).encode()
    if label in stop_bodies:
        raw = json.dumps(dict(hook_event_name='Stop', cwd=str(repo),
                              transcript_path=str(transcript), stop_hook_active=False,
                              last_assistant_message=stop_bodies[label])).encode()
    native = (BINARY.with_name('runtime-continuity' + BINARY.suffix)
              if label == 'SessionStart' else BINARY)
    timings = {'Rust native': []}
    for _ in range(30):
        start = time.perf_counter_ns()
        result = subprocess.run([str(native)], input=raw, capture_output=True, timeout=10,
                                env=dict(os.environ, PYTHONUTF8='1'))
        elapsed = (time.perf_counter_ns() - start) / 1_000_000
        assert result.returncode == (2 if label == 'handoff deny' else 0)
        if label == 'Stop valid':
            assert result.stdout == b'' and result.stderr == b''
        elif label == 'Stop defective':
            assert json.loads(result.stdout)['decision'] == 'block'
        timings['Rust native'].append(elapsed)
    for implementation, samples in timings.items():
        results.append(dict(fixture=label, implementation=implementation, samples=len(samples),
                            median_ms=round(statistics.median(samples), 3),
                            p90_ms=round(sorted(samples)[math.ceil(0.9 * len(samples)) - 1], 3)))
scratch.cleanup()
print(json.dumps(results, indent=2))
