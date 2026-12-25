// Every host this client knows and its sessions, as a board under the
// script, with a button that reads them again.

const IN_PROGRESS = 8;
const INPUT_NEEDED = 24;

const state = (status) =>
  (status & INPUT_NEEDED) === INPUT_NEEDED ? "waits for you" : status & IN_PROGRESS ? "working" : "idle";

export default async (himark) => {
  const { ui } = himark;

  // What the board shows: one entry per host, with its sessions.
  const read = async () => {
    const hosts = [];
    for (const host of await himark.hosts()) {
      const connected = host.status === "connected";
      const sessions = connected ? await himark.host(host.id).sessions() : [];
      hosts.push({
        name: host.machine ?? host.name,
        status: host.status,
        error: host.error,
        sessions: sessions.map((session) => ({ title: session.title || "untitled", state: state(session.status) })),
      });
    }
    return hosts;
  };

  const hostView = (host) =>
    ui.column(
      [
        ui.row([ui.text(host.name, "heading"), ui.text(host.status, "caps")], { gap: "m" }),
        ...(host.error ? [ui.text(host.error, "caption")] : []),
        ...(host.status === "connected" && host.sessions.length === 0 ? [ui.text("No sessions.", "caption")] : []),
        ...host.sessions.map((session) =>
          ui.row([ui.text(session.title, "label"), ui.text(session.state, "caption")], { gap: "m" }),
        ),
      ],
      { gap: "xs" },
    );

  const board = (hosts, reads) =>
    ui.column(
      [
        ...hosts.map(hostView),
        ui.row([ui.button("Refresh", refresh), ui.text(`read ${reads} time${reads === 1 ? "" : "s"}`, "caption")], {
          gap: "m",
        }),
      ],
      { gap: "m" },
    );

  // The press changes nothing by itself: the read is an effect, and
  // the effect shows the board it read.
  let reads = 1;
  const refresh = () => {
    effect(async () => ui.show(board(await read(), (reads += 1))));
  };

  await ui.show(board(await read(), reads));
};
