// What the runs ran on, so that a report still says what it compared months later.
import { execFileSync } from 'node:child_process';

const ROOT = `${import.meta.dirname}/../..`;
// What an image is built from. Anything else changed in the checkout isn't in it.
const BUILT_FROM = ['crates', 'Cargo.toml', 'Cargo.lock', 'Dockerfile', 'rust-toolchain.toml'];

function said(command, args) {
  try {
    return execFileSync(command, args, { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return undefined;
  }
}

export function imageRanOn() {
  const named = process.env.COFFER_STAGING_IMAGE;
  const name = named || 'coffer:staging';
  const [image] = JSON.parse(said('docker', ['image', 'inspect', name]) ?? '[]');
  return { name, id: image?.Id, commit: commitOf(image, named) };
}

// A released image names its commit. One staging.sh has just built is this checkout's.
function commitOf(image, named) {
  const labelled = image?.Config?.Labels?.['org.opencontainers.image.revision'];
  if (labelled || named) return labelled;
  const head = said('git', ['rev-parse', 'HEAD']);
  const changed = said('git', ['status', '--porcelain', '--', ...BUILT_FROM]);
  if (!head || changed === undefined) return undefined;
  return changed ? `${head}, with changes not committed` : head;
}

// The tools a token is given, which depend on what it may do, as coffer sends them. A client may
// keep the schemas of the answers from its model, so the size without them is told too.
export const sizeOfTools = (tools) => ({
  count: tools.length,
  characters: JSON.stringify(tools).length,
  withoutAnswers: JSON.stringify(tools.map(({ outputSchema: _, ...rest }) => rest)).length,
});
