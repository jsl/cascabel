(() => {
  'use strict';

  const metaEl = document.getElementById('snapshot-meta');
  const filterInput = document.getElementById('filter-input');
  const includeSyntheticEl = document.getElementById('include-synthetic');
  const includeYankedEl = document.getElementById('include-yanked');
  const stateBannerEl = document.getElementById('state-banner');
  const listEl = document.getElementById('package-list');
  const modeButtons = Array.from(document.querySelectorAll('.toggle-btn'));

  let loadedSnapshot = null;
  let viewMode = 'normal';

  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (v === null || v === undefined) continue;
        if (k === 'className') node.className = v;
        else node.setAttribute(k, String(v));
      }
    }
    for (const child of children) {
      if (child === null || child === undefined) continue;
      if (typeof child === 'string') node.appendChild(document.createTextNode(child));
      else node.appendChild(child);
    }
    return node;
  }

  function pill(text, tone) {
    return el('span', { className: `pill ${tone}` }, text);
  }

  function renderMeta(snap) {
    metaEl.replaceChildren();
    const items = [
      ['snapshot_id', snap.snapshot_id],
      ['catalog_mode', snap.catalog_mode],
      ['admission_authoritative', String(snap.catalog_mode === 'public-deployed')],
      ['synthetic_data_present', String(Boolean(snap.synthetic_data_present))],
      ['origin_authenticated', 'false (external signature/TUF required)'],
      ['reference_impl_id', snap.reference_impl_id || 'none (empty)'],
    ];
    for (const [label, value] of items) {
      metaEl.appendChild(
        el('div', { className: 'meta-card' },
          el('dt', null, label),
          el('dd', null, value)
        )
      );
    }
  }

  function getMissingRows(pkg) {
    const rows = [];
    const cov = pkg.contract_coverage;
    if (!cov) {
      rows.push({
        kind: 'coverage_missing',
        text: 'No shed-contract-coverage-v1 inventory is attached to this release.',
      });
      return rows;
    }
    if (cov.scan_completeness === 'incomplete') {
      for (const r of cov.incomplete_reasons || []) {
        rows.push({ kind: 'incomplete_reason', text: `Incomplete scan: ${r}` });
      }
      for (const u of cov.unknown_exports || []) {
        rows.push({ kind: 'unknown_export', text: `Unknown export: ${u}` });
      }
    } else if (cov.scan_completeness === 'unavailable') {
      rows.push({
        kind: 'coverage_unavailable',
        text: 'Contract coverage scan is unavailable for this release/implementation.',
      });
    }
    for (const fn of cov.functions || []) {
      if (fn.bucket !== 'ensures_present') {
        rows.push({
          kind: fn.bucket === 'unresolved' ? 'unresolved_function' : 'missing_postcondition',
          text: `${fn.canonical_id} (${fn.bucket}) lacks an ensures clause.`,
        });
      }
      if (fn.totality === 'total' && (!fn.ensures_clauses || fn.ensures_clauses.length === 0)) {
        rows.push({
          kind: 'total_only_without_ensures',
          text: `${fn.canonical_id} is marked total with no ensures postcondition.`,
        });
      }
      for (const ex of fn.exclusions || []) {
        rows.push({
          kind: 'explicit_exclusion',
          text: `${fn.canonical_id} excluded: ${ex}`,
        });
      }
    }
    return rows;
  }

  function renderFunctionDrilldown(fn) {
    const bucketTone =
      fn.bucket === 'ensures_present' ? 'ok' :
      fn.bucket === 'unresolved' ? 'err' : 'warn';

    const badges = el('span', { className: 'badges' },
      pill(fn.bucket, bucketTone),
      fn.totality ? pill(`totality:${fn.totality}`, 'neutral') : null,
      pill(`proof:${fn.proof_status}`, fn.proof_status === 'proved' ? 'ok' : 'warn')
    );

    const summary = el('summary', null,
      el('code', null, fn.canonical_id),
      badges
    );

    const body = el('div', { className: 'fn-body' },
      el('pre', null, fn.signature),
      el('div', { className: 'fn-meta' },
        el('span', null, `${fn.file}:${fn.line}`),
        el('span', null, `exports: ${(fn.export_paths || []).join(', ') || 'none'}`)
      ),
      el('div', { className: 'clause-label' }, 'Requires clauses (verbatim)'),
      (fn.requires_clauses && fn.requires_clauses.length)
        ? el('pre', null, fn.requires_clauses.join('\n'))
        : el('div', { className: 'none-muted' }, 'None'),
      el('div', { className: 'clause-label' }, 'Ensures clauses (verbatim)'),
      (fn.ensures_clauses && fn.ensures_clauses.length)
        ? el('pre', null, fn.ensures_clauses.join('\n'))
        : el('div', { className: 'none-muted' }, 'None — missing postcondition'),
      (fn.explicit_trust && fn.explicit_trust.length)
        ? el('div', { className: 'fn-meta' },
            el('span', null, `explicit_trust: ${fn.explicit_trust.join(', ')}`)
          )
        : null,
      (fn.exclusions && fn.exclusions.length)
        ? el('div', { className: 'fn-meta' },
            el('span', null, `exclusions: ${fn.exclusions.join(', ')}`)
          )
        : null
    );

    return el('details', { className: 'fn-details' }, summary, body);
  }

  function renderPackageCard(pkg) {
    const isYanked = pkg.availability !== 'active';
    const cov = pkg.contract_coverage;
    const compStatus = cov ? cov.scan_completeness : 'missing';
    const compTone =
      compStatus === 'complete' ? 'ok' :
      compStatus === 'incomplete' ? 'warn' : 'err';

    const targets = Array.from(
      new Set((pkg.implementations || []).map((i) => i.target_triple))
    ).join(', ') || 'none';
    const impls = Array.from(
      new Set((pkg.implementations || []).map((i) => i.impl_id))
    ).join(', ') || 'none';

    const head = el('div', { className: 'pkg-head' },
      el('div', { className: 'pkg-title-row' },
        el('div', { className: 'pkg-id' },
          pkg.package_id,
          el('code', null, `@${pkg.version}`)
        ),
        el('div', { className: 'badges' },
          pkg.fixture ? pill('fixture:true', 'warn') : null,
          pkg.synthetic ? pill('synthetic:true', 'warn') : null,
          pill(`admitted:${Boolean(pkg.admitted)}`, pkg.admitted ? 'ok' : 'err'),
          pill(`review_level:${pkg.review_level || 'null'}`, pkg.review_level ? 'ok' : 'neutral'),
          pkg.illustrative_review_level ? pill(`illustrative_only:${pkg.illustrative_review_level}`, 'warn') : null,
          pill(`availability:${pkg.availability}`, isYanked ? 'warn' : 'ok'),
          pill(`coverage:${compStatus}`, compTone)
        )
      ),
      el('p', { className: 'pkg-summary' }, pkg.summary),
      isYanked && pkg.availability_reason
        ? el('p', { className: 'pkg-summary' }, `Historical notice: ${pkg.availability_reason}`)
        : null,
      el('div', { className: 'pkg-facts' },
        el('span', null, `consent_recorded: ${Boolean(pkg.attributes && pkg.attributes.maintainer && pkg.attributes.maintainer.consent_recorded)}`),
        el('span', null, `approved_for_use: ${Boolean(pkg.evidence_summary && pkg.evidence_summary.approved_for_use)}`),
        el('span', null, `human_approved_contract_digest: ${Boolean(pkg.source_pin && pkg.source_pin.human_approved_contract_digest)}`),
        el('span', null, `toolchain: ${impls}`),
        el('span', null, `target: ${targets}`),
        el('span', null, `origin_authenticated: false`),
        el('span', null, `license: ${pkg.license ? pkg.license.expression : 'unknown'}`),
        el('span', null, `pin: ${(pkg.source_pin && pkg.source_pin.revision || '').slice(0, 12)}`)
      )
    );

    const card = el('article', {
      className: `pkg-card${isYanked ? ' yanked' : ''}`,
      'data-package': `${pkg.package_id}@${pkg.version}`,
    }, head);

    if (cov && cov.counts) {
      const c = cov.counts;
      card.appendChild(
        el('div', { className: 'coverage-grid', role: 'group', 'aria-label': 'Coverage counts' },
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'reachable'), el('span', { className: 'num' }, String(c.reachable_canonical_total))),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'ensures_present'), el('span', { className: 'num' }, String(c.ensures_present))),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'requires_only'), el('span', { className: 'num' }, String(c.requires_only))),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'neither'), el('span', { className: 'num' }, String(c.neither))),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'unresolved'), el('span', { className: 'num' }, String(c.unresolved))),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'known_denominators'), el('span', { className: 'num' }, cov.known_denominators ? 'yes' : 'no'))
        )
      );
    } else {
      card.appendChild(
        el('div', { className: 'coverage-grid', role: 'group', 'aria-label': 'Coverage unavailable' },
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'scan_completeness'), el('span', { className: 'num' }, 'missing')),
          el('div', { className: 'cov-stat' }, el('span', { className: 'label' }, 'known_denominators'), el('span', { className: 'num' }, 'no'))
        )
      );
    }

    const missingRows = getMissingRows(pkg);
    const missingSection = el('div', { className: 'missing-section' },
      el('h3', null, `Visible missing-contract & gap rows (${missingRows.length})`),
      missingRows.length
        ? el('ul', { className: 'missing-list' },
            ...missingRows.map((row) =>
              el('li', null, el('code', null, row.kind), ' — ', row.text)
            )
          )
        : el('p', { className: 'pkg-summary' }, 'None reported in this complete scan (does not certify absence of bugs outside stated specs).')
    );
    card.appendChild(missingSection);

    if (cov && cov.functions && cov.functions.length) {
      const fnList = el('div', { className: 'fn-list' },
        ...cov.functions.map(renderFunctionDrilldown)
      );
      const drill = el('div', { className: 'drilldown' },
        el('details', { open: compStatus === 'incomplete' ? '' : null },
          el('summary', null,
            `Per-function contract text drilldown (${cov.functions.length} canonical functions)`
          ),
          fnList
        )
      );
      card.appendChild(drill);
    }

    return card;
  }

  function renderStateBanner(kind, title, text) {
    stateBannerEl.replaceChildren(
      el('div', { className: `status-box${kind === 'warning' ? ' warning' : ''}`, role: 'status' },
        el('h2', null, title),
        el('p', null, text)
      )
    );
  }

  function render() {
    if (!loadedSnapshot) return;
    listEl.replaceChildren();
    stateBannerEl.replaceChildren();

    if (viewMode === 'empty') {
      renderMeta(Object.assign({}, loadedSnapshot, {
        snapshot_id: `${loadedSnapshot.snapshot_id} (empty-view)`,
        reference_impl_id: '',
      }));
      renderStateBanner(
        'normal',
        'Empty catalog state (0 packages)',
        'No admitted public releases exist in this snapshot. This empty state fabricates zero packages, zero reviews, zero signatures, and zero approvals.'
      );
      return;
    }

    renderMeta(loadedSnapshot);
    const query = filterInput.value.trim().toLowerCase();
    const showSynthetic = !includeSyntheticEl || includeSyntheticEl.checked;
    const showYanked = includeYankedEl.checked;

    const filtered = (loadedSnapshot.packages || []).filter((pkg) => {
      if (!showSynthetic && (pkg.synthetic || pkg.fixture)) return false;
      if (!showYanked && pkg.availability !== 'active') return false;
      if (viewMode === 'incomplete') {
        const comp = pkg.contract_coverage ? pkg.contract_coverage.scan_completeness : 'missing';
        if (comp === 'complete') return false;
      }
      if (!query) return true;
      const haystack = [
        pkg.package_id,
        pkg.version,
        pkg.summary,
        ...((pkg.capabilities && pkg.capabilities.supported) || []),
        ...((pkg.contract_coverage && pkg.contract_coverage.functions) || []).map((f) => f.canonical_id),
      ].join(' ').toLowerCase();
      return haystack.includes(query);
    });

    if (viewMode === 'incomplete') {
      renderStateBanner(
        'warning',
        'Incomplete / unknown coverage view',
        'Showing releases whose contract coverage scan is incomplete, unavailable, or missing. Denominators for these releases are NOT guaranteed complete.'
      );
    }

    if (!filtered.length) {
      renderStateBanner(
        'normal',
        !showSynthetic ? 'Synthetic fixtures hidden (default non-synthetic view)' : 'No matching packages',
        !showSynthetic
          ? 'All entries in this fixture-demo snapshot are synthetic and unadmitted. Enable "Include synthetic fixtures" to inspect demo entries.'
          : 'No synthetic preview releases match the current filter. Clear the search box or enable yanked historical releases.'
      );
      return;
    }

    for (const pkg of filtered) {
      listEl.appendChild(renderPackageCard(pkg));
    }
  }

  for (const btn of modeButtons) {
    btn.addEventListener('click', () => {
      viewMode = btn.dataset.mode || 'normal';
      for (const b of modeButtons) {
        b.setAttribute('aria-pressed', b === btn ? 'true' : 'false');
      }
      render();
    });
  }
  filterInput.addEventListener('input', render);
  if (includeSyntheticEl) includeSyntheticEl.addEventListener('change', render);
  includeYankedEl.addEventListener('change', render);

  fetch('./preview-snapshot.json')
    .then((res) => {
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      return res.json();
    })
    .then((snap) => {
      loadedSnapshot = snap;
      render();
    })
    .catch((err) => {
      renderStateBanner(
        'warning',
        'Preview snapshot could not be loaded',
        `Failed to load local preview-snapshot.json (${String(err)}). Serve site/shed/ over a local loopback HTTP server.`
      );
    });
})();
