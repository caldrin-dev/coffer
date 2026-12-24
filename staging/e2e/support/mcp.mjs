// Hand-written JSON-RPC to a server's MCP endpoint, as the protocol has a client send it, with
// no SDK between a test and the wire.

export const OLDER_REVISION = '2025-11-25';
export const CURRENT_REVISION = '2026-07-28';

export class Mcp {
  constructor(base, token, headers = {}) {
    this.base = base;
    this.token = token;
    this.headers = headers;
  }

  async post(message, headers = {}) {
    const response = await fetch(`${this.base}/mcp`, {
      method: 'POST',
      headers: {
        ...(this.token ? { Authorization: `Bearer ${this.token}` } : {}),
        'Content-Type': 'application/json',
        Accept: 'application/json, text/event-stream',
        'MCP-Protocol-Version': OLDER_REVISION,
        ...this.headers,
        ...headers,
      },
      body: JSON.stringify(message),
    });
    const text = await response.text();
    const type = response.headers.get('content-type') ?? '';
    return {
      status: response.status,
      headers: response.headers,
      body: type.includes('json') ? JSON.parse(text) : text,
    };
  }

  request(method, params) {
    return this.post({ jsonrpc: '2.0', id: 1, method, params });
  }

  async tools() {
    const { body } = await this.request('tools/list', {});
    return body.result.tools;
  }

  async call(name, args = {}) {
    const { status, body } = await this.request('tools/call', { name, arguments: args });
    if (status !== 200) throw new Error(`tools/call ${name} answered ${status}`);
    return body.result;
  }
}

// What a tool's result says, a refusal's problem too: one JSON text, which must be all it holds.
export function valueOf(result) {
  if ('structuredContent' in result) throw new Error('a result says its answer twice');
  if (result.content.length !== 1) throw new Error('a result must hold one text');
  return JSON.parse(result.content[0].text);
}
