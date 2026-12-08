import type { Messages } from "./i18n";

export type ToolCategory = "terminal" | "read" | "edit" | "write" | "search" | "web" | "other";

export interface UnwrappedToolOutput {
  body: string;
  statusHint: "ok" | "error" | null;
  notices: string[];
}

export interface ParsedExecOutput {
  exitCode: number | null;
  stdout: string;
  stderr: string;
  rawFallback: string;
}

export function safeParseJsonObject(raw: string): Record<string, unknown> | null {
  if (!raw || !raw.trim()) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // ignore partial or non-JSON arguments
  }
  return null;
}

/**
 * Unwrap `<tool_output name="..." status="ok|error">...</tool_output>` and any
 * trailing `<system-reminder>...</system-reminder>` blocks from persisted messages.
 */
export function unwrapToolOutput(raw: string): UnwrappedToolOutput {
  if (!raw) {
    return { body: "", statusHint: null, notices: [] };
  }

  const notices: string[] = [];
  const withoutReminders = raw.replace(
    /<system-reminder>\s*([\s\S]*?)\s*<\/system-reminder>/g,
    (_, inner: string) => {
      const cleaned = inner.replaceAll("&lt;", "<").trim();
      if (cleaned) notices.push(cleaned);
      return "";
    },
  );

  const match = withoutReminders.match(
    /<tool_output\b[^>]*status="(ok|error)"[^>]*>\s*([\s\S]*?)\s*<\/tool_output>/,
  );
  if (match) {
    const statusHint = match[1] === "error" ? "error" : "ok";
    const body = match[2].replaceAll("&lt;", "<").trim();
    return { body, statusHint, notices };
  }

  return {
    body: withoutReminders.replaceAll("&lt;", "<").trim(),
    statusHint: null,
    notices,
  };
}

/** Parse `exec_command` plain-text output produced by `feilian-tools`. */
export function parseExecOutput(body: string): ParsedExecOutput {
  const match = body.match(/^exit_code:\s*(-?\d+)\r?\nstdout:\r?\n([\s\S]*?)\r?\nstderr:\r?\n([\s\S]*)$/);
  if (!match) {
    const codeOnly = body.match(/^exit_code:\s*(-?\d+)/);
    return {
      exitCode: codeOnly ? Number(codeOnly[1]) : null,
      stdout: "",
      stderr: "",
      rawFallback: body,
    };
  }
  return {
    exitCode: Number(match[1]),
    stdout: match[2].trimEnd(),
    stderr: match[3].trimEnd(),
    rawFallback: body,
  };
}

export function classifyTool(name: string): ToolCategory {
  switch (name) {
    case "exec_command":
      return "terminal";
    case "read_file":
    case "skill_view":
    case "skills_list":
      return "read";
    case "edit_file":
      return "edit";
    case "write_file":
    case "skill_manage":
    case "memory":
      return "write";
    case "search_files":
    case "session_search":
      return "search";
    case "web_search":
    case "web_fetch":
      return "web";
    default:
      return "other";
  }
}

export function toolVerbLabel(name: string, t: Messages): string {
  return t.tools.verbs[name] ?? name;
}

function asString(args: Record<string, unknown> | null, key: string): string | null {
  if (!args) return null;
  const val = args[key];
  return typeof val === "string" && val.trim() !== "" ? val.trim() : null;
}

function asNumber(args: Record<string, unknown> | null, key: string): number | null {
  if (!args) return null;
  const val = args[key];
  return typeof val === "number" && Number.isFinite(val) ? val : null;
}

/** Compact one-line summary shown next to the tool label on collapsed rows. */
export function summarizeToolCall(
  name: string,
  args: Record<string, unknown> | null,
  rawArgs: string,
): string {
  if (name === "exec_command") {
    const cmd = asString(args, "command");
    if (cmd) {
      const singleLine = cmd.replace(/\s+/g, " ").trim();
      return `$ ${singleLine}`;
    }
  }
  if (name === "read_file" || name === "edit_file" || name === "write_file") {
    const path = asString(args, "file_path");
    if (path) {
      const offset = asNumber(args, "offset");
      const limit = asNumber(args, "limit");
      if (offset !== null && limit !== null) {
        return `${path} (${offset}..${offset + limit - 1})`;
      }
      if (offset !== null) return `${path}:${offset}`;
      return path;
    }
  }
  if (name === "search_files") {
    const pattern = asString(args, "pattern");
    const glob = asString(args, "glob");
    const path = asString(args, "path");
    const parts = [pattern, glob, path].filter(Boolean);
    if (parts.length > 0) return parts.join(" · ");
  }
  if (name === "web_search" || name === "session_search") {
    const query = asString(args, "query");
    if (query) return query;
  }
  if (name === "web_fetch") {
    const url = asString(args, "url");
    if (url) return url;
  }
  if (name === "memory") {
    const action = asString(args, "action") ?? asString(args, "scope");
    const key = asString(args, "key");
    if (action && key) return `${action} · ${key}`;
    if (key) return key;
  }
  if (name === "skill_view" || name === "skill_manage") {
    const skillName = asString(args, "name");
    const action = asString(args, "action");
    if (action && skillName) return `${skillName} (${action})`;
    if (skillName) return skillName;
  }
  if (name === "delegate_task") {
    const agent = asString(args, "agent_type") ?? asString(args, "role");
    const desc = asString(args, "description") ?? asString(args, "prompt");
    if (agent && desc) return `[${agent}] ${desc}`;
    if (desc) return desc;
  }
  if (name === "update_plan" && args && Array.isArray(args.steps)) {
    return `${args.steps.length} step(s)`;
  }
  const cleanRaw = rawArgs.replace(/\s+/g, " ").trim();
  return cleanRaw && cleanRaw !== "{}" ? cleanRaw.slice(0, 120) : "";
}

export function formatPrettyArgs(args: Record<string, unknown> | null, rawArgs: string): string {
  if (args) {
    try {
      return JSON.stringify(args, null, 2);
    } catch {
      return rawArgs;
    }
  }
  return rawArgs;
}

export function diffLineStats(oldStr: string, newStr: string): { added: number; removed: number } {
  const removed = oldStr ? oldStr.split("\n").length : 0;
  const added = newStr ? newStr.split("\n").length : 0;
  return { added, removed };
}
