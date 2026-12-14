// A count and a button under the script's fence. Runs as a fence in
// a chat answer or a markdown document: that is where a view shows.
export default async (himark) => {
  const { ui } = himark;
  let presses = 0;
  // Called with the view as it is shown; returns the view to show next.
  const add = (event, shown) => {
    const count = Number(shown.get("children")[0].get("text").slice(6));
    effect(() => himark.log(`${event.label}: ${(presses += 1)}`));
    return counter(count + 1);
  };
  const counter = (count) => ui.column([ui.text(`count ${count}`), ui.button("add one", add)]);
  await ui.show(counter(0));
};
