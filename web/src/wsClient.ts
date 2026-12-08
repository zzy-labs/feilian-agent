import type {
  BootstrapInfo,
  MemorySnapshot,
  ProtocolResponse,
  ServerEvent,
  SessionInfo,
  SkillDetail,
  SkillSummary,
  StoredMessage,
  WebSettingsUpdate,
  WebSettingsView,
} from "./types";

export type WsStatus = "connecting" | "connected" | "reconnecting" | "error";

interface PendingCall {
  expectedTypes: string[];
  resolve: (resp: ProtocolResponse) => void;
  reject: (err: Error) => void;
  timer: number;
}

export class FeilianWsClient {
  private ws: WebSocket | null = null;
  private bootstrapInfo: BootstrapInfo | null = null;
  private status: WsStatus = "connecting";
  private pending: PendingCall[] = [];
  private statusListeners = new Set<(status: WsStatus, detail?: string) => void>();
  private eventListeners = new Set<(event: ServerEvent) => void>();
  private reconnectListeners = new Set<() => void>();
  private reconnectTimer: number | null = null;
  private backoffMs = 800;
  private closed = false;
  private connecting: Promise<void> | null = null;

  public async getBootstrap(): Promise<BootstrapInfo> {
    if (this.bootstrapInfo) {
      return this.bootstrapInfo;
    }
    const resp = await fetch("/api/bootstrap", {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!resp.ok) {
      const msg = await resp.text();
      throw new Error(msg || `Auth bootstrap failed (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as BootstrapInfo;
    this.bootstrapInfo = data;
    return data;
  }

  public onStatus(fn: (status: WsStatus, detail?: string) => void): () => void {
    this.statusListeners.add(fn);
    fn(this.status);
    return () => this.statusListeners.delete(fn);
  }

  public onEvent(fn: (event: ServerEvent) => void): () => void {
    this.eventListeners.add(fn);
    return () => this.eventListeners.delete(fn);
  }

  public onReconnect(fn: () => void): () => void {
    this.reconnectListeners.add(fn);
    return () => this.reconnectListeners.delete(fn);
  }

  public async connect(): Promise<BootstrapInfo> {
    const boot = await this.getBootstrap();
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      return boot;
    }
    if (!this.connecting) {
      this.connecting = this.openSocket(boot);
    }
    await this.connecting;
    return boot;
  }

  private async openSocket(boot: BootstrapInfo): Promise<void> {
    this.setStatus(this.status === "connected" ? "connected" : "connecting");
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const wsUrl = `${proto}//${window.location.host}/api/ws?csrf=${encodeURIComponent(boot.csrf_token)}`;

    await new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      let handshaken = false;

      ws.onopen = async () => {
        this.ws = ws;
        try {
          await this.rawCall(
            {
              method: "initialize",
              client: "feilian-web",
              protocol_version: boot.protocol_version,
            },
            ["initialized"],
            5000,
          );
          handshaken = true;
          this.backoffMs = 800;
          this.setStatus("connected");
          this.connecting = null;
          this.reconnectListeners.forEach((fn) => fn());
          resolve();
        } catch (err) {
          this.connecting = null;
          ws.close();
          reject(err instanceof Error ? err : new Error(String(err)));
        }
      };

      ws.onmessage = (ev) => {
        this.handleIncoming(String(ev.data));
      };

      ws.onerror = () => {
        if (!handshaken) {
          this.connecting = null;
          this.setStatus("error", "WebSocket handshake failed");
          reject(new Error("WebSocket handshake failed"));
        }
      };

      ws.onclose = () => {
        const wasCurrent = this.ws === ws;
        if (wasCurrent) {
          this.ws = null;
        }
        this.connecting = null;
        this.flushPendingErrors("WebSocket closed");
        if (!handshaken) {
          reject(new Error("WebSocket closed before initialize"));
        }
        if (!this.closed) {
          this.scheduleReconnect();
        }
      };
    });
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== null || this.closed) {
      return;
    }
    this.setStatus("reconnecting");
    const delay = this.backoffMs;
    this.backoffMs = Math.min(this.backoffMs * 2, 10000);
    this.reconnectTimer = window.setTimeout(async () => {
      this.reconnectTimer = null;
      this.bootstrapInfo = null;
      try {
        await this.connect();
      } catch {
        this.scheduleReconnect();
      }
    }, delay);
  }

  private setStatus(status: WsStatus, detail?: string): void {
    this.status = status;
    this.statusListeners.forEach((fn) => fn(status, detail));
  }

  private flushPendingErrors(reason: string): void {
    const items = this.pending.splice(0, this.pending.length);
    for (const item of items) {
      window.clearTimeout(item.timer);
      item.reject(new Error(reason));
    }
  }

  private handleIncoming(raw: string): void {
    let parsed: Record<string, unknown>;
    try {
      parsed = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }

    if (typeof parsed.event === "string") {
      const ev = parsed as unknown as ServerEvent;
      this.eventListeners.forEach((fn) => fn(ev));
      return;
    }

    if (typeof parsed.type === "string") {
      const resp = parsed as unknown as ProtocolResponse;
      if (resp.type === "turn_completed") {
        // Turn lifecycle completes on ServerEvent::TurnCompleted / TurnFailed / TurnCancelled.
        return;
      }
      const matchIdx = this.pending.findIndex(
        (p) =>
          p.expectedTypes.includes(resp.type) ||
          (resp.type === "error" && p.expectedTypes.length > 0),
      );
      if (matchIdx >= 0) {
        const [item] = this.pending.splice(matchIdx, 1);
        window.clearTimeout(item.timer);
        if (resp.type === "error") {
          item.reject(new Error(resp.message));
        } else {
          item.resolve(resp);
        }
      }
    }
  }

  private rawCall<T extends ProtocolResponse>(
    payload: Record<string, unknown>,
    expectedTypes: string[],
    timeoutMs = 20000,
  ): Promise<T> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error("WebSocket is not connected"));
    }
    return new Promise<T>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        const idx = this.pending.findIndex((p) => p.timer === timer);
        if (idx >= 0) {
          this.pending.splice(idx, 1);
        }
        reject(new Error(`RPC timed out (${expectedTypes.join("/")})`));
      }, timeoutMs);

      this.pending.push({
        expectedTypes,
        resolve: (r) => resolve(r as T),
        reject,
        timer,
      });
      this.ws?.send(JSON.stringify(payload));
    });
  }

  private async call<T extends ProtocolResponse>(
    payload: Record<string, unknown>,
    expectedTypes: string[],
  ): Promise<T> {
    await this.connect();
    return this.rawCall<T>(payload, expectedTypes);
  }

  public async pinSession(sessionId: string, pinned: boolean): Promise<SessionInfo> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session" }>>(
      { method: "session_pin", session_id: sessionId, pinned },
      ["session"],
    );
    return resp.session;
  }

  public async archiveSession(sessionId: string, archived: boolean): Promise<SessionInfo> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session" }>>(
      { method: "session_archive", session_id: sessionId, archived },
      ["session"],
    );
    return resp.session;
  }

  public async listSessions(includeArchived = false): Promise<SessionInfo[]> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "sessions" }>>(
      { method: "session_list", include_archived: includeArchived },
      ["sessions"],
    );
    return resp.sessions;
  }

  public async createSession(title: string, cwd: string): Promise<SessionInfo> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session" }>>(
      { method: "session_create", title, cwd, interactive: true },
      ["session"],
    );
    return resp.session;
  }

  /** Rename a conversation. The daemon records that a human chose the name. */
  public async renameSession(sessionId: string, title: string): Promise<SessionInfo> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session" }>>(
      { method: "session_rename", session_id: sessionId, title },
      ["session"],
    );
    return resp.session;
  }

  public async resumeSession(sessionId: string): Promise<SessionInfo> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session" }>>(
      { method: "session_resume", session_id: sessionId, interactive: true },
      ["session"],
    );
    return resp.session;
  }

  public async deleteSession(sessionId: string): Promise<string> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "session_deleted" }>>(
      { method: "session_delete", session_id: sessionId },
      ["session_deleted"],
    );
    return resp.session_id;
  }

  public async sessionMessages(sessionId: string): Promise<StoredMessage[]> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "messages" }>>(
      { method: "session_messages", session_id: sessionId },
      ["messages"],
    );
    return resp.messages;
  }

  public async subscribe(sessionId: string, fromSeq?: number): Promise<number> {
    const payload: Record<string, unknown> = {
      method: "session_subscribe",
      session_id: sessionId,
    };
    if (fromSeq !== undefined) {
      payload.from_seq = fromSeq;
    }
    const resp = await this.call<Extract<ProtocolResponse, { type: "subscribed" }>>(
      payload,
      ["subscribed"],
    );
    return resp.last_seq;
  }

  public async startTurn(sessionId: string, prompt: string): Promise<void> {
    await this.connect();
    this.ws?.send(
      JSON.stringify({ method: "turn_start", session_id: sessionId, prompt }),
    );
  }

  public async interrupt(sessionId: string): Promise<void> {
    await this.call({ method: "turn_interrupt", session_id: sessionId }, ["interrupted"]);
  }

  public async steer(sessionId: string, prompt: string): Promise<void> {
    await this.call({ method: "turn_steer", session_id: sessionId, prompt }, ["steered"]);
  }

  public async redirect(sessionId: string, prompt: string): Promise<void> {
    await this.call({ method: "turn_redirect", session_id: sessionId, prompt }, ["redirected"]);
  }

  public async compact(sessionId: string): Promise<{ before_messages: number; after_messages: number }> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "compacted" }>>(
      { method: "session_compact", session_id: sessionId },
      ["compacted"],
    );
    return {
      before_messages: resp.before_messages,
      after_messages: resp.after_messages,
    };
  }

  public async setMode(sessionId: string, mode: string): Promise<string> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "mode_updated" }>>(
      { method: "session_mode_set", session_id: sessionId, mode },
      ["mode_updated"],
    );
    return resp.mode;
  }

  public async respondApproval(id: number, approved: boolean): Promise<void> {
    await this.call({ method: "approval_respond", id, approved }, ["approval_recorded"]);
  }

  public async getSettings(): Promise<WebSettingsView> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "settings" }>>(
      { method: "settings_get" },
      ["settings"],
    );
    return resp.settings;
  }

  public async updateSettings(update: WebSettingsUpdate): Promise<WebSettingsView> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "settings" }>>(
      { method: "settings_update", update },
      ["settings"],
    );
    return resp.settings;
  }

  public async listSkills(): Promise<SkillSummary[]> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "skills" }>>(
      { method: "skills_list" },
      ["skills"],
    );
    return resp.skills;
  }

  public async getSkill(name: string): Promise<SkillDetail> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "skill" }>>(
      { method: "skill_get", name },
      ["skill"],
    );
    return resp.skill;
  }

  public async setSkillEnabled(name: string, enabled: boolean): Promise<boolean> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "skill_updated" }>>(
      { method: "skill_set_enabled", name, enabled },
      ["skill_updated"],
    );
    return resp.enabled;
  }

  public async listMemory(): Promise<MemorySnapshot> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "memory" }>>(
      { method: "memory_list" },
      ["memory"],
    );
    return resp.snapshot;
  }

  public async setMemory(scope: string, key: string, content: string): Promise<MemorySnapshot> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "memory" }>>(
      { method: "memory_set", scope, key, content },
      ["memory"],
    );
    return resp.snapshot;
  }

  public async removeMemory(scope: string, key: string): Promise<MemorySnapshot> {
    const resp = await this.call<Extract<ProtocolResponse, { type: "memory" }>>(
      { method: "memory_remove", scope, key },
      ["memory"],
    );
    return resp.snapshot;
  }

  public dispose(): void {
    this.closed = true;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.flushPendingErrors("Disposed");
    this.ws?.close();
    this.ws = null;
  }
}
