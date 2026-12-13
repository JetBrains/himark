// Sits beside the live turn of this window's chat and logs every
// permission ask as it appears, with its options. Denies an ask whose
// command line matches DENY; every other ask is left for you.
// Ends when the turn does. Press Stop to end it sooner.

const DENY = /\brm\s+-rf\b|\bgit\s+push\b.*--force/;

export default async (himark) => {
  const session = await himark.here();
  await session.enter();
  const chat = session.chat();
  await chat.enter();
  let now = await chat.read();
  if (!now.live) return "no turn is running";
  const turn = now.live;

  let seen = 0;
  let denied = 0;
  let last = null;
  while (now.live === turn) {
    const ask = now.ask;
    const key = ask ? `${ask.tool}\n${ask.invocation}` : null;
    if (ask && key !== last) {
      seen += 1;
      himark.log(`ask: ${ask.title}`, ask.invocation, "→", ask.options.map((option) => option.label).join(" / "));
      const deny = ask.options.find((option) => option.kind === "deny");
      if (deny && DENY.test(`${ask.invocation}\n${ask.input ?? ""}`)) {
        await chat.answer(deny.id);
        denied += 1;
        himark.log("denied by rule");
      }
    }
    last = key;
    now = await chat.next();
  }
  return { asks: seen, denied };
};
