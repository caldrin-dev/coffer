// What is written down holds no secret: neither the run's own tokens nor anything shaped like a
// credential, and not where or as whom the clients ran.
import { homedir, userInfo } from 'node:os';

const SHAPES = [
  /coffer_[\w-]{8,}/g,
  /\bsk-[\w-]{8,}/g,
  /\beyJ[\w-]+\.[\w-]+\.[\w-]*/g,
  /\bBearer\s+[\w.~+/-]{8,}=*/gi,
  /[\w.+-]+@[\w-]+(?:\.[\w-]+)+/g,
];

export function scrub(text, secrets = []) {
  let clean = text;
  for (const secret of secrets) clean = clean.replaceAll(secret, '[secret]');
  for (const shape of SHAPES) clean = clean.replaceAll(shape, '[secret]');
  clean = clean.replaceAll(homedir(), '~');
  const { username } = userInfo();
  // A short name would be found inside other words.
  return username.length > 3 ? clean.replaceAll(username, '[user]') : clean;
}
