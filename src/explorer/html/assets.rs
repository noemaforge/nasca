//! Inline CSS and JavaScript assets for the evidence explorer.

pub(super) const STYLE: &str = r##"
:root {
  color-scheme: light dark;
  --bg: #fbfbf8;
  --surface: #ffffff;
  --surface-2: #f1f0ea;
  --fg: #1d1d1b;
  --muted: #65655d;
  --border: #d8d6cc;
  --accent: #2f6f4f;
  --accent-2: #1f5d8a;
  --radius: 10px;
  --mono: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  --ok-bg: #e5f3eb; --ok-fg: #1d5535; --ok-border: #8dbfa3;
  --info-bg: #e6eff8; --info-fg: #1b4a72; --info-border: #92b6d8;
  --warn-bg: #fbf0d9; --warn-fg: #6b4a05; --warn-border: #d6b36a;
  --note-bg: #efe9f7; --note-fg: #4a3268; --note-border: #b6a3d4;
  --bad-bg: #fbe7e7; --bad-fg: #7c2222; --bad-border: #d69b9b;
  --neutral-bg: #eeeeea; --neutral-fg: #4c4c45; --neutral-border: #bdbcb2;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #141412;
    --surface: #1c1c19;
    --surface-2: #262622;
    --fg: #ecebe3;
    --muted: #a5a49b;
    --border: #3a3a33;
    --accent: #7cc39d;
    --accent-2: #8fc0e4;
    --ok-bg: #173226; --ok-fg: #a9e2c1; --ok-border: #356b4d;
    --info-bg: #172b3d; --info-fg: #a9cbe8; --info-border: #335673;
    --warn-bg: #33270f; --warn-fg: #e9c684; --warn-border: #6f5726;
    --note-bg: #271f33; --note-fg: #cdb9e8; --note-border: #55406f;
    --bad-bg: #351a1a; --bad-fg: #eda2a2; --bad-border: #713838;
    --neutral-bg: #2a2a25; --neutral-fg: #c9c8bf; --neutral-border: #4c4b42;
  }
}
* { box-sizing: border-box; }
html { scroll-behavior: smooth; }
body {
  margin: 0;
  background: var(--bg);
  color: var(--fg);
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
  line-height: 1.5;
}
@media (prefers-reduced-motion: reduce) { html { scroll-behavior: auto; } }
a { color: var(--accent-2); }
code, .mono, pre { font-family: var(--mono); }
code { font-size: .88em; overflow-wrap: anywhere; }
:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
[hidden] { display: none !important; }
.skip-link {
  position: absolute; left: -999px; top: 0; padding: .5rem .8rem;
  background: var(--surface); border: 1px solid var(--accent); z-index: 10;
}
.skip-link:focus { left: .5rem; top: .5rem; }
.wrap { max-width: 118ch; margin: 0 auto; padding: 0 1rem; }
header {
  border-bottom: 1px solid var(--border);
  background: linear-gradient(180deg, var(--surface-2), var(--bg));
  padding: 1.2rem 0 .8rem;
}
.brand h1 { margin: .15rem 0 .3rem; font-size: clamp(1.7rem, 4vw, 2.5rem); letter-spacing: -.02em; }
.eyebrow { margin: 0; text-transform: uppercase; letter-spacing: .14em; font-size: .72rem; color: var(--muted); }
.lede { max-width: 78ch; color: var(--muted); margin: .2rem 0 .8rem; }
.workspace {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr));
  gap: .4rem .9rem; margin: .6rem 0; padding: .6rem 0;
  border-top: 1px solid var(--border); border-bottom: 1px solid var(--border);
}
.workspace div { min-width: 0; }
.workspace dt { font-size: .72rem; text-transform: uppercase; letter-spacing: .08em; color: var(--muted); }
.workspace dd { margin: 0; overflow-wrap: anywhere; }
nav[aria-label="Report sections"] ul { display: flex; flex-wrap: wrap; gap: .35rem; list-style: none; padding: 0; margin: .5rem 0 0; }
nav[aria-label="Report sections"] a {
  display: inline-block; padding: .15rem .55rem; border: 1px solid var(--border);
  border-radius: 999px; text-decoration: none; font-size: .82rem; color: var(--fg);
}
nav[aria-label="Report sections"] a:hover { border-color: var(--accent); }
main { max-width: 118ch; margin: 0 auto; padding: 1rem; }
.panel { margin: 2rem 0; }
h2 { font-size: 1.35rem; margin: 0 0 .6rem; padding-bottom: .3rem; border-bottom: 1px solid var(--border); }
h3 { font-size: 1rem; margin: .2rem 0 .5rem; }
.cards {
  list-style: none; padding: 0; margin: 1rem 0;
  display: grid; grid-template-columns: repeat(auto-fit, minmax(13rem, 1fr)); gap: .7rem;
}
.card a {
  display: flex; flex-direction: column; gap: .15rem; height: 100%;
  padding: .75rem .9rem; text-decoration: none; color: inherit;
  background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
}
.card a:hover { border-color: var(--accent); }
.card-label { font-size: .72rem; letter-spacing: .08em; text-transform: uppercase; color: var(--muted); }
.card-value { font-size: 1.5rem; font-weight: 650; font-variant-numeric: tabular-nums; }
.card-detail { font-size: .8rem; color: var(--muted); }
.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(19rem, 1fr)); gap: .8rem; }
.subpanel {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: .7rem .9rem; min-width: 0;
}
.table-wrap { overflow-x: auto; border: 1px solid var(--border); border-radius: var(--radius); margin: .4rem 0; }
table { border-collapse: collapse; width: 100%; font-size: .87rem; }
caption { text-align: left; padding: .55rem .7rem; color: var(--muted); }
th, td { padding: .38rem .55rem; border-bottom: 1px solid var(--border); text-align: left; vertical-align: top; }
thead th { position: sticky; top: 0; background: var(--surface-2); z-index: 1; white-space: nowrap; }
tbody tr:last-child th, tbody tr:last-child td { border-bottom: 0; }
tbody tr:nth-child(even) { background: color-mix(in srgb, var(--surface-2) 55%, transparent); }
table.kv th[scope="row"] { font-weight: 500; }
th button { all: unset; cursor: pointer; font-weight: 650; }
th button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
th[aria-sort="ascending"] button::after { content: " \25B2"; font-size: .68em; }
th[aria-sort="descending"] button::after { content: " \25BC"; font-size: .68em; }
.badge {
  display: inline-block; padding: .02rem .45rem; border-radius: 999px;
  border: 1px solid var(--neutral-border); background: var(--neutral-bg); color: var(--neutral-fg);
  font-size: .74rem; font-weight: 600; white-space: nowrap;
}
.grade-static { background: var(--ok-bg); color: var(--ok-fg); border-color: var(--ok-border); }
.grade-cited { background: var(--info-bg); color: var(--info-fg); border-color: var(--info-border); }
.grade-inferred { background: var(--warn-bg); color: var(--warn-fg); border-color: var(--warn-border); }
.grade-observed { background: var(--note-bg); color: var(--note-fg); border-color: var(--note-border); }
.grade-dropped, .status-dropped { background: var(--bad-bg); color: var(--bad-fg); border-color: var(--bad-border); }
.grade-unknown { background: var(--neutral-bg); color: var(--neutral-fg); }
.status-done, .status-known { background: var(--ok-bg); color: var(--ok-fg); border-color: var(--ok-border); }
.status-claimed, .status-unknown { background: var(--info-bg); color: var(--info-fg); border-color: var(--info-border); }
.status-pending, .status-absent { background: var(--warn-bg); color: var(--warn-fg); border-color: var(--warn-border); }
.status-excluded, .status-not-applicable { background: var(--neutral-bg); color: var(--neutral-fg); }
.toolbar {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
  gap: .55rem; align-items: end; margin: 1rem 0 .4rem;
}
.field { display: flex; flex-direction: column; gap: .2rem; min-width: 0; }
.field label, .field .label { font-size: .76rem; color: var(--muted); }
input, select, button { font: inherit; }
input, select {
  width: 100%; padding: .38rem .5rem; color: var(--fg);
  background: var(--surface); border: 1px solid var(--border); border-radius: 6px;
}
button { cursor: pointer; }
button.secondary {
  padding: .4rem .65rem; color: var(--fg); background: var(--surface-2);
  border: 1px solid var(--border); border-radius: 6px;
}
button.secondary:hover { border-color: var(--accent); }
button.linkish {
  all: unset; color: var(--accent-2); text-decoration: underline;
  cursor: pointer; font-size: .84rem;
}
button.linkish:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.detail {
  margin-top: 1rem; padding: 1rem; background: var(--surface);
  border: 1px solid var(--accent); border-radius: var(--radius);
}
.detail-head { display: flex; justify-content: space-between; align-items: start; gap: 1rem; }
.detail h2 { border: 0; margin: 0; font-size: 1.1rem; overflow-wrap: anywhere; }
.detail h3 { margin: 1rem 0 .3rem; font-size: .95rem; }
.detail dl { display: grid; grid-template-columns: max-content 1fr; gap: .15rem .8rem; margin: .3rem 0; }
.detail dt { color: var(--muted); font-size: .8rem; }
.detail dd { margin: 0; overflow-wrap: anywhere; }
.detail details { border-left: 2px solid var(--border); padding-left: .6rem; margin: .4rem 0; }
.detail summary { cursor: pointer; }
.detail-item > summary { display: flex; flex-wrap: wrap; gap: .3rem; align-items: center; }
pre {
  margin: .3rem 0; padding: .5rem .65rem; overflow: auto;
  background: var(--surface-2); border-radius: 6px; font-size: .8rem;
}
.muted { color: var(--muted); }
.chips { display: flex; flex-wrap: wrap; gap: .3rem; list-style: none; padding: 0; margin: .3rem 0; }
.tree { padding-left: .75rem; }
.tree-kind, .tree-task { margin: .25rem 0; }
.tree summary { padding: .15rem 0; }
.tree-kind > summary { font-weight: 650; }
.tree-kind { border-left: 3px solid var(--accent); padding-left: .6rem; }
.tree-task { border-left: 2px solid var(--border); padding-left: .6rem; }
.task-id { font-family: var(--mono); font-size: .86rem; overflow-wrap: anywhere; }
.tree-body { padding: .2rem 0 .4rem .8rem; }
footer { border-top: 1px solid var(--border); margin-top: 2rem; padding: 1rem 0 2rem; color: var(--muted); font-size: .86rem; }
@media (max-width: 700px) {
  .toolbar { grid-template-columns: 1fr; }
  .detail dl { grid-template-columns: 1fr; }
  th, td { padding: .32rem .4rem; }
  main { padding: .6rem; }
}
@media print {
  .toolbar, .skip-link, .detail button, nav[aria-label="Report sections"] { display: none; }
  body { background: #fff; color: #000; }
  .table-wrap { overflow: visible; }
  details { display: block; }
  .card a, .subpanel, .detail { break-inside: avoid; }
}
"##;

pub(super) const SCRIPT: &str = r##"
(() => {
  'use strict';
  const dataNode = document.getElementById('nasca-data');
  if (!dataNode) return;
  let DATA;
  try { DATA = JSON.parse(dataNode.textContent); } catch (error) { return; }
  const table = document.getElementById('evidence-table');
  if (!table) return;
  const tbody = table.tBodies[0];
  const rows = Array.prototype.slice.call(tbody.rows);
  const search = document.getElementById('filter-search');
  const pathFilter = document.getElementById('filter-path');
  const grade = document.getElementById('filter-grade');
  const kind = document.getElementById('filter-kind');
  const task = document.getElementById('filter-task');
  const status = document.getElementById('filter-status');
  const reset = document.getElementById('filter-reset');
  const count = document.getElementById('evidence-count');
  const detail = document.getElementById('detail');
  const detailTitle = document.getElementById('detail-title');
  const detailBody = document.getElementById('detail-body');
  const detailClose = document.getElementById('detail-close');
  const headers = Array.prototype.slice.call(table.querySelectorAll('th[data-sort]'));
  let lastTrigger = null;

  function text(value) { return value == null ? '' : String(value); }

  function el(tag, className, content) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (content != null) node.textContent = text(content);
    return node;
  }

  function add(parent, tag, className, content) {
    const node = el(tag, className, content);
    parent.appendChild(node);
    return node;
  }

  function slug(value) {
    return text(value).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
  }

  function matches(row, key, value) {
    if (!value) return true;
    return (row.getAttribute('data-' + key) || '') === value;
  }

  function applyFilters() {
    const query = search ? search.value.trim().toLowerCase() : '';
    const pathQuery = pathFilter ? pathFilter.value.trim().toLowerCase() : '';
    const gradeValue = grade ? grade.value : '';
    const kindValue = kind ? kind.value : '';
    const taskValue = task ? task.value : '';
    const statusValue = status ? status.value : '';
    let visible = 0;
    rows.forEach((row) => {
      const haystack = (row.getAttribute('data-search') || '').toLowerCase();
      const pathHaystack = (
        (row.getAttribute('data-pointer') || '') + ' ' +
        (row.getAttribute('data-citation') || '')
      ).toLowerCase();
      const show =
        (!query || haystack.indexOf(query) !== -1) &&
        (!pathQuery || pathHaystack.indexOf(pathQuery) !== -1) &&
        matches(row, 'grade', gradeValue) &&
        matches(row, 'kind', kindValue) &&
        matches(row, 'task', taskValue) &&
        matches(row, 'status', statusValue);
      row.hidden = !show;
      if (show) visible += 1;
    });
    if (count) count.textContent = visible + ' of ' + rows.length + ' evidence rows shown';
  }

  [search, pathFilter, grade, kind, task, status].forEach((control) => {
    if (control) control.addEventListener('input', applyFilters);
  });
  if (reset) {
    reset.addEventListener('click', () => {
      [search, pathFilter, grade, kind, task, status].forEach((control) => {
        if (control) control.value = '';
      });
      applyFilters();
      if (search) search.focus();
    });
  }

  function sortBy(header) {
    const key = header.getAttribute('data-sort');
    const descending = header.getAttribute('aria-sort') === 'ascending';
    headers.forEach((other) => other.setAttribute('aria-sort', 'none'));
    header.setAttribute('aria-sort', descending ? 'descending' : 'ascending');
    const attribute = 'data-sort-' + key;
    const sorted = rows.slice().sort((left, right) => {
      const a = left.getAttribute(attribute) || '';
      const b = right.getAttribute(attribute) || '';
      if (a < b) return descending ? 1 : -1;
      if (a > b) return descending ? -1 : 1;
      return Number(left.getAttribute('data-order') || 0) - Number(right.getAttribute('data-order') || 0);
    });
    sorted.forEach((row) => tbody.appendChild(row));
  }

  headers.forEach((header) => {
    const button = header.querySelector('button');
    if (button) button.addEventListener('click', () => sortBy(header));
  });

  function definitionList(entries) {
    const list = document.createElement('dl');
    entries.forEach((entry) => {
      if (entry[1] == null || entry[1] === '') return;
      list.appendChild(el('dt', null, entry[0]));
      list.appendChild(el('dd', null, entry[1]));
    });
    return list;
  }

  function chip(label, className) {
    return el('span', 'badge ' + (className || ''), label);
  }

  function section(title) {
    const node = document.createElement('section');
    add(node, 'h3', null, title);
    return node;
  }

  function detailsFor(pointer, summaryContent) {
    const wrapper = document.createElement('details');
    wrapper.className = 'detail-item';
    const summary = document.createElement('summary');
    summary.appendChild(el('span', 'mono', pointer));
    (summaryContent || []).forEach((node) => summary.appendChild(node));
    wrapper.appendChild(summary);
    return wrapper;
  }

  function navigateTo(pointer) {
    if (!search) return;
    search.value = pointer;
    [pathFilter, grade, kind, task, status].forEach((control) => {
      if (control) control.value = '';
    });
    applyFilters();
    let row = rows.find((candidate) => !candidate.hidden && candidate.getAttribute('data-pointer') === pointer);
    if (!row) row = rows.find((candidate) => !candidate.hidden);
    if (row) openDetail(row, null);
    const evidence = document.getElementById('evidence');
    if (evidence) evidence.scrollIntoView({ block: 'start' });
  }

  function refLinks(pointer) {
    const wrapper = document.createElement('div');
    const edges = (DATA.refs || []).filter((edge) =>
      edge.from === pointer ||
      edge.to === pointer ||
      (pointer && edge.from.indexOf(pointer + '/') === 0)
    );
    if (edges.length === 0) return wrapper;
    add(wrapper, 'h3', null, '$ref navigation');
    const list = document.createElement('ul');
    list.className = 'chips';
    edges.forEach((edge) => {
      const outgoing = edge.from === pointer || (pointer && edge.from.indexOf(pointer + '/') === 0);
      const target = outgoing ? edge.to : edge.from;
      const item = document.createElement('li');
      const button = el('button', 'linkish', (outgoing ? 'to ' : 'from ') + target + ' (' + edge.label + ')');
      button.type = 'button';
      button.addEventListener('click', () => navigateTo(target));
      item.appendChild(button);
      list.appendChild(item);
    });
    wrapper.appendChild(list);
    return wrapper;
  }

  function taskById(id) {
    return (DATA.tasks || []).find((candidate) => candidate.id === id) || null;
  }

  function rowRecord(row) {
    const id = row.getAttribute('data-row');
    return (DATA.rows || []).find((candidate) => candidate.id === id) || null;
  }

  function renderTask(task) {
    const wrapper = section('Task');
    wrapper.appendChild(definitionList([
      ['Task id', task.id],
      ['Kind', task.kind],
      ['Target', task.target_key],
      ['Status', task.status],
      ...(task.claim_id || task.claimed_at
        ? [
            ['Claim', task.claim_id],
            ['Claimed at', task.claimed_at],
            ['Lease TTL (s)', task.lease_secs],
            ['Lease expires', task.lease_expires_at],
          ]
        : []),
      ['Transport', task.transport],
      ['Discovery', task.discovery_source],
      ['Reason', task.reason],
      ['Kept elements', task.kept],
      ['Dropped elements', task.dropped],
      ['Grades', Object.keys(task.grades || {}).map((key) => key + ' \u00d7' + task.grades[key]).join(', ')]
    ]));
    return wrapper;
  }

  function renderRequeue(requeue) {
    const wrapper = section('Requeue chain');
    wrapper.appendChild(definitionList([
      ['Task id', requeue.task_id],
      ['Status', requeue.status],
      ['Reason', requeue.reason],
      ['Canonical task', requeue.canonical_task_id],
      ['Pointer', requeue.pointer],
      ['Element kind', requeue.element_kind],
      ['Expected', requeue.expected],
      ['Observed', requeue.observed],
      ['HTTP status', requeue.http_status],
      ['Hygiene finding', requeue.hygiene_finding],
      ['Dependency reason', requeue.dependency_reason],
      ['Chain', (requeue.chain || []).join(' -> ')]
    ]));
    return wrapper;
  }

  function appendCitation(parent, record) {
    if (!record.file) return;
    add(parent, 'p', 'mono', record.file + ':' + record.start_line + '-' + record.end_line);
    if (record.snippet) {
      const pre = document.createElement('pre');
      const code = document.createElement('code');
      code.textContent = record.snippet;
      pre.appendChild(code);
      parent.appendChild(pre);
    }
  }

  function renderCitation(record) {
    if (!record.file) return null;
    const wrapper = section('Citation');
    appendCitation(wrapper, record);
    return wrapper;
  }

  function renderDependencies(record) {
    if ((!record.depends_on || !record.depends_on.length) && record.dependency_status !== 'unknown') {
      return null;
    }
    const wrapper = section('Dependencies');
    (record.depends_on || []).forEach((dependency) => {
      const span = dependency.start_line ? ':' + dependency.start_line + '-' + dependency.end_line : '';
      const item = detailsFor(dependency.file + span, [
        chip(dependency.kind, ''),
        chip(dependency.name || '-', '')
      ]);
      if (dependency.snippet) {
        const pre = document.createElement('pre');
        const code = document.createElement('code');
        code.textContent = dependency.snippet;
        pre.appendChild(code);
        item.appendChild(pre);
      }
      wrapper.appendChild(item);
    });
    if (record.dependency_status === 'unknown') {
      add(wrapper, 'p', 'muted', 'Dependency set unknown (task metadata was incomplete; an empty set is not proof of none).');
    }
    return wrapper;
  }

  function renderObservedRuns(record) {
    if (!record.observed_runs || !record.observed_runs.length) return null;
    const wrapper = section('Probe runs');
    record.observed_runs.forEach((run) => {
      const item = detailsFor(run.base_url, [
        chip('run ' + (run.probe_run_id == null ? '-' : run.probe_run_id), ''),
        chip(run.started_at, ''),
        chip(run.finished_at || 'unfinished', '')
      ]);
      const list = document.createElement('ul');
      (run.steps || []).forEach((step) => list.appendChild(el('li', 'muted', step)));
      item.appendChild(list);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderDrops(pointer) {
    const drops = (DATA.rows || []).filter((row) =>
      row.source === 'dropped' && row.pointer === pointer
    );
    if (!drops.length) return null;
    const wrapper = section('Drops');
    drops.forEach((drop) => {
      const item = detailsFor(drop.pointer, [
        chip(drop.drop_reason || 'dropped', 'grade-dropped'),
        chip(drop.element_kind, ''),
        chip(drop.task_id, '')
      ]);
      item.open = true;
      appendCitation(item, drop);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderFindings(taskId, pointer) {
    const semantic = (((DATA.summary || {}).semantic_findings || {}).examples) || [];
    const mismatches = (((DATA.summary || {}).type_mismatches || {}).examples) || [];
    const findings = [];
    semantic.forEach((finding) => {
      if (finding.pointer === pointer || finding.task_id === taskId) {
        findings.push({
          source: 'semantic',
          kind: finding.kind,
          pointer: finding.pointer,
          detail: finding.detail,
          expected: finding.expected,
          observed: finding.observed
        });
      }
    });
    mismatches.forEach((mismatch) => {
      if (mismatch.pointer === pointer || (mismatch.schema && taskId === 'schema:' + mismatch.schema)) {
        findings.push({
          source: 'type-mismatch',
          kind: 'type/required',
          pointer: mismatch.pointer,
          detail: 'source ' + (mismatch.source_type || '-') + ' / drafted ' + (mismatch.drafted_type || '-'),
          expected: mismatch.source_type,
          observed: mismatch.drafted_type
        });
      }
    });
    if (!findings.length) return null;
    const wrapper = section('Findings');
    findings.forEach((finding) => {
      const item = detailsFor(finding.pointer, [
        chip(finding.source, ''),
        chip(finding.kind, '')
      ]);
      item.open = finding.pointer === pointer;
      add(item, 'p', 'muted', finding.detail);
      if (finding.expected || finding.observed) {
        add(item, 'p', 'muted', 'expected: ' + (finding.expected || '-') + ' observed: ' + (finding.observed || '-'));
      }
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderRequeues(taskId, pointer) {
    const matches = (DATA.requeues || []).filter((requeue) =>
      requeue.canonical_task_id === taskId ||
      requeue.task_id === taskId ||
      (pointer && requeue.pointer === pointer)
    );
    if (!matches.length) return null;
    const wrapper = section('Requeue provenance');
    matches.forEach((requeue) => {
      const item = detailsFor(requeue.task_id, [
        chip(requeue.reason, ''),
        chip(requeue.status, 'status-' + slug(requeue.status))
      ]);
      item.open = true;
      item.appendChild(renderRequeue(requeue));
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderCompleteness(taskId, pointer) {
    const at = (row) => Boolean(pointer) && (row.stored_pointer || row.pointer) === pointer;
    const rows = (((DATA.summary || {}).completeness || {}).rows) || [];
    const matches = rows.filter((row) =>
      row.subject === taskId || at(row)
    );
    if (!matches.length) return null;
    const wrapper = section('Completeness');
    matches.forEach((row) => {
      const item = detailsFor(row.capability, [
        chip(row.status, 'status-' + slug(row.status))
      ]);
      if (at(row)) item.open = true;
      if (row.reason) add(item, 'p', 'muted', row.reason);
      if (row.pointer) add(item, 'p', 'mono', row.pointer);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderDescription(pointer) {
    const description = (DATA.descriptions || {})[pointer];
    if (!description) return null;
    const wrapper = section('Description');
    add(wrapper, 'p', null, description);
    return wrapper;
  }

  function openDetail(row, trigger) {
    if (!detail) return;
    lastTrigger = trigger || null;
    const record = rowRecord(row) || {};
    const pointer = row.getAttribute('data-pointer') || '';
    const taskId = row.getAttribute('data-task') || '';
    detail.hidden = false;
    if (detailTitle) {
      detailTitle.textContent = pointer || 'Element details';
      detailTitle.focus();
    }
    if (!detailBody) return;
    while (detailBody.firstChild) detailBody.removeChild(detailBody.firstChild);
    detailBody.appendChild(definitionList([
      ['Task', taskId],
      ['Pointer', pointer],
      ['Element kind', record.element_kind],
      ['Grade', record.grade],
      ['Stage', record.stage],
      ['Status', record.status],
      ['Verification', record.verification],
      ['Drop reason', record.drop_reason]
    ]));
    const task = taskById(taskId);
    if (task) detailBody.appendChild(renderTask(task));
    [
      renderDescription(pointer),
      record.source === 'dropped' ? null : renderCitation(record),
      renderDependencies(record),
      renderObservedRuns(record),
      refLinks(pointer),
      renderDrops(pointer),
      renderFindings(taskId, pointer),
      renderRequeues(taskId, pointer),
      renderCompleteness(taskId, pointer)
    ].forEach((node) => {
      if (node) detailBody.appendChild(node);
    });
  }

  Array.prototype.slice.call(document.querySelectorAll('[data-detail]')).forEach((button) => {
    button.addEventListener('click', () => {
      const id = button.getAttribute('data-detail');
      const row = rows.find((candidate) => candidate.getAttribute('data-row') === id);
      if (row) openDetail(row, button);
    });
  });

  function closeDetail() {
    if (detail) detail.hidden = true;
    if (lastTrigger) lastTrigger.focus();
    else if (search) search.focus();
  }

  if (detailClose) {
    detailClose.addEventListener('click', closeDetail);
  }

  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && detail && !detail.hidden) closeDetail();
  });

  Array.prototype.slice.call(document.querySelectorAll('[data-filter-task]')).forEach((button) => {
    button.addEventListener('click', () => {
      if (!task) return;
      task.value = button.getAttribute('data-filter-task');
      [search, pathFilter, grade, kind, status].forEach((control) => { if (control) control.value = ''; });
      applyFilters();
      const evidence = document.getElementById('evidence');
      if (evidence) evidence.scrollIntoView({ block: 'start' });
    });
  });

  Array.prototype.slice.call(document.querySelectorAll('[data-filter-pointer]')).forEach((button) => {
    button.addEventListener('click', () => navigateTo(button.getAttribute('data-filter-pointer')));
  });

  applyFilters();
})();
"##;
