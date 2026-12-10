// tmux-agent-sidebar bridge for OpenCode 2.5+.
//
// Forwards OpenCode's session events to `hook.sh opencode <event>`, which
// updates the tmux pane the agent runs in. `tmux-agent-sidebar setup
// opencode --install` links this folder into OpenCode's plugins directory,
// where the terminal UI loads its `tui.js`.
//
// It runs inside OpenCode's terminal UI, not its server. By default every
// `opencode` shares one background server that cannot tell panes apart,
// but each terminal UI runs in its own tmux pane with its own $TMUX_PANE.
// A pane reports the sessions it owns: the one it shows, and any it showed
// while it was running, until that run ends. Panes never report each
// other's sessions, whether or not they share a server.
//
// The folder is kept out of `.opencode/plugins/` so OpenCode does not load
// it as a project plugin when run inside this repository.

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

const attempt = (fn) => {
  try {
    return fn();
  } catch {
    return undefined;
  }
};

const firstString = (...values) =>
  values.find((value) => typeof value === "string" && value) ?? "";

// How often the shown session is checked: switching sessions or tabs
// emits no event.
const ROUTE_POLL_MS = 250;
// Sessions created or prompted before this pane showed them, kept until
// it does (a new session exists before the UI switches to it).
const EARLY_MAX = 32;
const MAX_DEPTH = 8;

const noop = async () => {};

async function setup(ctx) {
  // Server contexts have no router: the server cannot tell panes apart.
  if (typeof ctx?.ui?.router?.current !== "function") return noop;
  if (typeof ctx?.data?.listen !== "function") return noop;
  if (!process.env.TMUX_PANE) return noop;

  const store = ctx.data.session ?? {};
  // Parents seen in session.created, for when the store cannot say.
  const parents = new Map();

  const rootOf = (id) => {
    const known = attempt(() => store.root?.(id));
    if (typeof known === "string" && known) return known;
    let current = id;
    for (let depth = 0; depth < MAX_DEPTH && parents.has(current); depth += 1) {
      current = parents.get(current);
    }
    return current;
  };
  const isRunning = (root) => {
    const family = attempt(() => store.family?.(root)) ?? [];
    return [root, ...family].some((id) => attempt(() => store.status?.(id)) === "running");
  };
  const cwdOf = (root) => {
    const info = root ? attempt(() => store.get?.(root)) : undefined;
    const location = attempt(() => ctx.location);
    return firstString(
      info?.location?.directory,
      info?.directory,
      location?.directory,
      typeof location === "string" ? location : "",
      process.cwd(),
    );
  };
  const shownRoot = () => {
    const route = attempt(() => ctx.ui.router.current());
    return route?.type === "session" && typeof route.sessionID === "string"
      ? rootOf(route.sessionID)
      : "";
  };
  const base = (root) => ({ cwd: cwdOf(root), session_id: root });

  // Root sessions this pane reports, oldest first.
  const owned = new Set();
  const early = new Map();
  // Tool call id -> { name, input }: only `input.started` names the tool.
  const tools = new Map();
  let shown;

  const remember = (root, update) => {
    const seen = { ...(early.get(root) ?? {}), ...update };
    early.delete(root);
    early.set(root, seen);
    if (early.size > EARLY_MAX) early.delete(early.keys().next().value);
  };

  const claim = (root) => {
    if (owned.has(root)) return;
    const busyElsewhere = [...owned].some(isRunning);
    owned.add(root);
    const seen = early.get(root);
    early.delete(root);
    // A run still going in another tab keeps the pane's state.
    if (!busyElsewhere) {
      hook("session-start", { ...base(root), source: seen?.created ? "startup" : "resume" });
    }
    if (seen?.prompt !== undefined || isRunning(root)) {
      hook("user-prompt-submit", { ...base(root), prompt: seen?.prompt ?? "" });
    }
  };

  const checkShown = () => {
    const root = shownRoot();
    if (root === shown) return;
    shown = root;
    for (const old of [...owned]) {
      if (old !== root && !isRunning(old)) owned.delete(old);
    }
    if (root) claim(root);
  };

  // A run that ended away from view is dropped; once nothing else runs,
  // the pane switches to the session on screen.
  const release = (root) => {
    const current = shownRoot();
    if (root === current) return;
    owned.delete(root);
    if (current && owned.has(current) && ![...owned].some(isRunning)) {
      hook("session-start", { ...base(current), source: "resume" });
    }
  };

  const onEvent = (type, data) => {
    if (!data || typeof data !== "object") return;
    const id = type === "form.created" ? data.form?.sessionID : data.sessionID;
    if (typeof id !== "string" || !id) return;

    if (type === "session.created") {
      if (typeof data.parentID === "string" && data.parentID) {
        parents.set(id, data.parentID);
      } else {
        remember(id, { created: true });
        checkShown();
      }
      return;
    }
    if (type === "session.deleted") {
      owned.delete(id);
      early.delete(id);
      parents.delete(id);
      return;
    }

    const root = rootOf(id);
    if (!owned.has(root)) {
      if (type === "session.inbox.enqueued" && id === root && data.item?.type === "user") {
        const text = data.item.payload?.text;
        remember(root, { prompt: typeof text === "string" ? text : "" });
      }
      // The UI may have just switched to this session; claiming it sends
      // what was remembered, including this prompt.
      checkShown();
      if (!owned.has(root) || type === "session.inbox.enqueued") return;
    }

    switch (type) {
      case "session.inbox.enqueued": {
        const item = data.item;
        if (id === root && item?.type === "user") {
          const text = item.payload?.text;
          hook("user-prompt-submit", { ...base(root), prompt: typeof text === "string" ? text : "" });
        }
        return;
      }
      case "session.execution.started":
        // Also covers queued prompts and retries; an empty prompt keeps the
        // one already shown and only marks the pane running.
        if (id === root) hook("user-prompt-submit", { ...base(root), prompt: "" });
        return;
      case "session.execution.succeeded":
      case "session.execution.interrupted":
        if (id === root) {
          hook("stop", { ...base(root), last_message: "" });
          release(root);
        }
        return;
      case "session.execution.failed":
        if (id === root) {
          hook("stop-failure", {
            ...base(root),
            error: errorMessage(data.error) || "session.execution.failed",
          });
          release(root);
        }
        return;

      case "permission.asked":
        hook("notification", { ...base(root), wait_reason: "permission_prompt" });
        return;
      case "form.created":
        hook("notification", { ...base(root), wait_reason: "elicitation_dialog" });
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
          ...base(root),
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

  const unsubscribe = ctx.data.listen(({ details } = {}) => {
    try {
      if (details && typeof details.type === "string") onEvent(details.type, details.data);
    } catch {}
  });
  const poll = setInterval(() => {
    try {
      checkShown();
    } catch {}
  }, ROUTE_POLL_MS);
  poll.unref?.();

  // Mark the pane as OpenCode straight away, as other agents do at launch.
  shown = shownRoot();
  if (shown) claim(shown);
  else hook("session-start", { cwd: cwdOf(""), session_id: "", source: "startup" });

  return async () => {
    clearInterval(poll);
    if (typeof unsubscribe === "function") attempt(unsubscribe);
  };
}

// OpenCode 2.5 requires a default export object with `id` and `setup`.
export default { id: "tmux-agent-sidebar", setup };
