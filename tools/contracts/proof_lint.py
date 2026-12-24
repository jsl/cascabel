#!/usr/bin/env python3
"""Emit reproducible proof-review signals for one staged crate, without executing it."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path

import coverage as inventory
import lint


def analyze(root: Path, package: str, revision: str) -> dict:
    root = root.resolve()
    if not (root / 'src').is_dir() or any(p.is_symlink() for p in root.rglob('*')):
        raise ValueError('expected a staged crate with src/ and no symlinks')
    report = inventory.scan_crate(str(root), package=package, release=revision)
    findings = []

    def emit(rule, symbol, file, line, message):
        # Stable across checkout locations, line shifts and unrelated revisions.
        key = json.dumps([package, rule, symbol, message], ensure_ascii=False)
        findings.append(dict(check_name=rule, symbol=symbol, path=file, line=line,
                             description=message, fingerprint=hashlib.sha256(key.encode()).hexdigest()))

    for fn in report['functions']:
        category = fn['bucket']
        def flag(rule, message):
            emit(rule, fn['canonical_id'], fn['file'], fn['line'], message)
        if category == 'neither':
            flag('missing-contract', 'No requires or ensures clause found.')
        elif category == 'requires_only':
            flag('precondition-only', 'Input requirements found without an output guarantee.')
        elif category == 'unresolved':
            if fn['dialect'] == 'rs':
                flag('rust-dialect', 'Rust dialect. Functional coverage unavailable.')
            else:
                flag('unresolved', 'Cannot classify this export.')
        for exclusion in fn['exclusions']:
            if exclusion != 'rust-dialect':
                flag('proof-exclusion', exclusion)
    for item in lint.lint_crate(str(root)):
        if item.level == 'warn':
            emit(item.check, item.item, item.file, item.line, item.message)
    if report['enumeration_completeness'] != 'complete':
        emit('incomplete-api', package, 'src', 0, 'Public surface could not be fully enumerated.')
    trust = report['build_trust']
    for axiom in sorted(trust['axioms']):
        emit('declared-axiom', package, 'BUILD.bazel', 0, axiom)
    if trust['has_allows_antt']:
        emit('allow-file', package, 'specs/Allows.antt', 0, 'Review declared assumptions.')
    keys = ('package', 'release', 'implementation', 'target', 'source_tree_sha256',
            'known_denominators', 'enumeration_completeness', 'classification_completeness',
            'incomplete_reasons', 'counts', 'build_trust')
    rules = hashlib.sha256()
    for name in ('proof_lint', 'api_discovery', 'coverage', 'lint', 'rattle_text', 'lock',
                 'declarations', 'surface'):
        rules.update(hashlib.sha256(Path(__file__).with_name(name + '.py').read_bytes()).digest())
    return dict(schema='shed-proof-lint-v1', **{k: report[k] for k in keys},
                rules_sha256=rules.hexdigest(), proof_verdict=None, compiler_reconciliation=report['compiler_reconciliation']['status'],
                findings=sorted(findings, key=lambda f: (f['path'], f['line'], f['fingerprint'])))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('crate', type=Path)
    parser.add_argument('--package', required=True)
    parser.add_argument('--revision', required=True)
    args = parser.parse_args()
    print(json.dumps(analyze(args.crate, args.package, args.revision), sort_keys=True,
                     ensure_ascii=False, separators=(',', ':')))


if __name__ == '__main__':
    main()
