// Writes this window's chat as a markdown document: each prompt, the
// agent's words, and one line per tool call. Loads the whole history
// first.

export default async (himark) => {
  const session = await himark.here();
  await session.enter();
  const chat = session.chat();
  await chat.enter();
  while ((await chat.read()).older) await chat.loadOlder();

  const { title } = await chat.read();
  const out = [`# ${title || "Chat"}`, ""];
  // The turns and their texts are read from the client's state as the
  // loop reaches them; only what is pushed below is copied.
  for (const turn of (await chat.read()).turns) {
    out.push(`## ${turn.prompt.getLineContent(1)}`, "");
    if (turn.prompt.getLineCount() > 1) out.push(turn.prompt.getValue(), "");
    for (const part of turn.parts) {
      if (part.kind === "said" && part.voice === "agent") out.push(part.text.getValue(), "");
      if (part.kind === "said" && part.voice === "error") out.push(`> Error: ${part.text}`, "");
      if (part.kind === "tool") out.push(`- \`${part.invocation || part.display}\` ${outcome(part.status)}`);
      if (part.kind === "edit") out.push(`- edited ${part.after ?? part.before} (+${part.counts.additions} −${part.counts.deletions})`);
    }
    out.push("");
    if (turn.life !== "complete") out.push(`*Turn ${typeof turn.life === "string" ? turn.life : "failed: " + turn.life.failed}.*`, "");
  }
  await himark.docs.write("transcript.md", out.join("\n"));
  await himark.docs.show("transcript.md");
  return `${out.length} lines`;
};

const outcome = (status) => (typeof status === "string" ? `(${status})` : status.done.ok ? "" : "(failed)");
