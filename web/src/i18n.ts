import type { LangMode, RouteTab, ThemeMode } from "./types";

export interface Messages {
  brandName: string;
  brandTag: string;
  sidebar: {
    newChat: string;
    searchSessions: string;
    filterPlaceholder: string;
    collapse: string;
    expand: string;
    navSection: string;
    recentSessions: string;
    noSessions: string;
    untitledSession: string;
    nav: Record<RouteTab, string>;
    userMenu: string;
    devMode: string;
    accessMode: string;
    settingsItem: string;
    themeLabel: string;
    themes: Record<ThemeMode, string>;
    languageLabel: string;
    connectionLabel: string;
  };
  status: {
    connected: string;
    connecting: string;
    reconnecting: string;
    error: string;
    connectionIssue: string;
  };
  banners: {
    insecureDev: string;
  };
  chat: {
    activeSession: string;
    emptyGreeting: string;
    emptyHint: string;
    thinking: string;
    inputPlaceholder: string;
    steerPlaceholder: string;
    send: string;
    steer: string;
    stop: string;
    compact: string;
    modePrefix: string;
    modes: Record<string, string>;
    approvalTitle: string;
    allow: string;
    deny: string;
    decisionPrefix: string;
    approved: string;
    denied: string;
    turnFailed: (msg: string) => string;
    stoppedByUser: string;
    steeredNotice: (text: string) => string;
    compactedNotice: (before: number, after: number) => string;
    injectionWarning: (tool: string, count: number) => string;
    subagentStarted: (agentType: string, desc: string) => string;
    subagentFinished: (agentType: string, ok: boolean, summary: string) => string;
    usageStats: (steps: number, tools: number, input: number, output: number, cached?: number) => string;
  };
  tools: {
    callsHeading: (count: number) => string;
    expandAll: string;
    collapseAll: string;
    commandLabel: string;
    inputLabel: string;
    outputLabel: string;
    beforeLabel: string;
    afterLabel: string;
    noticesLabel: string;
    running: string;
    completed: string;
    failed: string;
    noOutput: string;
    copy: string;
    copied: string;
    exitBadge: (code: number) => string;
    verbs: Record<string, string>;
  };
  settings: {
    eyebrow: string;
    title: string;
    lede: string;
    backToChat: string;
    savedNotice: string;
    modelSectionEyebrow: string;
    modelSectionTitle: string;
    provider: string;
    baseUrl: string;
    defaultModel: string;
    apiKeyLabel: (envKey: string) => string;
    apiKeySavedPlaceholder: (last4: string) => string;
    apiKeyEmptyPlaceholder: string;
    apiKeyHelp: string;
    safetySectionEyebrow: string;
    safetySectionTitle: string;
    approvalMode: string;
    autoReviewer: string;
    enabled: string;
    disabled: string;
    reviewModel: string;
    compactMsgs: string;
    compactPct: string;
    maxSteps: string;
    personaLabel: string;
    personaPlaceholder: string;
    saving: string;
    save: string;
    modeOptions: Record<string, string>;
  };
  skills: {
    eyebrow: string;
    title: string;
    lede: string;
    rescan: string;
    searchPlaceholder: string;
    emptyList: string;
    noDescription: string;
    on: string;
    off: string;
    enabledAction: string;
    disabledAction: string;
    selectHint: string;
  };
  memory: {
    eyebrow: string;
    title: string;
    lede: string;
    refresh: string;
    savedNotice: string;
    userScope: string;
    memoryScope: string;
    charsUnit: string;
    writeEyebrow: string;
    writeTitle: string;
    scope: string;
    scopeMemoryOption: string;
    scopeUserOption: string;
    key: string;
    keyPlaceholder: string;
    content: string;
    contentPlaceholder: string;
    saveBtn: string;
    entriesEyebrow: (count: number) => string;
    activeNotes: string;
    emptyEntries: string;
    remove: string;
    curationFallbackNote: string;
  };
  tasks: {
    eyebrow: string;
    title: string;
    lede: string;
    plannedBadge: string;
    roadmapEyebrow: string;
    roadmapTitle: string;
    roadmapBody: string;
    securityEyebrow: string;
    securityTitle: string;
    securityBody: string;
  };
  age: {
    justNow: string;
    seconds: (n: number) => string;
    minutes: (n: number) => string;
    hours: (n: number) => string;
    days: (n: number) => string;
  };
}

export const DICT: Record<LangMode, Messages> = {
  zh: {
    brandName: "飞廉",
    brandTag: "Feilian",
    sidebar: {
      newChat: "新对话",
      searchSessions: "搜索对话",
      filterPlaceholder: "搜索对话标题或 ID…",
      collapse: "收起侧边栏",
      expand: "展开侧边栏",
      navSection: "功能",
      recentSessions: "最近对话",
      noSessions: "暂无匹配的对话",
      untitledSession: "未命名对话",
      nav: {
        chat: "对话",
        skills: "技能",
        memory: "记忆",
        tasks: "定时任务",
        settings: "设置",
      },
      userMenu: "打开用户与设置菜单",
      devMode: "本地开发",
      accessMode: "Access",
      settingsItem: "设置与模型",
      themeLabel: "外观",
      themes: {
        system: "跟随系统",
        light: "浅色",
        dark: "深色",
      },
      languageLabel: "语言",
      connectionLabel: "连接",
    },
    status: {
      connected: "已连接",
      connecting: "连接中",
      reconnecting: "重连中",
      error: "连接异常",
      connectionIssue: "连接异常：请确认本地守护进程正在运行（feilian serve）。",
    },
    banners: {
      insecureDev:
        "当前运行在本地回环开发模式（FEILIAN_WEB_INSECURE=1），仅限本机访问并跳过 Cloudflare Access JWT 校验。",
    },
    chat: {
      activeSession: "当前对话",
      emptyGreeting: "今天有什么安排？",
      emptyHint: "Web、终端 TUI、飞书与 Telegram 共用同一个守护进程会话。输入指令即可开始。",
      thinking: "🤔 正在思考…",
      inputPlaceholder: "向飞廉提问或下达任务…（Enter 发送，Shift+Enter 换行）",
      steerPlaceholder: "本轮正在运行 — 输入补充引导并按 Enter…",
      send: "发送",
      steer: "引导",
      stop: "停止",
      compact: "压缩上下文",
      modePrefix: "审批",
      modes: {
        auto: "auto（自动安全执行）",
        default: "default（交互确认）",
        dont_ask: "dont_ask（无交互拒绝）",
        bypass: "bypass（免审批放行）",
      },
      approvalTitle: "请求执行确认",
      allow: "允许执行",
      deny: "拒绝",
      decisionPrefix: "已处理",
      approved: "已允许",
      denied: "已拒绝",
      turnFailed: (msg) => `本轮执行失败：${msg}`,
      stoppedByUser: "已由用户中止",
      steeredNotice: (text) => `已注入引导：${text}`,
      compactedNotice: (before, after) => `已压缩上下文：${before} → ${after} 条消息`,
      injectionWarning: (tool, count) => `安全提示：${tool} 返回内容命中 ${count} 条疑似提示注入模式（已作为纯数据处理）`,
      subagentStarted: (agentType, desc) => `已启动子智能体 [${agentType}]：${desc}`,
      subagentFinished: (agentType, ok, summary) =>
        `子智能体 ${agentType} ${ok ? "已完成" : "失败"}：${summary}`,
      usageStats: (steps, tools, input, output, cached) =>
        `${steps} 步 · ${tools} 次工具 · ${input} 输入 / ${output} 输出` +
        (cached ? ` · 缓存 ${cached}` : ""),
    },
    tools: {
      callsHeading: (count) => `${count} 次工具调用`,
      expandAll: "全部展开",
      collapseAll: "全部收起",
      commandLabel: "执行命令",
      inputLabel: "调用参数",
      outputLabel: "返回结果",
      beforeLabel: "修改前",
      afterLabel: "修改后",
      noticesLabel: "系统提示",
      running: "执行中",
      completed: "完成",
      failed: "失败",
      noOutput: "（无标准输出）",
      copy: "复制",
      copied: "已复制",
      exitBadge: (code) => `exit ${code}`,
      verbs: {
        exec_command: "终端命令",
        read_file: "读取文件",
        write_file: "写入文件",
        edit_file: "编辑文件",
        search_files: "搜索文件",
        session_search: "搜索历史",
        web_search: "网页搜索",
        web_fetch: "网页读取",
        update_plan: "更新计划",
        memory: "记忆操作",
        skills_list: "列出技能",
        skill_view: "查看技能",
        skill_manage: "管理技能",
        delegate_task: "委派子任务",
      },
    },
    settings: {
      eyebrow: "守护进程配置",
      title: "设置",
      lede: "通过守护进程 RPC 写入 config.toml 与系统钥匙串 / secrets.env。API Key 为只写字段，不会回传浏览器。",
      backToChat: "返回对话",
      savedNotice: "设置已保存，新配置与密钥将在下一轮对话立即生效。",
      modelSectionEyebrow: "模型与凭证",
      modelSectionTitle: "模型提供商",
      provider: "服务商",
      baseUrl: "接口 Base URL",
      defaultModel: "默认模型",
      apiKeyLabel: (envKey) => `API Key（${envKey}）`,
      apiKeySavedPlaceholder: (last4) => `已保存（••••${last4}）— 留空则保持不变`,
      apiKeyEmptyPlaceholder: "粘贴新的 API Key",
      apiKeyHelp: "只写保护：已保存的密钥永远不会传回前端页面。",
      safetySectionEyebrow: "安全与上下文",
      safetySectionTitle: "审批与压缩",
      approvalMode: "默认审批模式",
      autoReviewer: "高危命令自动审查",
      enabled: "开启",
      disabled: "关闭",
      reviewModel: "审查模型",
      compactMsgs: "自动压缩消息阈值",
      compactPct: "自动压缩上下文百分比",
      maxSteps: "单轮最大步数",
      personaLabel: "人设与全局指令（persona.md，可选，最多 4000 字）",
      personaPlaceholder: "跨会话共享的助手语气与习惯约束…",
      saving: "保存中…",
      save: "保存设置",
      modeOptions: {
        auto: "auto（沙箱自动执行，高危需审核）",
        default: "default（交互弹窗确认）",
        dont_ask: "dont_ask（无人值守拒绝高危操作）",
        bypass: "bypass（免确认放行）",
      },
    },
    skills: {
      eyebrow: "扩展能力",
      title: "技能库",
      lede: "查看已索引的 SKILL.md 技能说明，并控制哪些技能会注入后续会话。",
      rescan: "重新扫描",
      searchPlaceholder: "搜索技能名称或描述…",
      emptyList: "skills/ 目录下暂未索引到技能。",
      noDescription: "暂无描述",
      on: "已启用",
      off: "已停用",
      enabledAction: "已启用 ✓（点击停用）",
      disabledAction: "已停用（点击启用）",
      selectHint: "从左侧选择一个技能以查看完整指令。",
    },
    memory: {
      eyebrow: "跨会话知识",
      title: "长期记忆",
      lede: "受字符预算与注入威胁扫描约束的持久记忆条目，同步导出至 MEMORY.md 与 USER.md。",
      refresh: "刷新",
      savedNotice: "已保存至 SQLite 并同步 MEMORY.md / USER.md 镜像。",
      userScope: "用户画像 · USER.md",
      memoryScope: "工作记忆 · MEMORY.md",
      charsUnit: "字符",
      writeEyebrow: "写入条目",
      writeTitle: "新增或更新记忆",
      scope: "作用域",
      scopeMemoryOption: "memory（项目 / 工作知识）",
      scopeUserOption: "user（用户偏好与个人信息）",
      key: "键名 Key",
      keyPlaceholder: "例如 deployment-target",
      content: "记忆内容",
      contentPlaceholder: "希望跨会话记住的简洁事实…",
      saveBtn: "保存记忆",
      entriesEyebrow: (count) => `已存储条目（${count}）`,
      activeNotes: "当前生效记忆",
      emptyEntries: "暂无已保存的记忆条目。",
      remove: "删除",
      curationFallbackNote:
        "记忆条目会立即写入 SQLite 并同步至 MEMORY.md / USER.md 镜像；自动策展与历史归档恢复将在 M8 提供。",
    },
    tasks: {
      eyebrow: "自动化调度",
      title: "定时任务",
      lede: "支持无人值守执行并将结果投递至飞书、Telegram 或本地会话。",
      plannedBadge: "规划中 · M7",
      roadmapEyebrow: "里程碑规划",
      roadmapTitle: "M7 调度器与消息投递",
      roadmapBody:
        "按架构规划，cron 调度引擎、cronjob 工具、无人值守 DontAsk 执行以及飞书/Telegram/本地会话投递将在 M7 接入本守护进程。",
      securityEyebrow: "安全不变量",
      securityTitle: "无人值守绝不等待人工审批",
      securityBody:
        "后台定时任务不会因需要人工弹窗确认而挂起——遇到高危命令会安全拒绝并记录到 daemon.log。",
    },
    age: {
      justNow: "刚刚",
      seconds: (n) => `${n} 秒前`,
      minutes: (n) => `${n} 分钟前`,
      hours: (n) => `${n} 小时前`,
      days: (n) => `${n} 天前`,
    },
  },
  en: {
    brandName: "Feilian",
    brandTag: "飞廉",
    sidebar: {
      newChat: "New chat",
      searchSessions: "Search chats",
      filterPlaceholder: "Search titles or session ID…",
      collapse: "Collapse sidebar",
      expand: "Expand sidebar",
      navSection: "Workspace",
      recentSessions: "Recent",
      noSessions: "No matching sessions",
      untitledSession: "Untitled session",
      nav: {
        chat: "Chat",
        skills: "Skills",
        memory: "Memory",
        tasks: "Tasks",
        settings: "Settings",
      },
      userMenu: "Open user and settings menu",
      devMode: "Local Dev",
      accessMode: "Access",
      settingsItem: "Settings & Model",
      themeLabel: "Theme",
      themes: {
        system: "System",
        light: "Light",
        dark: "Dark",
      },
      languageLabel: "Language",
      connectionLabel: "Status",
    },
    status: {
      connected: "Connected",
      connecting: "Connecting",
      reconnecting: "Reconnecting",
      error: "Error",
      connectionIssue: "Connection issue: confirm the daemon is running (feilian serve).",
    },
    banners: {
      insecureDev:
        "Local loopback dev mode (FEILIAN_WEB_INSECURE=1) — Cloudflare Access JWT checks are bypassed on localhost only.",
    },
    chat: {
      activeSession: "Active session",
      emptyGreeting: "What's on the agenda today?",
      emptyHint: "Shared session authority across Web, TUI, Feishu, and Telegram. Ask anything below.",
      thinking: "🤔 Thinking…",
      inputPlaceholder: "Message Feilian… (Enter to send, Shift+Enter for newline)",
      steerPlaceholder: "Turn running — type steering guidance and press Enter…",
      send: "Send",
      steer: "Steer",
      stop: "Stop",
      compact: "Compact",
      modePrefix: "Mode",
      modes: {
        auto: "auto",
        default: "default",
        dont_ask: "dont_ask",
        bypass: "bypass",
      },
      approvalTitle: "Approval requested",
      allow: "Allow",
      deny: "Deny",
      decisionPrefix: "Decision",
      approved: "approved",
      denied: "denied",
      turnFailed: (msg) => `Turn failed: ${msg}`,
      stoppedByUser: "Stopped by user",
      steeredNotice: (text) => `Steered: ${text}`,
      compactedNotice: (before, after) => `Compacted ${before} → ${after} messages`,
      injectionWarning: (tool, count) =>
        `Warning: ${tool} returned ${count} suspected injection pattern(s) (treated as data)`,
      subagentStarted: (agentType, desc) => `Subagent [${agentType}] started: ${desc}`,
      subagentFinished: (agentType, ok, summary) =>
        `Subagent ${agentType} ${ok ? "finished" : "failed"}: ${summary}`,
      usageStats: (steps, tools, input, output, cached) =>
        `${steps} steps · ${tools} tools · ${input} in / ${output} out` +
        (cached ? ` · ${cached} cached` : ""),
    },
    tools: {
      callsHeading: (count) => `${count} tool ${count === 1 ? "call" : "calls"}`,
      expandAll: "Expand all",
      collapseAll: "Collapse all",
      commandLabel: "COMMAND",
      inputLabel: "INPUT",
      outputLabel: "OUTPUT",
      beforeLabel: "BEFORE",
      afterLabel: "AFTER",
      noticesLabel: "NOTICE",
      running: "Running",
      completed: "Done",
      failed: "Error",
      noOutput: "(no output)",
      copy: "Copy",
      copied: "Copied",
      exitBadge: (code) => `exit ${code}`,
      verbs: {
        exec_command: "Run",
        read_file: "Read",
        write_file: "Write",
        edit_file: "Edit",
        search_files: "Search",
        session_search: "History search",
        web_search: "Web search",
        web_fetch: "Web fetch",
        update_plan: "Plan",
        memory: "Memory",
        skills_list: "List skills",
        skill_view: "Read skill",
        skill_manage: "Manage skill",
        delegate_task: "Subagent",
      },
    },
    settings: {
      eyebrow: "Daemon configuration",
      title: "Settings",
      lede: "Persisted via daemon RPC into config.toml and keyring / secrets.env. API keys are write-only.",
      backToChat: "Back to chat",
      savedNotice: "Settings saved. Keys and parameters apply on the next turn.",
      modelSectionEyebrow: "Model & Credentials",
      modelSectionTitle: "Provider",
      provider: "Provider",
      baseUrl: "Base URL",
      defaultModel: "Default Model",
      apiKeyLabel: (envKey) => `API Key (${envKey})`,
      apiKeySavedPlaceholder: (last4) => `Saved (••••${last4}) — leave blank to keep`,
      apiKeyEmptyPlaceholder: "Paste new API key",
      apiKeyHelp: "Write-only: saved secrets are never sent back to the browser.",
      safetySectionEyebrow: "Safety & Context",
      safetySectionTitle: "Approvals & Compaction",
      approvalMode: "Default Approval Mode",
      autoReviewer: "Auto Reviewer",
      enabled: "Enabled",
      disabled: "Disabled",
      reviewModel: "Review Model",
      compactMsgs: "Compaction Trigger Messages",
      compactPct: "Compaction Context %",
      maxSteps: "Max Steps Per Turn",
      personaLabel: "Persona (persona.md, optional, max 4000 chars)",
      personaPlaceholder: "Custom tone or instructions shared across sessions...",
      saving: "Saving…",
      save: "Save settings",
      modeOptions: {
        auto: "auto (sandboxed auto, review risky)",
        default: "default (interactive confirm)",
        dont_ask: "dont_ask (non-interactive reject)",
        bypass: "bypass (allow without prompt)",
      },
    },
    skills: {
      eyebrow: "Capabilities",
      title: "Skills",
      lede: "Inspect indexed SKILL.md bundles and toggle which skills enter session prompts.",
      rescan: "Rescan skills",
      searchPlaceholder: "Search skills...",
      emptyList: "No skills indexed under skills/.",
      noDescription: "No description",
      on: "On",
      off: "Off",
      enabledAction: "Enabled ✓",
      disabledAction: "Disabled — Enable",
      selectHint: "Select a skill to read its instructions.",
    },
    memory: {
      eyebrow: "Cross-session knowledge",
      title: "Memory",
      lede: "Bounded persistent notes checked by the threat scanner and mirrored to MEMORY.md and USER.md.",
      refresh: "Refresh",
      savedNotice: "Saved to SQLite and synced MEMORY.md / USER.md mirrors.",
      userScope: "user scope · USER.md",
      memoryScope: "memory scope · MEMORY.md",
      charsUnit: "chars",
      writeEyebrow: "Write entry",
      writeTitle: "Add or update note",
      scope: "Scope",
      scopeMemoryOption: "memory (project/work knowledge)",
      scopeUserOption: "user (user preferences & facts)",
      key: "Key",
      keyPlaceholder: "e.g. deployment-target",
      content: "Content",
      contentPlaceholder: "Concise fact to remember across sessions...",
      saveBtn: "Save memory",
      entriesEyebrow: (count) => `Stored entries (${count})`,
      activeNotes: "Active notes",
      emptyEntries: "No saved memory entries yet.",
      remove: "Delete",
      curationFallbackNote:
        "Entries save immediately to SQLite and disk mirrors; automatic idle curation and archive-restore arrive in M8.",
    },
    tasks: {
      eyebrow: "Automation",
      title: "Scheduled Tasks",
      lede: "Unattended cron schedules with IM and local delivery channels.",
      plannedBadge: "Planned · M7",
      roadmapEyebrow: "Roadmap",
      roadmapTitle: "M7 Scheduler & Delivery",
      roadmapBody:
        "Cron scheduler, cronjob tool, unattended DontAsk execution, and delivery targets (Feishu, Telegram, or local session) arrive in milestone M7 on top of this daemon RPC layer.",
      securityEyebrow: "Security rule",
      securityTitle: "Unattended safety invariant",
      securityBody:
        "Scheduled jobs never block on interactive approval prompts — commands requiring human confirmation fail closed and are recorded to daemon.log.",
    },
    age: {
      justNow: "just now",
      seconds: (n) => `${n}s ago`,
      minutes: (n) => `${n}m ago`,
      hours: (n) => `${n}h ago`,
      days: (n) => `${n}d ago`,
    },
  },
};

export function formatRelativeAge(ms: number, t: Messages): string {
  if (!ms) return t.age.justNow;
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 60) return t.age.seconds(diffSec);
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return t.age.minutes(mins);
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return t.age.hours(hrs);
  return t.age.days(Math.floor(hrs / 24));
}
