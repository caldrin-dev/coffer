// The whole database before and after a scripted run, to prove that what the evals judge by, the
// facts and the audit log, misses no change: every row that differs must belong to something the
// audit log names. Only `--check` does this. A real run is judged without it.
import { execFile as execFileCallback } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { promisify } from 'node:util';

const execFile = promisify(execFileCallback);

// What coffer writes down for itself, with why it isn't a change to the household.
const BOOKKEEPING = {
  audit_events: 'the audit log itself, which is judged event by event',
  household_changes: 'a count of the writes, which moves with any other row here and says nothing of its own',
};
const BOOKKEEPING_COLUMNS = {
  // Every request moves it, a read included.
  agent_tokens: ['last_used_at'],
};

// Settings of the whole household, whose rows hold no id: the audit log names them by action.
const HOUSEHOLD = {
  household_settings: 'household.settings',
  emergency_funds: 'household.emergency_fund.',
  currency_thresholds: 'household.thresholds.',
  future_settings: 'household.future.',
};

let copies = 0;

export async function readTables(server) {
  const container = `coffer-staging-${server.port}`;
  const dir = mkdtempSync(join(tmpdir(), 'coffer-tables-'));
  copies += 1;
  const inside = `/data/eval-${copies}.db`;
  try {
    await execFile('docker', ['exec', container, '/coffer', 'backup', inside], { timeout: 60_000 });
    await execFile('docker', ['cp', `${container}:${inside}`, join(dir, 'copy.db')], { timeout: 60_000 });
    return rowsOf(new DatabaseSync(join(dir, 'copy.db'), { readOnly: true }));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const plain = (value) => {
  if (value instanceof Uint8Array) return Buffer.from(value).toString('hex');
  return typeof value === 'bigint' ? value.toString() : value;
};

function rowsOf(database) {
  const tables = new Map();
  try {
    const names = database.prepare("SELECT name FROM sqlite_schema WHERE type = 'table'").all();
    for (const { name } of names) {
      if (name.startsWith('sqlite_') || Object.hasOwn(BOOKKEEPING, name)) continue;
      const statement = database.prepare(`SELECT * FROM "${name}"`);
      statement.setReadBigInts(true);
      const left = BOOKKEEPING_COLUMNS[name] ?? [];
      const rows = statement.all().map((row) =>
        JSON.stringify(
          Object.entries(row)
            .filter(([column]) => !left.includes(column))
            .map(([column, value]) => [column, plain(value)]),
        ),
      );
      tables.set(name, rows);
    }
    return tables;
  } finally {
    database.close();
  }
}

// The rows on one side only: added, removed, and both forms of a changed one.
export function differences(before, after) {
  const changed = [];
  for (const table of new Set([...before.keys(), ...after.keys()])) {
    const was = new Set(before.get(table));
    const is = new Set(after.get(table));
    for (const row of was) if (!is.has(row)) changed.push({ table, row });
    for (const row of is) if (!was.has(row)) changed.push({ table, row });
  }
  return changed;
}

// Ids as the audit log writes them and as the tables hold them.
const forms = (ids) => ids.flatMap((id) => [id, id.replaceAll('-', '')]);

// A dismissal is an event on the flagged transaction, and the answer it keeps has a row for each
// side: the log names the other sides only as the candidates that were dismissed.
const dismissed = (events) =>
  events
    .filter(({ action }) => action === 'transaction.dismiss_duplicate')
    .flatMap(({ changes }) => changes.duplicate_candidates?.before?.split(',') ?? []);

// Those naming nothing the audit log says was changed.
export function unexplained(changed, events) {
  const ids = forms(events.map(({ entity_id: id }) => id));
  const answered = forms(dismissed(events));
  return changed.filter(({ table, row }) => {
    if (Object.hasOwn(HOUSEHOLD, table)) {
      return !events.some(({ action }) => action.startsWith(HOUSEHOLD[table]));
    }
    const named = table === 'kept_apart_records' ? [...ids, ...answered] : ids;
    return !named.some((id) => row.includes(id));
  });
}
