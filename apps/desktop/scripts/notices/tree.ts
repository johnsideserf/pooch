// Which crates end up in a program, from what cargo says. Nothing here runs
// cargo (that is in make.ts). crates/pooch-cli/tests/notices.rs works it out
// in the same way.

/** What `cargo metadata` says, as far as it matters here. */
export type Meta = {
  packages: { id: string; name: string; version: string }[];
  resolve: { nodes: { id: string; deps: { pkg: string; dep_kinds: { kind: string | null; target: string | null }[] }[] }[] };
};

/** What one crate uses on every system, as "user 1.0.0 > used 1.0.0". */
export function everywhere(meta: Meta): Set<string> {
  const names = new Map(meta.packages.map((p) => [p.id, `${p.name} ${p.version}`]));
  return new Set(
    meta.resolve.nodes.flatMap((n) =>
      n.deps
        .filter((d) => d.dep_kinds.some((k) => k.kind === null && k.target === null))
        .map((d) => `${names.get(n.id)} > ${names.get(d.pkg)}`),
    ),
  );
}

/** The crates in `cargo tree -e normal --prefix depth --format "{p}|{l}"`,
 * with their licences.
 *
 * Rust's macros run while Pooch is built. So cargo chooses what they use for
 * the computer that builds, whatever system Pooch is built for. Nothing of
 * what they use on one system only gets into Pooch, and the notices have to
 * be the same wherever they are made: below a macro, only what is used on
 * every system counts. */
export function ships(tree: string, always: Set<string>): Map<string, string> {
  const licences = new Map<string, string>();
  const uses = new Map<string, Set<string>>();
  const above: { id: string; macro: boolean }[] = [];
  for (const line of tree.split(/\r?\n/).filter(Boolean)) {
    const [, depth, name, version, rest, licence] = /^(\d+)(\S+) v(\S+)(.*)\|(.*?)(?: \(\*\))?$/.exec(line) ?? [];
    if (!name) throw new Error(`cargo tree says something new: ${line}`);
    above.length = Number(depth);
    const user = above.at(-1);
    const id = `${name} ${version}`;
    above.push({ id, macro: !!user?.macro || rest.includes(' (proc-macro)') });
    licences.set(id, licence);
    if (user && (!user.macro || always.has(`${user.id} > ${id}`))) uses.set(user.id, (uses.get(user.id) ?? new Set()).add(id));
  }
  // cargo writes down what a crate uses only once, so follow it from the top.
  const seen = new Set(above.slice(0, 1).map((a) => a.id));
  for (const id of seen) for (const next of uses.get(id) ?? []) seen.add(next);
  return new Map([...seen].map((id) => [id, licences.get(id)!]));
}
