import { promises as fs } from 'node:fs';
import * as path from 'node:path';
import type * as vscode from 'vscode';
import { describe, type Log } from './log';

// Claude Code's own per-checkout settings, beside the .mcp.json that points it at ccc. The rules hold for
// this checkout alone: the team's shared .claude/settings.json is never touched.
const SETTINGS = path.join('.claude', 'settings.local.json');

// in extension storage: the rules this extension added, per folder, so turning them off takes back only those
const LEDGER = 'agent-rules.json';

// a file that exists but does not parse - never clobbered, only reported
const MALFORMED = Symbol('malformed');

type Doc = Record<string, unknown>;

// What makes ccc the only way an agent in this folder changes code or reaches the web, as Claude Code deny
// rules. A bare tool name takes the tool away altogether: no shell, no fetch, no web search. An Edit rule
// covers every built-in tool that edits a file (Edit, Write, NotebookEdit), and is written absolute (`//`)
// so it means this folder wherever a session starts. ccc's own tools are MCP tools, which none of these touch.
export function agentRules(folder: string): string[] {
  return ['Bash', 'WebFetch', 'WebSearch', `Edit(/${rulePath(folder)}/**)`];
}

// A folder as a Claude Code path pattern: POSIX form (`C:\Users\alice` is `/c/Users/alice`), with the
// characters a gitignore pattern reads as wildcards escaped
export function rulePath(folder: string): string {
  const [, letter, rest] = /^([A-Za-z]):[\\/]?(.*)$/.exec(folder) ?? [];
  const posix = letter !== undefined ? `/${letter.toLowerCase()}/${rest ?? ''}` : folder;
  return posix
    .replace(/\\/g, '/')
    .replace(/\/+$/, '')
    .replace(/[*?[\]]/g, (c) => `\\${c}`);
}

// The deny list with `want` in it and every rule this extension added before but no longer wants taken out,
// and which of `want` the extension is now answerable for: the ones it added, then or now. A rule the user
// wrote themselves is theirs, even when it reads the same as one of these.
export function applyRules(
  deny: readonly string[],
  want: readonly string[],
  added: readonly string[],
): { deny: string[]; added: string[] } {
  const stale = new Set(added.filter((r) => !want.includes(r)));
  const kept = deny.filter((r) => !stale.has(r));
  const ours = added.filter((r) => want.includes(r) && kept.includes(r));
  const missing = want.filter((r) => !kept.includes(r));
  return { deny: [...kept, ...missing], added: [...ours, ...missing] };
}

// one publish at a time across every folder: they share the ledger, and a start can meet a settings change
let queue: Promise<void> = Promise.resolve();

// Write the deny rules for one folder, or take back the ones this extension added when `enabled` is off.
// Reruns on every analyser start and whenever the setting changes; a settings file that does not parse is
// left as it is, and said so.
export function publishAgentRules(
  folder: vscode.Uri,
  enabled: boolean,
  storage: vscode.Uri | undefined,
  log: Log,
): Promise<void> {
  queue = queue.then(() => publishOnce(folder, enabled, storage, log));
  return queue;
}

async function publishOnce(
  folder: vscode.Uri,
  enabled: boolean,
  storage: vscode.Uri | undefined,
  log: Log,
): Promise<void> {
  const file = path.join(folder.fsPath, SETTINGS);
  const ledger = storage ? path.join(storage.fsPath, LEDGER) : undefined;
  try {
    const book = ledger ? await readLedger(ledger) : {};
    const before = book[folder.fsPath] ?? [];
    const existing = await readJson(file);
    if (existing === MALFORMED) {
      throw new Error('it exists but is not valid JSON, so it was left untouched');
    }
    // nothing to take back, and no file to take it from
    if (!enabled && (existing === undefined || before.length === 0)) return;

    const doc: Doc = existing ?? {};
    const permissions = asRecord(doc['permissions']) ?? {};
    const deny = Array.isArray(permissions['deny'])
      ? permissions['deny'].filter((r): r is string => typeof r === 'string')
      : [];
    const next = applyRules(deny, enabled ? agentRules(folder.fsPath) : [], before);

    const nextPermissions: Doc = { ...permissions, deny: next.deny };
    if (next.deny.length === 0) delete nextPermissions['deny'];
    const nextDoc: Doc = { ...doc, permissions: nextPermissions };
    if (Object.keys(nextPermissions).length === 0) delete nextDoc['permissions'];

    if (existing === undefined || JSON.stringify(nextDoc) !== JSON.stringify(doc)) {
      await writeAtomic(file, `${JSON.stringify(nextDoc, null, 2)}\n`);
      log.info(
        enabled
          ? `[rules] ${SETTINGS} denies agents ${next.added.join(', ') || 'nothing new'}: ccc's tools are the way to change code and reach the web`
          : `[rules] ${SETTINGS} no longer carries the rules ccc added`,
      );
    } else {
      log.trace(`[rules] ${SETTINGS} already said what it should`);
    }
    if (ledger) {
      book[folder.fsPath] = next.added;
      if (next.added.length === 0) delete book[folder.fsPath];
      await writeAtomic(ledger, `${JSON.stringify(book, null, 2)}\n`);
    } else if (enabled && next.added.length > 0) {
      log.warn('[rules] no extension storage to remember the rules in: turning ccc.agentRules off will not take them back');
    }
  } catch (err) {
    log.warn(`[rules] could not update ${SETTINGS}: ${describe(err)}`);
  }
}

async function readLedger(file: string): Promise<Record<string, string[]>> {
  const doc = await readJson(file).catch(() => undefined);
  if (doc === undefined || doc === MALFORMED) return {};
  const out: Record<string, string[]> = {};
  for (const [folder, rules] of Object.entries(doc)) {
    if (Array.isArray(rules)) out[folder] = rules.filter((r): r is string => typeof r === 'string');
  }
  return out;
}

// write beside the target and rename, so a reader never sees half a file
async function writeAtomic(file: string, body: string): Promise<void> {
  await fs.mkdir(path.dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  try {
    await fs.writeFile(tmp, body, 'utf8');
    await fs.rename(tmp, file);
  } catch (err) {
    await fs.rm(tmp, { force: true }).catch(() => undefined);
    throw err;
  }
}

async function readJson(file: string): Promise<Doc | undefined | typeof MALFORMED> {
  let raw: string;
  try {
    raw = await fs.readFile(file, 'utf8');
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw err;
  }
  if (raw.trim().length === 0) return undefined;
  try {
    return asRecord(JSON.parse(raw) as unknown) ?? MALFORMED;
  } catch {
    return MALFORMED;
  }
}

function asRecord(value: unknown): Doc | undefined {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return undefined;
  return value as Doc;
}
