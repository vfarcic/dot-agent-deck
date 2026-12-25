#!/usr/bin/env python3
"""Copy one `claude_release_measure.py` capture into a committed fixture.

Not run by any test: whoever records a release runs it by hand, once per
capture chosen for the fixture set, from the checkout:

    python3 -I tests/support/claude_fixture_export.py <kind> <capture> <stem>

`<capture>` is the `capture` directory a lane-2 test printed, under
`/var/tmp/dad-claude-release-measure-*/`; `<stem>` is the fixture path
without its extension, e.g.
`tests/fixtures/claude-inbox/r5wake/claude-2.1.318-start-50x200`.

What it writes, by kind:

- `plain` (start-up, composer, layout): `<stem>.bin` is the capture's
  `trace.bin` unchanged and `<stem>.json` its `index.json` unchanged, as the
  2.1.310, 2.1.312 and 2.1.317 start-up, composer and layout fixtures are.
- `keys` (compound keys): as `plain`, plus an `end` point at the trace's
  length, which the 2.1.312 and 2.1.317 compound-key fixtures carry.
- `menus`, `history`: `<stem>.bin` unchanged; `<stem>.json` is `index.json`
  plus `source_capture` (the capture root's name), `release`,
  `executable_sha256`, `theme`, `colorterm`, `term`, `model` and `events`
  from `result.json`, `trace_sha256` (of `trace.bin`), `recorder_sha256`
  (of the `measure.py` copy the test wrote beside the capture, the recorder
  that made it), `captured_on` (`--captured-on`, default today, UTC),
  `blocked_submissions` (lines of `hook.jsonl`) and `review_status`
  `candidate`, the fields the menu fixtures carry; and `<stem>.frames.txt`
  is the capture's `rendered.txt`, the frames the Rust test replayed through
  vt100, with trailing whitespace trimmed on every line.

- `renderer` (issue #2916's renderer start-ups): as `menus` without
  `<stem>.frames.txt`, with the run's disposable working directory, the one
  path of the recording machine a start-up draws, replaced in the trace by a
  label of the same byte length, so every offset and wrap stays; `sanitization`
  says so and holds the original trace's hash. Four options trim it further,
  each recorded there too: `--hide-plan` replaces the account's plan label
  after the model name in the header by a label of the same byte length,
  `--hide-deck` does the same to the directory the deck runs from, which the
  line it types names,
  `--without FROM TO` leaves out the bytes from point FROM up to point TO,
  with the points, size changes and reads between them, and `--until POINT`
  ends the capture at that point.

It refuses a capture whose `result.json` records an error, and one whose
`trace.bin` length differs from the sum of its read lengths. `--check`
compares instead of writing, and exits non-zero on any difference.
"""
import argparse
import datetime
import hashlib
import json
import os
import re
import sys
from pathlib import Path


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def in_offset_order(index):
    """Refuses an index whose points are not in the order of their offsets.

    `without` and `until` keep or drop points by where they stand in the
    index, so a point out of order would be kept or dropped wrongly.
    """
    offsets = list(index['points'].values())
    if offsets != sorted(offsets):
        raise SystemExit(f'the points are not in the order of their offsets: {list(index["points"])}')


def without(index, events, trace, first, last):
    """`trace` with the bytes from point `first` to point `last` left out.

    Moves the index's points, size changes and reads, and the events, with it.
    """
    in_offset_order(index)
    start, end = index['points'][first], index['points'][last]
    ends, at = [], 0
    for length in index['read_lens']:
        at += length
        ends.append(at)
    if not (start < end and start in ends and end in ends):
        raise SystemExit(f'{first} to {last} is not a run of whole reads')

    def moved(items):
        return [dict(item, off=item['off'] - (end - start) * (item['off'] >= end))
                for item in items if not start <= item['off'] < end]

    names = list(index['points'])
    left_out = names[names.index(first) + 1:names.index(last)]
    index['points'] = {name: at - (end - start) * (at >= end) for name, at in index['points'].items()
                       if name not in left_out}
    index['edges'] = moved(index['edges'])
    index['read_lens'] = [length for length, at in zip(index['read_lens'], ends) if not start < at <= end]
    return moved(events), trace[:start] + trace[end:]


def until(index, events, trace, last):
    """`trace` ended at point `last`, with the index and the events."""
    in_offset_order(index)
    end, kept, at = index['points'][last], [], 0
    for length in index['read_lens']:
        if at < end:
            kept.append(length)
            at += length
    if at != end:
        raise SystemExit(f'{last} is not at the end of a read')
    names = list(index['points'])
    names = names[:names.index(last) + 1]
    index['points'] = {name: index['points'][name] for name in names}
    index['edges'] = [edge for edge in index['edges'] if edge['off'] < end]
    index['read_lens'] = kept
    return [event for event in events if event['off'] < end], trace[:end]


def build(kind, capture, captured_on, hide_plan=False, drop=None, last=None, hide_deck=False):
    capture = Path(capture)
    result = json.loads((capture / 'result.json').read_text())
    if result.get('error') is not None:
        raise SystemExit(f'{capture}: the capture recorded an error: {result["error"]}')
    index = json.loads((capture / 'index.json').read_text())
    trace = (capture / 'trace.bin').read_bytes()
    if sum(index['read_lens']) != len(trace):
        raise SystemExit(f'{capture}: read lengths do not cover trace.bin')
    out = {'.bin': trace}
    if kind in ('plain', 'keys'):
        if kind == 'keys':
            index['points']['end'] = len(trace)
        out['.json'] = (json.dumps(index, indent=2) + '\n').encode() if kind == 'keys' \
            else (capture / 'index.json').read_bytes()
        return out
    if kind == 'renderer':
        workdir = result['workdir'].encode()
        label = b'/work/'.ljust(len(workdir), b'x')
        if trace.count(workdir) == 0:
            raise SystemExit(f'{capture}: the trace does not draw its working directory whole')
        index['sanitization'] = {
            'description': 'The disposable working directory replaced by a label of the same byte length.',
            'original_trace_sha256': hashlib.sha256(trace).hexdigest(),
            'replaced': trace.count(workdir),
        }
        trace = trace.replace(workdir, label)
        if hide_deck:
            # The deck's own path in the line it types: the working
            # directory's parent, without its leading slash, which a wrapped
            # row can part from the rest.
            root = os.path.dirname(result['workdir'])[1:].encode()
            hidden = b'work/'.ljust(len(root), b'x')
            index['sanitization']['deck_replaced'] = trace.count(root)
            index['sanitization']['description'] += ' The directory the deck runs from, in the typed line, replaced the same way.'
            trace = trace.replace(root, hidden)
            index['lines'] = [line.replace(root.decode(), hidden.decode()) for line in index['lines']]
            for event in result['events']:
                if isinstance(event.get('send'), str):
                    event['send'] = event['send'].replace(root.decode(), hidden.decode())
        if hide_plan:
            plan = re.search(rb'effort \xc2\xb7 (Claude \w+)', trace)
            if plan is None:
                raise SystemExit(f'{capture}: the trace draws no plan in its header')
            hidden = b'hidden label'.ljust(len(plan[1]), b'.')[:len(plan[1])]
            index['sanitization']['plan_replaced'] = trace.count(plan[1])
            index['sanitization']['description'] += ' The account plan label after the model name replaced the same way.'
            trace = trace.replace(plan[1], hidden)
        if last:
            size = len(trace)
            result['events'], trace = until(index, result['events'], trace, last)
            index['sanitization']['ended_at'] = {'point': last, 'bytes': size - len(trace)}
            index['sanitization']['description'] += f' The bytes after point {last} left out, as ended_at says.'
        if drop:
            size = len(trace)
            result['events'], trace = without(index, result['events'], trace, *drop)
            index['sanitization']['left_out'] = {'from': drop[0], 'to': drop[1], 'bytes': size - len(trace)}
            index['sanitization']['description'] += f' The bytes from point {drop[0]} up to point {drop[1]} left out, as left_out says.'
        left = re.findall(rb'/(?:home|var|tmp|Users)/[^\x00-\x20]*|[\w.+-]+@[\w-]+\.[\w.]+|sk-ant[\w-]*', trace)
        if left:
            raise SystemExit(f'{capture}: a path, address or key is left in the trace: {left}')
        out['.bin'] = trace
    hooks = capture / 'hook.jsonl'
    index.update({
        'source_capture': capture.parent.name,
        'release': result['release'],
        'executable_sha256': result['sha256'],
        'trace_sha256': hashlib.sha256(trace).hexdigest(),
        'theme': result['theme'],
        'colorterm': result['colorterm'],
        'term': result['term'],
        'recorder_sha256': sha256(capture.parent / 'measure.py'),
        'captured_on': captured_on,
        'blocked_submissions': len(hooks.read_text().splitlines()) if hooks.exists() else 0,
        'review_status': 'candidate',
        'model': result['model'],
        'events': result['events'],
    })
    out['.json'] = (json.dumps(index, indent=2, ensure_ascii=False) + '\n').encode()
    if kind == 'renderer':
        return out
    rendered = (capture / 'rendered.txt').read_text()
    out['.frames.txt'] = ('\n'.join(line.rstrip() for line in rendered.split('\n'))).encode()
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('kind', choices=['plain', 'keys', 'menus', 'history', 'renderer'])
    parser.add_argument('capture')
    parser.add_argument('stem')
    parser.add_argument('--captured-on', default=datetime.datetime.now(datetime.timezone.utc).date().isoformat())
    parser.add_argument('--hide-plan', action='store_true')
    parser.add_argument('--hide-deck', action='store_true')
    parser.add_argument('--without', nargs=2, metavar=('FROM', 'TO'))
    parser.add_argument('--until', metavar='POINT')
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    if args.kind != 'renderer' and (args.hide_plan or args.hide_deck or args.without or args.until):
        parser.error('--hide-plan, --hide-deck, --without and --until are for the renderer kind')
    files = build(args.kind, args.capture, args.captured_on, args.hide_plan, args.without, args.until, args.hide_deck)
    differs = False
    for suffix, data in files.items():
        path = Path(args.stem + suffix)
        if args.check:
            if not path.exists() or path.read_bytes() != data:
                print(f'{path}: differs from {args.capture}', file=sys.stderr)
                differs = True
        else:
            path.write_bytes(data)
            print(f'{path}: {len(data)} bytes')
    sys.exit(1 if differs else 0)


if __name__ == '__main__':
    main()
