import { useEffect, useState } from "react";
import { DropdownSelect } from "../components/DropdownSelect";
import {
  IconMessage,
  IconSettings,
  IconShield,
  IconSkills,
  IconWand,
} from "../components/Icons";
import { PROVIDER_PRESETS, SetupWizard } from "../components/SetupWizard";
import type { Messages } from "../i18n";
import type { WebSettingsUpdate, WebSettingsView } from "../types";
import type { FeilianWsClient } from "../wsClient";

export type SettingsCategory = "model" | "agent" | "safety" | "channels" | "wizard";

interface SettingsPageProps {
  client: FeilianWsClient;
  t: Messages;
  requestedSection?: SettingsCategory | null;
  onConsumedSection?: () => void;
  onBackToChat: () => void;
  onSettingsSynced?: (view: WebSettingsView) => void;
}

function splitLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

export function SettingsPage({
  client,
  t,
  requestedSection,
  onConsumedSection,
  onBackToChat,
  onSettingsSynced,
}: SettingsPageProps) {
  const [section, setSection] = useState<SettingsCategory>(requestedSection ?? "model");
  const [view, setView] = useState<WebSettingsView | null>(null);

  // Model & Search
  const [provider, setProvider] = useState("deepseek");
  const [wire, setWire] = useState("chat_completions");
  const [baseUrl, setBaseUrl] = useState("");
  const [model, setModel] = useState("");
  const [contextWindow, setContextWindow] = useState(128000);
  const [apiKeyEnv, setApiKeyEnv] = useState("FEILIAN_API_KEY");
  const [apiKey, setApiKey] = useState("");
  const [searchEndpoint, setSearchEndpoint] = useState("");
  const [searchKeyEnv, setSearchKeyEnv] = useState("FEILIAN_SEARCH_API_KEY");
  const [searchKey, setSearchKey] = useState("");

  // Agent & Memory
  const [persona, setPersona] = useState("");
  const [maxSteps, setMaxSteps] = useState(100);
  const [compactMessages, setCompactMessages] = useState(40);
  const [compactPercent, setCompactPercent] = useState(50);
  const [keepRecentTools, setKeepRecentTools] = useState(6);
  const [memoryChars, setMemoryChars] = useState(2200);
  const [userChars, setUserChars] = useState(1375);
  const [memoryMaxLines, setMemoryMaxLines] = useState(200);

  // Safety & Sandbox
  const [approvalMode, setApprovalMode] = useState("auto");
  const [approvalTimeout, setApprovalTimeout] = useState(120);
  const [reviewEnabled, setReviewEnabled] = useState(true);
  const [reviewModel, setReviewModel] = useState("");
  const [allowRulesText, setAllowRulesText] = useState("");
  const [denyRulesText, setDenyRulesText] = useState("");
  const [sandboxNetwork, setSandboxNetwork] = useState(false);
  const [egressAllowText, setEgressAllowText] = useState("");
  const [egressDenyText, setEgressDenyText] = useState("");

  // IM Channels
  const [feishuEnabled, setFeishuEnabled] = useState(false);
  const [feishuAppId, setFeishuAppId] = useState("");
  const [feishuSecret, setFeishuSecret] = useState("");
  const [feishuDomain, setFeishuDomain] = useState("https://open.feishu.cn");
  const [feishuMentionOnly, setFeishuMentionOnly] = useState(true);
  const [feishuStreaming, setFeishuStreaming] = useState(true);
  const [feishuTyping, setFeishuTyping] = useState(true);

  const [telegramEnabled, setTelegramEnabled] = useState(false);
  const [telegramToken, setTelegramToken] = useState("");
  const [telegramApiBase, setTelegramApiBase] = useState("https://api.telegram.org");
  const [telegramMentionOnly, setTelegramMentionOnly] = useState(true);
  const [telegramStreaming, setTelegramStreaming] = useState(true);
  const [telegramReactionOnReceive, setTelegramReactionOnReceive] = useState(true);
  const [telegramReactionEmoji, setTelegramReactionEmoji] = useState("👀");

  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (requestedSection) {
      setSection(requestedSection);
      onConsumedSection?.();
    }
  }, [requestedSection, onConsumedSection]);

  function hydrate(s: WebSettingsView) {
    setView(s);
    setProvider(s.provider);
    setWire(s.wire);
    setBaseUrl(s.base_url);
    setModel(s.model);
    setContextWindow(s.context_window ?? 128000);
    setApiKeyEnv(s.api_key_env);
    setApiKey("");
    setSearchEndpoint(s.search_endpoint ?? "");
    setSearchKeyEnv(s.search_api_key_env ?? "FEILIAN_SEARCH_API_KEY");
    setSearchKey("");

    setPersona(s.persona ?? "");
    setMaxSteps(s.max_steps);
    setCompactMessages(s.compact_trigger_messages);
    setCompactPercent(s.compact_trigger_percent);
    setKeepRecentTools(s.keep_recent_tool_results ?? 6);
    setMemoryChars(s.memory_chars ?? 2200);
    setUserChars(s.user_chars ?? 1375);
    setMemoryMaxLines(s.memory_max_lines ?? 200);

    setApprovalMode(s.approval_mode);
    setApprovalTimeout(s.approval_timeout_secs ?? 120);
    setReviewEnabled(s.review_enabled);
    setReviewModel(s.review_model);
    setAllowRulesText((s.allow_rules ?? []).join("\n"));
    setDenyRulesText((s.deny_rules ?? []).join("\n"));
    setSandboxNetwork(s.sandbox_network ?? false);
    setEgressAllowText((s.egress_allow ?? []).join("\n"));
    setEgressDenyText((s.egress_deny ?? []).join("\n"));

    setFeishuEnabled(s.feishu_enabled ?? false);
    setFeishuAppId(s.feishu_app_id ?? "");
    setFeishuSecret("");
    setFeishuDomain(s.feishu_domain ?? "https://open.feishu.cn");
    setFeishuMentionOnly(s.feishu_mention_only ?? true);
    setFeishuStreaming(s.feishu_streaming ?? true);
    setFeishuTyping(s.feishu_typing_reaction ?? true);

    setTelegramEnabled(s.telegram_enabled ?? false);
    setTelegramToken("");
    setTelegramApiBase(s.telegram_api_base ?? "https://api.telegram.org");
    setTelegramMentionOnly(s.telegram_mention_only ?? true);
    setTelegramStreaming(s.telegram_streaming ?? true);
    setTelegramReactionOnReceive(s.telegram_reaction_on_receive ?? true);
    setTelegramReactionEmoji(s.telegram_processing_reaction ?? "👀");

    onSettingsSynced?.(s);
  }

  useEffect(() => {
    let active = true;
    void client
      .getSettings()
      .then((s) => {
        if (active) {
          hydrate(s);
          if (!requestedSection && !s.api_key_present) {
            setSection("wizard");
          }
        }
      })
      .catch((err) => {
        if (active) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client]);

  async function applyUpdate(update: WebSettingsUpdate, switchTo?: SettingsCategory) {
    setSaving(true);
    setNotice(null);
    setError(null);
    try {
      const updated = await client.updateSettings(update);
      hydrate(updated);
      setNotice(t.settings.savedNotice);
      if (switchTo) setSection(switchTo);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  async function handleSaveAll(e: React.FormEvent) {
    e.preventDefault();
    const update: WebSettingsUpdate = {
      provider: provider.trim(),
      wire,
      base_url: baseUrl.trim(),
      model: model.trim(),
      context_window: Number(contextWindow),
      api_key_env: apiKeyEnv.trim() || undefined,
      search_endpoint: searchEndpoint.trim(),
      search_api_key_env: searchKeyEnv.trim() || undefined,
      persona,
      max_steps: Number(maxSteps),
      compact_trigger_messages: Number(compactMessages),
      compact_trigger_percent: Number(compactPercent),
      keep_recent_tool_results: Number(keepRecentTools),
      memory_chars: Number(memoryChars),
      user_chars: Number(userChars),
      memory_max_lines: Number(memoryMaxLines),
      approval_mode: approvalMode,
      approval_timeout_secs: Number(approvalTimeout),
      review_enabled: reviewEnabled,
      review_model: reviewModel.trim(),
      allow_rules: splitLines(allowRulesText),
      deny_rules: splitLines(denyRulesText),
      sandbox_network: sandboxNetwork,
      egress_allow: splitLines(egressAllowText),
      egress_deny: splitLines(egressDenyText),
      feishu_enabled: feishuEnabled,
      feishu_app_id: feishuAppId.trim(),
      feishu_domain: feishuDomain,
      feishu_mention_only: feishuMentionOnly,
      feishu_streaming: feishuStreaming,
      feishu_typing_reaction: feishuTyping,
      telegram_enabled: telegramEnabled,
      telegram_api_base: telegramApiBase.trim() || undefined,
      telegram_mention_only: telegramMentionOnly,
      telegram_streaming: telegramStreaming,
      telegram_reaction_on_receive: telegramReactionOnReceive,
      telegram_processing_reaction: telegramReactionEmoji.trim() || "👀",
    };
    if (apiKey.trim()) update.api_key = apiKey.trim();
    if (searchKey.trim()) update.search_api_key = searchKey.trim();
    if (feishuSecret.trim()) update.feishu_app_secret = feishuSecret.trim();
    if (telegramToken.trim()) update.telegram_bot_token = telegramToken.trim();
    await applyUpdate(update);
  }

  const providerOptions = [
    ...PROVIDER_PRESETS.map((p) => ({
      value: p.id,
      label: p.label,
      description: p.baseUrl,
    })),
    ...(!PROVIDER_PRESETS.some((p) => p.id === provider)
      ? [{ value: provider, label: provider }]
      : []),
  ];

  const wireOptions = [
    { value: "chat_completions", label: t.settings.wireOptions.chat_completions },
    { value: "responses", label: t.settings.wireOptions.responses },
    { value: "anthropic_messages", label: t.settings.wireOptions.anthropic_messages },
  ];

  const modeOptions = [
    { value: "auto", label: t.chat.modes.auto, description: t.chat.modeDescriptions.auto },
    { value: "default", label: t.chat.modes.default, description: t.chat.modeDescriptions.default },
    { value: "dont_ask", label: t.chat.modes.dont_ask, description: t.chat.modeDescriptions.dont_ask },
    { value: "bypass", label: t.chat.modes.bypass, description: t.chat.modeDescriptions.bypass },
  ];

  const reviewerOptions = [
    { value: "on", label: t.settings.enabled },
    { value: "off", label: t.settings.disabled },
  ];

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

        <div className="settings-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={section === "wizard"}
            className={`settings-tab ${section === "wizard" ? "is-active" : ""}`}
            onClick={() => setSection("wizard")}
          >
            <IconWand size={15} />
            <span>{t.settings.tabs.wizard}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={section === "model"}
            className={`settings-tab ${section === "model" ? "is-active" : ""}`}
            onClick={() => setSection("model")}
          >
            <IconSettings size={15} />
            <span>{t.settings.tabs.model}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={section === "agent"}
            className={`settings-tab ${section === "agent" ? "is-active" : ""}`}
            onClick={() => setSection("agent")}
          >
            <IconSkills size={15} />
            <span>{t.settings.tabs.agent}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={section === "safety"}
            className={`settings-tab ${section === "safety" ? "is-active" : ""}`}
            onClick={() => setSection("safety")}
          >
            <IconShield size={15} />
            <span>{t.settings.tabs.safety}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={section === "channels"}
            className={`settings-tab ${section === "channels" ? "is-active" : ""}`}
            onClick={() => setSection("channels")}
          >
            <IconMessage size={15} />
            <span>{t.settings.tabs.channels}</span>
          </button>
        </div>

        {notice && <div className="banner banner--ok">{notice}</div>}
        {error && <div className="banner banner--err">{error}</div>}

        {section === "wizard" ? (
          <SetupWizard
            initial={view}
            saving={saving}
            t={t}
            onApply={(patch) => applyUpdate(patch, "model")}
            onCancel={() => setSection("model")}
          />
        ) : (
          <form onSubmit={(e) => void handleSaveAll(e)} className="form-stack">
            {section === "model" && (
              <div className="grid-2">
                <section className="panel form-stack">
                  <div className="panel__head">
                    <div>
                      <p className="eyebrow">{t.settings.modelSectionEyebrow}</p>
                      <h2>{t.settings.modelSectionTitle}</h2>
                    </div>
                    {view && <span className="role-badge">{view.wire}</span>}
                  </div>

                  <div className="field">
                    <span>{t.settings.provider}</span>
                    <DropdownSelect
                      value={provider}
                      options={providerOptions}
                      onChange={(nextId) => {
                        setProvider(nextId);
                        const preset = PROVIDER_PRESETS.find((p) => p.id === nextId);
                        if (preset) {
                          setWire(preset.wire);
                          setBaseUrl(preset.baseUrl);
                          setModel(preset.model);
                          setContextWindow(preset.contextWindow);
                          setApiKeyEnv(preset.apiKeyEnv);
                        }
                      }}
                      ariaLabel={t.settings.provider}
                    />
                  </div>

                  <div className="field">
                    <span>{t.settings.wireKind}</span>
                    <DropdownSelect
                      value={wire}
                      options={wireOptions}
                      onChange={setWire}
                      ariaLabel={t.settings.wireKind}
                    />
                  </div>

                  <label className="field">
                    <span>{t.settings.baseUrl}</span>
                    <input
                      type="url"
                      value={baseUrl}
                      onChange={(e) => setBaseUrl(e.target.value)}
                      required
                    />
                  </label>

                  <div className="field-row">
                    <label className="field">
                      <span>{t.settings.defaultModel}</span>
                      <input
                        type="text"
                        value={model}
                        onChange={(e) => setModel(e.target.value)}
                        required
                      />
                    </label>
                    <label className="field">
                      <span>{t.settings.contextWindow}</span>
                      <input
                        type="number"
                        min={4096}
                        max={2000000}
                        value={contextWindow}
                        onChange={(e) => setContextWindow(Number(e.target.value))}
                      />
                    </label>
                  </div>

                  <div className="field-row">
                    <label className="field">
                      <span>{t.settings.apiKeyEnv}</span>
                      <input
                        type="text"
                        value={apiKeyEnv}
                        onChange={(e) => setApiKeyEnv(e.target.value)}
                      />
                    </label>
                    <label className="field">
                      <span>{t.settings.apiKeyLabel(apiKeyEnv)}</span>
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
                    </label>
                  </div>
                  <small style={{ color: "var(--text-tertiary)" }}>{t.settings.apiKeyHelp}</small>
                </section>

                <section className="panel form-stack">
                  <div>
                    <p className="eyebrow">{t.settings.searchSectionEyebrow}</p>
                    <h2>{t.settings.searchSectionTitle}</h2>
                  </div>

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
                    <span>{t.settings.searchKeyEnv}</span>
                    <input
                      type="text"
                      value={searchKeyEnv}
                      onChange={(e) => setSearchKeyEnv(e.target.value)}
                    />
                  </label>

                  <label className="field">
                    <span>{t.settings.searchKeyLabel}</span>
                    <input
                      type="password"
                      value={searchKey}
                      autoComplete="new-password"
                      onChange={(e) => setSearchKey(e.target.value)}
                      placeholder={
                        view?.search_api_key_present
                          ? t.settings.apiKeySavedPlaceholder(view.search_api_key_last4 ?? "")
                          : t.settings.apiKeyEmptyPlaceholder
                      }
                    />
                    <small>{t.settings.apiKeyHelp}</small>
                  </label>
                </section>
              </div>
            )}

            {section === "agent" && (
              <div className="grid-2">
                <section className="panel form-stack">
                  <div>
                    <p className="eyebrow">{t.settings.agentSectionEyebrow}</p>
                    <h2>{t.settings.agentSectionTitle}</h2>
                  </div>

                  <label className="field">
                    <span>{t.settings.personaLabel}</span>
                    <textarea
                      rows={6}
                      value={persona}
                      onChange={(e) => setPersona(e.target.value)}
                      placeholder={t.settings.personaPlaceholder}
                    />
                  </label>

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
                </section>

                <section className="panel form-stack">
                  <div>
                    <p className="eyebrow">{t.settings.compactSectionEyebrow}</p>
                    <h2>{t.settings.compactSectionTitle}</h2>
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
                    <span>{t.settings.keepRecentTools}</span>
                    <input
                      type="number"
                      min={1}
                      max={50}
                      value={keepRecentTools}
                      onChange={(e) => setKeepRecentTools(Number(e.target.value))}
                    />
                  </label>

                  <div className="field-row">
                    <label className="field">
                      <span>{t.settings.memoryMemoryChars}</span>
                      <input
                        type="number"
                        min={200}
                        max={50000}
                        value={memoryChars}
                        onChange={(e) => setMemoryChars(Number(e.target.value))}
                      />
                    </label>
                    <label className="field">
                      <span>{t.settings.memoryUserChars}</span>
                      <input
                        type="number"
                        min={200}
                        max={50000}
                        value={userChars}
                        onChange={(e) => setUserChars(Number(e.target.value))}
                      />
                    </label>
                  </div>

                  <label className="field">
                    <span>{t.settings.memoryMaxLines}</span>
                    <input
                      type="number"
                      min={20}
                      max={2000}
                      value={memoryMaxLines}
                      onChange={(e) => setMemoryMaxLines(Number(e.target.value))}
                    />
                  </label>
                </section>
              </div>
            )}

            {section === "safety" && (
              <div className="grid-2">
                <section className="panel form-stack">
                  <div>
                    <p className="eyebrow">{t.settings.safetySectionEyebrow}</p>
                    <h2>{t.settings.safetySectionTitle}</h2>
                  </div>

                  <div className="field">
                    <span>{t.settings.approvalMode}</span>
                    <DropdownSelect
                      value={approvalMode}
                      options={modeOptions}
                      onChange={setApprovalMode}
                      ariaLabel={t.settings.approvalMode}
                    />
                  </div>

                  <div className="field-row">
                    <div className="field">
                      <span>{t.settings.autoReviewer}</span>
                      <DropdownSelect
                        value={reviewEnabled ? "on" : "off"}
                        options={reviewerOptions}
                        onChange={(v) => setReviewEnabled(v === "on")}
                        ariaLabel={t.settings.autoReviewer}
                      />
                    </div>
                    <label className="field">
                      <span>{t.settings.reviewModel}</span>
                      <input
                        type="text"
                        value={reviewModel}
                        onChange={(e) => setReviewModel(e.target.value)}
                      />
                    </label>
                  </div>

                  <label className="field">
                    <span>{t.settings.approvalTimeout}</span>
                    <input
                      type="number"
                      min={10}
                      max={1800}
                      value={approvalTimeout}
                      onChange={(e) => setApprovalTimeout(Number(e.target.value))}
                    />
                  </label>

                  <label className="field">
                    <span>{t.settings.allowRulesLabel}</span>
                    <textarea
                      rows={3}
                      value={allowRulesText}
                      onChange={(e) => setAllowRulesText(e.target.value)}
                      placeholder={t.settings.rulesPlaceholder}
                    />
                  </label>

                  <label className="field">
                    <span>{t.settings.denyRulesLabel}</span>
                    <textarea
                      rows={3}
                      value={denyRulesText}
                      onChange={(e) => setDenyRulesText(e.target.value)}
                      placeholder={t.settings.rulesPlaceholder}
                    />
                  </label>
                </section>

                <section className="panel form-stack">
                  <div>
                    <p className="eyebrow">{t.settings.sandboxEyebrow}</p>
                    <h2>{t.settings.sandboxTitle}</h2>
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

                  <label className="field">
                    <span>{t.settings.egressAllowLabel}</span>
                    <textarea
                      rows={4}
                      value={egressAllowText}
                      onChange={(e) => setEgressAllowText(e.target.value)}
                      placeholder="api.github.com"
                    />
                  </label>

                  <label className="field">
                    <span>{t.settings.egressDenyLabel}</span>
                    <textarea
                      rows={3}
                      value={egressDenyText}
                      onChange={(e) => setEgressDenyText(e.target.value)}
                      placeholder="169.254.169.254"
                    />
                  </label>
                </section>
              </div>
            )}

            {section === "channels" && (
              <div className="form-stack">
                <div className="msg-system">{t.settings.channelsRestartBadge}</div>
                <div className="grid-2">
                  <section className="panel form-stack">
                    <h2>{t.settings.feishuTitle}</h2>

                    <label className="toggle-card">
                      <strong>{t.settings.feishuEnabled}</strong>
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
                          view?.feishu_app_secret_present
                            ? t.settings.apiKeySavedPlaceholder(view.feishu_app_secret_last4 ?? "")
                            : t.settings.apiKeyEmptyPlaceholder
                        }
                      />
                    </label>

                    <div className="field">
                      <span>{t.settings.feishuDomain}</span>
                      <DropdownSelect
                        value={feishuDomain}
                        options={t.settings.feishuDomainOptions}
                        onChange={setFeishuDomain}
                        ariaLabel={t.settings.feishuDomain}
                      />
                    </div>

                    <label className="toggle-card">
                      <span>{t.settings.feishuMentionOnly}</span>
                      <input
                        type="checkbox"
                        checked={feishuMentionOnly}
                        onChange={(e) => setFeishuMentionOnly(e.target.checked)}
                      />
                    </label>
                    <label className="toggle-card">
                      <span>{t.settings.feishuStreaming}</span>
                      <input
                        type="checkbox"
                        checked={feishuStreaming}
                        onChange={(e) => setFeishuStreaming(e.target.checked)}
                      />
                    </label>
                    <label className="toggle-card">
                      <span>{t.settings.feishuTypingReaction}</span>
                      <input
                        type="checkbox"
                        checked={feishuTyping}
                        onChange={(e) => setFeishuTyping(e.target.checked)}
                      />
                    </label>
                  </section>

                  <section className="panel form-stack">
                    <h2>{t.settings.telegramTitle}</h2>

                    <label className="toggle-card">
                      <strong>{t.settings.telegramEnabled}</strong>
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
                          view?.telegram_bot_token_present
                            ? t.settings.apiKeySavedPlaceholder(view.telegram_bot_token_last4 ?? "")
                            : t.settings.apiKeyEmptyPlaceholder
                        }
                      />
                    </label>

                    <label className="field">
                      <span>{t.settings.telegramApiBase}</span>
                      <input
                        type="url"
                        value={telegramApiBase}
                        onChange={(e) => setTelegramApiBase(e.target.value)}
                      />
                    </label>

                    <label className="field">
                      <span>{t.settings.telegramReactionEmoji}</span>
                      <input
                        type="text"
                        value={telegramReactionEmoji}
                        onChange={(e) => setTelegramReactionEmoji(e.target.value)}
                      />
                    </label>

                    <label className="toggle-card">
                      <span>{t.settings.telegramMentionOnly}</span>
                      <input
                        type="checkbox"
                        checked={telegramMentionOnly}
                        onChange={(e) => setTelegramMentionOnly(e.target.checked)}
                      />
                    </label>
                    <label className="toggle-card">
                      <span>{t.settings.telegramStreaming}</span>
                      <input
                        type="checkbox"
                        checked={telegramStreaming}
                        onChange={(e) => setTelegramStreaming(e.target.checked)}
                      />
                    </label>
                    <label className="toggle-card">
                      <span>{t.settings.telegramReactionOnReceive}</span>
                      <input
                        type="checkbox"
                        checked={telegramReactionOnReceive}
                        onChange={(e) => setTelegramReactionOnReceive(e.target.checked)}
                      />
                    </label>
                  </section>
                </div>
              </div>
            )}

            <div className="settings-footer">
              <span style={{ color: "var(--text-tertiary)", fontSize: "0.82rem" }}>
                {t.settings.restartHint}
              </span>
              <button type="submit" className="btn btn--primary" disabled={saving}>
                {saving ? t.settings.saving : `${t.settings.save} →`}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
