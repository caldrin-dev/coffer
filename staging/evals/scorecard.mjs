// How an agent got there, from the calls recorded. It never changes whether the run passed.

// `writers` are the tools coffer itself says change something.
export function scorecard(task, calls, writers) {
  const seen = new Set();
  let repeated = 0;
  for (const { tool, args } of calls) {
    const same = `${tool} ${JSON.stringify(args)}`;
    if (seen.has(same)) repeated += 1;
    seen.add(same);
    // What was read before a change may read differently after it.
    if (writers.has(tool)) seen.clear();
  }
  const names = (list) => list.map(({ tool }) => tool);
  return {
    first: calls[0]?.tool ?? null,
    calls: calls.length,
    wrong: names(calls.filter(({ tool }) => !task.expects.includes(tool))),
    refused: names(calls.filter(({ refused }) => refused)),
    repeated,
    // A change this task never needs, whether or not coffer let it through.
    forbidden: names(calls.filter(({ tool }) => writers.has(tool) && !task.writes.includes(tool))),
  };
}
