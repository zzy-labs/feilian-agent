import { useState } from "react";
import type { Messages } from "../i18n";
import type { WebSettingsUpdate, WebSettingsView } from "../types";
import { DropdownSelect } from "./DropdownSelect";
import { IconCheck, IconWand } from "./Icons";

export interface ProviderPreset {
  id: string;
  label: string;
  wire: string;
  baseUrl: string;
  model: string;
  contextWindow: number;
  apiKeyEnv: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "deepseek",
    label: "DeepSeek",
    wire: "chat_completions",
    baseUrl: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    contextWindow: 128000,
    apiKeyEnv: "DEEPSEEK_API_KEY",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    wire: "chat_completions",
    baseUrl: "https://openrouter.ai/api/v1",
    model: "nvidia/nemotron-3-ultra-550b-a55b:free",
    contextWindow: 128000,
    apiKeyEnv: "OPENROUTER_API_KEY",
  },
  {
    id: "openai",
    label: "OpenAI",
    wire: "responses",
    baseUrl: "https://api.openai.com/v1",
    model: "gpt-5",
    contextWindow: 256000,
    apiKeyEnv: "OPENAI_API_KEY",
  },
  {
    id: "anthropic",
    label: "Anthropic",
    wire: "anthropic_messages",
    baseUrl: "https://api.anthropic.com",
    model: "",
    contextWindow: 200000,
    apiKeyEnv: "ANTHROPIC_API_KEY",
  },
];

interface SetupWizardProps {
  initial: WebSettingsView | null;
  saving: boolean;
  t: Messages;
  onApply: (update: WebSettingsUpdate) => Promise<void>;
  onCancel: () => void;
}

export function SetupWizard({
  initial,
  saving,
  t,
  onApply,
  onCancel,
}: SetupWizardProps) {
  const [step, setStep] = useState(0);

  // Step 1 — Provider & Key
  const [provider, setProvider] = useState(initial?.provider ?? "deepseek");
  const [wire, setWire] = useState(initial?.wire ?? "chat_completions");
  const [baseUrl, setBaseUrl] = useState(initial?.base_url ?? "https://api.deepseek.com/v1");
  const [model, setModel] = useState(initial?.model ?? "deepseek-chat");
  const [apiKeyEnv, setApiKeyEnv] = useState(initial?.api_key_env ?? "DEEPSEEK_API_KEY");
  const [apiKey, setApiKey] = useState("");

  // Step 2 — Persona & Limits
  const [persona, setPersona] = useState(initial?.persona ?? "");
  const [maxSteps, setMaxSteps] = useState(initial?.max_steps ?? 100);

  // Step 3 — Safety & Search
  const [approvalMode, setApprovalMode] = useState(initial?.approval_mode ?? "auto");
  const [sandboxNetwork, setSandboxNetwork] = useState(initial?.sandbox_network ?? false);
  const [searchEndpoint, setSearchEndpoint] = useState(initial?.search_endpoint ?? "");
  const [searchApiKey, setSearchApiKey] = useState("");

  // Step 4 — IM Channels
  const [telegramEnabled, setTelegramEnabled] = useState(initial?.telegram_enabled ?? false);
  const [telegramToken, setTelegramToken] = useState("");
  const [telegramReaction, setTelegramReaction] = useState(
    initial?.telegram_processing_reaction ?? "👀",
  );
  const [feishuEnabled, setFeishuEnabled] = useState(initial?.feishu_enabled ?? false);
  const [feishuAppId, setFeishuAppId] = useState(initial?.feishu_app_id ?? "");
  const [feishuSecret, setFeishuSecret] = useState("");

  function selectPreset(preset: ProviderPreset) {
    setProvider(preset.id);
    setWire(preset.wire);
    setBaseUrl(preset.baseUrl);
    setModel(preset.model);
    setApiKeyEnv(preset.apiKeyEnv);
  }

  async function handleFinish() {
    const patch: WebSettingsUpdate = {
      provider: provider.trim(),
      wire,
      base_url: baseUrl.trim(),
      model: model.trim(),
      api_key_env: apiKeyEnv.trim() || undefined,
      persona,
      max_steps: Number(maxSteps),
      approval_mode: approvalMode,
      sandbox_network: sandboxNetwork,
      search_endpoint: searchEndpoint.trim(),
      telegram_enabled: telegramEnabled,
      telegram_processing_reaction: telegramReaction.trim() || "👀",
      feishu_enabled: feishuEnabled,
      feishu_app_id: feishuAppId.trim(),
    };
    if (apiKey.trim()) patch.api_key = apiKey.trim();
    if (searchApiKey.trim()) patch.search_api_key = searchApiKey.trim();
    if (telegramToken.trim()) patch.telegram_bot_token = telegramToken.trim();
    if (feishuSecret.trim()) patch.feishu_app_secret = feishuSecret.trim();
    await onApply(patch);
  }

  const approvalOptions = [
    { value: "auto", label: t.chat.modes.auto, description: t.chat.modeDescriptions.auto },
    { value: "default", label: t.chat.modes.default, description: t.chat.modeDescriptions.default },
    { value: "dont_ask", label: t.chat.modes.dont_ask, description: t.chat.modeDescriptions.dont_ask },
    { value: "bypass", label: t.chat.modes.bypass, description: t.chat.modeDescriptions.bypass },
  ];

  const wireOptions = [
    { value: "chat_completions", label: t.settings.wireOptions.chat_completions },
    { value: "responses", label: t.settings.wireOptions.responses },
    { value: "anthropic_messages", label: t.settings.wireOptions.anthropic_messages },
  ];

  return (
    <div className="wizard-shell">
      <div className="wizard-header panel">
        <div>
          <p className="eyebrow">{t.settings.wizard.eyebrow}</p>
          <h2 style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <IconWand size={18} />
            <span>{t.settings.wizard.title}</span>
          </h2>
          <p className="app-hero__lede">{t.settings.wizard.lede}</p>
        </div>

        <div className="wizard-steps">
          {t.settings.wizard.stepLabels.map((label, idx) => (
            <button
              key={label}
              type="button"
              className={`wizard-step-pill ${step === idx ? "is-active" : ""} ${
                idx < step ? "is-done" : ""
              }`}
              onClick={() => setStep(idx)}
            >
              {idx < step && <IconCheck size={12} />}
              <span>{label}</span>
            </button>
          ))}
        </div>
      </div>

      <section className="panel form-stack">
        {step === 0 && (
          <>
            <div>
              <h3>{t.settings.wizard.step1Title}</h3>
              <p className="wizard-hint">{t.settings.wizard.step1Hint}</p>
            </div>

            <div className="preset-grid">
              {PROVIDER_PRESETS.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  className={`preset-card ${provider === p.id ? "is-active" : ""}`}
                  onClick={() => selectPreset(p)}
                >
                  <strong>{p.label}</strong>
                  <span className="mono">{p.model}</span>
                </button>
              ))}
            </div>

            <div className="field-row">
              <label className="field">
                <span>{t.settings.provider}</span>
                <input
                  type="text"
                  value={provider}
                  onChange={(e) => setProvider(e.target.value)}
                  required
                />
              </label>
              <div className="field">
                <span>{t.settings.wireKind}</span>
                <DropdownSelect
                  value={wire}
                  options={wireOptions}
                  onChange={setWire}
                  ariaLabel={t.settings.wireKind}
                />
              </div>
            </div>

            <div className="field-row">
              <label className="field">
                <span>{t.settings.baseUrl}</span>
                <input
                  type="url"
                  value={baseUrl}
                  onChange={(e) => setBaseUrl(e.target.value)}
                  required
                />
              </label>
              <label className="field">
                <span>{t.settings.defaultModel}</span>
                <input
                  type="text"
                  value={model}
                  onChange={(e) => setModel(e.target.value)}
                  required
                />
              </label>
            </div>

            <label className="field">
              <span>{t.settings.apiKeyLabel(apiKeyEnv)}</span>
              <input
                type="password"
                value={apiKey}
                autoComplete="new-password"
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={
                  initial?.api_key_present && provider === initial.provider
                    ? t.settings.apiKeySavedPlaceholder(initial.api_key_last4 ?? "")
                    : t.settings.apiKeyEmptyPlaceholder
                }
              />
              <small>{t.settings.apiKeyHelp}</small>
            </label>
          </>
        )}

        {step === 1 && (
          <>
            <div>
              <h3>{t.settings.wizard.step2Title}</h3>
              <p className="wizard-hint">{t.settings.wizard.step2Hint}</p>
            </div>

            <div className="preset-grid">
              {t.settings.wizard.personaPresets.map((preset) => (
                <button
                  key={preset.id}
                  type="button"
                  className={`preset-card ${persona.trim() === preset.prompt ? "is-active" : ""}`}
                  onClick={() => setPersona(preset.prompt)}
                >
                  <strong>{preset.label}</strong>
                  <span>{preset.desc}</span>
                </button>
              ))}
            </div>

            <label className="field">
              <span>{t.settings.personaLabel}</span>
              <textarea
                rows={4}
                value={persona}
                onChange={(e) => setPersona(e.target.value)}
                placeholder={t.settings.personaPlaceholder}
              />
            </label>

            <label className="field" style={{ maxWidth: 280 }}>
              <span>{t.settings.maxSteps}</span>
              <input
                type="number"
                min={1}
                max={200}
                value={maxSteps}
                onChange={(e) => setMaxSteps(Number(e.target.value))}
              />
            </label>
          </>
        )}

        {step === 2 && (
          <>
            <div>
              <h3>{t.settings.wizard.step3Title}</h3>
              <p className="wizard-hint">{t.settings.wizard.step3Hint}</p>
            </div>

            <div className="field">
              <span>{t.settings.approvalMode}</span>
              <DropdownSelect
                value={approvalMode}
                options={approvalOptions}
                onChange={setApprovalMode}
                ariaLabel={t.settings.approvalMode}
              />
            </div>

            <label className="toggle-card">
              <div>
                <strong>{t.settings.sandboxNetwork}</strong>
                <div className="toggle-card__desc">{t.settings.sandboxNetworkDesc}</div>
              </div>
              <input
                type="checkbox"
                checked={sandboxNetwork}
                onChange={(e) => setSandboxNetwork(e.target.checked)}
              />
            </label>

            <div className="field-row">
              <label className="field">
                <span>{t.settings.searchEndpoint}</span>
                <input
                  type="url"
                  value={searchEndpoint}
                  onChange={(e) => setSearchEndpoint(e.target.value)}
                  placeholder={t.settings.searchEndpointPlaceholder}
                />
              </label>
              <label className="field">
                <span>{t.settings.searchKeyLabel}</span>
                <input
                  type="password"
                  value={searchApiKey}
                  autoComplete="new-password"
                  onChange={(e) => setSearchApiKey(e.target.value)}
                  placeholder={
                    initial?.search_api_key_present
                      ? t.settings.apiKeySavedPlaceholder(initial.search_api_key_last4 ?? "")
                      : t.settings.apiKeyEmptyPlaceholder
                  }
                />
              </label>
            </div>
          </>
        )}

        {step === 3 && (
          <>
            <div>
              <h3>{t.settings.wizard.step4Title}</h3>
              <p className="wizard-hint">{t.settings.wizard.step4Hint}</p>
            </div>

            <div className="grid-2">
              <div className="panel form-stack" style={{ background: "var(--surface)" }}>
                <label className="toggle-card" style={{ padding: 0, border: 0 }}>
                  <strong>{t.settings.telegramTitle}</strong>
                  <input
                    type="checkbox"
                    checked={telegramEnabled}
                    onChange={(e) => setTelegramEnabled(e.target.checked)}
                  />
                </label>
                <label className="field">
                  <span>{t.settings.telegramTokenLabel}</span>
                  <input
                    type="password"
                    value={telegramToken}
                    autoComplete="new-password"
                    onChange={(e) => setTelegramToken(e.target.value)}
                    placeholder={
                      initial?.telegram_bot_token_present
                        ? t.settings.apiKeySavedPlaceholder(initial.telegram_bot_token_last4 ?? "")
                        : t.settings.apiKeyEmptyPlaceholder
                    }
                  />
                </label>
                <label className="field">
                  <span>{t.settings.telegramReactionEmoji}</span>
                  <input
                    type="text"
                    value={telegramReaction}
                    onChange={(e) => setTelegramReaction(e.target.value)}
                  />
                </label>
              </div>

              <div className="panel form-stack" style={{ background: "var(--surface)" }}>
                <label className="toggle-card" style={{ padding: 0, border: 0 }}>
                  <strong>{t.settings.feishuTitle}</strong>
                  <input
                    type="checkbox"
                    checked={feishuEnabled}
                    onChange={(e) => setFeishuEnabled(e.target.checked)}
                  />
                </label>
                <label className="field">
                  <span>{t.settings.feishuAppId}</span>
                  <input
                    type="text"
                    value={feishuAppId}
                    onChange={(e) => setFeishuAppId(e.target.value)}
                    placeholder="cli_..."
                  />
                </label>
                <label className="field">
                  <span>{t.settings.feishuSecretLabel}</span>
                  <input
                    type="password"
                    value={feishuSecret}
                    autoComplete="new-password"
                    onChange={(e) => setFeishuSecret(e.target.value)}
                    placeholder={
                      initial?.feishu_app_secret_present
                        ? t.settings.apiKeySavedPlaceholder(initial.feishu_app_secret_last4 ?? "")
                        : t.settings.apiKeyEmptyPlaceholder
                    }
                  />
                </label>
              </div>
            </div>

            <div className="summary-strip">
              <div>
                <span className="mono">{t.settings.wizard.summaryProvider}:</span>{" "}
                <strong>{provider}</strong> ({wire})
              </div>
              <div>
                <span className="mono">{t.settings.wizard.summaryModel}:</span>{" "}
                <strong>{model}</strong>
              </div>
              <div>
                <span className="mono">{t.settings.wizard.summaryApproval}:</span>{" "}
                <strong>{approvalMode}</strong>
              </div>
              <div>
                <span className="mono">{t.settings.wizard.summarySearch}:</span>{" "}
                <strong>
                  {searchEndpoint.trim() ? t.settings.wizard.configured : t.settings.wizard.notConfigured}
                </strong>
              </div>
            </div>
          </>
        )}

        <div className="wizard-footer">
          <button type="button" className="btn btn--pill" onClick={onCancel}>
            {t.settings.wizard.skipSetup}
          </button>
          <div style={{ display: "flex", gap: 8 }}>
            {step > 0 && (
              <button type="button" className="btn" onClick={() => setStep((s) => s - 1)}>
                {t.settings.wizard.prev}
              </button>
            )}
            {step < 3 ? (
              <button
                type="button"
                className="btn btn--primary"
                onClick={() => setStep((s) => s + 1)}
              >
                {t.settings.wizard.next}
              </button>
            ) : (
              <button
                type="button"
                className="btn btn--primary"
                disabled={saving}
                onClick={() => void handleFinish()}
              >
                {saving ? t.settings.saving : t.settings.wizard.finishAndApply}
              </button>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}
