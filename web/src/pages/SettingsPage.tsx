import { useEffect, useState } from "react";
import type { Messages } from "../i18n";
import type { WebSettingsUpdate, WebSettingsView } from "../types";
import type { FeilianWsClient } from "../wsClient";

interface SettingsPageProps {
  client: FeilianWsClient;
  t: Messages;
  onBackToChat: () => void;
}

export function SettingsPage({ client, t, onBackToChat }: SettingsPageProps) {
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
      setNotice(t.settings.savedNotice);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="stage-scroll">
      <div className="stage-scroll__inner">
        <section className="app-hero">
          <div>
            <p className="eyebrow">{t.settings.eyebrow}</p>
            <h1>{t.settings.title}</h1>
            <p className="app-hero__lede">{t.settings.lede}</p>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            {view && <span className="role-badge">profile · {view.profile_name}</span>}
            <button type="button" className="btn btn--pill" onClick={onBackToChat}>
              ← {t.settings.backToChat}
            </button>
          </div>
        </section>

        {notice && <div className="banner banner--ok">{notice}</div>}
        {error && <div className="banner banner--err">{error}</div>}

        <form onSubmit={(e) => void handleSave(e)} className="grid-2">
          <section className="panel form-stack">
            <div className="panel__head">
              <div>
                <p className="eyebrow">{t.settings.modelSectionEyebrow}</p>
                <h2>{t.settings.modelSectionTitle}</h2>
              </div>
              {view && <span className="role-badge">{view.wire}</span>}
            </div>

            <label className="field">
              <span>{t.settings.provider}</span>
              <select value={provider} onChange={(e) => setProvider(e.target.value)}>
                <option value="deepseek">DeepSeek</option>
                <option value="openai">OpenAI (Responses)</option>
                <option value="anthropic">Anthropic (Messages)</option>
                <option value="openrouter">OpenRouter</option>
              </select>
            </label>

            <label className="field">
              <span>{t.settings.baseUrl}</span>
              <input
                type="url"
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                placeholder="https://api.deepseek.com/v1"
                required
              />
            </label>

            <label className="field">
              <span>{t.settings.defaultModel}</span>
              <input
                type="text"
                value={model}
                onChange={(e) => setModel(e.target.value)}
                placeholder="deepseek-chat"
                required
              />
            </label>

            <label className="field">
              <span>{t.settings.apiKeyLabel(view?.api_key_env ?? "FEILIAN_API_KEY")}</span>
              <input
                type="password"
                value={apiKey}
                autoComplete="new-password"
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={
                  view?.api_key_present
                    ? t.settings.apiKeySavedPlaceholder(view.api_key_last4 ?? "")
                    : t.settings.apiKeyEmptyPlaceholder
                }
              />
              <small>{t.settings.apiKeyHelp}</small>
            </label>
          </section>

          <section className="panel form-stack">
            <div className="panel__head">
              <div>
                <p className="eyebrow">{t.settings.safetySectionEyebrow}</p>
                <h2>{t.settings.safetySectionTitle}</h2>
              </div>
            </div>

            <label className="field">
              <span>{t.settings.approvalMode}</span>
              <select value={approvalMode} onChange={(e) => setApprovalMode(e.target.value)}>
                <option value="auto">{t.settings.modeOptions.auto}</option>
                <option value="default">{t.settings.modeOptions.default}</option>
                <option value="dont_ask">{t.settings.modeOptions.dont_ask}</option>
                <option value="bypass">{t.settings.modeOptions.bypass}</option>
              </select>
            </label>

            <div className="field-row">
              <label className="field">
                <span>{t.settings.autoReviewer}</span>
                <select
                  value={reviewEnabled ? "on" : "off"}
                  onChange={(e) => setReviewEnabled(e.target.value === "on")}
                >
                  <option value="on">{t.settings.enabled}</option>
                  <option value="off">{t.settings.disabled}</option>
                </select>
              </label>
              <label className="field">
                <span>{t.settings.reviewModel}</span>
                <input
                  type="text"
                  value={reviewModel}
                  onChange={(e) => setReviewModel(e.target.value)}
                />
              </label>
            </div>

            <div className="field-row">
              <label className="field">
                <span>{t.settings.compactMsgs}</span>
                <input
                  type="number"
                  min={4}
                  max={500}
                  value={compactMessages}
                  onChange={(e) => setCompactMessages(Number(e.target.value))}
                />
              </label>
              <label className="field">
                <span>{t.settings.compactPct}</span>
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
              <span>{t.settings.maxSteps}</span>
              <input
                type="number"
                min={1}
                max={200}
                value={maxSteps}
                onChange={(e) => setMaxSteps(Number(e.target.value))}
              />
            </label>

            <label className="field">
              <span>{t.settings.personaLabel}</span>
              <textarea
                rows={3}
                value={persona}
                onChange={(e) => setPersona(e.target.value)}
                placeholder={t.settings.personaPlaceholder}
              />
            </label>

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
              <button type="submit" className="btn btn--primary" disabled={saving}>
                {saving ? t.settings.saving : `${t.settings.save} →`}
              </button>
            </div>
          </section>
        </form>
      </div>
    </div>
  );
}
