#!/usr/bin/env python3
"""Refresh the checked-in inventory from the server's mounted Axum routers."""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[3]
CONTRACT = ROOT / 'crates/server-contract'
INVENTORY = CONTRACT / 'data/contract-inventory.json'


def expressions(source, marker):
    """Yield balanced call contents, ignoring parentheses inside strings."""
    for match in re.finditer(re.escape(marker) + r'\s*\(', source):
        start = match.end()
        depth, quoted, escaped = 1, False, False
        for i in range(start, len(source)):
            c = source[i]
            if quoted:
                if escaped:
                    escaped = False
                elif c == '\\':
                    escaped = True
                elif c == '"':
                    quoted = False
            elif c == '"':
                quoted = True
            elif c == '(':
                depth += 1
            elif c == ')':
                depth -= 1
                if not depth:
                    yield source[start:i]
                    break


def inventory():
    old = json.loads(INVENTORY.read_text())
    previous = {(r['method'], r['path']): r for r in old['routes']}
    routes = {}
    sources = set()
    files = [(p, '/rpc') for p in (ROOT / 'crates/server/src/routes/rpc').glob('*.rs')
             if p.name not in ('mod.rs', 'parity_fixture.rs')]
    files += [(ROOT / 'crates/server/src/routes/streams.rs', '/streams'),
              (ROOT / 'crates/server/src/mobile/routes.rs', '/rpc'),
              (ROOT / 'crates/server/src/routes/git_http.rs', '/git')]
    for path, prefix in files:
        if not path.exists():
            continue
        source = path.read_text().split('#[cfg(test)]')[0]
        # Only the workspace session router is mounted at the root.
        root_sessions = source.find('fn sessions_by_workspace_router') if path.name == 'sessions.rs' else -1
        for expression in expressions(source, '.route'):
            first = re.match(r'\s*"([^"]+)"\s*,(.*)', expression, re.S)
            if not first:
                if 'INGEST_ROUTE' in expression:
                    first = re.match(r'\s*"([^"]+)"\s*,(.*)', expression.replace('INGEST_ROUTE', '"/dev-events"'), re.S)
                if not first:
                    raise ValueError(f'unparsed route in {path}: {expression}')
            local, handlers = first.groups()
            effective_prefix = prefix
            if root_sessions >= 0 and expression in source[root_sessions:]:
                effective_prefix = ''
            route_path = effective_prefix + local
            relative = str(path.relative_to(ROOT))
            sources.add(relative)
            for method, handler in re.findall(r'\b(get|post|put|patch|delete)\(\s*([\w:]+)', handlers):
                key = (method.upper(), route_path)
                entry = dict(previous.get(key, {}))
                entry.update(method=key[0], path=key[1], handler=handler, source=relative,
                             transport='websocket' if 'stream' in handler and ('/streams/' in route_path or handler == 'stream_events') else 'http')
                entry.setdefault('parent_ids', [])
                for field in ('request_body_type', 'response_body_type', 'path_type', 'query_type'):
                    entry.setdefault(field, None)
                signature = re.search(r'(?:async )?fn ' + re.escape(handler.split('::')[-1]) + r'\s*\((.*?)\)\s*(?:->\s*(.*?))?\s*\{', source, re.S)
                if signature:
                    args, result = signature.groups()
                    for field, kind, fragment in [('request_body_type', 'Json', args), ('response_body_type', 'Json', result or ''), ('query_type', 'Query', args), ('path_type', 'Path', args)]:
                        found = re.search(kind + r'<([^>]+)>', fragment)
                        entry[field] = found[1].strip() if found else None
                        if entry[field]:
                            aliases = {}
                            for imported in re.findall(r'(?:pub(?:\([^)]*\))? )?use server_contract::\{(.*?)\};', source, re.S):
                                aliases.update({alias: original for original, alias in re.findall(r'\b(\w+) as (\w+)', imported)})
                            entry[field] = re.sub(r'\b\w+\b', lambda token: aliases.get(token[0], token[0]), entry[field])
                    if 'WebSocketUpgrade' in args:
                        entry['transport'] = 'websocket'
                routes[key] = entry
    routes[('GET', '/health')] = dict(method='GET', path='/health', transport='http', handler='health',
        source='crates/server/src/routes/mod.rs', parent_ids=['CT-00'], request_body_type=None,
        response_body_type='HealthResponse', path_type=None, query_type=None)
    sources.add('crates/server/src/routes/mod.rs')
    source_commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    catalog_source = CONTRACT / 'src/catalog.rs'
    catalog_source.write_text(re.sub(r'pub const SOURCE_COMMIT: &str = "[^"]+";', f'pub const SOURCE_COMMIT: &str = "{source_commit}";', catalog_source.read_text()))
    old.update(baseline_commit=source_commit, contract_revision='rpc-v1', routes=[routes[key] for key in sorted(routes)],
               source_files=[{'path': path, 'git_object': subprocess.check_output(['git', 'hash-object', path], cwd=ROOT, text=True).strip()} for path in sorted(sources)])
    return old


if __name__ == '__main__':
    INVENTORY.write_text(json.dumps(inventory(), indent=2) + '\n')
