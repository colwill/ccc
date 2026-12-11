// ccc changes --html: the branch report as a person reads it. Everything renders from the JSON block in the
// page - nothing on it asks a server.
// The summary leads and every section starts folded: a reader sees what needs them first and opens the
// rest only to check it.
const R = JSON.parse(document.getElementById('ccc-report').textContent);
const $ = id => document.getElementById(id);
const esc = s => String(s ?? '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const arr = v => (Array.isArray(v) ? v : []);
const num = v => Number(v || 0).toLocaleString('en');
const plural = (k, one, many) => `${num(k)} ${k === 1 ? one : (many || one + 's')}`;
const short = sha => String(sha || '').slice(0, 9);
const C = R.counts || {};

// With no `.ccc/map.json`, changes names the implicit whole-root service `.`,
// which renders as a bare dot and tells the reader nothing. Every place a
// service name is displayed goes through this.
const svcLabel = s => (s === '.' ? 'whole project' : s);
// Services carry no colour of their own: colour on this page means how sure the report is, nothing else
const chip = s => `<span class="inline-flex whitespace-nowrap rounded-md bg-neutral-100 px-2 py-0.5 font-mono text-xs text-neutral-700 ring-1 ring-inset ring-neutral-200">${esc(svcLabel(s))}</span>`;
const brandChip = s => `<span class="inline-flex whitespace-nowrap rounded-md bg-ccc-100 px-2 py-0.5 font-mono text-xs font-medium text-ccc-800 ring-1 ring-inset ring-ccc-600/20">${esc(svcLabel(s))}</span>`;
const chips = (list, none) => arr(list).map(chip).join(' ') || none || '<span class="text-xs text-neutral-400">-</span>';

const TONE = {
  good: 'bg-emerald-50 text-emerald-700 ring-emerald-600/20',
  warn: 'bg-amber-50 text-amber-800 ring-amber-600/25',
  bad: 'bg-rose-50 text-rose-700 ring-rose-600/20',
  info: 'bg-sky-50 text-sky-700 ring-sky-600/20',
  brand: 'bg-ccc-100 text-ccc-800 ring-ccc-600/20',
  muted: 'bg-neutral-100 text-neutral-600 ring-neutral-500/15',
};
const pill = (text, tone, title) =>
  `<span${title ? ` title="${esc(title)}"` : ''} class="inline-flex items-center gap-1 whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-medium ring-1 ring-inset ${TONE[tone] || TONE.muted}">${text}</span>`;
const code = (t, title) =>
  `<code${title ? ` title="${esc(title)}"` : ''} class="inline-block whitespace-nowrap rounded bg-neutral-100 px-1.5 py-0.5 font-mono text-xs text-neutral-800 ring-1 ring-inset ring-neutral-200">${esc(t)}</code>`;
const span = (a, b) => (b && b !== a ? `${a}&ndash;${b}` : `${a}`);
const loc = (file, a, b) =>
  `<span class="break-all font-mono text-xs text-neutral-500">${esc(file)}${a ? `<span class="text-neutral-400">:${span(a, b)}</span>` : ''}</span>`;
const muted = text => `<p class="text-sm text-neutral-500">${text}</p>`;
const eyebrow = text => `<h3 class="mb-3 text-xs font-semibold uppercase tracking-wide text-neutral-500">${text}</h3>`;
const ICON = {
  check: '<svg class="h-5 w-5 shrink-0 text-emerald-600" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M5 13l4 4L19 7"/></svg>',
  bad: '<svg class="h-5 w-5 shrink-0 text-rose-600" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M12 9v4m0 4h.01M10.3 3.9L1.8 18a2 2 0 001.7 3h17a2 2 0 001.7-3L13.7 3.9a2 2 0 00-3.4 0z"/></svg>',
  warn: '<svg class="h-5 w-5 shrink-0 text-amber-500" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path stroke-linecap="round" d="M12 8v4m0 4h.01"/></svg>',
  info: '<svg class="h-5 w-5 shrink-0 text-neutral-400" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path stroke-linecap="round" d="M12 11v5m0-8h.01"/></svg>',
  chev: '<svg class="chev h-5 w-5 shrink-0 text-neutral-400 transition-transform" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M19 9l-7 7-7-7"/></svg>',
};
// The page's arrow, drawn in the wordmark's language rather than borrowed from a font: a heavy shaft leaning
// forward like the lettering, its tail cut at 45 degrees like the R's wedge. It takes the size and colour of
// the text it sits in. `label` is what it says to a screen reader; without one it is decoration.
const arrow = label => `<svg class="ccc-arrow" viewBox="0 0 26 16"${label ? ` role="img" aria-label="${esc(label)}"` : ' aria-hidden="true"'}><path transform="skewX(-12) translate(3.4 0)" d="M0 10L4 6H14V0.5L22 8L14 15.5V10Z"/></svg>`;
const TO = arrow('to');
// a fold inside a section: a quiet row that opens onto its detail, closed until the reader opens it
const fold = (summary, body) => `
  <details class="rounded-lg border border-neutral-200">
    <summary class="flex cursor-pointer select-none items-center gap-3 rounded-lg px-4 py-2.5 text-sm hover:bg-neutral-50">
      <span class="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">${summary}</span>${ICON.chev}
    </summary>
    <div class="border-t border-neutral-100 px-4 py-3">${body}</div>
  </details>`;
const safeUrl = u => (/^https?:\/\//i.test(String(u || '')) ? esc(u) : '');
const when = ts => { const d = new Date(ts); return isNaN(d) ? esc(ts) : esc(d.toLocaleString()); };

// ---------------------------------------------------------------------------------------------------------
// How each changed function is covered, as the report labels it - never read off `tested` alone, which is
// false too where only test code naming no test, or a call that may reach another definition, reaches it
const COVERAGE = {
  direct: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-emerald-50 px-2 py-0.5 text-xs font-medium text-emerald-700 ring-1 ring-inset ring-emerald-600/20" title="a test calls it">&#10003; Tested</span>',
  reachable: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-emerald-50 px-2 py-0.5 text-xs font-medium text-emerald-700 ring-1 ring-inset ring-emerald-600/20" title="a test calls one of its callers">&#10003; Via a caller</span>',
  unattributed: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-800 ring-1 ring-inset ring-amber-600/25" title="test code reaches it but names no test a runner selects">? No test named</span>',
  uncertain: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-800 ring-1 ring-inset ring-amber-600/25" title="a test call may reach it, or another definition of the same name">? May be tested</span>',
  untested: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-rose-50 px-2 py-0.5 text-xs font-medium text-rose-700 ring-1 ring-inset ring-rose-600/20" title="no test reaches it">&#10007; Untested</span>',
  test: '<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-neutral-100 px-2 py-0.5 text-xs font-medium text-neutral-600 ring-1 ring-inset ring-neutral-500/15" title="it is a test">Test</span>',
};
const coverageOf = f => COVERAGE[f.coverage] || (f.tested ? COVERAGE.direct : COVERAGE.untested);
const covKey = f => (COVERAGE[f.coverage] ? f.coverage : (f.tested ? 'direct' : 'untested'));
const LOOK = ['untested', 'uncertain', 'unattributed'];
// the coverage bar and its legend, in reading order: sure, then unsure, then not
const COV_PARTS = [
  { key: 'direct', label: 'Tested directly', mark: '&#10003;', fill: 'bg-emerald-600' },
  { key: 'reachable', label: 'Tested via a caller', mark: '&#10003;', fill: 'bg-emerald-300' },
  { key: 'uncertain', label: 'May be tested', mark: '?', fill: 'bg-amber-400' },
  { key: 'unattributed', label: 'No test named', mark: '?', fill: 'bg-orange-400' },
  { key: 'untested', label: 'Untested', mark: '&#10007;', fill: 'bg-rose-600' },
];

const functions = arr(R.changed_functions);
const byCov = {};
functions.forEach(f => { const k = covKey(f); byCov[k] = (byCov[k] || 0) + 1; });
const lookCount = LOOK.reduce((s, k) => s + (byCov[k] || 0), 0);
const covered = (byCov.direct || 0) + (byCov.reachable || 0);
const subjects = functions.length - (byCov.test || 0);

// ---------------------------------------------------------------------------------------------------------
// header: one sentence a reader can stop at
const files = arr(R.changed_files);
const services = arr(R.services);
const toTest = arr(R.services_to_test);
$('meta-schema').textContent = R.schema || '';
$('headline').textContent = functions.length || files.length
  ? `${plural(functions.length, 'function')} changed in ${plural(files.length, 'file')}`
  : `No changes against ${R.base || 'the base'}`;
const verdict = [];
if (services.length > 1) verdict.push(`${num(toTest.length)} of ${plural(services.length, 'service')} need testing.`);
else if (toTest.length) verdict.push('The project needs testing.');
if (byCov.untested) verdict.push(`${plural(byCov.untested, 'changed function')} unreachable via test.`);
else if (lookCount) verdict.push(`${plural(lookCount, 'changed function')} may be tested - worth a look.`);
else if (subjects) verdict.push('Every changed function is reached by a test.');
$('verdict').textContent = verdict.join(' ');
const metaItem = (k, v) => `<div><dt class="text-xs uppercase tracking-wide text-neutral-500">${k}</dt><dd class="mt-0.5 font-mono text-neutral-200">${v}</dd></div>`;
$('meta-line').innerHTML =
  metaItem('Compared with', `${esc(R.base || '-')} <span class="text-neutral-500">${esc(short(R.base_sha))}</span>`) +
  metaItem('Head', `${esc(short(R.head_sha))}${files.some(f => f.uncommitted) ? ' <span class="text-neutral-500">+ uncommitted edits</span>' : ''}`) +
  metaItem('Root', esc(R.root || '.'));

// ---------------------------------------------------------------------------------------------------------
// summary tiles
const tile = (label, value, note, tone) => `
  <div class="rounded-xl border border-neutral-200 bg-white p-5 shadow-sm">
    <div class="text-sm font-medium text-neutral-500">${label}</div>
    <div class="mt-1 text-3xl font-semibold ${tone || 'text-neutral-950'}">${value}</div>
    <div class="mt-1 text-xs text-neutral-500">${note}</div>
  </div>`;
const uncommitted = files.filter(f => f.uncommitted).length;
$('tiles').innerHTML =
  tile('Services to test', num(toTest.length), services.length > 1 ? `of ${plural(services.length, 'service')}` : 'no service map', 'text-ccc-700') +
  tile('Functions changed', num(functions.length), byCov.test ? `${plural(byCov.test, 'is a test', 'are tests')}` : 'no tests among them') +
  tile('Files changed', num(files.length), uncommitted ? `${num(uncommitted)} not committed yet` : 'all committed') +
  tile('Need a look', num(lookCount), lookCount ? 'untested or not known to be tested' : 'every change is reached by a test',
    byCov.untested ? 'text-rose-600' : lookCount ? 'text-amber-600' : 'text-emerald-600');

// coverage: one whole, split by how sure the report is that a test runs each part
$('coverage-card').innerHTML = `
  <h2 class="font-display text-lg font-extrabold text-neutral-950">How the changes are tested</h2>
  <p class="mt-1 text-sm text-neutral-500">${subjects ? `${num(covered)} of ${plural(subjects, 'changed function')} ${covered === 1 ? 'is' : 'are'} reached by a test.` : 'No changed function to cover.'}</p>
  ${subjects ? `
  <div class="mt-5 flex h-2 w-full gap-[2px] overflow-hidden rounded-full bg-neutral-100" role="img"
       aria-label="${esc(COV_PARTS.map(p => `${p.label}: ${byCov[p.key] || 0}`).join(', '))}">
    ${COV_PARTS.filter(p => byCov[p.key]).map(p =>
      `<div class="${p.fill} h-full" style="flex:${byCov[p.key]} 1 0%" title="${esc(`${p.label}: ${byCov[p.key]} (${Math.round(100 * byCov[p.key] / subjects)}%)`)}"></div>`).join('')}
  </div>
  <ul class="mt-4 space-y-1.5 text-sm">
    ${COV_PARTS.map(p => `
      <li class="flex items-center gap-2 ${byCov[p.key] ? 'text-neutral-700' : 'text-neutral-400'}">
        <span class="h-2.5 w-2.5 shrink-0 rounded-full ${byCov[p.key] ? p.fill : 'bg-neutral-200'}"></span>
        <span class="w-4 text-center text-xs">${p.mark}</span>
        <span class="flex-1">${p.label}</span>
        <span class="tabular-nums font-medium">${num(byCov[p.key] || 0)}</span>
      </li>`).join('')}
  </ul>` : ''}
  ${byCov.test ? `<p class="mt-4 border-t border-neutral-100 pt-3 text-xs text-neutral-500">${plural(byCov.test, 'test change')} not included</p>` : ''}`;

// ---------------------------------------------------------------------------------------------------------
// needs attention: each line names the problem in words and links to where its evidence is
const deps = R.deps || null;
const tele = R.telemetry || {};
const secrets = R.secrets || {};
const secretFindings = arr(secrets.findings);
const deletedTests = arr(R.deleted_functions).filter(d => d.test);
const breaking = arr(tele.changes).filter(c => c.breaking);
const names = (list, max = 3) => {
  const shown = list.slice(0, max).map(x => code(x)).join(' ');
  return list.length > max ? `${shown} <span class="text-neutral-400">+${list.length - max} more</span>` : shown;
};
const attention = [];
const need = (level, text, target, filter) => attention.push({ level, text, target, filter });
if (secretFindings.length) need('bad', `<b>${plural(secretFindings.length, 'added line looks', 'added lines look')} like a credential.</b> Take ${secretFindings.length === 1 ? 'it' : 'them'} out before pushing.`, 'checks');
if (deps && arr(deps.introduced).length) need('bad', `<b>Dependency changes bring in ${plural(deps.introduced.length, 'known advisory', 'known advisories')}.</b>`, 'checks');
if (byCov.untested) need('bad', `<b>${plural(byCov.untested, 'changed function has', 'changed functions have')} no test reaching ${byCov.untested === 1 ? 'it' : 'them'}:</b> ${names(functions.filter(f => covKey(f) === 'untested').map(f => f.function))}`, 'functions', 'look');
if (breaking.length) need('bad', `<b>${plural(breaking.length, 'metric change breaks', 'metric changes break')} existing queries</b> on the OpenTelemetry data.`, 'checks');
if (byCov.uncertain || byCov.unattributed) {
  const parts = [];
  if (byCov.uncertain) parts.push(`${num(byCov.uncertain)} only by a call that may reach another definition`);
  if (byCov.unattributed) parts.push(`${num(byCov.unattributed)} by test code that names no runnable test`);
  need('warn', `<b>${plural((byCov.uncertain || 0) + (byCov.unattributed || 0), 'changed function is', 'changed functions are')} not known to be tested</b> - reached ${parts.join(', and ')}.`, 'functions', 'look');
}
if (deletedTests.length) need('warn', `<b>${plural(deletedTests.length, 'test was', 'tests were')} removed.</b> What ${deletedTests.length === 1 ? 'it' : 'they'} covered may now be untested.`, 'other');
if (arr(R.uncovered_projects).length) need('warn', `<b>${plural(R.uncovered_projects.length, 'project is', 'projects are')} in no service</b>, so ${R.uncovered_projects.length === 1 ? 'its' : 'their'} changes trigger no tests: ${names(R.uncovered_projects.map(p => p.identity || p.manifest))}`, 'limits');
if (arr(R.unassigned_files).length) need('warn', `<b>${plural(R.unassigned_files.length, 'changed file belongs', 'changed files belong')} to no service.</b>`, 'files');
if (deps && deps.changed && !deps.assessed) need('warn', `<b>Dependencies changed but were not checked for advisories</b>${deps.error ? ` - ${esc(deps.error)}` : ''}. Not checked is not the same as fine.`, 'checks');
if (deps && arr(deps.drift).length) need('warn', `<b>${plural(deps.drift.length, 'manifest was', 'manifests were')} edited without regenerating ${deps.drift.length === 1 ? 'its' : 'their'} lockfile.</b>`, 'checks');
if (tele.error) need('warn', `<b>The telemetry check could not run:</b> ${esc(tele.error)}`, 'checks');
if (secrets.error) need('warn', `<b>The credential check could not run:</b> ${esc(secrets.error)}`, 'checks');
if (deps && deps.error && !(deps.changed && !deps.assessed)) need('warn', `<b>The dependency check reported a problem:</b> ${esc(deps.error)}`, 'checks');

$('attention').innerHTML = `
  <h2 class="font-display text-lg font-extrabold text-neutral-950">Needs your attention</h2>
  ${attention.length ? `
  <ul class="mt-4 space-y-3">
    ${attention.map(a => `
      <li class="flex items-start gap-3">
        ${ICON[a.level]}
        <div class="min-w-0 flex-1 text-sm leading-6 text-neutral-700">${a.text}
          <a href="#${a.target}" data-go="${a.target}"${a.filter ? ` data-filter="${a.filter}"` : ''} class="ml-1 whitespace-nowrap font-medium text-ccc-700 hover:text-ccc-900">Show ${arrow()}</a>
        </div>
      </li>`).join('')}
  </ul>` : `
  <div class="mt-4 flex items-start gap-3 rounded-lg bg-emerald-50 p-4 text-sm text-emerald-800">
    ${ICON.check}
    <p>Nothing stands out. ${subjects ? 'Every changed function is reached by a test, and' : 'Every'} check below came back clean.</p>
  </div>`}`;

// ---------------------------------------------------------------------------------------------------------
// the sections. Every one starts folded; the summary above says which to open.
const SECTIONS = [];
const section = s => SECTIONS.push(s);
const countBadge = (k, tone) => pill(num(k), tone || 'muted');

// --- services to test ---
{
  const impact = arr(R.impact);
  const direct = impact.filter(i => i.reason === 'changed').map(i => i.service);
  const through = impact.filter(i => i.reason !== 'changed');
  const listed = new Set(impact.map(i => i.service));
  toTest.filter(s => !listed.has(s)).forEach(s => direct.push(s));
  const spared = services.filter(s => !toTest.includes(s));
  // `path` runs from the changed service to this one; read back, it is what this one depends on
  const chain = i => {
    const p = arr(i.path);
    const up = (p[p.length - 1] === i.service ? p.slice(0, -1) : p).reverse();
    return up.map((x, k) => `${k ? ', which depends on' : 'depends on'} <span class="font-mono text-neutral-800">${esc(svcLabel(x))}</span>`).join('');
  };
  const body = toTest.length ? `
    <div class="grid gap-8 md:grid-cols-2">
      <div>
        ${eyebrow(`Changed directly &middot; ${num(direct.length)}`)}
        <div class="flex flex-wrap gap-2">${direct.map(brandChip).join('') || muted('none')}</div>
      </div>
      <div>
        ${eyebrow(`Depend on something changed &middot; ${num(through.length)}`)}
        ${through.length ? `<ul class="space-y-2">${through.map(i => `
          <li class="flex flex-wrap items-center gap-x-2 gap-y-1">${brandChip(i.service)}
            <span class="text-sm text-neutral-500">${chain(i)}</span>
          </li>`).join('')}</ul>` : muted('No other service depends on what changed.')}
      </div>
    </div>
    ${spared.length ? `<p class="mt-6 border-t border-neutral-100 pt-4 text-sm text-neutral-500"><span class="font-medium text-neutral-600">Not affected:</span> ${spared.map(s => esc(svcLabel(s))).join(', ')}</p>` : ''}`
    : muted('Nothing to test - no changes against the base.');
  section({ id: 'services', nav: 'Services', group: 'What to test', title: 'Services to test', count: toTest.length, tone: 'brand',
    blurb: 'Every service a change lands in, and every service that depends on one of those.', body });
}

// --- the quickest tests that run every change a test is known to reach ---
{
  const M = R.minimal_tests;
  if (M) {
    const tests = arr(M.tests);
    const ran = M.functions || 0;
    const of = M.changed ?? subjects;
    const left = Math.max(0, of - ran);
    // what one test runs, a file to a line
    const runs = list => {
      const byFile = new Map();
      list.forEach(f => { if (!byFile.has(f.file)) byFile.set(f.file, []); byFile.get(f.file).push(f); });
      return `<ul class="space-y-2">${[...byFile].map(([file, fs]) => `
        <li>
          <span class="break-all font-mono text-xs text-neutral-500">${esc(file)}</span>
          <div class="mt-1 flex flex-wrap gap-1">${fs.map(f => code(f.function, `${f.file}:${arr(f.lines).join('-')}`)).join('')}</div>
        </li>`).join('')}</ul>`;
    };
    const name = t => `${t.owner ? `<span class="text-neutral-400">${esc(t.owner)}&thinsp;&rsaquo;&thinsp;</span>` : ''}${esc(t.test)}`;
    // the kinds of test, quickest first - the order a test's cost rises in
    const KINDS = ['unit', 'contract', 'interop', 'integration', 'smoke', 'load'];
    const byKind = KINDS.map(k => [k, tests.filter(t => t.kind === k).length]).filter(([, n]) => n);
    // "6 unit tests" when they are all one kind, else "5 tests (4 unit, 1 integration)"
    const these = byKind.length === 1
      ? `<b class="text-neutral-900">${plural(tests.length, `${byKind[0][0]} test`)}</b>`
      : `<b class="text-neutral-900">${plural(tests.length, 'test')}</b>${byKind.length ? ` (${byKind.map(([k, n]) => `${num(n)} ${k}`).join(', ')})` : ''}`;
    const took = ms => (ms < 1000 ? `${num(ms)} ms` : `${(ms / 1000).toFixed(1)} s`);
    const kindOf = t => t.kind ? pill(esc(t.kind), 'muted', t.kind_from === 'recorded'
      ? `a recorded run says it is a${/^[aeiou]/.test(t.kind) ? 'n' : ''} ${t.kind} test`
      : `its path says it is a${/^[aeiou]/.test(t.kind) ? 'n' : ''} ${t.kind} test`) : '';
    // how much of the change these tests run: a share never rounds up to all of it, or down to none
    const pct = !of ? 0 : ran >= of ? 100 : ran ? Math.min(99, Math.max(1, Math.round(100 * ran / of))) : 0;
    const meter = `
      <div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 text-sm">
        <span class="font-medium text-neutral-700">Changed functions these tests run</span>
        <span class="tabular-nums text-neutral-500"><b class="font-semibold text-neutral-950">${num(ran)}</b> of ${num(of)} &middot; ${pct}%</span>
      </div>
      <div class="mt-2 h-2 w-full overflow-hidden rounded-full bg-neutral-100" role="progressbar" aria-label="Changed functions these tests run"
           aria-valuemin="0" aria-valuemax="${of}" aria-valuenow="${ran}" aria-valuetext="${esc(`${ran} of ${of} changed functions (${pct}%)`)}">
        <div class="h-full rounded-full bg-ccc-600" style="width:${of ? (100 * ran) / of : 0}%"></div>
      </div>`;
    const body = tests.length ? `
      ${meter}
      <p class="mt-5 text-sm text-neutral-600">These ${these} between them run all <b class="text-neutral-900">${plural(ran, 'changed function')}</b> a test is known to reach.${M.candidates > tests.length ? ` Running every test tied to the change would mean ${num(M.candidates)}.` : ''}</p>
      <p class="mt-2 text-sm text-neutral-500">A unit test counts as the quickest, then contract, interop, integration, smoke and load tests, so a few quick tests win over one slow test that runs the same. Where a recorded run timed a test, its time counts too.</p>
      ${M.exact ? '' : '<p class="mt-3 rounded-lg bg-amber-50 p-3 text-sm text-amber-800">A quick set, not proven the quickest: the search for the quickest stopped early, so a faster method chose this one.</p>'}
      ${left ? `<p class="mt-2 text-sm text-neutral-500">The other ${plural(left, 'changed function')} ${left === 1 ? 'is' : 'are'} left out: no test is known to run ${left === 1 ? 'it' : 'them'}. <a href="#functions" data-go="functions" data-filter="look" class="whitespace-nowrap font-medium text-ccc-700 hover:text-ccc-900">Show ${arrow()}</a></p>` : ''}
      <div class="mt-5 space-y-2">${tests.map(t => fold(
        `<span class="min-w-0 break-all font-mono text-sm text-neutral-900">${name(t)}</span>${kindOf(t)}${loc(t.file, t.line)}<span class="text-xs text-neutral-500">runs ${plural(arr(t.runs).length, 'change')}${t.duration_ms != null ? ` &middot; took ${took(t.duration_ms)}` : ''}</span>`,
        runs(arr(t.runs)))).join('')}</div>`
      : muted(subjects ? 'No changed function is known to be reached by a test, so there is no test to choose.' : 'No changed function to run.');
    section({ id: 'minimal', nav: 'Tests to run', group: 'What to test', title: 'Optimal tests to run', count: tests.length, tone: 'brand',
      blurb: 'The quickest set of tests that between them run every changed function a test is known to reach - unit tests first.', body });
  }
}

// --- changed functions ---
{
  const EVIDENCE = {
    observed: 'a recorded test run saw the test run it',
    'type-reference': 'a type reference, not a call',
    'name-only': 'matched by name alone - the weakest evidence',
  };
  const evidence = e => (e ? pill(esc(e), e === 'observed' ? 'good' : e === 'name-only' ? 'warn' : 'muted', EVIDENCE[e] || `tied by ${e}`) : '');
  const site = s => `
    <li class="flex flex-wrap items-baseline gap-x-2 gap-y-1">
      <span class="font-mono text-sm text-neutral-900">${s.owner ? `<span class="text-neutral-400">${esc(s.owner)}&thinsp;&rsaquo;&thinsp;</span>` : ''}${esc(s.test)}</span>
      ${loc(s.file, s.line)} ${evidence(s.evidence)}
      ${s.via ? `<span class="text-xs text-neutral-500">through ${code(s.via)}</span>` : ''}
      ${s.calls != null ? `<span class="text-xs text-neutral-500">ran it ${num(s.calls)}&times;</span>` : ''}
    </li>`;
  // a long list shows its first few and folds the rest: twenty tests read as a wall
  const sites = list => {
    const [head, rest] = list.length > 6 ? [list.slice(0, 5), list.slice(5)] : [list, []];
    return `<ul class="space-y-1.5">${head.map(site).join('')}</ul>${rest.length ? `
      <details class="mt-2">
        <summary class="cursor-pointer text-sm font-medium text-ccc-700 hover:text-ccc-900">${plural(rest.length, 'more test')}</summary>
        <ul class="mt-2 space-y-1.5">${rest.map(site).join('')}</ul>
      </details>` : ''}`;
  };
  const prompt = p => `
    <li class="text-sm">
      <span class="text-xs text-neutral-500">${esc(p.agent)} &middot; ${when(p.ts)} &middot; ${esc(p.evidence)}</span>
      <p class="mt-0.5 line-clamp-2 text-neutral-700" title="${esc(p.prompt)}">${esc(p.prompt)}</p>
    </li>`;
  const WHY = {
    direct: () => 'A test calls it, itself or through a test helper.',
    reachable: f => `No test calls it directly, but a test calls ${names(arr(f.reached_via))}${f.distance ? `, ${plural(f.distance, 'call')} up,` : ''} which leads here.`,
    uncertain: () => 'A test makes a call that may land here, or on another definition with the same name - nothing says which runs.',
    unattributed: () => 'Test code reaches it, but no test a runner can select: a test file\'s top level, or a helper no test is seen calling.',
    untested: () => 'No test reaches it, directly or through the functions that call it.',
    test: () => 'It is a test: the coverage, not something covered.',
  };
  const row = (label, html) => html ? `<div class="grid gap-1 sm:grid-cols-[9rem_1fr] sm:gap-4"><dt class="text-xs font-medium uppercase tracking-wide text-neutral-500 sm:pt-0.5">${label}</dt><dd class="min-w-0">${html}</dd></div>` : '';
  const detail = f => {
    const tests = arr(f.tested_by_sites).length ? sites(f.tested_by_sites)
      : arr(f.tested_by).length ? `<div class="flex flex-wrap gap-1">${f.tested_by.map(t => code(t)).join('')}</div>` : '';
    return `
      <p class="text-sm text-neutral-600">${(WHY[covKey(f)] || WHY.untested)(f)}</p>
      <dl class="mt-3 space-y-3">
        ${covKey(f) !== 'reachable' ? row('Tested by', tests) : ''}
        ${row('Reached by', arr(f.reached_by).length ? sites(f.reached_by) : '')}
        ${row('May be tested by', arr(f.maybe_tested_by).length ? sites(f.maybe_tested_by) : '')}
        ${row('Test code', arr(f.unattributed).length ? `<ul class="space-y-1">${f.unattributed.map(u => `<li class="flex flex-wrap items-baseline gap-2">${u.helper ? code(u.helper) : '<span class="text-xs text-neutral-500">top level of</span>'} ${loc(u.file, u.line)}</li>`).join('')}</ul>` : '')}
        ${row('Called from', arr(f.called_from).length ? chips(f.called_from) : '')}
        ${row('Asked for in', arr(f.prompted_by).length ? `<ul class="space-y-2">${f.prompted_by.map(prompt).join('')}</ul>` : '')}
      </dl>`;
  };
  const testCount = f => {
    const k = arr(f.tested_by_sites).length || arr(f.tested_by).length || arr(f.reached_by).length || arr(f.maybe_tested_by).length;
    return k ? `<span class="hidden text-xs text-neutral-500 sm:inline">${plural(k, 'test')}</span>` : '';
  };
  const fnRow = f => `
    <li data-cov="${esc(covKey(f))}" data-q="${esc(`${f.function} ${f.file}`.toLowerCase())}">
      <details>
        <summary class="flex cursor-pointer select-none items-center gap-3 px-4 py-2.5 hover:bg-neutral-50">
          <span class="min-w-0 flex-1 truncate font-mono text-sm text-neutral-900">${esc(f.function)}<span class="ml-2 text-xs text-neutral-400">${span(arr(f.lines)[0], arr(f.lines)[1])}</span></span>
          ${testCount(f)}
          ${coverageOf(f)}
          ${ICON.chev}
        </summary>
        <div class="border-t border-neutral-100 bg-neutral-50/60 px-4 py-4">${detail(f)}</div>
      </details>
    </li>`;
  // grouped by file: a reader reviews a change one file at a time
  const groups = new Map();
  functions.forEach(f => { if (!groups.has(f.file)) groups.set(f.file, []); groups.get(f.file).push(f); });
  const filterBtn = (key, label, k) => `<button type="button" data-fn-filter="${key}" class="rounded-md px-3 py-1 text-sm font-medium text-neutral-600 hover:text-neutral-950">${label} <span class="tabular-nums text-neutral-400">${num(k)}</span></button>`;
  const body = functions.length ? `
    <div class="mb-5 flex flex-wrap items-center gap-3">
      <div class="inline-flex rounded-lg bg-neutral-100 p-1" role="group" aria-label="Show functions">
        ${filterBtn('all', 'All', functions.length)}
        ${filterBtn('look', 'Need a look', lookCount)}
        ${filterBtn('tested', 'Tested', covered)}
        ${byCov.test ? filterBtn('tests', 'Tests', byCov.test) : ''}
      </div>
      <input id="fn-search" type="search" placeholder="Filter by name or file" spellcheck="false"
             class="min-w-0 flex-1 rounded-lg border border-neutral-300 bg-white px-3 py-1.5 text-sm focus:border-ccc-500 focus:outline-none focus:ring-2 focus:ring-ccc-500/20 sm:max-w-xs">
    </div>
    <div id="fn-groups" class="space-y-5">
      ${[...groups].map(([file, fs]) => `
        <div data-fn-group>
          <div class="mb-2 flex flex-wrap items-center gap-2">
            <span class="break-all font-mono text-sm font-semibold text-neutral-800">${esc(file)}</span>
            ${chips(fs[0].services, '')}
          </div>
          <ul class="divide-y divide-neutral-100 overflow-hidden rounded-lg border border-neutral-200 bg-white">${fs.map(fnRow).join('')}</ul>
        </div>`).join('')}
    </div>
    <p id="fn-none" class="text-sm text-neutral-500" hidden>No function matches.</p>`
    : muted('No function-level changes.');
  section({ id: 'functions', nav: 'Functions', group: 'What to test', title: 'Changed functions', count: functions.length,
    blurb: 'Each function the branch touched, and how sure the report is that a test runs it. Open one for its tests.', body });
}

// --- other code: what changed outside a function body ---
{
  const deleted = arr(R.deleted_functions);
  const defs = arr(R.changed_definitions);
  const mods = arr(R.module_code);
  const total = deleted.length + defs.length + mods.length;
  const parts = [];
  if (deleted.length) parts.push(fold(
    `<span class="font-medium text-neutral-900">Removed functions</span>${countBadge(deleted.length)}${deletedTests.length ? pill(`${num(deletedTests.length)} tests`, 'warn') : ''}`,
    `<ul class="space-y-1.5">${deleted.map(d => `
      <li class="flex flex-wrap items-baseline gap-2">
        <span class="font-mono text-sm text-neutral-900 line-through decoration-neutral-400">${d.owner ? `${esc(d.owner)}.` : ''}${esc(d.function)}</span>
        ${loc(d.file, arr(d.lines)[0], arr(d.lines)[1])} ${chips(d.services, '')}
        ${d.test ? pill('test', 'warn', 'what it covered may be left untested') : ''}
      </li>`).join('')}</ul>`));
  if (defs.length) parts.push(fold(
    `<span class="font-medium text-neutral-900">Types and constants</span>${countBadge(defs.length)}`,
    `<ul class="space-y-1.5">${defs.map(d => `
      <li class="flex flex-wrap items-baseline gap-2">
        <span class="font-mono text-sm text-neutral-900${d.removed ? ' line-through decoration-neutral-400' : ''}">${esc(d.name)}</span>
        ${pill(esc(d.kind), 'muted')} ${d.removed ? pill('removed', 'bad') : ''}
        ${loc(d.file, arr(d.lines)[0], arr(d.lines)[1])}
      </li>`).join('')}</ul>`));
  if (mods.length) {
    const byFile = new Map();
    mods.forEach(m => { if (!byFile.has(m.file)) byFile.set(m.file, []); byFile.get(m.file).push(m); });
    parts.push(fold(
      `<span class="font-medium text-neutral-900">Module-level code</span>${countBadge(mods.length)}<span class="text-xs text-neutral-500">imports, top-level statements and config</span>`,
      `<ul class="space-y-2">${[...byFile].map(([file, ms]) => `
        <li class="flex flex-wrap items-baseline gap-2">
          <span class="break-all font-mono text-xs text-neutral-700">${esc(file)}</span>
          ${ms.map(m => `<span class="rounded px-1.5 py-0.5 font-mono text-[11px] ${m.removed ? 'bg-rose-50 text-rose-700 line-through' : 'bg-neutral-100 text-neutral-600'}" title="${m.removed ? 'lines taken out, as the base numbered them' : 'changed lines'}">L${span(arr(m.lines)[0], arr(m.lines)[1])}</span>`).join('')}
        </li>`).join('')}</ul>`));
  }
  section({ id: 'other', nav: 'Other code', group: 'What else changed', title: 'Other code changes', count: total,
    blurb: 'Changes outside a function body: removed functions, types and constants, and module-level lines.',
    body: parts.length ? `<div class="space-y-3">${parts.join('')}</div>` : muted('Every change is inside a function.') });
}

// --- changed files ---
{
  const STATUS = { added: 'good', deleted: 'bad', modified: 'info', renamed: 'muted', copied: 'muted', type_changed: 'muted' };
  const tally = {};
  files.forEach(f => { tally[f.status] = (tally[f.status] || 0) + 1; });
  const body = files.length ? `
    <p class="mb-4 text-sm text-neutral-500">${Object.entries(tally).map(([s, k]) => `${num(k)} ${esc(s)}`).join(' &middot; ')}${uncommitted ? ` &middot; ${num(uncommitted)} not committed yet` : ''}</p>
    <div class="overflow-x-auto rounded-lg border border-neutral-200">
      <table class="w-full text-sm">
        <thead class="bg-neutral-50 text-left text-xs uppercase tracking-wide text-neutral-500">
          <tr><th class="px-4 py-2 font-medium">Status</th><th class="px-4 py-2 font-medium">File</th><th class="px-4 py-2 font-medium">Service</th></tr>
        </thead>
        <tbody class="divide-y divide-neutral-100">${files.map(f => `
          <tr>
            <td class="whitespace-nowrap px-4 py-2">${pill(esc(f.status), STATUS[f.status])}</td>
            <td class="px-4 py-2"><span class="break-all font-mono text-xs text-neutral-800">${esc(f.path)}</span>
              ${f.uncommitted ? `<span class="ml-1 whitespace-nowrap text-xs text-neutral-400" title="changed relative to HEAD as well as to the base">&middot; uncommitted</span>` : ''}
              ${arr(f.prompted_by).length ? `<span class="ml-1 whitespace-nowrap text-xs text-neutral-400" title="${esc(f.prompted_by.map(p => p.prompt).join('\n\n'))}">&middot; ${plural(f.prompted_by.length, 'request')}</span>` : ''}</td>
            <td class="px-4 py-2">${arr(f.services).length ? chips(f.services) : pill('no service', 'warn', 'no service in .ccc/map.json covers this file')}</td>
          </tr>`).join('')}</tbody>
      </table>
    </div>` : muted('No changed files.');
  section({ id: 'files', nav: 'Files', group: 'What else changed', title: 'Changed files', count: files.length,
    blurb: 'Every file the branch touched, with the service it belongs to.', body });
}

// --- checks: credentials, dependencies, metrics ---
{
  const checks = [];
  let problems = 0;
  // credentials
  {
    const bad = secretFindings.length > 0;
    problems += secretFindings.length + (secrets.error ? 1 : 0);
    const SEV = { high: 'bad', medium: 'warn', low: 'muted' };
    checks.push(fold(
      `${bad ? ICON.bad : secrets.error ? ICON.warn : ICON.check}<span class="font-medium text-neutral-900">Credentials</span>
       <span class="text-neutral-500">${bad ? `${plural(secretFindings.length, 'added line looks', 'added lines look')} like a secret` : secrets.error ? 'could not run' : 'no added line looks like a secret'}</span>`,
      bad ? `<ul class="space-y-2">${secretFindings.map(s => `
        <li class="flex flex-wrap items-baseline gap-2">
          ${pill(esc(String(s.severity).toLowerCase()), SEV[String(s.severity).toLowerCase()] || 'warn')}
          <span class="text-sm text-neutral-900">${esc(s.what)}</span> ${loc(s.file, s.line)} ${code(s.evidence)}
          ${s.uncommitted ? pill('not committed yet', 'muted', 'nothing is in git history yet') : pill('committed', 'bad', 'it is in git history: rotate it')}
        </li>`).join('')}</ul>`
        : muted(secrets.error ? esc(secrets.error) : `Every line the branch adds against ${esc(secrets.base || R.base || 'the base')} was checked.`)));
  }
  // dependencies
  if (deps) {
    const intro = arr(deps.introduced), fixed = arr(deps.resolved), drift = arr(deps.drift), moved = arr(deps.changes);
    const unchecked = deps.changed && !deps.assessed;
    problems += intro.length + drift.length + (unchecked ? 1 : 0);
    const dc = deps.counts || {};
    const tallyText = ['added', 'removed', 'upgraded', 'downgraded', 'other'].filter(k => dc[k]).map(k => `${num(dc[k])} ${k}`).join(', ');
    const KIND = { added: 'good', removed: 'bad', upgraded: 'info', downgraded: 'warn' };
    const advisory = (f, tone) => `
      <li class="text-sm">
        <div class="flex flex-wrap items-baseline gap-2">
          ${pill(esc(f.advisory?.severity || 'unknown'), tone)}
          ${safeUrl(f.advisory?.url) ? `<a href="${safeUrl(f.advisory.url)}" target="_blank" rel="noopener" class="font-mono text-xs font-medium text-ccc-700 hover:underline">${esc(f.advisory?.id)}</a>` : code(f.advisory?.id)}
          <span class="font-mono text-xs text-neutral-700">${esc(f.package?.name)}@${esc(f.package?.version)}</span>
          ${f.package?.dev ? pill('dev only', 'muted', 'build or test only - it does not reach production') : ''}
          ${f.advisory?.fixed ? `<span class="text-xs text-neutral-500">fixed in ${esc(f.advisory.fixed)}</span>` : ''}
        </div>
        <p class="mt-0.5 text-neutral-600">${esc(f.advisory?.summary)}</p>
      </li>`;
    const body = !deps.changed ? muted('No manifest or lockfile changed.') : `
      <div class="space-y-5">
        ${unchecked ? `<p class="rounded-lg bg-amber-50 p-3 text-sm text-amber-800">Not checked against the advisory database${deps.error ? `: ${esc(deps.error)}` : ''}.</p>` : ''}
        ${intro.length ? `<div>${eyebrow('Advisories brought in')}<ul class="space-y-3">${intro.map(f => advisory(f, 'bad')).join('')}</ul></div>` : ''}
        ${fixed.length ? `<div>${eyebrow('Advisories cleared')}<ul class="space-y-3">${fixed.map(f => advisory(f, 'good')).join('')}</ul></div>` : ''}
        ${moved.length ? `<div>${eyebrow('Packages that moved')}
          <div class="overflow-x-auto rounded-lg border border-neutral-200"><table class="w-full text-sm"><tbody class="divide-y divide-neutral-100">${moved.map(m => `
            <tr>
              <td class="whitespace-nowrap px-3 py-1.5">${pill(esc(m.kind), KIND[m.kind])}</td>
              <td class="px-3 py-1.5 font-mono text-xs text-neutral-900">${esc(m.name)}</td>
              <td class="whitespace-nowrap px-3 py-1.5 font-mono text-xs text-neutral-500">${esc(arr(m.from).join(', ') || '-')} ${TO} ${esc(arr(m.to).join(', ') || '-')}</td>
              <td class="px-3 py-1.5 text-xs text-neutral-500">${esc(m.ecosystem)}${m.direct ? ' &middot; direct' : ''}${m.dev ? ' &middot; dev' : ''}</td>
              <td class="px-3 py-1.5 font-mono text-xs text-neutral-400">${esc(m.lockfile)}</td>
            </tr>`).join('')}</tbody></table></div></div>` : ''}
        ${drift.length ? `<div>${eyebrow('Lockfiles out of step')}<ul class="space-y-1">${drift.map(d => `<li class="flex flex-wrap items-baseline gap-2">${loc(d.manifest)} <span class="text-sm text-neutral-600">${esc(d.reason)}</span></li>`).join('')}</ul></div>` : ''}
      </div>`;
    const state = intro.length ? ICON.bad : (unchecked || drift.length) ? ICON.warn : ICON.check;
    checks.push(fold(
      `${state}<span class="font-medium text-neutral-900">Dependencies</span>
       <span class="text-neutral-500">${!deps.changed ? 'nothing moved' : `${tallyText || 'packages moved'}${intro.length ? ` &middot; ${plural(intro.length, 'advisory', 'advisories')} in` : ''}`}</span>`,
      body));
  }
  // metrics
  {
    const moved = arr(tele.changes);
    problems += breaking.length + (tele.error ? 1 : 0);
    const tc = tele.counts || {};
    const body = tele.error ? muted(esc(tele.error))
      : !tele.instrumented ? muted('The project creates no OpenTelemetry instruments, so there is nothing to compare.')
      : !moved.length ? muted(`No metric changed. ${plural(tc.metrics || arr(tele.metrics).length, 'metric is', 'metrics are')} defined.`)
      : `<ul class="space-y-2">${moved.map(m => `
          <li class="text-sm">
            <div class="flex flex-wrap items-baseline gap-2">
              ${pill(esc(m.kind), m.breaking ? 'bad' : 'muted')} ${m.breaking ? pill('breaks queries', 'bad', 'a query written against the base does not survive this') : ''}
              ${m.was ? `<span class="font-mono text-xs text-neutral-400 line-through">${esc(m.was)}</span> ${arrow('renamed to')}` : ''}
              <span class="font-mono text-xs text-neutral-900">${esc(m.name)}</span>
            </div>
            ${arr(m.detail).length ? `<p class="mt-0.5 text-neutral-600">${m.detail.map(esc).join('; ')}</p>` : ''}
          </li>`).join('')}</ul>`;
    checks.push(fold(
      `${breaking.length ? ICON.bad : tele.error ? ICON.warn : tele.instrumented ? ICON.check : ICON.info}<span class="font-medium text-neutral-900">Metrics</span>
       <span class="text-neutral-500">${tele.error ? 'could not run' : !tele.instrumented ? 'not instrumented' : moved.length ? `${plural(moved.length, 'change')}${breaking.length ? `, ${num(breaking.length)} breaking` : ''}` : 'nothing moved'}</span>`,
      body));
  }
  section({ id: 'checks', nav: 'Checks', group: 'Checks', title: 'Before you push', count: problems, badge: problems ? null : 'all clear', tone: problems ? 'bad' : 'good',
    blurb: 'Credentials added in plain text, what moved in the dependency tree, and OpenTelemetry metrics a dashboard may rely on.',
    body: `<div class="space-y-3">${checks.join('')}</div>` });
}

// --- agent requests: only when the report was asked to read them ---
{
  const turns = arr(R.turns);
  const loose = arr(R.unattributed);
  if (turns.length || loose.length || C.prompted_functions) {
    const turn = t => `
      <li class="rounded-lg border border-neutral-200 p-4">
        <div class="flex flex-wrap items-center gap-2 text-xs text-neutral-500">
          ${pill(esc(t.agent), 'brand')}${t.model ? `<span class="font-mono">${esc(t.model)}</span>` : ''}<span>${when(t.ts)}</span>
          ${t.branch ? `<span>on <span class="font-mono">${esc(t.branch)}</span></span>` : ''}
        </div>
        <details class="mt-2">
          <summary class="cursor-pointer"><span class="peek line-clamp-3 whitespace-pre-line text-sm text-neutral-800">${esc(t.prompt)}</span><span class="unpeek text-xs font-medium text-ccc-700">Show less</span></summary>
          <p class="mt-2 whitespace-pre-line text-sm text-neutral-800">${esc(t.prompt)}</p>
        </details>
        ${arr(t.edits).length ? `<div class="mt-3 flex flex-wrap gap-1">${[...new Set(t.edits.map(e => e.path))].map(p => code(p)).join('')}</div>` : '<p class="mt-2 text-xs text-neutral-400">changed no file</p>'}
      </li>`;
    const body = `
      <p class="mb-4 text-sm text-neutral-500">${plural(turns.length, 'request')} to a coding agent produced these changes${C.prompted_functions ? `, accounting for ${plural(C.prompted_functions, 'changed function')}` : ''}.</p>
      ${turns.length ? `<ul class="space-y-3">${turns.map(turn).join('')}</ul>` : ''}
      ${loose.length ? `<div class="mt-5">${eyebrow(`No request explains these files &middot; ${num(loose.length)}`)}<div class="flex flex-wrap gap-1">${loose.map(p => code(p)).join('')}</div>
        <p class="mt-2 text-xs text-neutral-500">Written by hand, or by an agent whose record ccc cannot read.</p></div>` : ''}`;
    section({ id: 'prompts', nav: 'Requests', group: 'Background', title: 'Agent requests', count: turns.length,
      blurb: 'The requests sent to claude or copilot that produced this branch, and the changes none of them explain.', body });
  }
}

// --- service connections ---
{
  const edges = arr(R.edges);
  const from = new Map();
  edges.forEach(e => { if (!from.has(e.from)) from.set(e.from, []); from.get(e.from).push(e); });
  const VIA = {
    'name-only': 'matched by name alone - the untyped-language fallback, the weakest evidence',
    'type-reference': 'a type reference, not a call',
  };
  const symbol = s => `<span class="inline-flex items-baseline gap-1">${code(s.symbol, `${s.file}:${s.line}${s.kind === 'type' ? ' - a type reference, not a call' : ''}`)}<span class="text-[11px] ${s.via === 'name-only' ? 'font-medium text-amber-700' : 'text-neutral-400'}" title="${esc(VIA[s.via] || `resolved via ${s.via || 'name'}`)}">${esc(s.via || '')}</span></span>`;
  const edge = e => `
    <li class="py-2.5">
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-neutral-400">${TO}</span> ${chip(e.to)}
        ${e.declared ? pill('declared', 'info', 'listed in .ccc/map.json deps') : ''}
        ${e.detected ? pill('found in code', 'good', 'the analysis found calls across this boundary') : ''}
        ${e.declared && !e.detected ? pill('no calls found', 'muted', 'the analysis ran and resolved no calls across this boundary - expected for an HTTP, RPC or queue link') : ''}
      </div>
      ${arr(e.symbols).length ? `<div class="mt-2 flex flex-wrap gap-x-3 gap-y-1.5 pl-5">${e.symbols.map(symbol).join('')}</div>` : ''}
    </li>`;
  const body = edges.length ? `
    <p class="mb-4 text-sm text-neutral-500">Each service, the services it calls, and the code that ties them. <span class="text-neutral-400">The small word after a name is how ccc tied it; <span class="font-medium text-amber-700">name-only</span> is the weakest.</span></p>
    <div class="space-y-2">${[...from].map(([svc, es]) => fold(
      `${chip(svc)}<span class="text-neutral-400">${TO}</span><span class="text-xs text-neutral-600">${es.map(e => esc(svcLabel(e.to))).join(', ')}</span>`,
      `<ul class="divide-y divide-neutral-100">${es.map(edge).join('')}</ul>`)).join('')}</div>`
    : muted('No calls cross between services.');
  section({ id: 'edges', nav: 'Connections', group: 'Background', title: 'Service connections', count: edges.length,
    blurb: 'How the services call one another - the paths a change travels to reach the services that depend on it.', body });
}

// --- the limits of the analysis ---
{
  const unresolved = arr(R.unresolved_calls);
  const REASON = {
    ambiguous: 'several services define the name and nothing says which one runs',
    'no-evidence': 'a definition matches by name, but no import or qualifier names it',
    unreachable: 'the caller is not built against the definition, or could not name it',
    dispatch: 'a call through an interface or trait: these services implement it, and which runs is the value\'s to say',
  };
  const byReason = new Map();
  unresolved.forEach(u => { if (!byReason.has(u.reason)) byReason.set(u.reason, []); byReason.get(u.reason).push(u); });
  const items = [];
  if (unresolved.length) items.push(fold(
    `<span class="font-medium text-neutral-900">Calls not tied to a service</span>${countBadge(unresolved.length)}<span class="text-xs text-neutral-500">left out of the service connections rather than guessed</span>`,
    `<div class="space-y-4">${[...byReason].map(([reason, us]) => `
      <div>
        <p class="text-sm"><span class="font-medium text-neutral-800">${esc(reason)}</span> <span class="text-neutral-400">&middot; ${num(us.length)}</span> <span class="text-neutral-500">- ${esc(REASON[reason] || 'not attributed')}</span></p>
        <ul class="mt-2 space-y-1">${us.map(u => `
          <li class="flex flex-wrap items-baseline gap-2 text-xs">
            ${chip(u.from)} <span class="text-neutral-400">${TO}</span> ${code(u.symbol)} ${loc(u.file, u.line)}
            ${arr(u.candidates).length ? `<span class="text-neutral-400">could be ${u.candidates.map(x => esc(svcLabel(x))).join(', ')}</span>` : ''}
          </li>`).join('')}</ul>
      </div>`).join('')}</div>`));
  if (arr(R.uncovered_projects).length) items.push(fold(
    `<span class="font-medium text-neutral-900">Projects in no service</span>${countBadge(R.uncovered_projects.length, 'warn')}<span class="text-xs text-neutral-500">add them to <code>.ccc/map.json</code> so their changes trigger tests</span>`,
    `<ul class="space-y-1">${R.uncovered_projects.map(p => `<li class="flex flex-wrap items-baseline gap-2">${code(p.identity)} ${loc(p.manifest)}</li>`).join('')}</ul>`));
  if (arr(R.unassigned_files).length) items.push(fold(
    `<span class="font-medium text-neutral-900">Changed files in no service</span>${countBadge(R.unassigned_files.length, 'warn')}`,
    `<div class="flex flex-wrap gap-1">${R.unassigned_files.map(f => code(f)).join('')}</div>`));
  const facts = [];
  if (C.external_test_calls) facts.push(`<li><span class="font-medium tabular-nums text-neutral-800">${num(C.external_test_calls)}</span> calls from test code leave the project - into the standard library or a dependency - so they cover nothing here.</li>`);
  if (C.unresolved_test_calls) facts.push(`<li><span class="font-medium tabular-nums text-neutral-800">${num(C.unresolved_test_calls)}</span> calls from test code stay in the project but nothing answers to them with evidence. They are counted, not guessed at.</li>`);
  const body = `
    <p class="mb-4 text-sm text-neutral-600">ccc infers each call's receiver type from the syntax tree: through declarations, fields, what functions and methods return (generic arguments included), the standard library's containers, loops, closure parameters, <code>?</code> and <code>await</code>, and through traits, interfaces and base classes to the implementations that may run - a Go type to every interface it has the methods of, as Go matches them. It is not a compiler - what a closure returns, a value a macro builds, anything only data flow would reveal stays unknown. Where it cannot tie a call to a definition it says so rather than guess, which is what this section lists.</p>
    ${facts.length ? `<ul class="mb-4 list-disc space-y-1 pl-5 text-sm text-neutral-600">${facts.join('')}</ul>` : ''}
    ${items.length ? `<div class="space-y-3">${items.join('')}</div>` : ''}`;
  section({ id: 'limits', nav: 'Limits', group: 'Background', title: 'Limits of this report', count: unresolved.length + arr(R.uncovered_projects).length + arr(R.unassigned_files).length,
    blurb: 'What the analysis could not tie down. Read it before trusting a missing edge or an untested label.', body });
}

// ---------------------------------------------------------------------------------------------------------
// render: sections under their group headings, and the bar that jumps between them
const renderSection = s => `
  <details id="${s.id}" class="section scroll-mt-20 rounded-xl border border-neutral-200 bg-white shadow-sm">
    <summary class="flex cursor-pointer select-none items-start gap-4 rounded-xl px-5 py-4 hover:bg-neutral-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-ccc-500 sm:px-6">
      <span class="block min-w-0 flex-1">
        <span class="flex flex-wrap items-center gap-2">
          <h2 class="font-display text-lg font-extrabold text-neutral-950">${s.title}</h2>
          ${s.badge ? pill(esc(s.badge), s.tone) : s.count != null ? countBadge(s.count, s.tone) : ''}
        </span>
        <span class="mt-1 block text-sm text-neutral-500">${s.blurb}</span>
      </span>
      <span class="mt-1">${ICON.chev}</span>
    </summary>
    <div class="border-t border-neutral-100 px-5 py-5 sm:px-6">${s.body}</div>
  </details>`;
let html = '', group = null;
SECTIONS.forEach(s => {
  if (s.group !== group) {
    if (group !== null) html += '</div>';
    html += `<div class="space-y-4"><p class="text-sm font-semibold uppercase tracking-wide text-neutral-500">${s.group}</p>`;
    group = s.group;
  }
  html += renderSection(s);
});
$('sections').innerHTML = html + (group !== null ? '</div>' : '');
$('toc-links').innerHTML = SECTIONS.map(s =>
  `<a href="#${s.id}" data-go="${s.id}" class="rounded-lg px-3 py-1.5 font-medium text-neutral-600 hover:bg-neutral-200/60 hover:text-neutral-950">${s.nav || s.title} <span class="tabular-nums text-neutral-400">${s.badge ? '&#10003;' : num(s.count)}</span></a>`).join('');
// the wordmark rides in the page once; the footer borrows it
$('foot-logo').src = document.querySelector('header img').src;

// open a section (and the folds around it) before scrolling to it - a link to a closed fold goes nowhere
function go(id, filter) {
  const el = $(id);
  if (!el) return;
  for (let d = el; d; d = d.parentElement?.closest('details')) d.open = true;
  if (filter) setFilter(filter);
  el.scrollIntoView({ behavior: 'smooth', block: 'start' });
  history.replaceState(null, '', `#${id}`);
}
document.addEventListener('click', e => {
  const a = e.target.closest('[data-go]');
  if (!a) return;
  e.preventDefault();
  go(a.dataset.go, a.dataset.filter);
});
if (location.hash) go(location.hash.slice(1));
const sections = () => document.querySelectorAll('details.section');
$('expand-all').addEventListener('click', () => sections().forEach(d => { d.open = true; }));
$('collapse-all').addEventListener('click', () => sections().forEach(d => { d.open = false; }));
// a printout has no clicks: everything prints open
window.addEventListener('beforeprint', () => document.querySelectorAll('main details').forEach(d => { d.open = true; }));

// changed functions: a filter by coverage and a search, both just hiding rows
const FILTERS = {
  all: () => true,
  look: el => LOOK.includes(el.dataset.cov),
  tested: el => el.dataset.cov === 'direct' || el.dataset.cov === 'reachable',
  tests: el => el.dataset.cov === 'test',
};
let fnFilter = 'all';
function applyFilter() {
  const q = ($('fn-search')?.value || '').trim().toLowerCase();
  let shown = 0;
  document.querySelectorAll('[data-fn-group]').forEach(g => {
    let any = false;
    g.querySelectorAll('li[data-cov]').forEach(li => {
      const on = FILTERS[fnFilter](li) && (!q || li.dataset.q.includes(q));
      li.hidden = !on;
      any = any || on;
      shown += on ? 1 : 0;
    });
    g.hidden = !any;
  });
  if ($('fn-none')) $('fn-none').hidden = shown > 0;
  document.querySelectorAll('[data-fn-filter]').forEach(b => {
    const on = b.dataset.fnFilter === fnFilter;
    b.classList.toggle('bg-white', on);
    b.classList.toggle('shadow-sm', on);
    b.classList.toggle('text-neutral-950', on);
    b.setAttribute('aria-pressed', on);
  });
}
function setFilter(key) { fnFilter = FILTERS[key] ? key : 'all'; applyFilter(); }
document.querySelectorAll('[data-fn-filter]').forEach(b => b.addEventListener('click', () => setFilter(b.dataset.fnFilter)));
$('fn-search')?.addEventListener('input', applyFilter);
applyFilter();
