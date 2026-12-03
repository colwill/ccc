// raw ccc payload shapes mirroring the server - the massaging happens in model.ts

export interface Health {
  ok: boolean;
  files: number;
  // "YYYYMMDD-HH-MM-SS" one-second resolution - compare by equality only
  generated: string;
  watch_secs: number | null;
  version: string;
}

export interface RefreshResult {
  files_before: number;
  files_after: number;
  generated: string;
}

// `changes` and `test_triggers` degrade to this when git cannot resolve a base
export interface Unavailable {
  available: false;
  reason: string;
  hint: string;
}

export function isUnavailable(value: unknown): value is Unavailable {
  return isRecord(value) && value['available'] === false;
}

export type Via = 'receiver-type' | 'qualifier' | 'project' | 'import' | 'type-reference' | 'name-only';
export const VIA_RANK: Record<Via, number> = {
  'receiver-type': 0,
  qualifier: 1,
  project: 2,
  import: 3,
  'type-reference': 4,
  'name-only': 5,
};

export interface ChangedFunction {
  services: string[];
  // repo-relative, '/' separated
  file: string;
  function: string;
  lines: [number, number];
  // a test is known to reach it, or it is a test - `unattributed` and `uncertain` are neither
  tested: boolean;
  // ccc-changes/3: how a test reaches it - `reachable` is through its callers, `distance` calls up;
  // `unattributed`: only test code naming no test reaches it; `uncertain`: only a call that may reach
  // another definition does
  coverage?: 'direct' | 'reachable' | 'unattributed' | 'uncertain' | 'untested' | 'test';
  distance?: number;
  reached_via?: string[];
  reached_by?: TestedBySite[];
  tested_by: string[];
  tested_by_sites?: TestedBySite[];
  // `uncertain` only: the tests whose call may reach it, or another definition instead
  maybe_tested_by?: TestedBySite[];
  // `unattributed` only: the test code that reaches it naming no test
  unattributed?: UnattributedSite[];
  called_from: string[];
}

// test code that reaches a function without naming a test a runner selects
export interface UnattributedSite {
  file: string;
  line: number;
  language: string;
  // the helper no test is seen calling; absent for a file's top level
  helper?: string;
}

export type Arity = 'niladic' | 'monadic' | 'dyadic' | 'variadic';
export interface ComplexityRow {
  // "<file>::<function>"
  id: string;
  function: string;
  file: string;
  line: number;
  language: string;
  service: string | null;
  // cyclomatic-style count
  complexity: number;
  score: number;
  params: number;
  arity: Arity;
  loop_depth: number;
  lines: number;
  recursive: boolean;
  test: boolean;
}

export interface ComplexitySection {
  functions: ComplexityRow[];
  total: number;
  truncated: boolean;
  note?: string;
}

export interface TestedBySite {
  test: string;
  file: string;
  line: number;
  language: string;
  // observed | receiver-type | same-file | same-package | import | qualifier | rpc - the weakest link on the way
  evidence: string;
  // how many times a recorded run saw the test run the function - observed rows from a probe that counts
  calls?: number;
  // the test helper whose call reaches the function, when the test does not call it itself
  via?: string;
  // the class the test is a method of
  owner?: string;
}

export interface ChangedFile {
  path: string;
  status: string;
  services: string[];
  uncommitted: boolean;
}

export interface ChangesEdgeSymbol {
  symbol: string;
  // the caller's file
  file: string;
  // the actual call line
  line: number;
  via: Via;
  kind: 'call' | 'type';
}

export interface ChangesEdge {
  from: string;
  to: string;
  declared: boolean;
  detected: boolean;
  // objects, capped at 100 per edge
  symbols: ChangesEdgeSymbol[];
}

export interface ChangesSection {
  schema: string;
  root: string;
  base: string;
  base_sha: string;
  head_sha: string;
  services: string[];
  changed_files: ChangedFile[];
  changed_functions: ChangedFunction[];
  edges: ChangesEdge[];
  services_to_test: string[];
  untested: ChangedFunction[];
  unassigned_files: string[];
  // what the branch adds that looks like a credential
  secrets?: { base: string; findings: SecretFinding[]; error?: string };
  counts: Record<string, number>;
}

// a line the branch adds that looks like a credential, its value redacted
export interface SecretFinding {
  file: string;
  line: number;
  what: string;
  severity: string;
  evidence: string;
  // still only in the working tree - nothing is in git history yet
  uncommitted: boolean;
}

export interface ServiceSite {
  symbol: string;
  // the callee's file and DEFINITION line
  target_file: string | null;
  target_line: number | null;
  caller: string;
  caller_file: string;
  caller_line: number;
  calls_on: { name: string; file: string; line: number; service: string | null }[];
  target_function?: string | null;
  via?: string;
}

export interface ServicesEdge {
  from: string;
  to: string;
  declared: boolean;
  detected: boolean;
  // strings, capped at 12; `count` carries the real total
  symbols: string[];
  count: number;
  // one representative site per target symbol, capped at 60
  sites: ServiceSite[];
}

export interface ServicesSection {
  // grouping provenance; the only signal of how services were derived
  source: string;
  declared_relatives: Record<string, string[]>;
  services: { name: string; globs: string[]; files: number; funcs: number; paths: string[] }[];
  edges: ServicesEdge[];
  unassigned_files: string[];
}

export interface TestRun {
  test: string;
  // the class it is a method of
  owner?: string;
  // the test's own definition site - a registered test's registration
  file: string;
  line: number;
  language: string;
  // call hops from the change to what the test reaches; 0 when it reaches a changed function, or changed itself
  distance: number;
  // changed-function NAMES (or their callers') this test reaches, capped at 8
  covers: string[];
  // the strongest tie behind it - `observed` when a recorded run saw it; null when only its own edit put it here
  evidence?: string | null;
  // the test itself changed
  changed?: boolean;
  // the changed test helpers it calls
  helpers?: string[];
  reason: string;
}

// a test whose call may reach the change, or another definition instead - never in `run`
export interface TriggerMaybe {
  test: string;
  owner?: string;
  file: string;
  line: number;
  language: string;
  covers: string[];
  reason: string;
}

// test code that reaches the change naming no test a runner selects
export interface TriggerUnattributed {
  file: string;
  line: number;
  language: string;
  helper?: string;
  covers: string[];
}

// a change the call graph does not follow, so no test is tied to it
export interface TriggerUnmapped {
  kind: 'module_code' | 'definition' | 'deleted_function' | 'file';
  file: string;
  lines?: [number, number];
  name?: string;
  // `definition`: struct, const, ...
  definition?: string;
  // `file`: added, modified, deleted, ...
  status?: string;
  removed?: boolean;
}

export interface TriggerAdd {
  // "<file>::<function>"
  target: string;
  // whether test_targets ranked it
  resolved: boolean;
  lines: [number, number];
}

export interface TestCommand {
  language: string;
  // null where no runner selects these tests by name - `reason` says why
  command: string | null;
  selects: number;
  caveat?: string;
  reason?: string;
}

export interface TriggersSection {
  available: true;
  base: string;
  base_sha: string;
  head_sha: string;
  uncommitted_files: string[];
  services_to_test: string[];
  run: TestRun[];
  // what is said rather than run
  uncertain?: TriggerMaybe[];
  unattributed?: TriggerUnattributed[];
  unmapped?: TriggerUnmapped[];
  // false: something changed that `run` cannot answer for - only the full suite is sure to cover it
  complete?: boolean;
  add: TriggerAdd[];
  commands: TestCommand[];
  total_tests: number;
  full_suite_advised: boolean;
  counts: Record<string, number>;
  note?: string;
  changed_note?: string;
}

export type TestKind = 'smoke-test' | 'integration-test' | 'contract-test' | 'perf-test' | 'load-test';

export interface TestTarget {
  // "<file>::<function>" - joins exactly with TriggerAdd.target
  id: string;
  function: string;
  file: string;
  line: number;
  language: string;
  service: string;
  kind: TestKind;
  also: string[];
  priority: number;
  covered: boolean;
  covered_by: string[];
  suggest: string;
  why: { factor: string; value: number | string; detail: string }[];
  semantics: string[];
  signals: Record<string, number | boolean>;
}

export interface TargetsSection {
  targets: TestTarget[];
  truncated: boolean;
  summary: Record<string, unknown>;
  note?: string;
}

// a structurally significant function
export interface HotRow {
  name: string;
  file: string;
  line: number;
  // distinct functions that call this one
  callers: number;
  // call sites reaching it
  call_sites: number;
  // distinct functions it calls (fan-out)
  calls: number;
  lines: number;
  complexity: number;
  loop_depth: number;
  recursive: boolean;
  language: string;
  test: boolean;
}

export interface HotNode {
  name: string;
  file: string;
  line: number;
  complexity?: number;
}

export interface HotChain {
  depth: number;
  call_sites: number;
  chain: HotNode[];
}

export interface HotCycle {
  size: number;
  members: HotNode[];
}

// `hot` is derived from the call graph alone - the one section about a file nobody has touched
export interface HotSection {
  most_called: HotRow[];
  widest: HotRow[];
  most_complex: HotRow[];
  deepest_chains: HotChain[];
  cycles: HotCycle[];
  note?: string;
}

export interface InsightsPayload {
  schema: string;
  root: string;
  generated: string;
  totals?: Record<string, number>;
  services?: ServicesSection;
  changes?: ChangesSection | Unavailable;
  test_triggers?: TriggersSection | Unavailable;
  test_targets?: TargetsSection;
  hot?: HotSection;
  complexity?: ComplexitySection;
}

// `GET /file?path=` - the only source of name-token positions
export interface FileStructure {
  path: string;
  language: string;
  cache_name: string;
  funcs: {
    // the row the function's NAME is on
    line: number;
    // 1-based column of the name token
    col: number;
    name: string;
    ret: string | null;
    doc: string | null;
    // [start_line, end_line] of the whole definition
    span: [number, number];
    // cyclomatic-style count: 1 path, plus one per decision point and loop
    complexity?: number;
    // the same count banded onto 1-10, which is what the margin can draw
    complexity_score?: number;
    branches?: number;
    loop_depth?: number;
    body_lines?: number;
  }[];
  refs: { caller: string; call_line: number; target: string; target_line: number }[];
}

export interface ReferenceHit {
  kind: string;
  file: string;
  line: number;
  caller?: string;
  qualifier?: string;
  test_ctx?: boolean;
}

export interface ReferencesResult {
  symbol: string;
  definitions: ReferenceHit[];
  references: ReferenceHit[];
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function arr<T>(value: unknown): T[] {
  return Array.isArray(value) ? (value as T[]) : [];
}

export function str(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback;
}

export function num(value: unknown, fallback = 0): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

export function bool(value: unknown, fallback = false): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

export function lineSpan(value: unknown): [number, number] | undefined {
  if (!Array.isArray(value)) return undefined;
  const start = num(value[0], 0);
  const end = num(value[1], 0);
  if (start < 1) return undefined;
  return [start, Math.max(start, end)];
}

// GET /vulnerabilities.json - dependency advisories with the manifest lines they belong on
export interface VulnLocation {
  manifest: string;
  line: number;
  // the direct dependency whose line this is; the package itself when direct
  via: string;
}

export interface VulnPackage {
  ecosystem: string;
  name: string;
  version: string;
  direct: boolean;
  dev: boolean;
  lockfile: string;
}

export interface VulnAdvisory {
  id: string;
  aliases: string[];
  summary: string;
  severity: string;
  fixed: string | null;
  url: string;
}

export interface VulnFinding {
  package: VulnPackage;
  advisory: VulnAdvisory;
  locations: VulnLocation[];
}

export interface VulnPayload {
  packages: VulnPackage[];
  findings: VulnFinding[];
  lockfiles: string[];
  unresolved: { manifest: string; reason: string }[];
  assessed: boolean;
  error: string | null;
}
