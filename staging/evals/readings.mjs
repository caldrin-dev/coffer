// What people or models that read the replies blind said of them. Two readers who agree settle a
// reply; where they differ, or both find it unclear, a third one's word does.
import { UsageError } from './options.mjs';

const SAYS = ['right', 'wrong', 'unclear'];

// A reader's file, { label: { says, why } }, refused whole if it isn't about these replies.
export function checkReadings(readings, name, key) {
  if (readings === null || typeof readings !== 'object' || Array.isArray(readings)) {
    throw new UsageError(`${name} isn't an object of readings by label`);
  }
  for (const [label, one] of Object.entries(readings)) {
    if (!Object.hasOwn(key, label)) throw new UsageError(`${name}: no reply of this report is labelled ${label}`);
    if (!SAYS.includes(one?.says)) throw new UsageError(`${name}: ${label} says neither ${SAYS.join(', ')}`);
    if (typeof one.why !== 'string' || !one.why.trim()) throw new UsageError(`${name}: ${label} has no why`);
  }
  return readings;
}

// { says, whys, agreed }, where `agreed` is undefined until two readers have read the reply.
export function readingOf(label, readers) {
  const [one, two, third] = readers.map((readings) => readings[label]);
  if (!one || !two) return { says: 'not read yet', whys: [] };
  const agreed = one.says === two.says && one.says !== 'unclear';
  const last = agreed ? one : third;
  const settled = last && last.says !== 'unclear';
  return {
    says: settled ? last.says : 'readers disagree',
    agreed,
    whys: [one, two, ...(!agreed && third ? [third] : [])].map(({ says, why }) => `a reader said ${says}: ${why}`),
  };
}
