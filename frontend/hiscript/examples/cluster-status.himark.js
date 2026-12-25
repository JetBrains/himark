// Every host this client knows and every session on it, as a markdown
// report next to this script.

const IN_PROGRESS = 8;
const INPUT_NEEDED = 24;

const state = (status) =>
  (status & INPUT_NEEDED) === INPUT_NEEDED ? "waits for you" : status & IN_PROGRESS ? "working" : "idle";

export default async (himark) => {
  const lines = ["# Cluster status", ""];
  let waiting = 0;
  for (const host of await himark.hosts()) {
    lines.push(`## ${host.machine ?? host.name} (${host.status})`, "");
    if (host.status !== "connected") {
      if (host.error) lines.push(`> ${host.error}`, "");
      continue;
    }
    const sessions = await himark.host(host.id).sessions();
    if (sessions.length === 0) lines.push("No sessions.", "");
    for (const session of sessions) {
      const now = state(session.status);
      if (now === "waits for you") waiting += 1;
      const changes = session.changes ? ` · +${session.changes.additions ?? 0} −${session.changes.deletions ?? 0}` : "";
      lines.push(`- **${session.title || "untitled"}**: ${now}${changes}`);
    }
    lines.push("");
  }
  await himark.docs.write("cluster-status.md", lines.join("\n"));
  await himark.docs.show("cluster-status.md");
  return { waiting };
};
