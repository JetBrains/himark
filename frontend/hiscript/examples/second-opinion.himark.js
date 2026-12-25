// Takes the last answer in this window's chat, asks a fresh chat of the
// same session to find what is wrong with it, and sends the critique
// back to the first chat as an ordinary message.

export default async (himark) => {
  const session = await himark.here();
  await session.enter();
  const chat = session.chat();
  await chat.enter();
  // Only the last turns are read, however long the chat is.
  const { turns, live } = await chat.read();
  const last = turns.findLast((turn) => turn.id !== live);
  if (!last) throw new Error("this chat has no finished turn to review");

  const reviewer = await session.newChat();
  himark.log("asking for a second opinion on:", last.prompt.getLineContent(1));
  const review = await reviewer.ask(
    [
      "Another agent was asked:",
      "",
      last.prompt,
      "",
      "It answered:",
      "",
      text(last),
      "",
      "Review the answer. List what is wrong, unverified or missing. Be specific and brief.",
    ].join("\n"),
  );

  await chat.send(`A second opinion on your last answer:\n\n${text(review)}\n\nAddress each point.`);
  return text(review);
};
