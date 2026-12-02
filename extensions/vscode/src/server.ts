import { type ChildProcessByStdio, spawn } from 'node:child_process';
import * as net from 'node:net';
import type { Readable } from 'node:stream';
import * as vscode from 'vscode';
import { CccBinaryError, resolveCccBinary } from './binary';
import type { Cfg } from './config';
import { describe, type Log } from './log';
import { publishAgentRules } from './agentrules';
import { publishedPort, publishMcpConfig } from './mcpconfig';

export interface ServerAddress {
  host: string;
  port: number;
  // e.g. "http://127.0.0.1:41337"
  base: string;
}

export type ServerState =
  | { kind: 'stopped' }
  | { kind: 'starting' }
  | { kind: 'running'; address: ServerAddress; pid: number | undefined; startedAt: number }
  | { kind: 'failed'; error: string; retryAt?: number };

// the startup line carrying the bound port - greedy host group so an IPv6 bind still parses
const LISTENING = /^listening on https?:\/\/(?<addr>\S+?)\s/;

// stdin is `ignore`, so the child has readable pipes and no writable stdin
type CccChild = ChildProcessByStdio<null, Readable, Readable>;

const BACKOFF_MS = [1000, 2000, 4000, 8000, 16000, 30000];
const MAX_FAILURES = 5;
const FAILURE_WINDOW_MS = 5 * 60 * 1000;
const STABLE_UPTIME_MS = 60 * 1000;
const STDERR_TAIL = 20;
// how long a restart waits for the analyser before it to let go of its port
const PORT_WAIT_MS = 2000;
const PORT_POLL_MS = 200;

// owns one `ccc run` child per folder - private to this window so a user's own server is undisturbed
export class ServerProcess implements vscode.Disposable {
  private readonly emitter = new vscode.EventEmitter<ServerState>();
  readonly onDidChangeState = this.emitter.event;

  private current: ServerState = { kind: 'stopped' };
  private child: CccChild | undefined;
  private starting: Promise<ServerAddress> | undefined;
  private disposing = false;
  private failures: number[] = [];
  private retryTimer: NodeJS.Timeout | undefined;
  private stderrTail: string[] = [];
  private readonly exitGuard: () => void;

  constructor(
    private readonly folder: vscode.Uri,
    private cfg: Cfg,
    private readonly log: Log,
    private readonly label: string,
    // extension storage, where an auto-installed ccc is kept
    private readonly storage?: vscode.Uri,
  ) {
    // last-ditch cleanup if the extension host dies without calling deactivate
    this.exitGuard = () => this.child?.kill();
    process.once('exit', this.exitGuard);
  }

  get state(): ServerState {
    return this.current;
  }

  get address(): ServerAddress | undefined {
    return this.current.kind === 'running' ? this.current.address : undefined;
  }

  updateConfig(cfg: Cfg): void {
    const rulesChanged = cfg.agentRules !== this.cfg.agentRules;
    this.cfg = cfg;
    // the rules follow the setting at once, with no restart: turning it off hands the agents their tools back
    if (rulesChanged && this.current.kind === 'running') {
      void publishAgentRules(this.folder, cfg.agentRules, this.storage, this.log);
    }
  }

  // idempotent - returns the existing address when already running
  async start(): Promise<ServerAddress> {
    if (this.current.kind === 'running') return this.current.address;
    if (this.starting) return this.starting;
    this.starting = this.spawnAndWait().finally(() => {
      this.starting = undefined;
    });
    return this.starting;
  }

  async restart(): Promise<ServerAddress> {
    this.clearRetry();
    this.failures = [];
    // gone before the next asks for its port
    await this.kill();
    this.setState({ kind: 'stopped' });
    return this.start();
  }

  stop(): void {
    this.clearRetry();
    void this.kill();
    this.setState({ kind: 'stopped' });
  }

  private async spawnAndWait(): Promise<ServerAddress> {
    this.setState({ kind: 'starting' });
    let bin: string;
    try {
      const resolved = await resolveCccBinary(this.folder, this.cfg, this.log, this.storage);
      bin = resolved.path;
    } catch (err) {
      const message =
        err instanceof CccBinaryError
          ? `${err.message} Searched: ${err.searched.join(', ')}.`
          : describe(err);
      this.setState({ kind: 'failed', error: message });
      throw err;
    }

    const port = await this.stickyPort();
    const args = [
      this.folder.fsPath,
      '--addr',
      this.cfg.server.address,
      '--port',
      String(port),
      ...(this.cfg.server.watchIntervalSec === 0
        ? ['--no-watch']
        : ['--watch-interval', String(this.cfg.server.watchIntervalSec)]),
      ...(this.cfg.server.ignoreSkip ? ['--ignore-skip'] : []),
      // only when set, so a ccc older than `search` still starts
      ...(this.cfg.search.mode !== 'none' ? ['--search-mode', this.cfg.search.mode] : []),
      ...this.cfg.search.urls.flatMap((u) => ['--search-url', u]),
      ...this.cfg.search.endpoints.flatMap((e) => ['--search-endpoint', e]),
      ...this.cfg.server.extraArgs,
    ];
    this.log.info(`[${this.label}] spawning: ${bin} run ${args.join(' ')}`);

    const child = spawn(bin, ['run', ...args], {
      cwd: this.folder.fsPath,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
      env: { ...process.env, NO_COLOR: '1' },
    });
    this.child = child;
    this.stderrTail = [];

    const address = await this.awaitListening(child);
    this.wireExit(child);
    this.setState({ kind: 'running', address, pid: child.pid, startedAt: Date.now() });
    this.log.info(`[${this.label}] analyser ready on ${address.base} (pid ${child.pid ?? '?'})`);
    // republished on every start, in case the port had to move
    // deliberately not awaited - a slow disk must not hold up a server that is already serving
    void publishMcpConfig(this.folder, address, this.log);
    // and the rules that make this analyser the agents' only way to change code and reach the web
    void publishAgentRules(this.folder, this.cfg.agentRules, this.storage, this.log);
    return address;
  }

  // The port this folder's analyser had, so agents already talking to it are
  // not left holding a dead address - waiting a moment for the analyser before
  // to let go of it, and taking a free one only when it stays taken. A port
  // set in the settings is always the one asked for.
  private async stickyPort(): Promise<number> {
    if (this.cfg.server.port !== 0) return this.cfg.server.port;
    const last = await publishedPort(this.folder, this.cfg.server.address);
    if (last === undefined) return 0;
    for (let waited = 0; waited <= PORT_WAIT_MS; waited += PORT_POLL_MS) {
      if (await portFree(this.cfg.server.address, last)) return last;
      await new Promise((resolve) => setTimeout(resolve, PORT_POLL_MS));
    }
    this.log.info(`[${this.label}] port ${last} stayed taken, so the analyser takes a free one`);
    return 0;
  }

  private awaitListening(child: CccChild): Promise<ServerAddress> {
    return new Promise<ServerAddress>((resolve, reject) => {
      let settled = false;
      let buffer = '';

      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        fn();
      };

      const timer = setTimeout(() => {
        finish(() => {
          child.kill();
          reject(
            new Error(
              `the analyser did not report a listening port within ${this.cfg.server.startupTimeoutMs}ms. ` +
                'A cold scan of a very large repo can exceed this: raise ccc.server.startupTimeoutMs.',
            ),
          );
        });
      }, this.cfg.server.startupTimeoutMs);

      child.stdout.setEncoding('utf8');
      child.stdout.on('data', (chunk: string) => {
        this.log.server(this.label, 'out', chunk);
        if (settled) return;
        buffer += chunk;
        const lines = buffer.split('\n');
        buffer = lines.pop() ?? '';
        for (const line of lines) {
          const address = parseListening(line);
          if (!address) continue;
          finish(() => resolve(address));
          return;
        }
      });

      child.stderr.setEncoding('utf8');
      child.stderr.on('data', (chunk: string) => {
        this.log.server(this.label, 'err', chunk);
        for (const line of chunk.split(/\r?\n/)) {
          if (line.trim().length === 0) continue;
          this.stderrTail.push(line);
          if (this.stderrTail.length > STDERR_TAIL) this.stderrTail.shift();
        }
      });

      child.on('error', (err) => {
        finish(() => reject(new Error(`could not launch the analyser: ${describe(err)}`)));
      });

      child.on('exit', (code, signal) => {
        finish(() =>
          reject(
            new Error(
              `the analyser exited before it started listening (code ${code ?? 'null'}, signal ${
                signal ?? 'none'
              })${this.stderrTail.length > 0 ? `:\n${this.stderrTail.join('\n')}` : '.'}`,
            ),
          ),
        );
      });
    });
  }

  // restart with backoff when a healthy process dies unexpectedly
  private wireExit(child: CccChild): void {
    child.on('exit', (code, signal) => {
      if (this.disposing || this.child !== child) return;
      this.child = undefined;
      const startedAt = this.current.kind === 'running' ? this.current.startedAt : Date.now();
      const uptime = Date.now() - startedAt;
      this.log.warn(
        `[${this.label}] analyser exited (code ${code ?? 'null'}, signal ${signal ?? 'none'}) ` +
          `after ${Math.round(uptime / 1000)}s`,
      );
      if (this.stderrTail.length > 0) {
        this.log.warn(`[${this.label}] last analyser output:\n${this.stderrTail.join('\n')}`);
      }

      const now = Date.now();
      if (uptime >= STABLE_UPTIME_MS) this.failures = [];
      this.failures = this.failures.filter((t) => now - t < FAILURE_WINDOW_MS);
      this.failures.push(now);

      if (this.failures.length >= MAX_FAILURES) {
        this.setState({
          kind: 'failed',
          error: `the analyser exited ${this.failures.length} times in five minutes — giving up. See the ccc log.`,
        });
        return;
      }

      const delay = BACKOFF_MS[Math.min(this.failures.length - 1, BACKOFF_MS.length - 1)] ?? 30000;
      this.setState({ kind: 'failed', error: 'analyser exited', retryAt: now + delay });
      this.log.info(`[${this.label}] restarting the analyser in ${delay}ms`);
      this.clearRetry();
      this.retryTimer = setTimeout(() => {
        this.retryTimer = undefined;
        if (this.disposing) return;
        void this.start().catch((err) => this.log.error(`[${this.label}] restart failed`, err));
      }, delay);
    });
  }

  private setState(state: ServerState): void {
    this.current = state;
    this.emitter.fire(state);
  }

  private clearRetry(): void {
    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = undefined;
    }
  }

  // stop the analyser, settling once it has gone
  private kill(): Promise<void> {
    const child = this.child;
    if (!child) return Promise.resolve();
    this.child = undefined;
    if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
    const gone = new Promise<void>((resolve) => child.once('exit', () => resolve()));
    try {
      child.kill('SIGTERM');
    } catch {
      // already gone
    }
    // SIGTERM is meaningless on Windows - kill() maps to TerminateProcess so the escalation below is a no-op
    const hard = setTimeout(() => {
      try {
        child.kill('SIGKILL');
      } catch {
        // already gone
      }
    }, 2000);
    child.once('exit', () => clearTimeout(hard));
    return gone;
  }

  dispose(): void {
    this.disposing = true;
    this.clearRetry();
    void this.kill();
    process.removeListener('exit', this.exitGuard);
    this.emitter.dispose();
  }
}

// can `port` on `host` be bound right now
function portFree(host: string, port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const probe = net.createServer();
    probe.once('error', () => resolve(false));
    probe.listen({ port, host, exclusive: true }, () => probe.close(() => resolve(true)));
  });
}

// exported for the port-parsing edge cases (IPv6, non-default hosts)
export function parseListening(line: string): ServerAddress | undefined {
  const match = LISTENING.exec(line.trim());
  const addr = match?.groups?.['addr'];
  if (!addr) return undefined;
  const split = addr.lastIndexOf(':');
  if (split <= 0) return undefined;
  const host = addr.slice(0, split);
  const port = Number.parseInt(addr.slice(split + 1), 10);
  if (!Number.isInteger(port) || port <= 0) return undefined;
  return { host, port, base: `http://${host}:${port}` };
}
