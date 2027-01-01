// A direct message with an agent in it isn't private in the same way: what
// to say about it, before and after it is started.
import type { MemberInfo, Person } from './types';

export function agentsIn(members: MemberInfo[], people: string[], nameOf: (p: Person) => string): string | null {
  const agents = members.filter((m) => m.is_agent && people.includes(m.person.id));
  if (!agents.length) return null;
  const who = agents.map((a) => {
    const name = nameOf(a.person);
    const owner = a.agent_owner;
    if (owner?.name === 'you') return `You run ${name}.`;
    return owner ? `${nameOf(owner)} runs ${name} and can read along.` : `Whoever runs ${name} can read along.`;
  });
  return `${who.join(' ')} Other members can see that this conversation exists, but not what is in it.`;
}
