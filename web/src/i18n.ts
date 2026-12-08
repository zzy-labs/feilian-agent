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
    pin: string;
    unpin: string;
    archive: string;
    unarchive: string;
    archivedSessions: string;
    showArchived: string;
    showActive: string;
    deleteChat: string;
    confirmDelete: string;
    cancelDelete: string;
    nav: Record<RouteTab, string>;
    userMenu: string;
    devMode: string;
    accessMode: string;
    settingsItem: string;
    wizardItem: string;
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
    firstRunSetupTitle: string;
    firstRunSetupDesc: string;
    openWizardBtn: string;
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
    rename: string;
    modePrefix: string;
    modes: Record<string, string>;
    modeDescriptions: Record<string, string>;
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
    restartHint: string;
    tabs: {
      wizard: string;
      model: string;
      agent: string;
      safety: string;
      channels: string;
    };
    wizard: {
      eyebrow: string;
      title: string;
      lede: string;
      stepLabels: [string, string, string, string];
      next: string;
      prev: string;
      finishAndApply: string;
      skipSetup: string;
      step1Title: string;
      step1Hint: string;
      step2Title: string;
      step2Hint: string;
      step3Title: string;
      step3Hint: string;
      step4Title: string;
      step4Hint: string;
      personaPresets: Array<{ id: string; label: string; desc: string; prompt: string }>;
      summaryProvider: string;
      summaryModel: string;
      summaryApproval: string;
      summarySearch: string;
      summaryChannels: string;
      configured: string;
      notConfigured: string;
    };
    modelSectionEyebrow: string;
    modelSectionTitle: string;
    provider: string;
    wireKind: string;
    wireOptions: Record<string, string>;
    baseUrl: string;
    defaultModel: string;
    contextWindow: string;
    apiKeyEnv: string;
    apiKeyLabel: (envKey: string) => string;
    apiKeySavedPlaceholder: (last4: string) => string;
    apiKeyEmptyPlaceholder: string;
    apiKeyHelp: string;
    searchSectionEyebrow: string;
    searchSectionTitle: string;
    searchEndpoint: string;
    searchEndpointPlaceholder: string;
    searchKeyEnv: string;
    searchKeyLabel: string;
    agentSectionEyebrow: string;
    agentSectionTitle: string;
    personaLabel: string;
    personaPlaceholder: string;
    maxSteps: string;
    compactSectionEyebrow: string;
    compactSectionTitle: string;
    compactMsgs: string;
    compactPct: string;
    keepRecentTools: string;
    memoryMemoryChars: string;
    memoryUserChars: string;
    memoryMaxLines: string;
    safetySectionEyebrow: string;
    safetySectionTitle: string;
    approvalMode: string;
    approvalTimeout: string;
    autoReviewer: string;
    enabled: string;
    disabled: string;
    reviewModel: string;
    allowRulesLabel: string;
    denyRulesLabel: string;
    rulesPlaceholder: string;
    sandboxEyebrow: string;
    sandboxTitle: string;
    sandboxNetwork: string;
    sandboxNetworkDesc: string;
    egressAllowLabel: string;
    egressDenyLabel: string;
    channelsEyebrow: string;
    channelsTitle: string;
    channelsRestartBadge: string;
    feishuTitle: string;
    feishuEnabled: string;
    feishuAppId: string;
    feishuSecretLabel: string;
    feishuDomain: string;
    feishuDomainOptions: Array<{ value: string; label: string }>;
    feishuMentionOnly: string;
    feishuStreaming: string;
    feishuTypingReaction: string;
    telegramTitle: string;
    telegramEnabled: string;
    telegramTokenLabel: string;
    telegramApiBase: string;
    telegramMentionOnly: string;
    telegramStreaming: string;
    telegramReactionOnReceive: string;
    telegramReactionEmoji: string;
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
    pin: "钉住",
    unpin: "取消钉住",
    archive: "归档",
    unarchive: "恢复",
    archivedSessions: "已归档",
    showArchived: "查看归档",
    showActive: "返回最近",
      deleteChat: "删除对话",
      confirmDelete: "删除",
      cancelDelete: "取消",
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
      wizardItem: "首次配置向导",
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
      firstRunSetupTitle: "欢迎使用飞廉 — 尚未配置模型 API Key",
      firstRunSetupDesc: "可点击「首次配置向导」用 4 步快速完成模型、人设、沙箱与 IM 渠道初始化。",
      openWizardBtn: "打开配置向导",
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
    rename: "重命名对话（双击标题也可以）",
      modePrefix: "模式",
      modes: {
        auto: "auto · 自动安全",
        default: "default · 逐项确认",
        dont_ask: "dont_ask · 无人值守",
        bypass: "bypass · 免审批",
      },
      modeDescriptions: {
        auto: "沙箱内安全操作自动放行，高危或越界操作触发确认 / 审查",
        default: "除只读外的重要修改与命令均先询问确认",
        dont_ask: "仅放行允许规则，其余高危动作直接安全拒绝",
        bypass: "仅在可信隔离测试环境使用，免除人工确认",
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
      injectionWarning: (tool, count) =>
        `安全提示：${tool} 返回内容命中 ${count} 条疑似提示注入模式（已作为纯数据处理）`,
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
      eyebrow: "守护进程配置中心",
      title: "设置",
      lede: "通过守护进程统一写入 config.toml、系统钥匙串 / secrets.env 与 persona.md。所有密钥只写不回传。",
      backToChat: "返回对话",
      savedNotice: "设置已保存。模型参数、密钥、审批策略与人设将在下一轮对话立即热生效。",
      restartHint: "IM 渠道凭证与 egress 代理名单变更会在下次重启 daemon 时生效。",
      tabs: {
        wizard: "配置向导",
        model: "模型与搜索",
        agent: "Agent 与记忆",
        safety: "安全与沙箱",
        channels: "IM 渠道",
      },
      wizard: {
        eyebrow: "Hermes 风格向导",
        title: "飞廉初始化配置向导",
        lede: "按步骤完成推理模型、助手人格、安全沙箱与 IM 机器人设置；已有配置会保留并在对应步骤展示。",
        stepLabels: ["1. 推理模型与密钥", "2. 人设与行为上限", "3. 安全与联网搜索", "4. 渠道与确认生效"],
        next: "下一步 →",
        prev: "← 上一步",
        finishAndApply: "完成配置并生效",
        skipSetup: "跳过向导",
        step1Title: "选择模型服务商并配置凭证",
        step1Hint: "点击常用服务商可自动填充协议格式、API 地址和推荐模型；也可以自由填写任意兼容端点。",
        step2Title: "设定助手人格（persona.md）与轮次限制",
        step2Hint: "参考 hermes-agent 的灵魂设定：选择一套快捷模板或自行编写，控制步数与记忆预算。",
        step3Title: "配置执行审批模式、沙箱网络与网页搜索",
        step3Hint: "默认关闭沙箱主机直连网络以防数据外泄；可按需配置独立网页搜索端点。",
        step4Title: "可选接入飞书 / Telegram 机器人并完成应用",
        step4Hint: "飞廉的 IM 适配器支持收到消息立刻贴表情反馈（如 Telegram 👀）与卡片流式输出。",
        personaPresets: [
          {
            id: "concise-zh",
            label: "务实工程助手（推荐）",
            desc: "中文沟通直接高效，先查证据后改代码",
            prompt:
              "默认使用简洁清晰的中文回复；动手前先阅读相关代码与配置事实，完成改动后附上实测结果。",
          },
          {
            id: "reviewer",
            label: "严谨审查搭档",
            desc: "优先关注边界条件、安全隐患与可回滚性",
            prompt:
              "在给出结论或修改代码时，主动检查安全边界、并发竞态与错误处理；不确定时直接指出缺少哪项验证。",
          },
          {
            id: "daily-assistant",
            label: "全能个人助理",
            desc: "适合日常办公、日程/文档协作与跨设备对话",
            prompt:
              "保持友好自然的对话风格，善于把复杂事项拆解成清晰清单，主动记住用户的长期偏好。",
          },
        ],
        summaryProvider: "推理服务商",
        summaryModel: "模型与协议",
        summaryApproval: "审批与沙箱",
        summarySearch: "网页搜索",
        summaryChannels: "IM 渠道",
        configured: "已配置",
        notConfigured: "未设置",
      },
      modelSectionEyebrow: "模型与凭证",
      modelSectionTitle: "推理端点与密钥",
      provider: "服务商",
      wireKind: "协议线缆（Wire）",
      wireOptions: {
        chat_completions: "Chat Completions（DeepSeek / OpenRouter / 兼容接口）",
        responses: "OpenAI Responses API",
        anthropic_messages: "Anthropic Messages API",
      },
      baseUrl: "接口 Base URL",
      defaultModel: "默认模型",
      contextWindow: "上下文窗口（Tokens）",
      apiKeyEnv: "密钥环境变量名",
      apiKeyLabel: (envKey) => `API Key（${envKey}）`,
      apiKeySavedPlaceholder: (last4) => `已保存（••••${last4}）— 留空则保持不变`,
      apiKeyEmptyPlaceholder: "粘贴新的 API Key",
      apiKeyHelp: "只写保护：已保存的密钥永远不会传回浏览器。",
      searchSectionEyebrow: "网页检索能力",
      searchSectionTitle: "Web Search 工具配置",
      searchEndpoint: "搜索 API Endpoint（可选）",
      searchEndpointPlaceholder: "例如 https://api.tavily.com/search 或 SearXNG URL",
      searchKeyEnv: "搜索密钥环境变量名",
      searchKeyLabel: "搜索 API Key（可选，只写）",
      agentSectionEyebrow: "人格与轮次",
      agentSectionTitle: "Agent 行为与上下文预算",
      personaLabel: "人设与全局指令（persona.md，可选，最多 4000 字）",
      personaPlaceholder: "跨会话共享的助手语气、语言风格与核心原则…",
      maxSteps: "单轮最大工具步数（1–200）",
      compactSectionEyebrow: "压缩与长期记忆",
      compactSectionTitle: "上下文压缩与记忆预算",
      compactMsgs: "自动压缩消息阈值",
      compactPct: "自动压缩上下文百分比",
      keepRecentTools: "微压缩保留最近工具结果数",
      memoryMemoryChars: "MEMORY.md 字符上限",
      memoryUserChars: "USER.md 字符上限",
      memoryMaxLines: "记忆文件最大行数",
      safetySectionEyebrow: "安全策略与审查",
      safetySectionTitle: "命令审批与规则表",
      approvalMode: "默认审批模式",
      approvalTimeout: "审批等待超时（秒）",
      autoReviewer: "高危命令自动审查（Auto Judge）",
      enabled: "开启",
      disabled: "关闭",
      reviewModel: "审查模型",
      allowRulesLabel: "命令白名单前缀（每行一条）",
      denyRulesLabel: "命令黑名单前缀（每行一条）",
      rulesPlaceholder: "每行一条命令前缀，例如 git status",
      sandboxEyebrow: "隔离与网络出口",
      sandboxTitle: "沙箱执行边界",
      sandboxNetwork: "允许沙箱命令直连网络",
      sandboxNetworkDesc: "关闭时（默认推荐），子进程网络完全隔离或仅走受控 Egress 代理。",
      egressAllowLabel: "Egress 允许域名（每行一条）",
      egressDenyLabel: "Egress 拒绝域名（每行一条）",
      channelsEyebrow: "消息网关",
      channelsTitle: "IM 渠道集成",
      channelsRestartBadge: "部分渠道变更需重启 daemon 生效",
      feishuTitle: "飞书 / Lark 机器人",
      feishuEnabled: "启用飞书适配器",
      feishuAppId: "App ID",
      feishuSecretLabel: "App Secret（只写）",
      feishuDomain: "开放平台域名",
      feishuDomainOptions: [
        { value: "https://open.feishu.cn", label: "飞书中国区 (open.feishu.cn)" },
        { value: "https://open.larksuite.com", label: "Lark 国际版 (open.larksuite.com)" },
      ],
      feishuMentionOnly: "群聊仅 @ 机器人时触发",
      feishuStreaming: "启用消息卡片流式更新",
      feishuTypingReaction: "收到消息立即贴敲键盘表情",
      telegramTitle: "Telegram 机器人",
      telegramEnabled: "启用 Telegram 适配器",
      telegramTokenLabel: "Bot Token（只写）",
      telegramApiBase: "Bot API 地址",
      telegramMentionOnly: "群聊仅 @ 机器人时触发",
      telegramStreaming: "启用草稿流式推送",
      telegramReactionOnReceive: "收到消息立即回应 Reaction",
      telegramReactionEmoji: "处理中 Reaction 表情",
      saving: "保存中…",
      save: "保存当前设置",
      modeOptions: {
        auto: "auto（沙箱自动执行，高危需审核）",
        default: "default（交互弹窗确认）",
        dont_ask: "dont_ask（无人值守拒绝高危）",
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
      pin: "Pin",
      unpin: "Unpin",
      archive: "Archive",
      unarchive: "Restore",
      archivedSessions: "Archived",
      showArchived: "Show archived",
      showActive: "Back to recent",
      deleteChat: "Delete conversation",
      confirmDelete: "Delete",
      cancelDelete: "Cancel",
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
      wizardItem: "Setup Wizard",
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
      firstRunSetupTitle: "Welcome to Feilian — no model API key saved yet",
      firstRunSetupDesc:
        "Launch the 4-step Setup Wizard to configure your provider, persona, safety sandbox, and IM bots.",
      openWizardBtn: "Open Setup Wizard",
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
    rename: "Rename this conversation (double-click the title)",
      modePrefix: "Mode",
      modes: {
        auto: "auto · Safe Auto",
        default: "default · Ask First",
        dont_ask: "dont_ask · Unattended",
        bypass: "bypass · No Prompts",
      },
      modeDescriptions: {
        auto: "Auto-approve safe workspace ops; review risky or external actions",
        default: "Prompt interactively for mutations and shell commands",
        dont_ask: "Allow allowlisted prefixes only; fail closed otherwise",
        bypass: "Skip approval prompts (isolated testing environments only)",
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
      lede: "Persisted via daemon RPC into config.toml, keyring / secrets.env, and persona.md. All secrets are write-only.",
      backToChat: "Back to chat",
      savedNotice: "Settings saved. Model config, keys, approvals, and persona apply immediately on the next turn.",
      restartHint: "IM channel credentials and egress allowlist changes take effect on daemon restart.",
      tabs: {
        wizard: "Setup Wizard",
        model: "Model & Search",
        agent: "Agent & Memory",
        safety: "Safety & Sandbox",
        channels: "Channels",
      },
      wizard: {
        eyebrow: "Guided onboarding",
        title: "Feilian Setup Wizard",
        lede: "Configure your inference provider, persona, safety sandbox, and messaging bots in four focused steps.",
        stepLabels: ["1. Provider & Key", "2. Persona & Limits", "3. Safety & Search", "4. Channels & Apply"],
        next: "Next →",
        prev: "← Back",
        finishAndApply: "Apply Configuration",
        skipSetup: "Skip wizard",
        step1Title: "Pick an inference provider and store your API key",
        step1Hint: "Select a preset to fill wire format, endpoint, and recommended model, or customize any OpenAI/Anthropic compatible server.",
        step2Title: "Define assistant persona (persona.md) and turn limits",
        step2Hint: "Choose a ready-made persona template or author custom cross-session instructions.",
        step3Title: "Configure approval defaults, sandbox networking & web search",
        step3Hint: "Direct sandbox networking stays off by default to prevent exfiltration; configure optional web search credentials here.",
        step4Title: "Optional Feishu / Telegram integration & review summary",
        step4Hint: "Connect Feishu long-connection cards or Telegram bot polling (with instant 👀 receipt reaction).",
        personaPresets: [
          {
            id: "concise-en",
            label: "Pragmatic Engineer (Recommended)",
            desc: "Concise, evidence-first coding and verification",
            prompt:
              "Inspect code and configs before editing, keep replies concise, and report exact commands run and observed verification results.",
          },
          {
            id: "reviewer",
            label: "Strict Reviewer",
            desc: "Prioritizes edge cases, security boundaries, and invariants",
            prompt:
              "Audit assumptions, failure modes, and security boundaries carefully; call out unverified paths rather than guessing.",
          },
          {
            id: "daily-assistant",
            label: "Personal Assistant",
            desc: "Clear task planning across IM and Web sessions",
            prompt:
              "Keep a helpful, structured style, turn multi-part goals into clear checklists, and remember stable user preferences.",
          },
        ],
        summaryProvider: "Provider",
        summaryModel: "Model & Wire",
        summaryApproval: "Approval & Sandbox",
        summarySearch: "Web Search",
        summaryChannels: "Messaging Channels",
        configured: "Configured",
        notConfigured: "Not set",
      },
      modelSectionEyebrow: "Model & Credentials",
      modelSectionTitle: "Inference Endpoint",
      provider: "Provider",
      wireKind: "Wire Protocol",
      wireOptions: {
        chat_completions: "Chat Completions (DeepSeek / OpenRouter / compatible)",
        responses: "OpenAI Responses API",
        anthropic_messages: "Anthropic Messages API",
      },
      baseUrl: "Base URL",
      defaultModel: "Default Model",
      contextWindow: "Context Window (tokens)",
      apiKeyEnv: "Key Env Variable",
      apiKeyLabel: (envKey) => `API Key (${envKey})`,
      apiKeySavedPlaceholder: (last4) => `Saved (••••${last4}) — leave blank to keep`,
      apiKeyEmptyPlaceholder: "Paste new API key",
      apiKeyHelp: "Write-only: saved secrets are never sent back to the browser.",
      searchSectionEyebrow: "Web Search Tool",
      searchSectionTitle: "Search Endpoint & Key",
      searchEndpoint: "Search Endpoint URL (optional)",
      searchEndpointPlaceholder: "e.g. https://api.tavily.com/search or SearXNG URL",
      searchKeyEnv: "Search Key Env Variable",
      searchKeyLabel: "Search API Key (optional, write-only)",
      agentSectionEyebrow: "Identity & Turn Budget",
      agentSectionTitle: "Persona & Execution",
      personaLabel: "Persona (persona.md, optional, max 4000 chars)",
      personaPlaceholder: "Custom tone or instructions shared across sessions...",
      maxSteps: "Max Steps Per Turn (1–200)",
      compactSectionEyebrow: "Compaction & Memory",
      compactSectionTitle: "Context & Memory Budgets",
      compactMsgs: "Compaction Trigger Messages",
      compactPct: "Compaction Context %",
      keepRecentTools: "Microcompact Keep Recent Tool Results",
      memoryMemoryChars: "MEMORY.md Char Budget",
      memoryUserChars: "USER.md Char Budget",
      memoryMaxLines: "Memory Entrypoint Max Lines",
      safetySectionEyebrow: "Guardrails",
      safetySectionTitle: "Approvals & Prefix Rules",
      approvalMode: "Default Approval Mode",
      approvalTimeout: "Approval Timeout (seconds)",
      autoReviewer: "Auto Reviewer (Judge)",
      enabled: "Enabled",
      disabled: "Disabled",
      reviewModel: "Review Model",
      allowRulesLabel: "Allowed Command Prefixes (one per line)",
      denyRulesLabel: "Denied Command Prefixes (one per line)",
      rulesPlaceholder: "One command prefix per line, e.g. git status",
      sandboxEyebrow: "Isolation",
      sandboxTitle: "Sandbox & Network Egress",
      sandboxNetwork: "Allow host network inside sandboxed commands",
      sandboxNetworkDesc: "Off by default: child commands run isolated or behind the egress allowlist proxy.",
      egressAllowLabel: "Egress Allowed Domains (one per line)",
      egressDenyLabel: "Egress Denied Domains (one per line)",
      channelsEyebrow: "Messaging Gateway",
      channelsTitle: "IM Channels",
      channelsRestartBadge: "IM changes require daemon restart",
      feishuTitle: "Feishu / Lark Bot",
      feishuEnabled: "Enable Feishu adapter",
      feishuAppId: "App ID",
      feishuSecretLabel: "App Secret (write-only)",
      feishuDomain: "Open Platform Domain",
      feishuDomainOptions: [
        { value: "https://open.feishu.cn", label: "Feishu China (open.feishu.cn)" },
        { value: "https://open.larksuite.com", label: "Lark Global (open.larksuite.com)" },
      ],
      feishuMentionOnly: "Group chats require @mention",
      feishuStreaming: "Enable streaming card updates",
      feishuTypingReaction: "Add typing reaction when message arrives",
      telegramTitle: "Telegram Bot",
      telegramEnabled: "Enable Telegram adapter",
      telegramTokenLabel: "Bot Token (write-only)",
      telegramApiBase: "Bot API Base URL",
      telegramMentionOnly: "Group chats require @mention",
      telegramStreaming: "Enable streaming draft updates",
      telegramReactionOnReceive: "Add receipt reaction immediately",
      telegramReactionEmoji: "Processing reaction emoji",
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
