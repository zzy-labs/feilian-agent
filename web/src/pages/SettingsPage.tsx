import { useEffect, useState } from "react";
import type { WebSettingsUpdate, WebSettingsView } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface SettingsPageProps {
  client: FeilianWsClient;
}

export function SettingsPage({ client }: SettingsPageProps) {
  const [view, setView] = useState<WebSettingsView | null>(null);
  const [provider, setProvider] = useState("deepseek");
  const [baseUrl, setBaseUrl] = useState("");
  const [model, setModel] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [approvalMode, setApprovalMode] = useState("auto");
  const [reviewEnabled, setReviewEnabled] = useState(true);
  const [reviewModel, setReviewModel] = useState("");
  const [compactMessages, setCompactMessages] = useState(40);
  const [compactPercent, setCompactPercent] = useState(50);
  const [maxSteps, setMaxSteps] = useState(100);
  const [persona, setPersona] = useState("");
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  function hydrate(s: WebSettingsView) {
    setView(s);
    setProvider(s.provider);
    setBaseUrl(s.base_url);
    setModel(s.model);
    setApiKey("");
    setApprovalMode(s.approval_mode);
    setReviewEnabled(s.review_enabled);
    setReviewModel(s.review_model);
    setCompactMessages(s.compact_trigger_messages);
    setCompactPercent(s.compact_trigger_percent);
    setMaxSteps(s.max_steps);
    setPersona(s.persona ?? "");
  }

  useEffect(() => {
    let active = true;
    void client
      .getSettings()
      .then((s) => {
        if (active) hydrate(s);
      })
      .catch((err) => {
        if (active) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      active = false;
    };
  }, [client]);

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    setSaving(true);
    setNotice(null);
    setError(null);
    const update: WebSettingsUpdate = {
      provider: provider.trim(),
      base_url: baseUrl.trim(),
      model: model.trim(),
      approval_mode: approvalMode,
      review_enabled: reviewEnabled,
      review_model: reviewModel.trim(),
      compact_trigger_messages: Number(compactMessages),
      compact_trigger_percent: Number(compactPercent),
      max_steps: Number(maxSteps),
      persona,
    };
    if (apiKey.trim()) {
      update.api_key = apiKey.trim();
    }
    try {
      const updated = await client.updateSettings(update);
      hydrate(updated);
      setNotice("Settings saved. Provider keys and parameters apply immediately on the next turn.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div>
      <section className="app-hero">
        <div>
          <p className="eyebrow">Daemon configuration</p>
          <h1>Settings.</h1>
          <p className="app-hero__lede">
            Persisted through the daemon RPC contract into <code>config.toml</code> and OS keyring /{" "}
            <code>secrets.env</code>. API keys are write-only.
          </p>
        </div>
        {view && <span className="role-badge">profile · {view.profile_name}</span>}
      </section>

      {notice && <div className="banner banner--ok">{notice}</div>}
      {error && <div className="banner banner--err">{error}</div>}

      <form onSubmit={(e) => void handleSave(e)} className="grid-2">
        <section className="panel form-stack">
          <div className="panel__head">
            <div>
              <p className="eyebrow">Model & Credentials</p>
              <h2>Provider</h2>
            </div>
            {view && <span className="role-badge">{view.wire}</span>}
          </div>

          <label className="field">
            <span>Provider</span>
            <select value={provider} onChange={(e) => setProvider(e.target.value)}>
              <option value="deepseek">DeepSeek</option>
              <option value="openai">OpenAI (Responses)</option>
              <option value="anthropic">Anthropic (Messages)</option>
              <option value="openrouter">OpenRouter</option>
            </select>
          </label>

          <label className="field">
            <span>Base URL</span>
            <input
              type="url"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="https://api.deepseek.com/v1"
              required
            />
          </label>

          <label className="field">
            <span>Default Model</span>
            <input
              type="text"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              placeholder="deepseek-chat"
              required
            />
          </label>

          <label className="field">
            <span>API Key ({view?.api_key_env ?? "FEILIAN_API_KEY"})</span>
            <input
              type="password"
              value={apiKey}
              autoComplete="new-password"
              onChange={(e) => setApiKey(e.target.value)}
              placeholder={
                view?.api_key_present
                  ? `Saved (••••${view.api_key_last4 ?? ""}) — leave blank to keep`
                  : "Paste new API key"
              }
            />
            <small>Write-only: stored secrets are never sent back to the browser.</small>
          </label>
        </section>

        <section className="panel form-stack">
          <div className="panel__head">
            <div>
              <p className="eyebrow">Safety & Context</p>
              <h2>Approvals & Compaction</h2>
            </div>
          </div>

          <label className="field">
            <span>Default Approval Mode</span>
            <select value={approvalMode} onChange={(e) => setApprovalMode(e.target.value)}>
              <option value="auto">auto (sandboxed auto, review risky)</option>
              <option value="default">default (interactive confirm)</option>
              <option value="dont_ask">dont_ask (non-interactive reject)</option>
              <option value="bypass">bypass (allow without prompt)</option>
            </select>
          </label>

          <div className="field-row">
            <label className="field">
              <span>Auto Reviewer</span>
              <select
                value={reviewEnabled ? "on" : "off"}
                onChange={(e) => setReviewEnabled(e.target.value === "on")}
              >
                <option value="on">Enabled</option>
                <option value="off">Disabled</option>
              </select>
            </label>
            <label className="field">
              <span>Review Model</span>
              <input
                type="text"
                value={reviewModel}
                onChange={(e) => setReviewModel(e.target.value)}
              />
            </label>
          </div>

          <div className="field-row">
            <label className="field">
              <span>Compaction Trigger Messages</span>
              <input
                type="number"
                min={4}
                max={500}
                value={compactMessages}
                onChange={(e) => setCompactMessages(Number(e.target.value))}
              />
            </label>
            <label className="field">
              <span>Compaction Context %</span>
              <input
                type="number"
                min={10}
                max={95}
                value={compactPercent}
                onChange={(e) => setCompactPercent(Number(e.target.value))}
              />
            </label>
          </div>

          <label className="field">
            <span>Max Steps Per Turn</span>
            <input
              type="number"
              min={1}
              max={200}
              value={maxSteps}
              onChange={(e) => setMaxSteps(Number(e.target.value))}
            />
          </label>

          <label className="field">
            <span>Persona (`persona.md`, optional, max 4000 chars)</span>
            <textarea
              rows={3}
              value={persona}
              onChange={(e) => setPersona(e.target.value)}
              placeholder="Custom tone or instructions shared across sessions..."
            />
          </label>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
            <button type="submit" className="btn btn--primary" disabled={saving}>
              {saving ? "Saving…" : "Save settings →"}
            </button>
          </div>
        </section>
      </form>
    </div>
  );
}
