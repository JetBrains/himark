// Asks every connected host the same question at once, each in a new
// session, and collects the answers into one document.
//
// Edit QUESTION before running. A new session appears in the drawer
// per host, like any session you start by hand.

const QUESTION = "Which toolchains are installed on this machine, and which versions? Answer as a short list.";

export default async (himark) => {
  const hosts = (await himark.hosts()).filter((host) => host.status === "connected");
  if (hosts.length === 0) throw new Error("no connected host");

  const answers = await Promise.all(
    hosts.map(async (host) => {
      const name = host.machine ?? host.name;
      try {
        const session = await himark.host(host.id).createSession();
        const turn = await session.chat().ask(QUESTION);
        himark.log(name, "answered");
        return { name, answer: text(turn) || `(turn ended: ${JSON.stringify(turn.life)})` };
      } catch (error) {
        himark.log(name, "failed:", error.message);
        return { name, answer: `Failed: ${error.message}` };
      }
    }),
  );

  const report = [`# ${QUESTION}`, "", ...answers.flatMap(({ name, answer }) => [`## ${name}`, "", answer, ""])];
  await himark.docs.write("ask-everywhere.md", report.join("\n"));
  await himark.docs.show("ask-everywhere.md");
  return answers.map(({ name }) => name);
};
