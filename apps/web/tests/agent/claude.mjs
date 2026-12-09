#!/usr/bin/env node
// A stand-in for the Claude Code CLI that the core-flow scenario gives the
// isolated server (CLAUDE_BIN), so a prompt runs through chro's real Claude
// executor without a model. It speaks the headless protocol chro uses:
// stream-json in and out, and the stdio permission channel.
//
// One turn: it asks one AskUserQuestion through a `control_request`, waits
// for the answer chro sends back, appends the chosen line to notes.txt in
// its working directory (the session's worktree), and ends with a result.
// The session-titling call (`--output-format text`, the prompt as plain
// text on stdin) gets a fixed title and icon.
import fs from "node:fs";
import readline from "node:readline";

const QUESTION = "Which line should I add to notes.txt?";
const TITLE = "Notes line";

const args = process.argv.slice(2);
const session = "stand-in-session";
const emit = value => process.stdout.write(`${JSON.stringify(value)}\n`);

function name() {
  process.stdin.resume();
  process.stdin.on("end", () => {
    console.log(`${TITLE}\npencil`);
    process.exit(0);
  });
}

function converse() {
  const lines = readline.createInterface({ input: process.stdin });
  let state = "prompt";
  lines.on("line", line => {
    if (!line.trim()) return;
    const message = JSON.parse(line);
    if (state === "prompt" && message.type === "user") {
      state = "asked";
      emit({ type: "system", subtype: "init", session_id: session, cwd: process.cwd(),
        model: "claude-stand-in", tools: ["AskUserQuestion", "Edit"], permissionMode: "bypassPermissions" });
      emit({ type: "assistant", session_id: session, message: { id: "message-1", type: "message",
        role: "assistant", model: "claude-stand-in",
        content: [{ type: "text", text: "I will ask which line to add." }] } });
      emit({ type: "control_request", request_id: "question-1", request: {
        subtype: "can_use_tool", tool_name: "AskUserQuestion", input: { questions: [{
          question: QUESTION, header: "Line", multiSelect: false,
          options: [
            { label: "second line", description: "Append it to notes.txt" },
            { label: "third line", description: "Append this one instead" },
          ],
        }] } } });
    } else if (state === "asked" && message.type === "control_response") {
      state = "done";
      const decision = message.response?.response ?? {};
      const answer = decision.updatedInput?.answers?.[QUESTION];
      if (decision.behavior === "allow" && answer) {
        fs.appendFileSync("notes.txt", `${answer}\n`);
      }
      const text = answer ? `Added "${answer}" to notes.txt.` : "Nothing was added.";
      emit({ type: "assistant", session_id: session, message: { id: "message-2", type: "message",
        role: "assistant", model: "claude-stand-in", content: [{ type: "text", text }] } });
      emit({ type: "result", subtype: "success", is_error: false, duration_ms: 10, num_turns: 1,
        result: text, session_id: session, total_cost_usd: 0,
        usage: { input_tokens: 1, output_tokens: 1 } });
    }
  });
  lines.on("close", () => process.exit(0));
}

if (args.includes("--version")) {
  console.log("2.1.0 (Claude Code)");
} else if (args[0] === "auth" && args[1] === "status") {
  console.log(JSON.stringify({ loggedIn: true }));
} else if (args[args.indexOf("--output-format") + 1] === "text") {
  name();
} else {
  converse();
}
