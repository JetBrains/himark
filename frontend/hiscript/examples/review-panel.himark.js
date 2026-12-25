// A row of buttons under the script that lay the window out for a
// review: each opens one dock, and a line says what the last did.

const DOCKS = { Changes: "changes.view", Comments: "comments.view", Files: "files.tree" };

export default async (himark) => {
  const { ui } = himark;
  const { workbench } = himark;

  const panel = (note) =>
    ui.column(
      [
        ui.row(
          Object.keys(DOCKS).map((label) => ui.button(label, open)),
          { gap: "s" },
        ),
        ui.text(note, "caption"),
      ],
      { gap: "s" },
    );

  // The button's event carries its label. Running the command is an
  // effect; the effect shows whether anything took it.
  const open = (event) => {
    const command = DOCKS[event.label];
    effect(async () => {
      const ran = await workbench.run(command);
      himark.log(ran ? "ran" : "not offered here:", command);
      if (!ran) await ui.show(panel(`${event.label} is not offered here`));
    });
    return panel(`opened ${event.label}`);
  };

  await ui.show(panel("pick a dock"));
};
