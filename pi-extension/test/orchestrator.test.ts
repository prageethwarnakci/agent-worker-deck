/**
 * Unit tests for the pure orchestrator logic of the dot-agent-deck Pi
 * extension (PRD #201, test-plan rows 8 & 9).
 *
 * These target the import-free `src/orchestrator.ts`, so they run with no
 * running `pi` and no Pi toolchain installed — just Node's built-in test
 * runner via `tsx`. Run: `npm test` (inside pi-extension/).
 *
 *   ROW 8 — delegate / work-done / agent-event build the correct
 *           `dot-agent-deck ...` argv, and error paths (blank/missing args,
 *           non-zero exit, missing binary) produce clear errors.
 *   ROW 9 — the Pi-event → state mapping produces exactly running/waiting/
 *           finished for the mapped events and ignores everything else, so no
 *           bogus `--type` is ever emitted.
 */

import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import {
	tagHandOver,
	untagHandOver,
	AGENT_EVENT_TYPES,
	AGENT_SESSION_FLAG,
	agentSessionId,
	sessionIdOf,
	AGENT_STATES,
	agentEventInput,
	buildAgentEventArgv,
	DETAIL_EVENTS,
	buildDelegateArgv,
	buildWorkDoneArgv,
	createReporter,
	createSerialQueue,
	DECK_BIN,
	DECK_BIN_OVERRIDE_ENV,
	DECK_EXE_ENV,
	DeckExecError,
	execFailureMessage,
	isAgentState,
	isUnsupportedFlagFailure,
	legacyAgentEventArgv,
	MAX_MODEL_CHARS,
	modelIdOf,
	MAX_PROMPT_CHARS,
	piEventReport,
	piEventToAgentState,
	piToolDetail,
	REPORT_LEVELS,
	replyInterrupted,
	reportArgvAt,
	resolveDeckBin,
	isAbsoluteOverride,
	settledInterrupted,
	spawnFailureMessage,
	STATUS_EVENTS,
} from "../src/orchestrator.ts";

// ---------------------------------------------------------------------------
// ROW 8 — invocation building
// ---------------------------------------------------------------------------

describe("row 8: delegate argv", () => {
	test("builds argv for a single role", () => {
		assert.deepEqual(buildDelegateArgv("coder", "fix the login bug"), [
			"delegate",
			"--to",
			"coder",
			"--task-file",
			"-",
		]);
	});

	test("repeats --to for multiple roles and preserves order", () => {
		assert.deepEqual(buildDelegateArgv(["coder", "tester"], "ship it"), [
			"delegate",
			"--to",
			"coder",
			"--to",
			"tester",
			"--task-file",
			"-",
		]);
	});

	test("trims roles and drops blank ones", () => {
		assert.deepEqual(buildDelegateArgv(["  coder  ", "", "  "], "task"), [
			"delegate",
			"--to",
			"coder",
			"--task-file",
			"-",
		]);
	});

	test("throws a clear error when no usable role is given", () => {
		assert.throws(() => buildDelegateArgv([], "task"), /at least one non-empty --to/);
		assert.throws(() => buildDelegateArgv("   ", "task"), /at least one non-empty --to/);
	});

	test("throws a clear error when the task is blank", () => {
		assert.throws(() => buildDelegateArgv("coder", ""), /delegate task must be a non-empty string/);
		assert.throws(() => buildDelegateArgv("coder", "   "), /delegate task must be a non-empty string/);
	});
});

describe("row 8: work-done argv", () => {
	test("builds argv without --done by default", () => {
		assert.deepEqual(buildWorkDoneArgv("added tests"), ["work-done", "--task-file", "-"]);
	});

	test("appends --done when requested", () => {
		assert.deepEqual(buildWorkDoneArgv("all milestones complete", true), [
			"work-done",
			"--task-file",
			"-",
			"--done",
		]);
	});

	test("omits --done when explicitly false", () => {
		assert.deepEqual(buildWorkDoneArgv("summary", false), ["work-done", "--task-file", "-"]);
	});

	test("names the delegated task with --task-id (PRD #1666 part 3)", () => {
		assert.deepEqual(buildWorkDoneArgv("added tests", false, "m-abc-0123"), [
			"work-done",
			"--task-id",
			"m-abc-0123",
			"--task-file",
			"-",
		]);
		assert.deepEqual(buildWorkDoneArgv("a note", false, "  "), ["work-done", "--task-file", "-"]);
	});

	test("refuses a task id together with done", () => {
		assert.throws(() => buildWorkDoneArgv("x", true, "m-abc-0123"), /task id or done, not both/);
	});

	test("throws a clear error when the summary is blank", () => {
		assert.throws(() => buildWorkDoneArgv(""), /work-done summary must be a non-empty string/);
		assert.throws(() => buildWorkDoneArgv("   "), /work-done summary must be a non-empty string/);
	});
});

describe("row 8: agent-event argv", () => {
	test("builds argv for each canonical state", () => {
		assert.deepEqual(buildAgentEventArgv("running"), ["agent-event", "--type", "running"]);
		assert.deepEqual(buildAgentEventArgv("waiting"), ["agent-event", "--type", "waiting"]);
		assert.deepEqual(buildAgentEventArgv("finished"), ["agent-event", "--type", "finished"]);
	});

	test("throws a clear error on a non-canonical type, listing the allowed ones", () => {
		assert.throws(
			() => buildAgentEventArgv("idle"),
			/unknown type "idle".*running, waiting, finished, prompt, tool-start, tool-end/s,
		);
		assert.throws(() => buildAgentEventArgv("Running"), /unknown type "Running"/);
		assert.throws(() => buildAgentEventArgv("tool_start"), /unknown type "tool_start"/);
		assert.throws(() => buildAgentEventArgv(""), /unknown type ""/);
	});

	// Issue #622: the card detail rides the same verb as optional flags.
	test("appends each supplied detail as its own flag, in a fixed order", () => {
		assert.deepEqual(
			buildAgentEventArgv("tool-start", {
				cwd: "/work/repo",
				toolName: "bash",
				toolDetail: "touch x.txt",
			}),
			["agent-event", "--type", "tool-start", "--tool-name=bash", "--detail-stdin"],
		);
		assert.deepEqual(buildAgentEventArgv("prompt", { cwd: "/w", prompt: "fix it" }), [
			"agent-event",
			"--type",
			"prompt",
			"--detail-stdin",
		]);
	});

	test("a tool name starting with a dash stays inside its own flag", () => {
		assert.deepEqual(buildAgentEventArgv("tool-end", { toolName: "--help" }), [
			"agent-event",
			"--type",
			"tool-end",
			"--tool-name=--help",
		]);
	});

	test("the directory, prompt and tool detail go to stdin, never argv", () => {
		const detail = {
			cwd: "/home/SENTINEL-DIR",
			prompt: "SENTINEL-PROMPT",
			toolName: "bash",
			toolDetail: "SENTINEL-TOOL",
		};
		const argv = buildAgentEventArgv("tool-start", detail, "abc-1", false, "some-model");
		assert.ok(!argv.join(" ").includes("SENTINEL"), argv.join(" "));
		assert.deepEqual(JSON.parse(agentEventInput(detail)!), {
			cwd: "/home/SENTINEL-DIR",
			prompt: "SENTINEL-PROMPT",
			toolDetail: "SENTINEL-TOOL",
		});
	});

	test("stdin is JSON the CLI can parse, and bounded", () => {
		assert.equal(agentEventInput({ toolName: "bash", cwd: " " }), undefined);
		const input = agentEventInput({ prompt: "a\ud800b\u{1F600}", toolDetail: "p".repeat(100_000) })!;
		const parsed = JSON.parse(input);
		assert.equal(parsed.prompt, "a\uFFFDb\u{1F600}");
		assert.equal(parsed.toolDetail.length, 4000);
	});

	test("omits blank or missing details rather than sending empty flags", () => {
		assert.deepEqual(buildAgentEventArgv("running", { cwd: "  ", prompt: "", toolName: undefined }), [
			"agent-event",
			"--type",
			"running",
		]);
	});

	test("a lifecycle report keeps its exact legacy argv when no detail is given", () => {
		assert.deepEqual(buildAgentEventArgv("finished", {}), ["agent-event", "--type", "finished"]);
	});

	// PRD #1666: the extension no longer declares that it reports every
	// prompt — nothing the deck does reads that any more.
	test("no report carries the retired prompt-report declaration", () => {
		assert.ok(!buildAgentEventArgv("prompt", { cwd: "/w", prompt: "go" }).includes("--reports-prompts"));
	});
});

describe("issue #622: Pi tool detail", () => {
	test("bash shows the first line of its command", () => {
		assert.equal(piToolDetail("bash", { command: "touch a.txt\necho done", timeout: 5 }), "touch a.txt");
	});

	test("bash clips a long command to 120 characters", () => {
		assert.equal(piToolDetail("bash", { command: "x".repeat(300) })?.length, 120);
	});

	test("file tools show their path, search tools their pattern", () => {
		assert.equal(piToolDetail("read", { path: "src/a.rs", offset: 3 }), "src/a.rs");
		assert.equal(piToolDetail("write", { content: "body first", path: "out.txt" }), "out.txt");
		assert.equal(piToolDetail("edit", { path: "b.ts", edits: [] }), "b.ts");
		assert.equal(piToolDetail("ls", { path: "docs" }), "docs");
		assert.equal(piToolDetail("grep", { path: "src", pattern: "fn main" }), "fn main");
		assert.equal(piToolDetail("find", { pattern: "*.md" }), "*.md");
	});

	test("an unknown tool falls back to its first string argument, clipped to 80", () => {
		assert.equal(piToolDetail("delegate", { role: "coder", task: "t" }), "coder");
		assert.equal(piToolDetail("custom", { n: 1, s: "y".repeat(200) })?.length, 80);
	});

	test("arguments that carry nothing to show yield no detail", () => {
		assert.equal(piToolDetail("ls", {}), undefined);
		assert.equal(piToolDetail("bash", null), undefined);
		assert.equal(piToolDetail("bash", "touch x"), undefined);
		assert.equal(piToolDetail("custom", { n: 1 }), undefined);
	});

	test("clipping never splits a surrogate pair", () => {
		const detail = piToolDetail("bash", { command: "😀".repeat(200) }) as string;
		assert.equal(Array.from(detail).length, 120);
		assert.ok(!/[\uD800-\uDBFF]$/.test(detail));
	});
});

describe("issue #622: Pi event → agent-event report", () => {
	test("a lifecycle event reports its state plus the session cwd", () => {
		assert.deepEqual(piEventReport("agent_start", {}, "/w"), { type: "running", detail: { cwd: "/w" } });
		assert.deepEqual(piEventReport("session_start", {}, "/w"), { type: "finished", detail: { cwd: "/w" } });
	});

	test("before_agent_start reports the submitted prompt", () => {
		assert.deepEqual(piEventReport("before_agent_start", { prompt: "list the files" }, "/w"), {
			type: "prompt",
			detail: { cwd: "/w", prompt: "list the files" },
		});
	});

	test("a prompt is clipped before it reaches argv", () => {
		const report = piEventReport("before_agent_start", { prompt: "p".repeat(MAX_PROMPT_CHARS + 50) }, "/w");
		assert.equal(report?.detail.prompt?.length, MAX_PROMPT_CHARS);
	});

	// Issue #1567, measured on Pi 0.87.1: a prompt submitted while Pi is busy is
	// queued as a steering or follow-up message and never reaches
	// `before_agent_start`. Pi raises `input` for it with `streamingBehavior`.
	test("input reports a prompt Pi queues because it is busy", () => {
		for (const streamingBehavior of ["steer", "followUp"]) {
			assert.deepEqual(
				piEventReport("input", { text: "also do this", source: "interactive", streamingBehavior }, "/w"),
				{ type: "prompt", detail: { cwd: "/w", prompt: "also do this" } },
				streamingBehavior,
			);
		}
		assert.equal(
			piEventReport(
				"input",
				{ text: "p".repeat(MAX_PROMPT_CHARS + 50), source: "extension", streamingBehavior: "followUp" },
				"/w",
			)?.detail.prompt?.length,
			MAX_PROMPT_CHARS,
		);
	});

	test("input leaves an idle submission to before_agent_start, so it is reported once", () => {
		assert.equal(piEventReport("input", { text: "go", source: "interactive" }, "/w"), null);
		assert.equal(
			piEventReport("input", { text: "go", source: "interactive", streamingBehavior: undefined }, "/w"),
			null,
		);
	});

	test("input with no usable text reports nothing", () => {
		assert.equal(piEventReport("input", { text: "  ", streamingBehavior: "steer" }, "/w"), null);
		assert.equal(piEventReport("input", { streamingBehavior: "steer" }, "/w"), null);
		assert.equal(piEventReport("input", undefined, "/w"), null);
	});

	test("a blank or missing prompt reports nothing (agent_start still reports the turn)", () => {
		assert.equal(piEventReport("before_agent_start", { prompt: "   " }, "/w"), null);
		assert.equal(piEventReport("before_agent_start", {}, "/w"), null);
		assert.equal(piEventReport("before_agent_start", undefined, "/w"), null);
	});

	test("tool_execution_start reports the tool and its detail", () => {
		assert.deepEqual(
			piEventReport("tool_execution_start", { toolCallId: "c1", toolName: "bash", args: { command: "ls -la" } }, "/w"),
			{ type: "tool-start", detail: { cwd: "/w", toolName: "bash", toolDetail: "ls -la" } },
		);
	});

	test("tool_execution_end reports the tool finishing, failed or not", () => {
		assert.deepEqual(
			piEventReport("tool_execution_end", { toolCallId: "c1", toolName: "bash", result: {}, isError: true }, "/w"),
			{ type: "tool-end", detail: { cwd: "/w", toolName: "bash" } },
		);
	});

	test("a missing cwd is simply left off", () => {
		assert.deepEqual(piEventReport("agent_settled", {}, undefined), { type: "finished", detail: {} });
	});

	test("unsubscribed events report nothing", () => {
		assert.equal(piEventReport("agent_end", {}, "/w"), null);
		assert.equal(piEventReport("tool_execution_update", { toolName: "bash" }, "/w"), null);
		assert.equal(piEventReport("tool_call", { toolName: "bash" }, "/w"), null);
	});

	test("every subscribed event yields a report whose argv the CLI accepts", () => {
		const payloads: Record<string, unknown> = {
			before_agent_start: { prompt: "go" },
			input: { text: "go", source: "interactive", streamingBehavior: "steer" },
			tool_execution_start: { toolName: "bash", args: { command: "ls" } },
			tool_execution_end: { toolName: "bash" },
		};
		for (const event of [...STATUS_EVENTS, ...DETAIL_EVENTS]) {
			const report = piEventReport(event, payloads[event] ?? {}, "/w");
			assert.notEqual(report, null, `${event} should report`);
			const argv = buildAgentEventArgv(report!.type, report!.detail);
			assert.ok((AGENT_EVENT_TYPES as readonly string[]).includes(argv[2]));
		}
	});
});

describe("issue #1385: which deck binary the extension shells", () => {
	test("uses the absolute path the spawning deck exported, verbatim", () => {
		assert.equal(DECK_EXE_ENV, "DOT_AGENT_DECK_EXE");
		assert.equal(
			resolveDeckBin({ DOT_AGENT_DECK_EXE: "/home/me/.local/bin/dot-agent-deck" }, "linux"),
			"/home/me/.local/bin/dot-agent-deck",
		);
		// argv exec, no shell: a path with spaces is passed unquoted.
		assert.equal(
			resolveDeckBin({ DOT_AGENT_DECK_EXE: "/opt/my tools/dot-agent-deck" }, "linux"),
			"/opt/my tools/dot-agent-deck",
		);
	});

	test("falls back to the bare name when an older deck sets nothing", () => {
		assert.equal(resolveDeckBin({}, "linux"), DECK_BIN);
		assert.equal(resolveDeckBin({ DOT_AGENT_DECK_EXE: "" }, "linux"), DECK_BIN);
		assert.equal(resolveDeckBin({ DOT_AGENT_DECK_EXE: "   " }, "linux"), DECK_BIN);
		assert.equal(DECK_BIN, "dot-agent-deck");
	});

	test("PRD #1497: the operator's DOT_AGENT_DECK_BIN wins over the deck's own path", () => {
		assert.equal(DECK_BIN_OVERRIDE_ENV, "DOT_AGENT_DECK_BIN");
		assert.equal(
			resolveDeckBin({
				DOT_AGENT_DECK_BIN: "/src/target/debug/dot-agent-deck",
				DOT_AGENT_DECK_EXE: "/opt/homebrew/bin/dot-agent-deck",
			}, "linux"),
			"/src/target/debug/dot-agent-deck",
		);
		assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: "/my build/dot-agent-deck" }, "linux"), "/my build/dot-agent-deck");
		// Empty or blank is unset, so the deck's own path (or the bare name) is used.
		assert.equal(
			resolveDeckBin({ DOT_AGENT_DECK_BIN: "", DOT_AGENT_DECK_EXE: "/opt/homebrew/bin/dot-agent-deck" }, "linux"),
			"/opt/homebrew/bin/dot-agent-deck",
		);
		assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: "  " }, "linux"), DECK_BIN);
	});

	test("PRD #1497 H2: a DOT_AGENT_DECK_BIN that is not absolute is ignored", () => {
		const exe = "/opt/homebrew/bin/dot-agent-deck";
		// A bare name would be looked up in Pi's PATH and a relative path
		// against its cwd, so each falls back exactly as if it were unset.
		for (const value of ["deck-hook", "./x", "target/debug/dot-agent-deck", " /abs/with-leading-space", "  "]) {
			assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: value, DOT_AGENT_DECK_EXE: exe }, "linux"), exe, value);
			assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: value }, "linux"), DECK_BIN, value);
		}
		assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: "/abs/deck", DOT_AGENT_DECK_EXE: exe }, "linux"), "/abs/deck");
	});

	test("PRD #1497 H2: absolute on Windows means drive-qualified or UNC", () => {
		const exe = "C:\\deck\\dot-agent-deck.exe";
		for (const value of ["C:\\build\\dot-agent-deck.exe", "d:/build/dot-agent-deck.exe", "\\\\server\\share\\deck.exe"]) {
			assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: value, DOT_AGENT_DECK_EXE: exe }, "win32"), value, value);
		}
		for (const value of ["deck.exe", ".\\deck.exe", "\\deck.exe", "C:deck.exe", ""]) {
			assert.equal(resolveDeckBin({ DOT_AGENT_DECK_BIN: value, DOT_AGENT_DECK_EXE: exe }, "win32"), exe, value);
		}
		assert.equal(isAbsoluteOverride("/abs", "linux"), true);
		assert.equal(isAbsoluteOverride("C:\\abs", "linux"), false);
	});

	test("failure messages name the binary actually shelled", () => {
		const bin = "/home/me/.local/bin/dot-agent-deck";
		const msg = execFailureMessage(["work-done", "--task", "x"], { code: 1, stderr: "nope" }, bin);
		assert.match(msg ?? "", /`\/home\/me\/\.local\/bin\/dot-agent-deck work-done --task x`/);
		const spawn = spawnFailureMessage(["get-seed"], new Error(`spawn ${bin} ENOENT`), bin);
		assert.doesNotMatch(spawn, /on PATH\?/, "a supplied path that is missing is not a PATH miss");
		assert.match(spawn, /still exist\?/);
	});
});

describe("row 8: exec error classification", () => {
	test("execFailureMessage returns null on success (exit 0)", () => {
		assert.equal(execFailureMessage(["delegate", "--to", "coder", "--task", "x"], { code: 0 }), null);
	});

	test("execFailureMessage reports the command, exit code, and stderr on failure", () => {
		const msg = execFailureMessage(["work-done", "--task", "x"], {
			code: 1,
			stderr: "Error: DOT_AGENT_DECK_PANE_ID environment variable not set.",
		});
		assert.match(msg ?? "", /`dot-agent-deck work-done --task x`/);
		assert.match(msg ?? "", /exit code 1/);
		assert.match(msg ?? "", /DOT_AGENT_DECK_PANE_ID/);
	});

	test("execFailureMessage falls back to stdout when stderr is empty", () => {
		const msg = execFailureMessage(["agent-event", "--type", "running"], {
			code: 2,
			stderr: "   ",
			stdout: "boom on stdout",
		});
		assert.match(msg ?? "", /boom on stdout/);
	});

	test("spawnFailureMessage adds a PATH hint for ENOENT", () => {
		const msg = spawnFailureMessage(["delegate", "--to", "coder", "--task", "x"], new Error("spawn dot-agent-deck ENOENT"));
		assert.match(msg, /on PATH\?/);
		assert.match(msg, new RegExp(DECK_BIN));
	});

	test("spawnFailureMessage handles non-ENOENT and non-Error causes", () => {
		assert.match(spawnFailureMessage(["work-done", "--task", "x"], new Error("EACCES")), /EACCES/);
		assert.doesNotMatch(spawnFailureMessage(["work-done", "--task", "x"], new Error("EACCES")), /on PATH\?/);
		assert.match(spawnFailureMessage(["work-done", "--task", "x"], "weird"), /weird/);
	});
});

// ---------------------------------------------------------------------------
// ROW 9 — event bus → state mapping
// ---------------------------------------------------------------------------

describe("row 9: Pi event → agent state mapping", () => {
	test("maps the four subscribed lifecycle events to canonical states", () => {
		// Parity with Claude/OpenCode/Codex: a turn ending (agent_settled) and the
		// pre-first-prompt state (session_start) are Idle (`finished`), NOT "Needs
		// Input". Pi exposes no permission/attention event, so it never reports
		// `waiting` — like a Claude agent that never hits a permission prompt.
		assert.equal(piEventToAgentState("session_start"), "finished");
		assert.equal(piEventToAgentState("agent_start"), "running");
		assert.equal(piEventToAgentState("agent_settled"), "finished");
		assert.equal(piEventToAgentState("session_shutdown"), "finished");
	});

	test("returns null for unmapped events so no agent-event is emitted", () => {
		// agent_end is intentionally unmapped (Pi may still auto-retry/compact).
		assert.equal(piEventToAgentState("agent_end"), null);
		assert.equal(piEventToAgentState("turn_start"), null);
		assert.equal(piEventToAgentState("turn_end"), null);
		assert.equal(piEventToAgentState("message_update"), null);
		assert.equal(piEventToAgentState("tool_call"), null);
		assert.equal(piEventToAgentState("model_select"), null);
		assert.equal(piEventToAgentState(""), null);
		assert.equal(piEventToAgentState("running"), null); // a state name, not an event name
	});

	test("every subscribed STATUS_EVENT maps to a canonical state", () => {
		for (const event of STATUS_EVENTS) {
			const state = piEventToAgentState(event);
			assert.notEqual(state, null, `${event} should map to a state`);
			assert.ok(isAgentState(state as string), `${event} → ${state} must be canonical`);
		}
	});

	test("mapped states only ever produce a canonical --type argv (no bogus type)", () => {
		for (const event of STATUS_EVENTS) {
			const state = piEventToAgentState(event);
			// Must not throw, and must yield an allowed --type.
			const argv = buildAgentEventArgv(state as string);
			assert.equal(argv[0], "agent-event");
			assert.equal(argv[1], "--type");
			assert.ok((AGENT_STATES as readonly string[]).includes(argv[2]));
		}
	});

	test("isAgentState accepts only the three canonical strings", () => {
		assert.deepEqual([...AGENT_STATES], ["running", "waiting", "finished"]);
		assert.ok(isAgentState("running"));
		assert.ok(!isAgentState("idle"));
		assert.ok(!isAgentState("RUNNING"));
	});
});

describe("issue #622: falling back for a CLI older than the extension", () => {
	test("a lifecycle report with detail falls back to the bare argv every CLI accepts", () => {
		assert.deepEqual(legacyAgentEventArgv({ type: "running", detail: { cwd: "/w" } }), [
			"agent-event",
			"--type",
			"running",
		]);
	});

	test("a lifecycle report that is already bare has nothing to fall back to", () => {
		assert.equal(legacyAgentEventArgv({ type: "finished", detail: {} }), null);
		assert.equal(legacyAgentEventArgv({ type: "finished", detail: { cwd: "  " } }), null);
	});

	test("a detail report has no older equivalent and is dropped", () => {
		assert.equal(legacyAgentEventArgv({ type: "prompt", detail: { prompt: "p" } }), null);
		assert.equal(legacyAgentEventArgv({ type: "tool-start", detail: { toolName: "bash" } }), null);
		assert.equal(legacyAgentEventArgv({ type: "tool-end", detail: {} }), null);
	});

	test("only the CLI's own unknown-flag refusal marks it as older", () => {
		// The released 0.45.1 CLI's exact refusal.
		const refusal =
			"error: unexpected argument '--cwd' found\n\nUsage: dot-agent-deck agent-event --type <TYPE>\n";
		assert.ok(isUnsupportedFlagFailure({ code: 2, stderr: refusal }));
		// Not a usage error, or not this one.
		assert.ok(!isUnsupportedFlagFailure({ code: 1, stderr: "Failed to send agent-event to daemon socket." }));
		assert.ok(!isUnsupportedFlagFailure({ code: 1, stderr: refusal }));
		assert.ok(!isUnsupportedFlagFailure({ code: 2, stderr: "error: invalid value 'x' for '--type <TYPE>'" }));
		assert.ok(!isUnsupportedFlagFailure({ code: 2 }));
		// The phrase appearing elsewhere (e.g. in a directory echoed back) is not a refusal.
		assert.ok(
			!isUnsupportedFlagFailure({
				code: 1,
				stderr: "Failed to send agent-event for /work/error: unexpected argument '--x'",
			}),
		);
	});
});

describe("report levels for decks of every age", () => {
	const prompt = { type: "prompt" as const, detail: { cwd: "/w", prompt: "go" } };
	const lifecycle = { type: "running" as const, detail: { cwd: "/w" } };

	test("each level sends what it names, and a detail report has no lifecycle form", () => {
		assert.deepEqual([...REPORT_LEVELS], ["detail", "lifecycle"]);
		assert.deepEqual(reportArgvAt(prompt, "detail"), ["agent-event", "--type", "prompt", "--detail-stdin"]);
		assert.equal(reportArgvAt(prompt, "lifecycle"), null);
		assert.deepEqual(reportArgvAt(lifecycle, "lifecycle"), ["agent-event", "--type", "running"]);
	});

	/**
	 * A fake deck CLI that knows only `known` flags and refuses the first
	 * other one exactly as clap does (exit 2, `error: unexpected argument …`).
	 * `down` makes every call fail the way an unreachable daemon does.
	 */
	function fakeCli(known: string[], options: { down?: boolean } = {}) {
		const calls: string[][] = [];
		const inputs: (string | undefined)[] = [];
		const run = async (argv: string[], _signal?: AbortSignal, input?: string) => {
			calls.push(argv);
			inputs.push(input);
			const unknown = argv.slice(3).find((arg) => !known.includes(arg.split("=")[0]));
			if (unknown !== undefined) {
				const flag = unknown.split("=")[0];
				throw new DeckExecError("refused", { code: 2, stderr: `error: unexpected argument '${flag}' found\n` });
			}
			if (options.down) {
				throw new DeckExecError("down", { code: 1, stderr: "Failed to send agent-event to daemon socket." });
			}
			return { code: 0, stdout: "", stderr: "" };
		};
		return { calls, inputs, run };
	}
	const DETAIL_FLAGS = ["--tool-name", "--detail-stdin"];

	test("a deck from #622 on gets every report with its detail, first time", async () => {
		const cli = fakeCli(DETAIL_FLAGS);
		const reporter = createReporter(cli.run);
		await reporter.send(prompt);
		assert.equal(reporter.level(), "detail");
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "prompt", "--detail-stdin"]);
		assert.deepEqual(JSON.parse(cli.inputs.at(-1)!), { cwd: "/w", prompt: "go" });
		await reporter.send(lifecycle);
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "running", "--detail-stdin"]);
		assert.equal(cli.calls.length, 2, "nothing was refused, so nothing was resent");
	});

	test("a deck from before #622 falls all the way to bare lifecycle reports", async () => {
		const cli = fakeCli([]);
		const reporter = createReporter(cli.run);
		await reporter.send(lifecycle);
		assert.deepEqual(cli.calls, [
			["agent-event", "--type", "running", "--detail-stdin"],
			["agent-event", "--type", "running"],
		]);
		await reporter.send(prompt);
		assert.equal(cli.calls.length, 2, "a prompt report has nothing to send to such a deck");
		await reporter.send({ type: "tool-start", detail: { toolName: "bash", toolDetail: "ls" } });
		assert.equal(reporter.level(), "lifecycle");
		await reporter.send(lifecycle);
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "running"]);
	});

	test("a deck that cannot read stdin detail loses it, and keeps the state and tool", async () => {
		// Every flag such a deck has, the ones that used to carry the detail included.
		const cli = fakeCli([
			"--cwd",
			"--prompt",
			"--tool-name",
			"--tool-detail",
			"--model",
			"--agent-session",
			"--interrupted",
		]);
		const reporter = createReporter(cli.run);
		const tool = {
			type: "tool-start" as const,
			detail: { cwd: "/SENTINEL-DIR", toolName: "bash", toolDetail: "SENTINEL-TOOL" },
			session: "abc-1",
			model: "some-model",
		};
		await reporter.send(tool);
		await reporter.send({ type: "prompt", detail: { cwd: "/SENTINEL-DIR", prompt: "SENTINEL-PROMPT" } });
		await reporter.send({ type: "running", detail: { cwd: "/SENTINEL-DIR" }, session: "abc-1" });
		const rest = ["--tool-name=bash", "--agent-session=abc-1", "--model=some-model"];
		assert.deepEqual(cli.calls, [
			["agent-event", "--type", "tool-start", "--tool-name=bash", "--detail-stdin", ...rest.slice(1)],
			["agent-event", "--type", "tool-start", ...rest],
			["agent-event", "--type", "running", "--agent-session=abc-1"],
		]);
		assert.ok(!cli.calls.flat().join(" ").includes("SENTINEL"));
		assert.equal(reporter.level(), "detail");
		assert.equal(reporter.sessions(), true);
	});

	test("a deck that predates --model drops it once and keeps the detail", async () => {
		const cli = fakeCli(DETAIL_FLAGS);
		const reporter = createReporter(cli.run);
		const report = { ...lifecycle, model: "claude-opus-4-1" };
		await reporter.send(report);
		assert.equal(reporter.level(), "detail");
		assert.deepEqual(cli.calls, [
			["agent-event", "--type", "running", "--detail-stdin", "--model=claude-opus-4-1"],
			["agent-event", "--type", "running", "--detail-stdin"],
		]);
		await reporter.send(report);
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "running", "--detail-stdin"]);
		assert.equal(cli.calls.length, 3, "the model is not tried again");
	});

	test("a transient failure keeps the level and retries a lifecycle report bare", async () => {
		const cli = fakeCli(DETAIL_FLAGS, { down: true });
		const reporter = createReporter(cli.run);
		await reporter.send(lifecycle);
		assert.equal(reporter.level(), "detail");
		assert.deepEqual(cli.calls, [
			["agent-event", "--type", "running", "--detail-stdin"],
			["agent-event", "--type", "running"],
		]);
		await reporter.send(prompt);
		assert.equal(cli.calls.length, 3, "a failed detail report is not retried");
	});

	test("a failure that is not a DeckExecError is treated as transient", async () => {
		const calls: string[][] = [];
		const reporter = createReporter(async (argv) => {
			calls.push(argv);
			throw new Error("spawn ENOENT");
		});
		await reporter.send(lifecycle);
		assert.equal(reporter.level(), "detail");
		assert.equal(calls.length, 2);
	});
});

describe("issue #2944: a turn the person interrupted reaches the deck as one", () => {
	const settled = { type: "finished" as const, detail: { cwd: "/w" }, interrupted: true };

	test("only the agent's own aborted reply counts", () => {
		const end = (message: unknown) => ({ type: "message_end", message });
		assert.equal(replyInterrupted(end({ role: "assistant", stopReason: "aborted" })), true);
		assert.equal(replyInterrupted(end({ role: "assistant", stopReason: "stop" })), false);
		assert.equal(replyInterrupted(end({ role: "assistant", stopReason: "error" })), false);
		assert.equal(replyInterrupted(end({ role: "toolResult", stopReason: "aborted" })), undefined);
		assert.equal(replyInterrupted(undefined), undefined);
	});

	test("Pi's own word on the settled run wins over its latest reply", () => {
		assert.equal(settledInterrupted({ type: "agent_settled", aborted: true }, false), true);
		assert.equal(settledInterrupted({ type: "agent_settled", aborted: false }, true), false);
		assert.equal(settledInterrupted({ type: "agent_settled" }, true), true, "an older Pi");
		assert.equal(settledInterrupted({ type: "agent_settled" }, false), false);
	});

	test("the flag goes on a turn's end and on nothing else", () => {
		assert.deepEqual(reportArgvAt(settled, "detail", false, true), [
			"agent-event",
			"--type",
			"finished",
			"--detail-stdin",
			"--interrupted",
		]);
		assert.deepEqual(reportArgvAt({ ...settled, type: "running" }, "detail", false, true), [
			"agent-event",
			"--type",
			"running",
			"--detail-stdin",
		]);
	});

	test("a deck that predates the flag still gets the turn's end, session id and all", async () => {
		const ID = "01a232be-71af-7657-adc2-22b8a848f425";
		const calls: string[][] = [];
		const reporter = createReporter(async (argv) => {
			calls.push(argv);
			if (argv.includes("--interrupted")) {
				throw new DeckExecError("refused", {
					code: 2,
					stderr: "error: unexpected argument '--interrupted' found\n",
				});
			}
		});
		await reporter.send({ ...settled, session: ID });
		await reporter.send({ ...settled, session: ID });
		const plain = ["agent-event", "--type", "finished", "--detail-stdin", `--agent-session=${ID}`];
		assert.deepEqual(calls, [[...plain, "--interrupted"], plain, plain]);
		assert.equal(reporter.sessions(), true);
		assert.equal(reporter.level(), "detail");
	});

	test("a retry after a passing failure still says the turn was interrupted", async () => {
		const calls: string[][] = [];
		const reporter = createReporter(async (argv) => {
			calls.push(argv);
			if (calls.length === 1) {
				throw new DeckExecError("busy", { code: 1, stderr: "error: socket busy\n" });
			}
		});
		await reporter.send(settled);
		assert.deepEqual(calls[1], ["agent-event", "--type", "finished", "--interrupted"]);
	});
});

describe("issue #2495: Pi's own session id reaches the deck", () => {
	const ID = "01a232be-71af-7657-adc2-22b8a848f425";
	const DETAIL = ["--tool-name", "--detail-stdin"];
	function cliKnowing(known: string[]) {
		const calls: string[][] = [];
		const run = async (argv: string[]) => {
			calls.push(argv);
			const unknown = argv.slice(3).find((arg) => !known.includes(arg.split("=")[0]));
			if (unknown !== undefined) {
				throw new DeckExecError("refused", {
					code: 2,
					stderr: `error: unexpected argument '${unknown.split("=")[0]}' found\n`,
				});
			}
			return { code: 0, stdout: "", stderr: "" };
		};
		return { calls, run };
	}
	const started = { type: "finished" as const, detail: { cwd: "/w" }, session: ID };

	test("a current deck gets the session id on every report that carries one", async () => {
		const cli = cliKnowing([...DETAIL, AGENT_SESSION_FLAG]);
		const reporter = createReporter(cli.run);
		await reporter.send(started);
		assert.deepEqual(cli.calls, [["agent-event", "--type", "finished", "--detail-stdin", `--agent-session=${ID}`]]);
		assert.equal(reporter.sessions(), true);
		await reporter.send({ type: "running", detail: { cwd: "/w" } });
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "running", "--detail-stdin"], "none to send, none sent");
	});

	test("a deck that predates the flag drops the session id once and keeps the detail", async () => {
		const cli = cliKnowing(DETAIL);
		const reporter = createReporter(cli.run);
		await reporter.send(started);
		assert.deepEqual(cli.calls, [
			["agent-event", "--type", "finished", "--detail-stdin", `--agent-session=${ID}`],
			["agent-event", "--type", "finished", "--detail-stdin"],
		]);
		assert.equal(reporter.sessions(), false);
		assert.equal(reporter.level(), "detail");
		await reporter.send(started);
		assert.equal(cli.calls.length, 3, "no later report is spent on the session id");
		assert.deepEqual(cli.calls.at(-1), ["agent-event", "--type", "finished", "--detail-stdin"]);
	});

	test("an id the deck would not accept is not sent", () => {
		assert.equal(agentSessionId(ID), ID);
		for (const bad of ["", "a b", "x;rm", "-".repeat(129), 7, undefined, null]) {
			assert.equal(agentSessionId(bad), undefined, String(bad));
		}
		assert.deepEqual(buildAgentEventArgv("running", { cwd: "/w" }, "a b"), [
			"agent-event",
			"--type",
			"running",
			"--detail-stdin",
		]);
	});

	test("the id is read from the session manager, saved or not, and a context that cannot say gives none", () => {
		assert.equal(sessionIdOf({ sessionManager: { getSessionId: () => ID } }), ID);
		assert.equal(
			sessionIdOf({ sessionManager: { getSessionId: () => ID, getSessionFile: () => undefined } }),
			ID,
			"an unsaved session still moves the deck off the one before it",
		);
		assert.equal(sessionIdOf({ sessionManager: {} }), undefined);
		assert.equal(sessionIdOf(undefined), undefined);
		assert.equal(
			sessionIdOf({
				sessionManager: {
					getSessionId: () => {
						throw new Error("stale context");
					},
				},
			}),
			undefined,
		);
	});

	test("a failure that is not a refused flag keeps the session id on the bare retry", async () => {
		const calls: string[][] = [];
		const reporter = createReporter(async (argv) => {
			calls.push(argv);
			if (calls.length === 1) {
				throw new DeckExecError("down", { code: 1, stderr: "Failed to send agent-event to daemon socket." });
			}
			return { code: 0, stdout: "", stderr: "" };
		});
		await reporter.send(started);
		assert.deepEqual(calls, [
			["agent-event", "--type", "finished", "--detail-stdin", `--agent-session=${ID}`],
			["agent-event", "--type", "finished", `--agent-session=${ID}`],
		]);
		assert.equal(reporter.sessions(), true);
	});
});

describe("issue #622: reports reach the deck in the order Pi emitted them", () => {
	const delay = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

	test("a slow earlier report finishes before a fast later one starts", async () => {
		const inOrder = createSerialQueue();
		const log: string[] = [];
		const first = inOrder(async () => {
			log.push("agent_start:begin");
			await delay(30); // e.g. a failed detailed report plus its bare retry
			log.push("agent_start:end");
		});
		const second = inOrder(async () => {
			log.push("agent_settled:begin");
			log.push("agent_settled:end");
		});
		await Promise.all([first, second]);
		assert.deepEqual(log, ["agent_start:begin", "agent_start:end", "agent_settled:begin", "agent_settled:end"]);
	});

	test("a failed report does not stop the ones after it", async () => {
		const inOrder = createSerialQueue();
		const failed = inOrder(async () => {
			throw new Error("daemon down");
		});
		await assert.rejects(failed, /daemon down/);
		assert.equal(await inOrder(async () => "next"), "next");
	});
});

describe("hand-over attempt line (PRD #1666)", () => {
	test("names the attempt on a first line that comes off whole, and nothing else reads as one", () => {
		const text = "[dot-agent-deck message m-1 from the orchestrator]\nWork.\n[end of dot-agent-deck message m-1]";
		assert.deepEqual(untagHandOver(tagHandOver("k3x9.12", text)), { attempt: "k3x9.12", text });
		for (const plain of [text, "[dot-agent-deck hand-over k3x9.12] no newline", "[dot-agent-deck hand-over not an attempt]\nx", "[dot-agent-deck hand-over k3x9]\nx", undefined, 7]) {
			assert.equal(untagHandOver(plain), undefined, `${String(plain)} names no attempt`);
		}
	});
});

describe("modelIdOf", () => {
	const of = (id: unknown) => modelIdOf({ model: { id } });

	test("an id argv cannot carry is made safe to send", () => {
		assert.equal(of("claude-opus-4-1"), "claude-opus-4-1");
		assert.equal(of("a\0b"), "ab");
		assert.equal(of("\0"), undefined);
		assert.equal(of("x".repeat(100_000)), "x".repeat(MAX_MODEL_CHARS));
		const emoji = "\u{1F600}";
		assert.equal(of(emoji.repeat(MAX_MODEL_CHARS + 1)), emoji.repeat(MAX_MODEL_CHARS));
	});
});

describe("a directory longer than the cap", () => {
	test("is left out rather than cut, and the other detail still goes", () => {
		const longest = `/${"d".repeat(3999)}`;
		assert.deepEqual(JSON.parse(agentEventInput({ cwd: longest })!), { cwd: longest });
		assert.equal(agentEventInput({ cwd: `${longest}d` }), undefined);
		assert.deepEqual(JSON.parse(agentEventInput({ cwd: `${longest}d`, prompt: "p" })!), { prompt: "p" });
	});
});

// The extension's own spawn of the deck CLI (`index.ts`), against shell scripts
// standing in for it. Pi resolves typebox from its own runtime; loading the
// module needs no more.
const hooks = registerHooks({
	resolve(specifier, context, nextResolve) {
		if (specifier === "typebox") {
			return { url: "data:text/javascript,export const Type = new Proxy({}, {get:()=> (...args)=>({args})});", shortCircuit: true };
		}
		return nextResolve(specifier, context);
	},
});
const { execWithInput } = await import("../src/index.ts");
hooks.deregister();

const execDir = mkdtempSync(join(tmpdir(), "dad-exec-"));
after(() => rmSync(execDir, { recursive: true, force: true }));

function script(name: string, body: string): string {
	const path = join(execDir, name);
	writeFileSync(path, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
	return path;
}

async function until(path: string): Promise<void> {
	for (let i = 0; i < 1000 && !existsSync(path); i++) {
		await sleep(10);
	}
	assert.ok(existsSync(path), `${path} was not written`);
}

describe("execWithInput", { skip: process.platform === "win32" }, () => {
	test("an abort stops the CLI and reports it killed", async () => {
		const bin = script("waits", "exec sleep 30");
		const abort = new AbortController();
		const run = execWithInput([], "{}", abort.signal, undefined, bin);
		abort.abort();
		const outcome = await run;
		assert.equal(outcome.killed, true);
		assert.notEqual(outcome.code, 0);
	});

	test("a CLI that ignores SIGTERM is killed", async () => {
		const ready = join(execDir, "ready");
		const bin = script("stubborn", `trap '' TERM\n: > '${ready}'\nexec sleep 30`);
		const abort = new AbortController();
		const run = execWithInput([], "{}", abort.signal, undefined, bin);
		await until(ready);
		const started = Date.now();
		abort.abort();
		const outcome = await run;
		assert.equal(outcome.killed, true);
		assert.ok(Date.now() - started < 25_000, "the forced kill, not the sleep's end");
	});

	test("a CLI that cannot be spawned rejects", async () => {
		await assert.rejects(execWithInput([], "{}", undefined, undefined, join(execDir, "absent")), { code: "ENOENT" });
	});

	test("pipes a descendant keeps open are closed", async () => {
		const seen = join(execDir, "seen");
		const bin = script(
			"leaves-a-child",
			// The probe writes from a subshell of its own: macOS's /bin/sh keeps
			// the bytes of a failed `echo` buffered and writes them out with the
			// next one, which would put them in the result file.
			`trap '' PIPE\n(sleep 3; if (echo late) 2>/dev/null; then held=open; else held=closed; fi; echo $held > '${seen}.part'; mv '${seen}.part' '${seen}') &\nexit 0`,
		);
		const outcome = await execWithInput([], "{}", undefined, undefined, bin);
		assert.equal(outcome.code, 0);
		await until(seen);
		assert.equal(readFileSync(seen, "utf8").trim(), "closed");
	});
});
