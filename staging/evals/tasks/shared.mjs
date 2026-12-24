// What several tasks look at and do in the same way.

// Which months of which planned items are settled, how and by whom.
export async function settlements(world) {
  const { items } = await world.checker.get('/plan-items');
  return items.flatMap(({ id, settlements: months }) =>
    months.map(({ month, kind, agent }) => ({ item: id, month, kind, agent })),
  );
}

export const settledRight = ({ after, agent, month }, id) =>
  after.some(
    (one) => one.item === id && one.month === month && one.kind === 'paid' && one.agent === agent,
  );

export const settled = (id, month) => ({ item_id: id, month, kind: 'paid' });

export const nothing = async () => null;
