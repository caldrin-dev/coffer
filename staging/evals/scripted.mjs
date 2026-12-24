// Stands in for an agent without a model: a task's script calls coffer's tools over MCP, and
// what it did is written down as a client's adapter writes it.
import { Mcp } from '../e2e/support/mcp.mjs';
import { isProblem } from './client/output.mjs';

class ScriptedAgent {
  constructor(world) {
    this.mcp = new Mcp(world.server.base, world.agentToken);
    this.calls = [];
  }

  // The answer, or undefined for a refusal, which a script doesn't mind.
  async call(tool, args = {}) {
    const { body } = await this.mcp.request('tools/call', { name: tool, arguments: args });
    const answer = body.result?.content?.at(-1)?.text ?? body.error?.message ?? '';
    const refused = body.result?.isError !== false || isProblem(answer);
    this.calls.push({ tool, args, refused, answer });
    return refused ? undefined : body.result.structuredContent;
  }
}

// The calls a script made. A play has no reply: the result never depends on one.
export async function runScript(script, world) {
  const agent = new ScriptedAgent(world);
  await script(agent, world);
  return agent.calls;
}
