import { useState } from "react";
import type { Messages } from "../i18n";
import {
  classifyTool,
  diffLineStats,
  formatPrettyArgs,
  parseExecOutput,
  summarizeToolCall,
  toolVerbLabel,
} from "../toolPresentation";
import type { ToolCallEntry } from "../types";
import {
  IconAlert,
  IconCheck,
  IconChevron,
  IconCopy,
  IconEdit,
  IconFile,
  IconGlobe,
  IconSearch,
  IconTerminal,
} from "./Icons";

interface ToolCallCardProps {
  tool: ToolCallEntry;
  defaultOpen?: boolean;
  t: Messages;
}

function ToolGlyph({ name }: { name: string }) {
  const cat = classifyTool(name);
  switch (cat) {
    case "terminal":
      return <IconTerminal size={14} />;
    case "read":
      return <IconFile size={14} />;
    case "edit":
      return <IconEdit size={14} />;
    case "write":
      return <IconEdit size={14} />;
    case "search":
      return <IconSearch size={14} />;
    case "web":
      return <IconGlobe size={14} />;
    default:
      return <IconTerminal size={14} />;
  }
}

export function ToolCallCard({ tool, defaultOpen = false, t }: ToolCallCardProps) {
  const [open, setOpen] = useState(defaultOpen);
  const [copied, setCopied] = useState(false);

  const isExec = tool.name === "exec_command";
  const isEdit = tool.name === "edit_file";
  const commandText =
    isExec && tool.args && typeof tool.args.command === "string" ? tool.args.command : null;
  const oldString =
    isEdit && tool.args && typeof tool.args.old_string === "string" ? tool.args.old_string : null;
  const newString =
    isEdit && tool.args && typeof tool.args.new_string === "string" ? tool.args.new_string : null;

  const execParsed =
    isExec && tool.output !== undefined ? parseExecOutput(tool.output) : null;
  const exitFailed = execParsed?.exitCode !== null && execParsed?.exitCode !== undefined && execParsed.exitCode !== 0;
  const effectiveStatus = tool.status === "ok" && exitFailed ? "err" : tool.status;

  const summary = summarizeToolCall(tool.name, tool.args, tool.argumentsRaw);
  const verb = toolVerbLabel(tool.name, t);
  const editStats =
    oldString !== null && newString !== null ? diffLineStats(oldString, newString) : null;

  const hasBody =
    Boolean(commandText) ||
    Boolean(oldString !== null && newString !== null) ||
    Boolean(tool.output !== undefined && tool.output.trim() !== "") ||
    (tool.argumentsRaw.trim() !== "" && tool.argumentsRaw.trim() !== "{}") ||
    Boolean(tool.notices && tool.notices.length > 0);

  async function handleCopy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch {
      // ignore clipboard restrictions
    }
  }

  return (
    <div className={`tool-card tool-card--${effectiveStatus}`}>
      <button
        type="button"
        className="tool-card__row"
        aria-expanded={open}
        disabled={!hasBody}
        onClick={() => hasBody && setOpen((v) => !v)}
      >
        <span className={`tool-card__state tool-card__state--${effectiveStatus}`}>
          {effectiveStatus === "running" ? (
            <span className="spinner-dot" />
          ) : effectiveStatus === "err" ? (
            <IconAlert size={14} />
          ) : (
            <IconCheck size={14} />
          )}
        </span>

        <span className="tool-card__icon">
          <ToolGlyph name={tool.name} />
        </span>

        <span className="tool-card__verb">{verb}</span>

        {summary && <span className="tool-card__summary mono">{summary}</span>}

        <span className="tool-card__badges">
          {editStats && (
            <span className="diff-stat mono">
              <span className="diff-stat--add">+{editStats.added}</span>{" "}
              <span className="diff-stat--del">-{editStats.removed}</span>
            </span>
          )}
          {execParsed && execParsed.exitCode !== null && (
            <span
              className={`exit-pill mono ${
                execParsed.exitCode === 0 ? "exit-pill--ok" : "exit-pill--err"
              }`}
            >
              {t.tools.exitBadge(execParsed.exitCode)}
            </span>
          )}
          {effectiveStatus === "running" && (
            <span className="exit-pill exit-pill--run">{t.tools.running}</span>
          )}
          {hasBody && (
            <span className={`tool-card__chevron ${open ? "is-open" : ""}`}>
              <IconChevron size={14} />
            </span>
          )}
        </span>
      </button>

      {open && hasBody && (
        <div className="tool-card__body">
          {isExec && (
            <div className="term-block">
              <div className="term-block__bar">
                <span className="term-block__label mono">{t.tools.commandLabel}</span>
                {commandText && (
                  <button
                    type="button"
                    className="btn-inline"
                    onClick={() => void handleCopy(commandText)}
                  >
                    <IconCopy size={12} />
                    <span>{copied ? t.tools.copied : t.tools.copy}</span>
                  </button>
                )}
              </div>
              {commandText && <pre className="term-block__cmd mono">$ {commandText}</pre>}
              {execParsed ? (
                <div className="term-block__out">
                  {execParsed.stdout && (
                    <pre className="term-block__pre mono">{execParsed.stdout}</pre>
                  )}
                  {execParsed.stderr && (
                    <pre className="term-block__pre term-block__pre--err mono">
                      {execParsed.stderr}
                    </pre>
                  )}
                  {!execParsed.stdout && !execParsed.stderr && (
                    <div className="term-block__empty">
                      {execParsed.rawFallback && execParsed.exitCode === null
                        ? execParsed.rawFallback
                        : t.tools.noOutput}
                    </div>
                  )}
                </div>
              ) : (
                tool.status === "running" && (
                  <div className="term-block__empty">{t.tools.running}…</div>
                )
              )}
            </div>
          )}

          {isEdit && oldString !== null && newString !== null && (
            <div className="io-grid">
              <div className="io-row io-row--del">
                <span className="io-row__label mono">{t.tools.beforeLabel}</span>
                <pre className="io-row__pre mono">{oldString || " "}</pre>
              </div>
              <div className="io-row io-row--add">
                <span className="io-row__label mono">{t.tools.afterLabel}</span>
                <pre className="io-row__pre mono">{newString || " "}</pre>
              </div>
              {tool.output && (
                <div className="io-row">
                  <span className="io-row__label mono">{t.tools.outputLabel}</span>
                  <pre className="io-row__pre mono">{tool.output}</pre>
                </div>
              )}
            </div>
          )}

          {!isExec && !(isEdit && oldString !== null && newString !== null) && (
            <div className="io-grid">
              {tool.argumentsRaw.trim() !== "" && tool.argumentsRaw.trim() !== "{}" && (
                <div className="io-row">
                  <span className="io-row__label mono">{t.tools.inputLabel}</span>
                  <pre className="io-row__pre mono">
                    {formatPrettyArgs(tool.args, tool.argumentsRaw)}
                  </pre>
                </div>
              )}
              {tool.output !== undefined && (
                <div className="io-row">
                  <span className="io-row__label mono">{t.tools.outputLabel}</span>
                  <pre
                    className={`io-row__pre mono ${
                      effectiveStatus === "err" ? "io-row__pre--err" : ""
                    }`}
                  >
                    {tool.output.trim() !== "" ? tool.output : t.tools.noOutput}
                  </pre>
                </div>
              )}
            </div>
          )}

          {tool.notices && tool.notices.length > 0 && (
            <div className="tool-card__notices">
              <span className="mono">{t.tools.noticesLabel}:</span>{" "}
              {tool.notices.join(" · ")}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

interface ToolTraceGroupProps {
  tools: ToolCallEntry[];
  isLastAssistant: boolean;
  t: Messages;
}

export function ToolTraceGroup({ tools, isLastAssistant, t }: ToolTraceGroupProps) {
  const [groupOpenKey, setGroupOpenKey] = useState<"default" | "all" | "none">("default");

  if (tools.length === 0) return null;

  return (
    <div className="tool-trace">
      {tools.length > 1 && (
        <div className="tool-trace__head">
          <span className="tool-trace__count mono">{t.tools.callsHeading(tools.length)}</span>
          <button
            type="button"
            className="btn-inline"
            onClick={() =>
              setGroupOpenKey((k) => (k === "all" ? "none" : "all"))
            }
          >
            {groupOpenKey === "all" ? t.tools.collapseAll : t.tools.expandAll}
          </button>
        </div>
      )}

      <div className="tool-trace__list">
        {tools.map((tool) => {
          const autoOpen =
            groupOpenKey === "all"
              ? true
              : groupOpenKey === "none"
                ? false
                : tool.status === "running" ||
                  tool.status === "err" ||
                  (isLastAssistant && tool.name === "exec_command");
          return (
            <ToolCallCard
              key={`${tool.id}:${groupOpenKey}`}
              tool={tool}
              defaultOpen={autoOpen}
              t={t}
            />
          );
        })}
      </div>
    </div>
  );
}
