// A replay's numbers as tables: what coffer counted, from its log, and what its clients saw.

const eventsIn = (logs) =>
  logs.split('\n').filter((line) => line.startsWith('{')).map((line) => JSON.parse(line).fields);

// The busiest of what the log says, which is in parts when the replay took minutes.
function busiestOf(entries) {
  const all = {};
  for (const entry of entries) {
    for (const [key, value] of Object.entries(entry)) {
      if (typeof value !== 'number') all[key] = value;
      else if (key === 'requests') all[key] = (all[key] ?? 0) + value;
      else all[key] = Math.max(all[key] ?? 0, value);
    }
  }
  return all;
}

function times(requests) {
  const sorted = requests.map(({ ms }) => Math.round(ms)).sort((a, b) => a - b);
  const at = (share) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * share))];
  return sorted.length === 0 ? ['-', '-', '-'] : [at(0.5), at(0.95), sorted.at(-1)];
}

function table(rows) {
  const widths = rows[0].map((_, column) => Math.max(...rows.map((row) => String(row[column]).length)));
  const line = (row) => row.map((cell, column) => String(cell).padEnd(widths[column])).join('  ').trimEnd();
  return rows.map(line).join('\n');
}

export function report(trace, { logs, names, peakMemoryKb, machine }) {
  const events = eventsIn(logs);
  const counted = events.filter(({ message }) => message === 'requests at once');
  const rows = [
    ['who', 'requests', 'running: peak', 'usual', 'waiting to write: peak', 'usual', 'ms: median', '95%', 'max'],
  ];
  for (const [credential, entries] of Map.groupBy(counted, (one) => one.credential)) {
    const one = busiestOf(entries);
    const who = names[credential] ?? (one.kind === 'session' ? 'browser' : 'another');
    rows.push([
      who, one.requests, one.running_peak, one.running_usual, one.waiting_peak, one.waiting_usual,
      ...times(trace.requests.filter((request) => request.who === who)),
    ]);
  }
  const store = busiestOf(events.filter(({ message }) => message === 'the store at its busiest'));
  const slowest = [...Map.groupBy(trace.requests, ({ what }) => what)]
    .map(([what, requests]) => [what, requests.length, ...times(requests)])
    .sort((a, b) => b.at(-1) - a.at(-1));
  return [
    `\nMachine: ${machine}`,
    table(rows),
    `Database connections open: ${store.connections} of 10`,
    `Writers in line, the server's own too: ${store.writers_in_line} at most, one for ${store.longest_wait_ms} ms`,
    `Peak memory: ${Math.round(peakMemoryKb / 1024)} MiB`,
    table([['request', 'times', 'ms: median', '95%', 'max'], ...slowest]),
  ].join('\n\n');
}
