// Lays the window out for reviewing this session's work: the changes
// and comments docks, and the most-changed files opened as documents.

const FILES = 3;

export default async (himark) => {
  const session = await himark.here();
  await session.enter();
  const workbench = himark.workbench;

  const offered = new Set((await workbench.commands()).map((command) => command.id));
  for (const command of ["changes.view", "comments.view"]) {
    if (offered.has(command)) await workbench.run(command);
    else himark.log("not offered here:", command);
  }

  const files = (await session.changes())
    .filter((set) => !set.revision && set.status === "ready")
    .flatMap((set) => set.entries.map((entry) => ({ ...entry, location: `${set.folder}/${entry.path}` })))
    .sort((a, b) => weight(b) - weight(a))
    .slice(0, FILES);

  for (const file of files) {
    const opened = await workbench.open({ kind: "document", location: `file://${file.location}` });
    himark.log(opened ? "opened" : "could not open", file.path, `+${file.additions ?? 0} −${file.deletions ?? 0}`);
  }
  return files.map((file) => file.path);
};

const weight = (entry) => (entry.additions ?? 0) + (entry.deletions ?? 0);
