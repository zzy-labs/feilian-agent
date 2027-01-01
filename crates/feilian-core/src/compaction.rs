//! Two-stage context compaction between turns.
//!
//! Stage 1 (`microcompact`): zero-LLM pruning of bulky stale `<tool_output>`
//! results while preserving the most recent tool results.
//! Stage 2 (`autoCompact`): structured summarization via the model when message
//! count or token budget exceeds the threshold, followed by re-injection of
//! active plan state.

use feilian_prompts::Variant;
use feilian_provider::{LlmRequest, Message, Provider};

use crate::{Agent, Result, TurnError, TurnEvent};

/// Stub inserted by microcompaction when pruning stale tool results.
pub const MICROCOMPACT_CLEARED_STUB: &str = "[Old tool result content cleared]";
const MICROCOMPACT_MIN_CHARS: usize = 1200;

/// Outcome of a compaction check between turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionOutcome {
    /// Below thresholds; nothing changed (prompt cache prefix untouched).
    NotNeeded,
    /// Cleared old tool outputs via Stage 1 only; no LLM call made.
    Microcompacted,
    /// Summarized older history via Stage 2 LLM compaction.
    Summarized,
}

impl<P: Provider> Agent<P> {
    /// Run compaction if either message count or estimated token budget exceeds
    /// thresholds. Convenience wrapper returning whether any compaction occurred.
    pub async fn compact(&self, session_id: &str) -> Result<bool> {
        let outcome = self.compact_with_usage(session_id, None).await?;
        Ok(outcome != CompactionOutcome::NotNeeded)
    }

    /// Two-stage compaction aware of the last observed provider `input_tokens`.
    pub async fn compact_with_usage(
        &self,
        session_id: &str,
        observed_input_tokens: Option<u32>,
    ) -> Result<CompactionOutcome> {
        self.compact_inner(session_id, observed_input_tokens, false)
            .await
            .map(|(outcome, _, _)| outcome)
    }

    /// Force Stage 2 compaction unconditionally (used by `/compact`), returning
    /// `(outcome, before_pending_messages, after_messages)`.
    pub async fn force_compact(
        &self,
        session_id: &str,
    ) -> Result<(CompactionOutcome, usize, usize)> {
        self.compact_inner(session_id, None, true).await
    }

    async fn compact_inner(
        &self,
        session_id: &str,
        observed_input_tokens: Option<u32>,
        force: bool,
    ) -> Result<(CompactionOutcome, usize, usize)> {
        let messages = self.store.messages(session_id)?;
        let previous = self.store.latest_compaction(session_id)?;
        let from_seq = previous.as_ref().map(|(to_seq, _)| to_seq + 1).unwrap_or(1);

        let pending: Vec<_> = messages
            .iter()
            .filter(|message| message.seq >= from_seq)
            .collect();
        let before_count = pending.len();
        if pending.is_empty() {
            return Ok((CompactionOutcome::NotNeeded, 0, 0));
        }

        let estimated_tokens = estimate_tokens(&pending);
        let active_tokens = observed_input_tokens.unwrap_or(estimated_tokens);
        let token_budget = u32::try_from(
            u64::from(self.context_window) * u64::from(self.compact_trigger_percent) / 100,
        )
        .unwrap_or(u32::MAX);

        let over_messages = pending.len() >= self.compact_threshold;
        let over_tokens = token_budget > 0 && active_tokens >= token_budget;

        if !force && !over_messages && !over_tokens {
            return Ok((CompactionOutcome::NotNeeded, before_count, before_count));
        }

        let new_messages = pending
            .iter()
            .map(|message| format!("{}: {}", message.role, message.content))
            .collect::<Vec<_>>()
            .join("\n");

        let transcript = match &previous {
            Some((_, prior)) => format!(
                "You already summarised this conversation up to a point. That summary is below; \
                 merge it with the messages that followed into one summary.\n\n\
                 <previous_summary>\n{prior}\n</previous_summary>\n\n\
                 Messages since then:\n{new_messages}"
            ),
            None => new_messages,
        };

        let prompt = feilian_prompts::compaction(&transcript, Variant::Default)
            .map_err(|error| TurnError::Prompt(error.to_string()))?;

        let request = LlmRequest {
            model: self.model.clone(),
            messages: vec![Message::User {
                content: prompt.text(),
                attachments: Vec::new(),
            }],
            ..LlmRequest::default()
        };

        let mut no_events = |_: TurnEvent<'_>| {};
        let (raw_summary, _, _) = self.collect(request, &mut no_events).await?;
        let summary = format_compact_summary(&raw_summary);
        if summary.trim().is_empty() {
            return Ok((CompactionOutcome::NotNeeded, before_count, before_count));
        }

        let to_seq = pending
            .last()
            .map(|message| message.seq)
            .unwrap_or(from_seq);
        self.store
            .append_compaction(session_id, from_seq, to_seq, &summary)?;
        Ok((CompactionOutcome::Summarized, before_count, 1))
    }
}

/// Stage 1: prune bulky old `Message::Tool` outputs from an in-memory history
/// slice while keeping the last `keep_recent` tool outputs intact.
///
/// Only runs on history slices that exceed `token_soft_limit`; otherwise returns
/// `false` so prompt cache prefixes remain byte-identical.
pub fn microcompact_history(
    history: &mut [Message],
    keep_recent: usize,
    token_soft_limit: u32,
) -> bool {
    let total_chars: usize = history.iter().map(message_char_len).sum();
    if (total_chars / 4) < usize::try_from(token_soft_limit).unwrap_or(usize::MAX) {
        return false;
    }

    let tool_indices: Vec<usize> = history
        .iter()
        .enumerate()
        .filter_map(|(idx, msg)| matches!(msg, Message::Tool { .. }).then_some(idx))
        .collect();

    if tool_indices.len() <= keep_recent {
        return false;
    }

    let cutoff = tool_indices.len() - keep_recent;
    let mut changed = false;
    for idx in &tool_indices[..cutoff] {
        if let Message::Tool { content, .. } = &mut history[*idx]
            && content.len() >= MICROCOMPACT_MIN_CHARS
            && !content.contains(MICROCOMPACT_CLEARED_STUB)
        {
            *content = MICROCOMPACT_CLEARED_STUB.to_owned();
            changed = true;
        }
    }
    changed
}

/// Strip `<analysis>` scratchpad blocks and unwrap `<summary>` tags.
pub(crate) fn format_compact_summary(raw: &str) -> String {
    let without_analysis = if let (Some(start), Some(end)) =
        (raw.find("<analysis>"), raw.find("</analysis>"))
        && end > start
    {
        format!("{}{}", &raw[..start], &raw[end + "</analysis>".len()..])
    } else {
        raw.to_owned()
    };

    if let (Some(start), Some(end)) = (
        without_analysis.find("<summary>"),
        without_analysis.find("</summary>"),
    ) && end > start
    {
        return without_analysis[start + "<summary>".len()..end]
            .trim()
            .to_owned();
    }

    without_analysis.trim().to_owned()
}

fn estimate_tokens(messages: &[&feilian_store::Message]) -> u32 {
    let chars: usize = messages
        .iter()
        .map(|m| m.content.len() + m.role.len() + 4)
        .sum();
    u32::try_from(chars / 4).unwrap_or(u32::MAX)
}

fn message_char_len(msg: &Message) -> usize {
    match msg {
        Message::System { content } => content.len(),
        Message::User {
            content,
            attachments,
        } => {
            content.len()
                + attachments
                    .iter()
                    .map(|a| {
                        a.path.len()
                            + a.mime_type.len()
                            + a.file_name.as_ref().map_or(0, String::len)
                            + a.transcript.as_ref().map_or(0, String::len)
                    })
                    .sum::<usize>()
        }
        Message::Assistant {
            content,
            tool_calls,
        } => {
            content.as_ref().map_or(0, String::len)
                + tool_calls
                    .iter()
                    .map(|c| c.name.len() + c.arguments.len())
                    .sum::<usize>()
        }
        Message::Tool { content, .. } => content.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microcompact_clears_only_old_bulky_tool_outputs() {
        let big = "x".repeat(2000);
        let mut history = vec![
            Message::User {
                content: "go".to_owned(),
                attachments: Vec::new(),
            },
            Message::Tool {
                tool_call_id: "t1".to_owned(),
                content: big.clone(),
            },
            Message::Tool {
                tool_call_id: "t2".to_owned(),
                content: big.clone(),
            },
            Message::Tool {
                tool_call_id: "t3".to_owned(),
                content: big,
            },
        ];

        // Below soft limit -> untouched.
        assert!(!microcompact_history(&mut history, 1, 10_000));
        // Over soft limit -> oldest two cleared, newest kept.
        assert!(microcompact_history(&mut history, 1, 100));
        assert!(
            matches!(&history[1], Message::Tool { content, .. } if content == MICROCOMPACT_CLEARED_STUB)
        );
        assert!(
            matches!(&history[2], Message::Tool { content, .. } if content == MICROCOMPACT_CLEARED_STUB)
        );
        assert!(matches!(&history[3], Message::Tool { content, .. } if content.len() == 2000));
    }

    #[test]
    fn format_summary_strips_analysis_scratchpad() {
        let raw = "<analysis>internal thoughts</analysis>\n<summary>\n1. Goal: ship\n</summary>";
        assert_eq!(format_compact_summary(raw), "1. Goal: ship");
    }
}
