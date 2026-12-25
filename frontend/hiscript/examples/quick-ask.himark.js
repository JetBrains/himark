// A prompt box under the script: an editor and a button that sends
// what is written in it to this window's chat.

export default async (himark) => {
  const { ui } = himark;
  const chat = (await himark.here()).chat();

  const form = (draft, note) =>
    ui.column(
      [
        ui.text("Ask this window's agent", "heading"),
        ui.editor({ text: draft }),
        ui.row([ui.button("Send", send, { primary: true }), ui.text(note, "caption")], { gap: "m" }),
      ],
      { gap: "s" },
    );

  // Called with the form as it is shown, so the editor in it holds
  // what the user typed. The send itself is an effect.
  const send = (event, shown) => {
    const prompt = shown.get("children")[1].get("text").trim();
    if (prompt === "") return form("", "nothing to send");
    effect(async () => {
      const turn = await chat.send(prompt);
      himark.log("sent as turn", turn);
    });
    return form("", `sent: ${prompt.split("\n")[0]}`);
  };

  await ui.show(form("", ""));
};
