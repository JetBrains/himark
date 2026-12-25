// Asks the session's agent to narrate the working-copy changes as a
// walkthrough, in a chat of its own, and opens the result as a
// document next to this script.

export default async (himark) => {
  const session = await himark.here();
  await session.enter();
  const sets = (await session.changes()).filter((set) => !set.revision);
  const files = sets.flatMap((set) => set.entries.map((entry) => `${entry.status} ${set.label}/${entry.path}`));
  if (files.length === 0) return "nothing has changed";

  const chat = await session.newChat();
  const turn = await chat.ask(
    [
      "Write a walkthrough of the uncommitted changes in this session for a reviewer.",
      "Order it by what to read first, explain why each change was made, and link files by path.",
      "Answer with the markdown document only. The changed files:",
      "",
      ...files,
    ].join("\n"),
  );
  if (turn.life !== "complete") throw new Error(`the turn ended ${JSON.stringify(turn.life)}`);

  await himark.docs.write("walkthrough.md", text(turn));
  await himark.docs.show("walkthrough.md");
  return `${files.length} files narrated`;
};
