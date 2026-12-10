// tmux-agent-sidebar bridge for OpenCode 2.5+.
//
// Forwards OpenCode's session events to `hook.sh opencode <event>`, which
// updates the tmux pane the agent runs in. `tmux-agent-sidebar setup
// opencode --install` symlinks this file into OpenCode's plugins folder.
//
// OpenCode 2 runs plugins inside its server, not the terminal UI. The hook
// finds its pane through $TMUX_PANE, so it only works when that server
// belongs to one pane: start OpenCode with `--standalone`. The shared
// background server (`opencode serve --service`) carries the $TMUX_PANE of
// whichever pane started it, so there the bridge stays silent rather than
// put every session on that one pane.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const resolveHookScript = () => {
  let dir = dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 4; i += 1) {
    const candidate = resolve(dir, "hook.sh");
    if (existsSync(candidate)) {
      return candidate;
    }
    const parent = dirname(dir);
    if (parent === dir) {
      break;
    }
    dir = parent;
  }
  return null;
};

const HOOK_COMMAND = (() => {
  const hookScript = resolveHookScript();
  return hookScript
    ? { cmd: "bash", prefix: [hookScript, "opencode"] }
    : { cmd: "tmux-agent-sidebar", prefix: ["hook", "opencode"] };
})();

// Calls for one pane must arrive in order (a `stop` overtaking the
// `user-prompt-submit` before it would leave the pane "running"), so they
// run one at a time. Each is bounded so a wedged tmux cannot stall the rest.
const HOOK_TIMEOUT_MS = 10_000;
let chain = Promise.resolve();

const runHook = (eventName, payload) =>
  new Promise((done) => {
    let child;
    try {
      child = spawn(HOOK_COMMAND.cmd, [...HOOK_COMMAND.prefix, eventName], {
        stdio: ["pipe", "ignore", "ignore"],
      });
    } catch {
      done();
      return;
    }
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {}
      done();
    }, HOOK_TIMEOUT_MS);
    timer.unref?.();
    const finish = () => {
      clearTimeout(timer);
      done();
    };
    child.on("error", finish);
    child.on("exit", finish);
    child.stdin?.on("error", () => {});
    try {
      child.stdin?.end(JSON.stringify(payload));
    } catch {}
  });

const hook = (eventName, payload) => {
  chain = chain.then(() => runHook(eventName, payload)).catch(() => {});
};

const errorMessage = (err) => {
  if (!err) return "";
  if (typeof err === "string") return err;
  if (typeof err === "object") {
    for (const key of ["message", "type", "name"]) {
      if (typeof err[key] === "string" && err[key]) return err[key];
    }
    return JSON.stringify(err);
  }
  return String(err);
};

// Tool results carry content blocks; the sidebar wants plain text.
const contentText = (content) => {
  if (!Array.isArray(content)) return "";
  return content
    .filter((block) => block?.type === "text" && typeof block.text === "string")
    .map((block) => block.text)
    .join("\n");
};

const noop = async () => {};

async function setup(ctx) {
  // OpenCode also offers plugins to other hosts with a different context.
  if (typeof ctx?.event?.subscribe !== "function") return noop;
  // See the header: the shared service cannot tell panes apart.
  if (process.argv.includes("--service") || !process.env.TMUX_PANE) return noop;

  const home = typeof ctx.location?.directory === "string" ? ctx.location.directory : "";
  // Session id -> { cwd, parent }. Subagents run in child sessions; their
  // lifecycle must not reset the pane, so they are reported as their
  // top-level session and only their tool calls and waits go through.
  const sessions = new Map();
  // Tool call id -> { name, input }: only `input.started` names the tool.
  const tools = new Map();

  const rootOf = (id) => {
    let current = id;
    for (let depth = 0; depth < 8; depth += 1) {
      const parent = sessions.get(current)?.parent;
      if (!parent) break;
      current = parent;
    }
    return current;
  };
  const isRoot = (id) => !sessions.get(id)?.parent;
  const cwdOf = (id) => sessions.get(rootOf(id))?.cwd || home;
  const base = (id) => ({ cwd: cwdOf(id), session_id: rootOf(id) });

  const onEvent = (type, data) => {
    if (!data || typeof data !== "object") return;
    if (type === "form.created") {
      const id = data.form?.sessionID;
      if (id) hook("notification", { ...base(id), wait_reason: "elicitation_dialog" });
      return;
    }
    const id = typeof data.sessionID === "string" ? data.sessionID : "";
    if (!id) return;

    switch (type) {
      case "session.created": {
        sessions.set(id, {
          cwd: data.location?.directory || home,
          parent: typeof data.parentID === "string" ? data.parentID : "",
        });
        if (isRoot(id)) hook("session-start", { ...base(id), source: "startup" });
        return;
      }
      case "session.deleted":
        sessions.delete(id);
        return;

      case "session.inbox.enqueued": {
        const item = data.item;
        if (isRoot(id) && item?.type === "user") {
          const prompt = typeof item.payload?.text === "string" ? item.payload.text : "";
          hook("user-prompt-submit", { ...base(id), prompt });
        }
        return;
      }
      case "session.execution.started":
        // Also covers queued prompts and retries; an empty prompt keeps the
        // one already shown and only marks the pane running.
        if (isRoot(id)) hook("user-prompt-submit", { ...base(id), prompt: "" });
        return;
      case "session.execution.succeeded":
      case "session.execution.interrupted":
        if (isRoot(id)) hook("stop", { ...base(id), last_message: "" });
        return;
      case "session.execution.failed":
        if (isRoot(id)) {
          hook("stop-failure", {
            ...base(id),
            error: errorMessage(data.error) || "session.execution.failed",
          });
        }
        return;

      case "permission.asked":
        hook("notification", { ...base(id), wait_reason: "permission_prompt" });
        return;

      case "session.tool.input.started":
        if (data.id) tools.set(data.id, { name: data.name ?? "", input: {} });
        return;
      case "session.tool.called": {
        const call = tools.get(data.id);
        if (call) call.input = data.input ?? {};
        return;
      }
      case "session.tool.success":
      case "session.tool.failed": {
        const call = tools.get(data.id);
        tools.delete(data.id);
        if (!call?.name) return;
        hook("activity-log", {
          ...base(id),
          tool_name: call.name,
          tool_input: call.input,
          tool_response: {
            output: contentText(data.content),
            error: type === "session.tool.failed" ? errorMessage(data.error) : "",
            metadata: data.metadata ?? null,
          },
        });
        return;
      }
    }
  };

  const controller = new AbortController();
  const consuming = (async () => {
    for await (const input of ctx.event.subscribe({ signal: controller.signal })) {
      if (controller.signal.aborted) break;
      try {
        onEvent(input?.type, input?.data);
      } catch {}
    }
  })().catch(() => {});

  return async () => {
    controller.abort();
    await Promise.race([consuming, new Promise((r) => setTimeout(r, 1_000).unref?.())]);
  };
}

// OpenCode 2.5 requires a default export object with `id` and `setup`.
export default { id: "tmux-agent-sidebar", setup };
